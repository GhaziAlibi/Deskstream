//! Screen and input access through xdg-desktop-portal, the only way in under Wayland.

use crate::{Display, Options};
use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    os::fd::OwnedFd,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};
use wire::msg::Input;
use zbus::{
    Connection, Proxy,
    zvariant::{self, ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const BUS: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const CAST: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";

static CLOSED: AtomicBool = AtomicBool::new(false);

/// Whether sharing was ended from the desktop, for example with the button in the system tray.
pub fn stopped_by_user() -> bool {
    CLOSED.load(Relaxed)
}

type Dict = HashMap<String, OwnedValue>;
type Opts<'a> = HashMap<&'a str, Value<'a>>;

pub struct Screen {
    pub fd: OwnedFd,
    /// One for each display, in the same order.
    pub nodes: Vec<u32>,
    pub displays: Vec<Display>,
    pub injector: Option<Injector>,
}

/// Calls a portal method and waits for the answer, which arrives as a signal on an object whose
/// path both sides derive from the token.
macro_rules! request {
    ($conn:expr, $proxy:expr, $method:expr, ($($arg:expr),*), $opts:expr) => {{
        let token = format!("ds{}", wire::random::<8>().iter().map(|b| format!("{b:02x}")).collect::<String>());
        let sender = $conn.unique_name().context("no bus name")?.trim_start_matches(':').replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{token}");
        let req = Proxy::new($conn, BUS, path, "org.freedesktop.portal.Request").await?;
        let mut answers = req.receive_signal("Response").await?;
        let mut opts: Opts = $opts;
        opts.insert("handle_token", token.into());
        let _: OwnedObjectPath = $proxy.call($method, &($($arg,)* opts)).await
            .with_context(|| format!("{} was refused", $method))?;
        let msg = answers.next().await.context("the desktop portal went away")?;
        let (code, results): (u32, Dict) = msg.body().deserialize()?;
        match code {
            0 => results,
            1 => bail!("the screen sharing request was declined"),
            _ => bail!("the desktop portal could not complete {}", $method),
        }
    }};
}

pub async fn open(opt: &Options) -> Result<Screen> {
    let conn = Connection::session().await.context("no D-Bus session; run this inside your desktop session")?;
    let cast = Proxy::new(&conn, BUS, PATH, CAST).await?;
    let remote = Proxy::new(&conn, BUS, PATH, REMOTE).await?;
    // With input, the session belongs to RemoteDesktop and ScreenCast adds the picture to it.
    let main = if opt.input { &remote } else { &cast };

    // Older versions asked for one monitor and saved under other names. KDE's permission to control
    // covers every monitor anyway, so there the old one still serves.
    let token_file = opt.state_dir.join(if opt.input { "portal-control-all" } else { "portal-view-all" });
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d == "KDE"));
    let old = (kde && opt.input).then(|| opt.state_dir.join("portal-control"));
    let token = std::fs::read_to_string(&token_file).ok().or_else(|| std::fs::read_to_string(old?).ok());
    let mut remember = Opts::from([("persist_mode", 2u32.into())]);
    if let Some(t) = &token {
        remember.insert("restore_token", t.trim().into());
    }

    let session_token = format!("ds{}", std::process::id());
    let r = request!(&conn, main, "CreateSession", (), Opts::from([("session_handle_token", session_token.as_str().into())]));
    let session: String = r.get("session_handle").context("no session")?.try_clone()?.try_into()?;
    let session = OwnedObjectPath::try_from(session)?;

    let ended = Proxy::new(&conn, BUS, session.clone(), "org.freedesktop.portal.Session").await?;
    let mut ended = ended.receive_signal("Closed").await?;
    tokio::spawn(async move {
        if ended.next().await.is_some() {
            CLOSED.store(true, Relaxed);
        }
    });

    let mut source = Opts::from([
        ("types", 1u32.into()),        // whole monitors
        ("cursor_mode", 2u32.into()),  // pointer drawn into the picture
        ("multiple", true.into()),
    ]);
    if opt.input {
        remember.insert("types", 3u32.into()); // keyboard and pointer
        request!(&conn, &remote, "SelectDevices", (&session), remember);
    } else {
        source.extend(remember);
    }
    request!(&conn, &cast, "SelectSources", (&session), source);
    if token.is_none() {
        eprintln!("Waiting for permission: answer the screen sharing dialog on this machine. Select every display you want to switch between.");
    }
    let r = request!(&conn, main, "Start", (&session, ""), Opts::new());

    if let Some(t) = r.get("restore_token") {
        let t: String = t.try_clone()?.try_into()?;
        crate::portal::save_private(&token_file, &t)?;
    }
    let streams: Vec<(u32, Dict)> = r.get("streams").context("no screen was selected")?.try_clone()?.try_into()?;
    if streams.is_empty() {
        bail!("no screen was selected");
    }
    let screens: Vec<(u32, (i32, i32))> = streams.into_iter().map(|(node, props)| {
        (node, props.get("size").and_then(|v| v.try_clone().ok()?.try_into().ok()).unwrap_or((0, 0)))
    }).collect();
    let nodes = screens.iter().map(|s| s.0).collect();
    let displays = screens.iter().map(|(_, (w, h))| Display { width: *w as u32, height: *h as u32 }).collect();

    let fd: zvariant::OwnedFd = cast.call("OpenPipeWireRemote", &(&session, Opts::new())).await?;
    let injector = if opt.input {
        let devices: u32 = r.get("devices").and_then(|v| v.try_clone().ok()?.try_into().ok()).unwrap_or(0);
        if devices == 0 {
            eprintln!("control was not allowed in the dialog; viewers can only watch");
        }
        let odd_wheel = kde && odd_wheel(&conn).await;
        (devices != 0).then(|| Injector { remote: remote.clone(), session: Arc::new(session), screens, at: 0, odd_wheel })
    } else {
        None
    };
    // Closing the bus connection would end the session, so it has to outlive this function.
    if injector.is_none() {
        std::mem::forget(conn);
    }
    Ok(Screen { fd: fd.into(), nodes, displays, injector })
}

pub fn save_private(path: &std::path::Path, text: &str) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

/// Waits for the reply. The portal handles calls on several threads, so events sent without
/// waiting can overtake each other: a key release before its press leaves the key stuck.
async fn call(p: &Proxy<'static>, method: &str, args: &(impl serde::Serialize + zvariant::DynamicType)) -> Result<()> {
    p.call_method(method, args).await?;
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Scroll {
    Notches(i32, i32),
    Smooth(f64, f64),
}

/// `odd` is for KDE's portal up to Plasma 6.8. It takes a notch for a distance of 1, where a real
/// wheel moves 15, and turns smooth scrolling upside down.
fn scroll(dx: i16, dy: i16, odd: bool) -> Scroll {
    let distance = |v: i16| v as f64 * 15.0 / 120.0;
    if odd {
        Scroll::Smooth(distance(dx), -distance(dy))
    } else if dx % 120 == 0 && dy % 120 == 0 {
        // Whole notches go out as notches, so that applications which count them behave.
        Scroll::Notches(dx as i32 / 120, dy as i32 / 120)
    } else {
        Scroll::Smooth(distance(dx), distance(dy))
    }
}

/// Whether KWin, which is released together with KDE's portal, says it is 6.8 or older.
fn is_odd(about: &str) -> bool {
    let version = about.lines().find_map(|l| l.trim().strip_prefix("KWin version: "));
    let mut n = version.unwrap_or("").split('.').map(|n| n.parse::<u32>().ok());
    matches!((n.next().flatten(), n.next().flatten(), n.next().flatten()), (Some(major), Some(minor), patch)
        // 6.8.80 and up are previews of 6.9.
        if (major, minor) < (6, 8) || (major, minor) == (6, 8) && patch.unwrap_or(0) < 80)
}

async fn odd_wheel(conn: &Connection) -> bool {
    let ask = conn.call_method(Some("org.kde.KWin"), "/KWin", Some("org.kde.KWin"), "supportInformation", &());
    let Ok(Ok(m)) = tokio::time::timeout(std::time::Duration::from_secs(3), ask).await else { return false };
    m.body().deserialize::<String>().is_ok_and(|t| is_odd(&t))
}

pub struct Injector {
    remote: Proxy<'static>,
    session: Arc<OwnedObjectPath>,
    /// Node and size of each display.
    screens: Vec<(u32, (i32, i32))>,
    at: usize,
    odd_wheel: bool,
}

impl Injector {
    /// Positions refer to this display from now on.
    pub fn select(&mut self, display: usize) {
        self.at = display.min(self.screens.len() - 1);
    }

    pub async fn apply(&mut self, ev: Input) -> Result<()> {
        let s: &ObjectPath = &self.session;
        let o = || Opts::new();
        let p = &self.remote;
        let (node, size) = self.screens[self.at];
        let at = |x: u16, y: u16| {
            let f = |v: u16, size: i32| v as f64 / 65535.0 * (size - 1).max(1) as f64;
            (f(x, size.0), f(y, size.1))
        };
        match ev {
            Input::Move { x, y } => {
                let (x, y) = at(x, y);
                call(p, "NotifyPointerMotionAbsolute", &(s, o(), node, x, y)).await?
            }
            Input::Relative { dx, dy } => call(p, "NotifyPointerMotion", &(s, o(), dx as f64, dy as f64)).await?,
            Input::Button { button, down, pos } => {
                if let Some((x, y)) = pos {
                    let (x, y) = at(x, y);
                    call(p, "NotifyPointerMotionAbsolute", &(s, o(), node, x, y)).await?;
                }
                // browser order: left, middle, right, back, forward
                let Some(code) = [0x110i32, 0x112, 0x111, 0x113, 0x114].get(button as usize) else { return Ok(()) };
                call(p, "NotifyPointerButton", &(s, o(), code, down as u32)).await?
            }
            Input::Wheel { dx, dy } => {
                match scroll(dx, dy, self.odd_wheel) {
                    Scroll::Notches(x, y) => {
                        for (axis, n) in [(0u32, y), (1, x)] {
                            if n != 0 {
                                call(p, "NotifyPointerAxisDiscrete", &(s, o(), axis, n)).await?;
                            }
                        }
                    }
                    Scroll::Smooth(x, y) => call(p, "NotifyPointerAxis", &(s, o(), x, y)).await?,
                }
            }
            // Wayland applications repeat held keys themselves.
            Input::Key { repeat: true, .. } => {}
            Input::Key { code, down, .. } => {
                call(p, "NotifyKeyboardKeycode", &(s, o(), code as i32, down as u32)).await?
            }
            Input::ReleaseAll => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notch_is_a_notch_everywhere() {
        assert_eq!(scroll(0, 120, false), Scroll::Notches(0, 1));
        assert_eq!(scroll(-240, 0, false), Scroll::Notches(-2, 0));
        assert_eq!(scroll(0, 60, false), Scroll::Smooth(0.0, 7.5));
        // KDE turns the vertical one around again.
        assert_eq!(scroll(120, 120, true), Scroll::Smooth(15.0, -15.0));
        assert_eq!(scroll(0, -40, true), Scroll::Smooth(0.0, 5.0));
    }

    #[test]
    fn only_older_kde_is_odd() {
        for (v, odd) in [("5.27.11", true), ("6.8.4", true), ("6.8.80", false), ("6.9.0", false), ("7.0.0", false), ("?", false)] {
            assert_eq!(is_odd(&format!("KWin Support Information:\nVersion\n=======\nKWin version: {v}\nQt Version: 6.10.1\n")), odd, "{v}");
        }
        assert!(!is_odd(""));
    }
}
