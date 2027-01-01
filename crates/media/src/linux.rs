use crate::{Codec, Display, EncoderConfig, Options, failed, filler, kms, mic::Player, portal, test_pattern::Pattern};
use anyhow::{Result, anyhow, bail};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    os::{fd::IntoRawFd, unix::ffi::OsStrExt},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
pub use portal::{Declined, asks, stopped_by_user};
use wire::msg::Input;

#[repr(C)]
pub(crate) struct Img {
    pub w: c_int,
    pub h: c_int,
    pub stride: c_int,
    pub pixfmt: c_int,
    pub data: *const u8,
    fd: c_int,
    offset: u32,
    size: usize,
}

#[repr(C)]
struct RawCap(c_void);
#[repr(C)]
struct RawEnc(c_void);
#[repr(C)]
struct RawAudio(c_void);
#[repr(C)]
struct RawMic(c_void);

unsafe extern "C" {
    fn ds_cap_open(fd: c_int, node: u32, w: c_int, h: c_int, fps: c_int, dmabuf: c_int) -> *mut RawCap;
    fn ds_cap_switch(c: *mut RawCap, node: u32, w: c_int, h: c_int) -> c_int;
    fn ds_cap_close(c: *mut RawCap);
    fn ds_cap_active(c: *mut RawCap, on: c_int);
    fn ds_cap_wait(c: *mut RawCap, timeout_us: i64, out: *mut Img) -> c_int;
    fn ds_cap_release(c: *mut RawCap);
    fn ds_cap_error(c: *mut RawCap) -> *const c_char;
    fn ds_enc_open(kind: c_int, which: c_int, gpu: *const c_char, img: *const Img, w: c_int, h: c_int, fps: c_int,
        bps: i64, err: *mut c_char, err_len: c_int) -> *mut RawEnc;
    fn ds_enc_close(e: *mut RawEnc);
    fn ds_enc_load(e: *mut RawEnc, img: *const Img) -> c_int;
    fn ds_enc_encode(e: *mut RawEnc, key: c_int, data: *mut *const u8, size: *mut c_int, is_key: *mut c_int) -> c_int;
    fn ds_enc_bitrate(e: *mut RawEnc, bps: i64, fps: c_int) -> c_int;
    fn ds_enc_restart(e: *mut RawEnc, bps: i64, fps: c_int) -> c_int;
    fn ds_enc_watch(file: *const c_char);
    fn ds_audio_open(cb: extern "C" fn(*mut c_void, *const f32, c_int), user: *mut c_void) -> *mut RawAudio;
    fn ds_audio_close(a: *mut RawAudio);
    fn ds_mic_open(cb: extern "C" fn(*mut c_void, *mut f32, c_int), user: *mut c_void) -> *mut RawMic;
    fn ds_mic_close(m: *mut RawMic);
    pub(crate) fn av_get_pix_fmt(name: *const c_char) -> c_int;
}

/// (kind passed to C, name in the config)
const KINDS: [(c_int, &str); 5] = [(0, "nvenc"), (1, "vaapi"), (2, "vaapi"), (3, "vulkan"), (4, "software")];

enum Source {
    /// With the PipeWire node of each display.
    Screen(*mut RawCap, Vec<u32>, portal::Session),
    Login(kms::Screen),
    Test(Vec<Pattern>),
}

/// The mouse and keyboard, by whichever way there is.
pub enum Injector {
    Portal(portal::Injector),
    Login(kms::Injector),
}

impl Injector {
    /// Positions refer to this display from now on.
    pub fn select(&mut self, display: usize) {
        if let Self::Portal(i) = self {
            i.select(display);
        }
    }

    pub async fn apply(&mut self, ev: Input) -> Result<()> {
        match self {
            Self::Portal(i) => i.apply(ev).await,
            Self::Login(i) => i.apply(ev),
        }
    }
}

pub struct Pipe {
    source: Source,
    displays: Vec<Display>,
    /// The one that is captured.
    at: usize,
    enc: *mut RawEnc,
    cfg: Option<EncoderConfig>,
    opt: Options,
    /// Size of the last picture; (0, 0) before the first.
    size: (u32, u32),
    /// Encoder that worked last time, tried first when reopening.
    good: Option<usize>,
    /// Failures in a row of encoders that had opened.
    failures: u32,
    /// Encoders that failed lately are tried all the same.
    no_rest: bool,
    loaded: bool,
}

// Owned by one thread at a time; PipeWire's own thread is synchronised inside the C code.
unsafe impl Send for Pipe {}

/// Asks for the screen, which can show a permission dialog, and returns the video source along
/// with the means to control it.
pub async fn open(opt: &Options) -> Result<(Pipe, Option<Injector>)> {
    let (source, displays, at, inj) = if let Some(p) = Pattern::all(&opt.display, opt.fps) {
        let sizes = p.iter().map(|p| Display { width: p.w as u32, height: p.h as u32 }).collect();
        (Source::Test(p), sizes, 0, None)
    } else if opt.display == "login" {
        let (s, displays, inj) = kms::open(opt.fps, opt.input).await?;
        (Source::Login(s), displays, 0, inj.map(Injector::Login))
    } else {
        let s = portal::open(opt).await?;
        // The portal does not say which one is the primary. KDE puts it first.
        let at = opt.display.parse().unwrap_or(0).min(s.nodes.len() - 1);
        let d = s.displays[at];
        let c = unsafe { ds_cap_open(s.fd.into_raw_fd(), s.nodes[at], d.width as c_int, d.height as c_int, opt.fps as c_int, opt.zero_copy as c_int) };
        if c.is_null() {
            bail!("PipeWire refused the screen stream");
        }
        (Source::Screen(c, s.nodes, s.session), s.displays, at, s.injector.map(Injector::Portal))
    };
    let pipe = Pipe { source, displays, at, enc: std::ptr::null_mut(), cfg: None, opt: opt.clone(), size: (0, 0), good: None, failures: 0, no_rest: false, loaded: false };
    Ok((pipe, inj))
}

impl Pipe {
    /// How old the last new picture was when it was captured. Only Windows tells.
    pub fn age(&self) -> Option<std::time::Duration> {
        None
    }

    /// Frames that the encoder still holds. Only known on Windows.
    pub fn behind(&self) -> Option<i64> {
        None
    }

    /// Whether the displays have changed so that it has to be opened anew, or had better be while
    /// nobody watches.
    pub fn outdated(&self, idle: bool) -> bool {
        matches!(&self.source, Source::Screen(_, _, s) if s.outdated(idle))
    }

    /// Tries encoders that failed lately too, as nothing else works. False when it already did.
    pub fn no_rest(&mut self) -> bool {
        !std::mem::replace(&mut self.no_rest, true)
    }

    pub fn displays(&self) -> &[Display] {
        &self.displays
    }

    pub fn display(&self) -> usize {
        self.at
    }

    /// Captures another display from now on. The size is unknown until its first picture.
    pub fn switch(&mut self, to: usize) -> Result<()> {
        if to >= self.displays.len() {
            bail!("there is no display {to}");
        }
        self.close_encoder();
        self.size = (0, 0);
        self.at = to;
        let d = self.displays[to];
        if let Source::Login(s) = &mut self.source {
            s.close();
        }
        if let Source::Screen(c, nodes, _) = &self.source
            && unsafe { ds_cap_switch(*c, nodes[to], d.width as c_int, d.height as c_int) } == 0
        {
            bail!("PipeWire refused the stream of display {}", to + 1);
        }
        Ok(())
    }

    /// Waits for a new picture and loads it into the encoder. Returns whether there was one.
    pub fn wait(&mut self, timeout: Duration) -> Result<bool> {
        let enc = self.enc;
        let loaded = self.with_picture(Some(timeout), |img| Ok(if enc.is_null() { 1 } else { unsafe { ds_enc_load(enc, img) } }))?;
        match loaded {
            Some(r) if r < 0 => self.give_up(anyhow!("converting the picture failed ({r})"))?,
            // Opened for another size or format: nothing may be encoded until it is reopened.
            Some(1) => self.loaded = false,
            _ => {}
        }
        Ok(loaded.is_some())
    }

    /// Where to note that encoder `i` failed.
    fn mark(&self, i: usize, codec: Codec) -> PathBuf {
        failed::file(&self.opt.state_dir, &format!("{}{i}-{codec:?}", KINDS[i].1))
    }

    /// Closes the encoder that just failed, and lets others go first for a while. An error when
    /// that does not help either.
    fn give_up(&mut self, why: anyhow::Error) -> Result<()> {
        if let (Some(i), Some(c)) = (self.good.take(), self.cfg) {
            failed::note(&self.mark(i, c.codec));
        }
        self.close_encoder();
        self.failures += 1;
        if self.failures > 2 * KINDS.len() as u32 {
            return Err(why);
        }
        eprintln!("{why:#}; trying another encoder");
        Ok(())
    }

    /// False until an encoder is open for the picture as it is now.
    pub fn ready(&self) -> bool {
        self.loaded
    }

    /// Hands `f` the next new picture, or with no timeout the newest one, new or not.
    fn with_picture<T>(&mut self, timeout: Option<Duration>, f: impl FnOnce(&Img) -> Result<T>) -> Result<Option<T>> {
        let mut img = Img { w: 0, h: 0, stride: 0, pixfmt: 0, data: std::ptr::null(), fd: -1, offset: 0, size: 0 };
        match &mut self.source {
            Source::Screen(c, ..) => {
                match unsafe { ds_cap_wait(*c, timeout.map_or(-1, |t| t.as_micros() as i64), &mut img) } {
                    0 => return Ok(None),
                    1 => {}
                    _ => bail!("{}", unsafe { CStr::from_ptr(ds_cap_error(*c)) }.to_string_lossy()),
                }
                self.size = (img.w as u32, img.h as u32);
                let r = f(&img);
                unsafe { ds_cap_release(*c) };
                r.map(Some)
            }
            Source::Login(s) => {
                if !s.grab(self.at, timeout, &mut img)? {
                    return Ok(None);
                }
                self.size = (img.w as u32, img.h as u32);
                f(&img).map(Some)
            }
            Source::Test(all) => {
                let p = &mut all[self.at];
                if timeout.is_some_and(|t| !p.wait(t)) {
                    return Ok(None);
                }
                img.w = p.w as c_int;
                img.h = p.h as c_int;
                img.stride = img.w * 4;
                img.pixfmt = unsafe { av_get_pix_fmt(c"bgr0".as_ptr()) };
                img.data = p.buf.as_ptr();
                self.size = (p.w as u32, p.h as u32);
                f(&img).map(Some)
            }
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Why there is no picture although all is well, for the people who watch.
    pub fn note(&self) -> Option<&'static str> {
        if let Source::Login(_) = &self.source { kms::note() } else { None }
    }

    pub fn set_active(&mut self, on: bool) {
        if let Source::Login(s) = &mut self.source
            && !on
        {
            s.close();
        }
        if let Source::Screen(c, ..) = &self.source {
            unsafe { ds_cap_active(*c, on as c_int) };
        }
    }

    /// Opens an encoder for the current picture size and returns its name. `None` when there is no
    /// picture yet.
    pub fn open_encoder(&mut self, cfg: EncoderConfig) -> Result<Option<String>> {
        self.close_encoder();
        let want = self.opt.encoder.clone();
        let mut order: Vec<usize> = (0..KINDS.len()).filter(|&i| want == "auto" || KINDS[i].1 == want).collect();
        if order.is_empty() {
            bail!("unknown encoder {want:?}");
        }
        if let Some(g) = self.good {
            order.sort_by_key(|&i| i != g);
        }
        let gpu = CString::new(self.opt.gpu.clone())?;
        let mut log = Vec::new();
        if want == "auto" && !self.no_rest {
            order.retain(|&i| {
                let rests = failed::rests(&self.mark(i, cfg.codec));
                if rests {
                    log.push(format!("{}: left alone for a while, as it failed", KINDS[i].1));
                }
                !rests
            });
        }
        // The encoder is set up from a real picture, because its memory layout matters.
        let Some(opened) = self
            .with_picture(None, |img| {
                for &i in &order {
                    let mut err = [0 as c_char; 256];
                    let e = unsafe {
                        ds_enc_open(KINDS[i].0, cfg.codec as c_int - 1, gpu.as_ptr(), img, cfg.width as c_int,
                            cfg.height as c_int, cfg.fps as c_int, cfg.bitrate as i64, err.as_mut_ptr(), 256)
                    };
                    if e.is_null() {
                        log.push(format!("{}: {}", KINDS[i].1, unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy()));
                        continue;
                    }
                    let r = unsafe { ds_enc_load(e, img) };
                    if r != 0 {
                        log.push(format!("{}: cannot use this picture ({r})", KINDS[i].1));
                        unsafe { ds_enc_close(e) };
                        continue;
                    }
                    return Ok(Some((e, i)));
                }
                Ok(None)
            })?
        else {
            return Ok(None);
        };
        let (e, i) = opened.ok_or_else(|| anyhow!("no {:?} encoder works:\n  {}", cfg.codec, log.join("\n  ")))?;
        self.enc = e;
        self.good = Some(i);
        self.cfg = Some(cfg);
        self.loaded = true;
        if KINDS[i].1 == "software" {
            if want == "auto" {
                eprintln!("no GPU encoder works, using the CPU:\n  {}", log.join("\n  "));
            }
        } else if want == "auto" {
            let file = CString::new(self.mark(i, cfg.codec).as_os_str().as_bytes())?;
            unsafe { ds_enc_watch(file.as_ptr()) };
        }
        Ok(Some(KINDS[i].1.into()))
    }

    pub fn close_encoder(&mut self) {
        if !self.enc.is_null() {
            unsafe {
                ds_enc_close(self.enc);
                ds_enc_watch(std::ptr::null());
            }
            self.enc = std::ptr::null_mut();
        }
        self.cfg = None;
        self.loaded = false;
    }

    /// Encodes the loaded picture again or for the first time. Returns whether it is a keyframe, or
    /// nothing when there is none. Then `ready` tells whether the encoder has to be opened again.
    pub fn encode(&mut self, key: bool, out: &mut Vec<u8>) -> Result<Option<bool>> {
        let Some(cfg) = self.cfg.filter(|_| self.loaded) else { return Ok(None) };
        let (mut data, mut size, mut is_key) = (std::ptr::null(), 0, 0);
        match unsafe { ds_enc_encode(self.enc, key as c_int, &mut data, &mut size, &mut is_key) } {
            1 => {
                out.extend_from_slice(filler::trim(cfg.codec, unsafe { std::slice::from_raw_parts(data, size as usize) }));
                self.failures = 0;
                Ok(Some(is_key != 0))
            }
            0 => Ok(None),
            r => self.give_up(anyhow!("the encoder failed ({r})")).map(|()| None),
        }
    }

    /// Returns false when the encoder has to be reopened for the new rate.
    pub fn set_bitrate(&mut self, bps: u32) -> bool {
        let Some(c) = &mut self.cfg else { return false };
        let live = unsafe { ds_enc_bitrate(self.enc, bps as i64, c.fps as c_int) } != 0;
        if live {
            c.bitrate = bps;
        }
        live
    }

    /// Starts the encoder anew with another rate and keeps all that feeds it, which takes a small
    /// part of the time that opening does. The next frame is a keyframe. False when it did not work
    /// and has to be opened again.
    pub fn restart(&mut self, bps: u32) -> bool {
        let Some(c) = self.cfg.filter(|_| self.loaded) else { return false };
        if unsafe { ds_enc_restart(self.enc, bps as i64, c.fps as c_int) } == 0 {
            self.close_encoder();
            return false;
        }
        self.cfg = Some(EncoderConfig { bitrate: bps, ..c });
        true
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.close_encoder();
        if let Source::Screen(c, ..) = &self.source {
            unsafe { ds_cap_close(*c) };
        }
    }
}

/// A microphone that apps see for as long as this value exists.
pub(crate) struct MicDevice {
    raw: *mut RawMic,
    // Read by the callback until `raw` is closed.
    _player: Box<Arc<Mutex<Player>>>,
}

unsafe impl Send for MicDevice {}
unsafe impl Sync for MicDevice {}

extern "C" fn on_mic(user: *mut c_void, pcm: *mut f32, frames: c_int) {
    let player = unsafe { &*(user as *const Arc<Mutex<Player>>) };
    let out = unsafe { std::slice::from_raw_parts_mut(pcm, frames as usize) };
    // Held elsewhere only for as long as it takes to copy a packet.
    match player.lock() {
        Ok(mut p) => p.fill(out),
        Err(_) => out.fill(0.0),
    }
}

impl MicDevice {
    pub fn open(_device: &str, player: Arc<Mutex<Player>>) -> Result<Self> {
        let player = Box::new(player);
        let raw = unsafe { ds_mic_open(on_mic, &*player as *const _ as *mut c_void) };
        if raw.is_null() {
            bail!("PipeWire is not available for a microphone");
        }
        Ok(Self { raw, _player: player })
    }

    /// It stays, silent, so that apps keep it selected.
    pub fn set_active(&self, _on: bool) {}
}

impl Drop for MicDevice {
    fn drop(&mut self) {
        unsafe { ds_mic_close(self.raw) }
    }
}

type Sink = Box<dyn FnMut(&[f32]) + Send>;

pub struct AudioCapture {
    raw: *mut RawAudio,
    sink: *mut Sink,
}

unsafe impl Send for AudioCapture {}

extern "C" fn on_audio(user: *mut c_void, pcm: *const f32, frames: c_int) {
    let sink = unsafe { &mut *(user as *mut Sink) };
    sink(unsafe { std::slice::from_raw_parts(pcm, frames as usize * 2) });
}

impl AudioCapture {
    pub fn start(sink: impl FnMut(&[f32]) + Send + 'static) -> Result<Self> {
        let sink: *mut Sink = Box::into_raw(Box::new(Box::new(sink)));
        let raw = unsafe { ds_audio_open(on_audio, sink as *mut c_void) };
        if raw.is_null() {
            drop(unsafe { Box::from_raw(sink) });
            bail!("PipeWire is not available for sound");
        }
        Ok(Self { raw, sink })
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        unsafe {
            ds_audio_close(self.raw);
            drop(Box::from_raw(self.sink));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs itself again as a program that a driver aborts.
    #[test]
    fn an_abort_is_noted_for_the_encoder_that_ran() {
        const ASK: &str = "DESKSTREAM_TEST_ABORT";
        if let Some(f) = std::env::var_os(ASK) {
            let f = CString::new(f.as_bytes()).unwrap();
            unsafe { ds_enc_watch(f.as_ptr()) };
            std::process::abort();
        }
        let dir = std::env::temp_dir().join(format!("ds-abort-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = failed::file(&dir, "vaapi1-Hevc");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "linux::tests::an_abort_is_noted_for_the_encoder_that_ran"]).env(ASK, &f).output().unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&out.status), Some(6));
        assert!(failed::rests(&f) && std::fs::metadata(&f).unwrap().len() == 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
