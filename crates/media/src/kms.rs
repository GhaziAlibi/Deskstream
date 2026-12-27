//! The login screen, taken from the graphics card. Only while the login screen is what is shown: a
//! user's own desktop is shared by the user, who is asked for permission.

use crate::{Display, linux::Img};
use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    time::{Duration, Instant},
};
use wire::msg::Input;
use zbus::{Connection, Proxy, zvariant::OwnedObjectPath};

#[repr(C)]
#[derive(Clone, Copy)]
struct Out {
    card: [c_char; 32],
    connector: u32,
    w: c_int,
    h: c_int,
}

#[repr(C)]
struct Raw(c_void);

unsafe extern "C" {
    fn ds_kms_list(out: *mut Out, max: c_int) -> c_int;
    fn ds_kms_open(card: *const c_char, connector: u32, err: *mut c_char, n: c_int) -> *mut Raw;
    fn ds_kms_close(k: *mut Raw);
    fn ds_kms_grab(k: *mut Raw, w: *mut c_int, h: *mut c_int, pixfmt: *mut c_int, data: *mut *const u8) -> c_int;
    fn ds_kms_error(k: *mut Raw) -> *const c_char;
    fn ds_uinput_open(mouse: c_int) -> c_int;
    fn ds_uinput_send(fd: c_int, ev: *const c_int, count: c_int) -> c_int;
    fn ds_uinput_close(fd: c_int);
}

// ---------------------------------------------------------------- when

/// The virtual terminal the login screen is on, or 0 while it is not shown.
static LOGIN: AtomicU32 = AtomicU32::new(0);

/// Whether the login screen is what the display shows. The terminal is asked every time, as the word
/// of systemd comes a moment after the change.
fn at_login() -> bool {
    let vt = LOGIN.load(Relaxed);
    vt != 0 && std::fs::read_to_string("/sys/class/tty/tty0/active").is_ok_and(|a| a.trim().strip_prefix("tty") == Some(&vt.to_string()))
}

async fn find_login(conn: &Connection, seat: &Proxy<'_>) -> Result<u32> {
    let (_, path): (String, OwnedObjectPath) = seat.get_property("ActiveSession").await?;
    if path.as_str() == "/" {
        return Ok(0);
    }
    let session = Proxy::new(conn, "org.freedesktop.login1", path, "org.freedesktop.login1.Session").await?;
    let class: String = session.get_property("Class").await?;
    Ok(if class == "greeter" { session.get_property("VTNr").await? } else { 0 })
}

/// Keeps `LOGIN` true to what systemd says.
async fn watch() -> Result<()> {
    let conn = Connection::system().await.context("no D-Bus; the login screen can only be found with systemd")?;
    let seat = zbus::proxy::Builder::<Proxy>::new(&conn)
        .destination("org.freedesktop.login1")?
        .path("/org/freedesktop/login1/seat/seat0")?
        .interface("org.freedesktop.login1.Seat")?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    let bus = Proxy::new(&conn, "org.freedesktop.login1", "/org/freedesktop/login1/seat/seat0", "org.freedesktop.DBus.Properties").await?;
    let mut changes = bus.receive_signal("PropertiesChanged").await?;
    LOGIN.store(find_login(&conn, &seat).await?, Relaxed);
    tokio::spawn(async move {
        loop {
            // Without a word from systemd as well, in case one is lost.
            let _ = tokio::time::timeout(Duration::from_secs(1), changes.next()).await;
            // While it is not known, nothing is shown.
            LOGIN.store(find_login(&conn, &seat).await.unwrap_or(0), Relaxed);
        }
    });
    Ok(())
}

// ---------------------------------------------------------------- picture

/// Login screens hardly move, and each picture costs a copy.
const MOST: u32 = 60;

pub(crate) struct Screen {
    outs: Vec<Out>,
    raw: *mut Raw,
    every: Duration,
    next: Instant,
    /// Shown while there is nothing else to show.
    black: Vec<u8>,
    last: Option<Instant>,
}

pub(crate) async fn open(fps: u32, input: bool) -> Result<(Screen, Vec<Display>, Option<Injector>)> {
    static WATCH: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    WATCH.get_or_try_init(watch).await?;
    let mut outs = vec![Out { card: [0; 32], connector: 0, w: 0, h: 0 }; 8];
    let n = unsafe { ds_kms_list(outs.as_mut_ptr(), outs.len() as c_int) };
    outs.truncate(n as usize);
    if outs.is_empty() {
        bail!("no display is connected, or this program may not see it");
    }
    let displays = outs.iter().map(|o| Display { width: o.w as u32, height: o.h as u32 }).collect();
    let inj = if input {
        let i = Injector::open();
        if i.is_none() {
            eprintln!("no control: /dev/uinput cannot be used. Is the kernel module uinput loaded?");
        }
        i
    } else {
        None
    };
    let every = Duration::from_secs(1) / fps.min(MOST);
    Ok((Screen { outs, raw: std::ptr::null_mut(), every, next: Instant::now(), black: vec![], last: None }, displays, inj))
}

impl Screen {
    pub fn close(&mut self) {
        if !self.raw.is_null() {
            unsafe { ds_kms_close(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }

    /// The next picture of display `at`, or black while there is none. With no timeout, at once.
    pub fn grab(&mut self, at: usize, timeout: Option<Duration>, img: &mut Img) -> Result<bool> {
        if let Some(t) = timeout {
            let now = Instant::now();
            if self.next > now + t {
                std::thread::sleep(t);
                return Ok(false);
            }
            std::thread::sleep(self.next.saturating_duration_since(now));
            self.next = (self.next + self.every).max(Instant::now() - self.every);
        }
        let out = self.outs[at];
        if at_login() {
            if self.raw.is_null() {
                let mut err = [0 as c_char; 200];
                self.raw = unsafe { ds_kms_open(out.card.as_ptr(), out.connector, err.as_mut_ptr(), 200) };
                if self.raw.is_null() {
                    bail!("{}", unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy());
                }
            }
            let mut data = std::ptr::null();
            let r = unsafe { ds_kms_grab(self.raw, &mut img.w, &mut img.h, &mut img.pixfmt, &mut data) };
            if r < 0 {
                bail!("{}", unsafe { CStr::from_ptr(ds_kms_error(self.raw)) }.to_string_lossy());
            }
            // Somebody may have logged in while it was taken.
            if r == 1 && at_login() {
                img.stride = img.w * 4;
                img.data = data;
                self.last = Some(Instant::now());
                return Ok(true);
            }
        } else {
            // Or it would hold the graphics card for nothing.
            self.close();
        }
        // Between two pictures of the login screen there can be a moment without one.
        if at_login() && timeout.is_some() && self.last.is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
            return Ok(false);
        }
        (img.w, img.h) = (out.w, out.h);
        self.black.resize((img.w * img.h * 4) as usize, 0);
        img.stride = img.w * 4;
        img.pixfmt = unsafe { crate::linux::av_get_pix_fmt(c"rgb0".as_ptr()) };
        img.data = self.black.as_ptr();
        Ok(true)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.close();
    }
}

/// What to tell people who see only black.
pub(crate) fn note() -> Option<&'static str> {
    (!at_login()).then_some("The login screen is not on right now. Somebody is probably logged in.")
}

// ---------------------------------------------------------------- input

pub struct Injector {
    keyboard: c_int,
    pointer: c_int,
    mouse: c_int,
    /// Scrolled, but not yet a whole notch.
    rest: (i32, i32),
}

const EV_KEY: c_int = 1;
const EV_REL: c_int = 2;
const EV_ABS: c_int = 3;

impl Injector {
    fn open() -> Option<Self> {
        let i = unsafe { Self { keyboard: ds_uinput_open(0), pointer: ds_uinput_open(1), mouse: ds_uinput_open(2), rest: (0, 0) } };
        (i.keyboard >= 0 && i.pointer >= 0 && i.mouse >= 0).then_some(i)
    }

    pub fn apply(&mut self, ev: Input) -> Result<()> {
        // Never into somebody's desktop, except to let go of what is held.
        let ev = match ev {
            _ if at_login() => ev,
            Input::Key { down: false, .. } => ev,
            Input::Button { button, down: false, .. } => Input::Button { button, down: false, pos: None },
            _ => return Ok(()),
        };
        for (fd, list) in self.events(ev) {
            let flat: Vec<c_int> = list.into_iter().flatten().collect();
            if unsafe { ds_uinput_send(fd, flat.as_ptr(), flat.len() as c_int / 3) } < 0 {
                bail!("the kernel took no input: {}", std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// What goes to which device, each as type, code and value.
    fn events(&mut self, ev: Input) -> Vec<(c_int, Vec<[c_int; 3]>)> {
        let to = |x: u16, y: u16| vec![[EV_ABS, 0, x as c_int], [EV_ABS, 1, y as c_int]];
        match ev {
            Input::Move { x, y } => vec![(self.pointer, to(x, y))],
            Input::Relative { dx, dy } => vec![(self.mouse, vec![[EV_REL, 0, dx as c_int], [EV_REL, 1, dy as c_int]])],
            Input::Button { button, down, pos } => {
                // Browser order: left, middle, right, back, forward.
                let Some(code) = [0x110, 0x112, 0x111, 0x113, 0x114].get(button as usize) else { return vec![] };
                let mut all: Vec<_> = pos.map(|(x, y)| (self.pointer, to(x, y))).into_iter().collect();
                all.push((self.pointer, vec![[EV_KEY, *code, down as c_int]]));
                all
            }
            Input::Wheel { dx, dy } => {
                // The kernel counts away from the person as up, browsers as down.
                let mut list = vec![];
                for (v, rest, notch, fine) in [(-(dy as i32), &mut self.rest.1, 8, 11), (dx as i32, &mut self.rest.0, 6, 12)] {
                    if v != 0 {
                        *rest += v;
                        list.push([EV_REL, fine, v]);
                        if *rest / 120 != 0 {
                            list.push([EV_REL, notch, *rest / 120]);
                            *rest %= 120;
                        }
                    }
                }
                vec![(self.pointer, list)]
            }
            // The login screen repeats held keys itself.
            Input::Key { repeat: true, .. } | Input::ReleaseAll => vec![],
            Input::Key { code, down, .. } if (1..249).contains(&code) => vec![(self.keyboard, vec![[EV_KEY, code as c_int, down as c_int]])],
            Input::Key { .. } => vec![],
        }
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        for fd in [self.keyboard, self.pointer, self.mouse] {
            if fd >= 0 {
                unsafe { ds_uinput_close(fd) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_for_the_kernel() {
        let mut i = Injector { keyboard: -1, pointer: -2, mouse: -3, rest: (0, 0) };
        assert_eq!(i.events(Input::Key { code: 30, down: true, repeat: false }), [(-1, vec![[1, 30, 1]])]);
        assert!(i.events(Input::Key { code: 30, down: true, repeat: true }).is_empty());
        assert!(i.events(Input::Key { code: 500, down: true, repeat: false }).is_empty());
        assert_eq!(i.events(Input::Button { button: 2, down: true, pos: Some((7, 9)) }), [(-2, vec![[3, 0, 7], [3, 1, 9]]), (-2, vec![[1, 0x111, 1]])]);
        assert_eq!(i.events(Input::Relative { dx: -3, dy: 4 }), [(-3, vec![[2, 0, -3], [2, 1, 4]])]);
        // One notch down, then two thirds of one twice.
        assert_eq!(i.events(Input::Wheel { dx: 0, dy: 120 }), [(-2, vec![[2, 11, -120], [2, 8, -1]])]);
        assert_eq!(i.events(Input::Wheel { dx: 80, dy: 0 }), [(-2, vec![[2, 12, 80]])]);
        assert_eq!(i.events(Input::Wheel { dx: 80, dy: 0 }), [(-2, vec![[2, 12, 80], [2, 6, 1]])]);
        assert_eq!(i.rest, (40, 0));
    }

    #[test]
    fn nothing_before_the_login_screen_is_known() {
        assert!(!at_login() && note().is_some());
    }
}
