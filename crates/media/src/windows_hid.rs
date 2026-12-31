//! A keyboard and a mouse for Windows that programs cannot tell from what is plugged in by how their
//! input arrives. SendInput has no device behind it, so games that read devices (Raw Input) miss it, and
//! what they bring against cheating often drops it. The driver is in crates/input-driver. Only
//! administrators and the system may create devices, so everything else stays with SendInput.
//!
//! The devices say openly what they are. A game that refuses them has decided so.

use anyhow::{Context, Result, bail};
use std::{
    collections::HashSet,
    ffi::c_void,
    fs::File,
    io::Write,
    os::windows::io::FromRawHandle,
    sync::mpsc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::{Enumeration::Pnp::*, Properties::*},
        Foundation::*,
        Security::{Authorization::*, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES},
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND},
        System::{Com::CoCreateGuid, Pipes::*},
        UI::Input::*,
    },
    core::{GUID, HRESULT, HSTRING, PCWSTR, w},
};

/// The same as in crates/input-driver/src/lib.rs.
const PROPERTIES: GUID = GUID::from_u128(0x6d3f1c52_8a0e_4b7d_9e41_5a27c408d136);
/// "DS", as for the devices on Linux. Not a number that belongs to a maker of real ones.
const VENDOR: u16 = 0x4453;

/// Report 1: a bit for each of the usages 0 to 0x97, and one for each modifier.
#[rustfmt::skip]
const KEYBOARD: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, 1, // keyboard
    0x05, 0x07, 0x15, 0, 0x25, 1, 0x75, 1,
    0x19, 0xE0, 0x29, 0xE7, 0x95, 8, 0x81, 0x02, // modifiers
    0x19, 0x00, 0x29, 0x97, 0x95, 0x98, 0x81, 0x02, // all others
    0x05, 0x08, 0x19, 1, 0x29, 5, 0x95, 5, 0x91, 0x02, 0x95, 3, 0x91, 0x01, // lights
    0xC0,
];
const KEYS: usize = 2 + 0x98 / 8;

/// Report 1 moves, clicks and scrolls, report 2 says where on the main display the pointer is.
#[rustfmt::skip]
const MOUSE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 1, 0x09, 0x01, 0xA1, 0x00, // mouse
    0x05, 0x09, 0x19, 1, 0x29, 5, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 5, 0x81, 0x02, 0x95, 3, 0x81, 0x01, // buttons
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 16, 0x95, 2, 0x81, 0x06, // x, y
    0xA1, 0x02, // The wheel counts in 120ths of a notch once Windows sets the feature, and it does.
    0x09, 0x48, 0x15, 0, 0x25, 1, 0x35, 1, 0x45, 120, 0x75, 2, 0x95, 1, 0xB1, 0x02, 0x35, 0, 0x45, 0,
    0x09, 0x38, 0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 16, 0x81, 0x06,
    0xC0,
    0xA1, 0x02, // The same for the one that goes sideways.
    0x09, 0x48, 0x15, 0, 0x25, 1, 0x35, 1, 0x45, 120, 0x75, 2, 0xB1, 0x02, 0x35, 0, 0x45, 0, 0x75, 4, 0xB1, 0x01,
    0x05, 0x0C, 0x0A, 0x38, 0x02, 0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 16, 0x81, 0x06,
    0xC0,
    0xC0, 0xC0,
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 2, 0x09, 0x01, 0xA1, 0x00,
    0x05, 0x09, 0x19, 1, 0x29, 5, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 5, 0x81, 0x02, 0x95, 3, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x26, 0xFF, 0x7F, 0x75, 16, 0x95, 2, 0x81, 0x02,
    0xC0, 0xC0,
];

/// evdev key code to what a keyboard calls it.
fn usage(evdev: u16) -> Option<u8> {
    const LETTERS: [u8; 26] = [30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44];
    if let Some(i) = LETTERS.iter().position(|k| *k as u16 == evdev) {
        return Some(4 + i as u8);
    }
    let e = evdev as u8;
    Some(match evdev {
        2..=11 => 0x1E + e - 2,
        28 => 0x28,
        1 => 0x29,
        14 => 0x2A,
        15 => 0x2B,
        57 => 0x2C,
        12 => 0x2D,
        13 => 0x2E,
        26 => 0x2F,
        27 => 0x30,
        43 => 0x31,
        39 => 0x33,
        40 => 0x34,
        41 => 0x35,
        51..=53 => 0x36 + e - 51,
        58 => 0x39,
        59..=68 => 0x3A + e - 59,
        87 | 88 => 0x44 + e - 87,
        99 => 0x46,
        70 => 0x47,
        119 => 0x48,
        110 => 0x49,
        102 => 0x4A,
        104 => 0x4B,
        111 => 0x4C,
        107 => 0x4D,
        109 => 0x4E,
        106 => 0x4F,
        105 => 0x50,
        108 => 0x51,
        103 => 0x52,
        69 => 0x53,
        98 => 0x54,
        55 => 0x55,
        74 => 0x56,
        78 => 0x57,
        96 => 0x58,
        79..=81 => 0x59 + e - 79,
        75..=77 => 0x5C + e - 75,
        71..=73 => 0x5F + e - 71,
        82 => 0x62,
        83 => 0x63,
        86 => 0x64,
        127 => 0x65,
        117 => 0x67,
        121 => 0x85,
        89 => 0x87,
        93 => 0x88,
        124 => 0x89,
        92 => 0x8A,
        94 => 0x8B,
        29 => 0xE0,
        42 => 0xE1,
        56 => 0xE2,
        125 => 0xE3,
        97 => 0xE4,
        54 => 0xE5,
        100 => 0xE6,
        126 => 0xE7,
        _ => return None,
    })
}

/// A device that lasts until this is dropped, or this process ends.
struct Device {
    handle: HSWDEVICE,
    /// Where its reports go.
    pipe: File,
    /// Windows calls back with it.
    _created: Box<mpsc::Sender<HRESULT>>,
}

// The handle is for any thread.
unsafe impl Send for Device {}

unsafe extern "system" fn created(_: HSWDEVICE, r: HRESULT, to: *const c_void, _: PCWSTR) {
    // SAFETY: it is the sender from below, which lives as long as the handle.
    let _ = unsafe { &*to.cast::<mpsc::Sender<HRESULT>>() }.send(r);
}

fn wait(limit: Duration, what: &str, mut done: impl FnMut() -> Result<bool>) -> Result<()> {
    let until = Instant::now() + limit;
    while !done()? {
        if Instant::now() > until {
            bail!("{what}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

impl Device {
    fn new(product: u16, name: &str, group: GUID, descriptor: &[u8]) -> Result<Self> {
        let hardware = w!("DeskstreamInput\0");
        let name = HSTRING::from(name);
        let what: Vec<u8> = [VENDOR, product, 1].into_iter().flat_map(u16::to_le_bytes).chain(descriptor.iter().copied()).collect();
        // SAFETY: all that is passed outlives its call, and the sender the device.
        unsafe {
            // Nobody else can know its name before it is there, nor read it afterwards.
            let path = HSTRING::from(format!(r"\\.\pipe\deskstream-input-{:032x}", CoCreateGuid()?.to_u128()));
            let pipe = pipe(&path)?;

            let text = |t: &HSTRING| (DEVPROP_TYPE_STRING, t.as_ptr().cast::<c_void>(), (t.len() as u32 + 1) * 2);
            let properties = [(2, (DEVPROP_TYPE_BINARY, what.as_ptr().cast(), what.len() as u32)), (3, text(&path)), (4, text(&name))].map(|(pid, (kind, at, len))| DEVPROPERTY {
                CompKey: DEVPROPCOMPKEY { Key: DEVPROPKEY { fmtid: PROPERTIES, pid }, Store: DEVPROP_STORE_SYSTEM, LocaleName: PCWSTR::null() },
                Type: kind,
                BufferSize: len,
                Buffer: at.cast_mut(),
            });
            let info = SW_DEVICE_CREATE_INFO {
                cbSize: size_of::<SW_DEVICE_CREATE_INFO>() as u32,
                // The same each time, so that Windows knows the device again.
                pszInstanceId: w!("1"),
                pszzHardwareIds: hardware,
                // Windows ignores clicks right after typing if one device has both, as on a laptop.
                pContainerId: &group,
                CapabilityFlags: (SWDeviceCapabilitiesSilentInstall.0 | SWDeviceCapabilitiesNoDisplayInUI.0 | SWDeviceCapabilitiesDriverRequired.0) as u32,
                pszDeviceDescription: PCWSTR(name.as_ptr()),
                ..Default::default()
            };
            let (tx, rx) = mpsc::channel();
            let tx = Box::new(tx);
            let kind = HSTRING::from(format!("VID_{VENDOR:04X}&PID_{product:04X}"));
            let handle = SwDeviceCreate(&kind, w!(r"HTREE\ROOT\0"), &info, Some(&properties), Some(created), Some((&raw const *tx).cast()))?;
            let device = Self { handle, pipe, _created: tx };
            rx.recv_timeout(Duration::from_secs(20)).context("Windows does not create it")?.ok()?;
            Ok(device)
        }
    }

    /// Until the driver listens, which takes longer the first time.
    fn wait(&self) -> Result<()> {
        use std::os::windows::io::AsRawHandle;
        wait(Duration::from_secs(20), "its driver does not start", || {
            // SAFETY: the pipe is open.
            match unsafe { ConnectNamedPipe(HANDLE(self.pipe.as_raw_handle()), None) } {
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(true),
                Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => Ok(false),
                Err(e) => Err(e.into()),
                Ok(()) => Ok(false),
            }
        })
    }

    fn send(&mut self, report: &[u8]) -> Result<()> {
        let mut b = vec![report.len() as u8];
        b.extend(report);
        // It never waits. Nothing is written when there is no room.
        if self.pipe.write(&b)? < b.len() {
            bail!("its driver does not read");
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: closed once.
        unsafe { SwDeviceClose(self.handle) };
    }
}

/// A pipe that only drivers in user mode can read, and that nobody waits for.
unsafe fn pipe(path: &HSTRING) -> Result<File> {
    // SAFETY: the descriptor is freed after its last use, and the handle has no other owner.
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;S-1-5-84-0-0-0-0-0)"), SDDL_REVISION_1, &mut sd, None)?;
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        let mode = PIPE_TYPE_MESSAGE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let h = CreateNamedPipeW(path, PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE, mode, 1, 1 << 16, 0, 0, Some(&sa));
        let r = if h.is_invalid() { Err(windows::core::Error::from_thread()) } else { Ok(File::from_raw_handle(h.0)) };
        LocalFree(Some(HLOCAL(sd.0)));
        Ok(r?)
    }
}

/// How many keyboards or mice of ours programs can hear.
fn heard(product: u16) -> usize {
    let part = format!("VID_{VENDOR:04X}&PID_{product:04X}");
    let size = size_of::<RAWINPUTDEVICELIST>() as u32;
    // SAFETY: the buffers have the lengths that are passed.
    unsafe {
        let mut n = 0;
        GetRawInputDeviceList(None, &mut n, size);
        let mut all = vec![RAWINPUTDEVICELIST::default(); n as usize + 8];
        n = all.len() as u32;
        let n = GetRawInputDeviceList(Some(all.as_mut_ptr()), &mut n, size);
        if n == u32::MAX {
            return 0;
        }
        all[..n as usize].iter().filter(|d| device_name(d.hDevice).to_uppercase().contains(&part)).count()
    }
}

pub(crate) fn device_name(device: HANDLE) -> String {
    let mut name = [0u16; 512];
    let mut n = name.len() as u32;
    // SAFETY: the buffer has the length that is passed.
    let n = unsafe { GetRawInputDeviceInfoW(Some(device), RIDI_DEVICENAME, Some(name.as_mut_ptr().cast()), &mut n) };
    if n == u32::MAX { String::new() } else { String::from_utf16_lossy(&name[..n as usize]).trim_end_matches('\0').into() }
}

pub struct Devices {
    keyboard: Device,
    mouse: Device,
    keys: [u8; KEYS],
    buttons: u8,
}

/// Plugs them in once and takes them out again. The first time, Windows sets them up, which can take
/// many seconds. Fails if the driver does not work.
pub fn try_devices() -> Result<()> {
    let _all = Devices::plug_in()?;
    // Nobody may be logged in, and then no program hears them.
    let _ = wait(Duration::from_secs(10), "", || Ok(all_heard()));
    Ok(())
}

fn all_heard() -> bool {
    heard(1) >= 1 && heard(2) >= 2
}

impl Devices {
    fn open() -> Result<Self> {
        let all = Self::plug_in()?;
        // What is sent before is lost.
        wait(Duration::from_secs(20), "Windows does not use them", || Ok(all_heard()))?;
        Ok(all)
    }

    fn plug_in() -> Result<Self> {
        let keyboard = Device::new(1, "Deskstream keyboard", GUID::from_u128(0x0b1f5a0e_6a57_4b0c_a2f3_1f7f5d0c4e01), KEYBOARD).context("keyboard")?;
        let mouse = Device::new(2, "Deskstream mouse", GUID::from_u128(0x0b1f5a0e_6a57_4b0c_a2f3_1f7f5d0c4e02), MOUSE).context("mouse")?;
        keyboard.wait().context("keyboard")?;
        mouse.wait().context("mouse")?;
        let mut keys = [0; KEYS];
        keys[0] = 1;
        Ok(Self { keyboard, mouse, keys, buttons: 0 })
    }

    fn key(&mut self, usage: u8, down: bool) -> Result<()> {
        let bit = if usage >= 0xE0 { usage as usize - 0xE0 } else { usage as usize + 8 };
        let (byte, bit) = (&mut self.keys[1 + bit / 8], 1 << (bit % 8));
        *byte = if down { *byte | bit } else { *byte & !bit };
        self.keyboard.send(&self.keys)
    }

    fn mouse(&mut self, x: i16, y: i16, wheel: i16, sideways: i16) -> Result<()> {
        let mut b = vec![1, self.buttons];
        // The lowest number is not allowed.
        b.extend([x, y, wheel, sideways].into_iter().flat_map(|v| v.max(-i16::MAX).to_le_bytes()));
        self.mouse.send(&b)
    }

    /// In 32768ths of the main display.
    fn place(&mut self, x: u16, y: u16) -> Result<()> {
        let ([a, b], [c, d]) = (x.to_le_bytes(), y.to_le_bytes());
        self.mouse.send(&[2, 0, a, b, c, d])
    }
}

/// What was pressed without the devices, and so must be let go without them.
#[derive(PartialEq, Eq, Hash)]
enum Pressed {
    Key(u16),
    Button(u8),
}

enum State {
    Off,
    Opening(JoinHandle<Result<Devices>>),
    On(Devices),
}

/// The devices while somebody is there to use them. Each call says whether they took it; if not, it is
/// for SendInput.
pub struct Hands {
    state: State,
    elsewhere: HashSet<Pressed>,
    /// When somebody was last there.
    used: Instant,
    /// Not before this, after an error.
    again: Instant,
}

impl Hands {
    pub fn new() -> Self {
        Self { state: State::Off, elsewhere: HashSet::new(), used: Instant::now(), again: Instant::now() }
    }

    /// Called again and again, with whether anybody watches.
    pub fn attend(&mut self, someone: bool) {
        if someone {
            self.used = Instant::now();
        }
        match &self.state {
            State::Off if someone && Instant::now() >= self.again => {
                self.again = Instant::now() + Duration::from_secs(60);
                if let Ok(t) = std::thread::Builder::new().name("ds-devices".into()).spawn(Devices::open) {
                    self.state = State::Opening(t);
                }
            }
            State::Opening(t) if t.is_finished() => {
                let State::Opening(t) = std::mem::replace(&mut self.state, State::Off) else { return };
                match t.join() {
                    Ok(Ok(d)) => self.state = State::On(d),
                    Ok(Err(e)) => eprintln!("no keyboard and mouse for games that only take real ones: {e:#}"),
                    Err(_) => {}
                }
            }
            // Not at once, as whoever watches may only have reloaded the page.
            State::On(_) if self.used.elapsed() > Duration::from_secs(60) => self.state = State::Off,
            _ => {}
        }
    }

    pub fn ready(&self) -> bool {
        matches!(self.state, State::On(_))
    }

    fn with(&mut self, f: impl FnOnce(&mut Devices) -> Result<()>) -> bool {
        let State::On(d) = &mut self.state else { return false };
        match f(d) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("the keyboard and mouse for games are gone: {e:#}");
                self.state = State::Off;
                // Windows takes a moment to forget them.
                self.again = Instant::now() + Duration::from_secs(2);
                false
            }
        }
    }

    fn press(&mut self, what: Pressed, down: bool, f: impl FnOnce(&mut Devices) -> Result<()>) -> bool {
        if self.elsewhere.contains(&what) {
            if !down {
                self.elsewhere.remove(&what);
            }
            return false;
        }
        let done = self.with(f);
        if down && !done {
            self.elsewhere.insert(what);
        }
        done
    }

    pub fn key(&mut self, code: u16, down: bool, repeat: bool) -> bool {
        let Some(u) = usage(code) else { return false };
        // Windows repeats the keys of a real keyboard by itself.
        self.press(Pressed::Key(code), down, |d| if repeat { Ok(()) } else { d.key(u, down) })
    }

    pub fn button(&mut self, button: u8, down: bool) -> bool {
        // The browser has the middle one second, and a mouse the right one.
        let bit = 1 << [0, 2, 1, 3, 4][button as usize];
        self.press(Pressed::Button(button), down, |d| {
            d.buttons = if down { d.buttons | bit } else { d.buttons & !bit };
            d.mouse(0, 0, 0, 0)
        })
    }

    pub fn relative(&mut self, dx: i16, dy: i16) -> bool {
        self.with(|d| d.mouse(dx, dy, 0, 0))
    }

    /// Positive is up and right.
    pub fn wheel(&mut self, up: i16, right: i16) -> bool {
        self.with(|d| d.mouse(0, 0, up, right))
    }

    pub fn place(&mut self, x: u16, y: u16) -> bool {
        self.with(|d| d.place(x, y))
    }
}
