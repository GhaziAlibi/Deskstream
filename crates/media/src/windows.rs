//! Desktop Duplication for the picture, WASAPI loopback for sound, SendInput for control, and devices of
//! our own where they may be used.

use crate::{Codec, Display, EncoderConfig, Options, mic::Player, patience::Failures, test_pattern::Pattern, windows_hid::Hands, windows_mf::Encoder};
use anyhow::{Context, Result, anyhow, bail};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{GENERIC_ALL, HMODULE, POINT, PROPERTYKEY, RECT},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW},
        },
        Media::Audio::*,
        System::{
            Com::*,
            StationsAndDesktops::*,
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState},
            Threading::{GetCurrentProcess, HIGH_PRIORITY_CLASS, SetPriorityClass},
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{GUID, Interface, PCWSTR},
};
use wire::msg::Input;

pub(crate) struct Gpu {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
}

enum Source {
    Screen(Screen),
    Test(Vec<Pattern>),
}

type Output = (IDXGIAdapter1, IDXGIOutput1, RECT);

struct Screen {
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
    retry_at: Instant,
    rect: RECT,
    /// How far its pictures have to be turned, clockwise. They come the way the display was built.
    turn: D3D11_VIDEO_PROCESSOR_ROTATION,
}

/// Turns the picture of a display that hangs on its side or upside down.
struct Turner {
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    from: (u32, u32),
    by: D3D11_VIDEO_PROCESSOR_ROTATION,
    /// The picture as it came. What Windows lends us may not be read by the video processor.
    flat: ID3D11Texture2D,
}

/// The displays in use when the capture was opened, to notice when others are.
struct Attached {
    names: Vec<[u16; 32]>,
    /// There was none at all for a while.
    gone: bool,
    looked: Instant,
}

impl Attached {
    fn new() -> Self {
        Self { names: attached(), gone: false, looked: Instant::now() }
    }

    /// Whether these are others than at first. Without any, the old ones stay: there is nothing else to
    /// open, and the mouse of a viewer may wake them up.
    fn changed(&mut self, now: Vec<[u16; 32]>) -> bool {
        self.gone |= now.is_empty();
        !now.is_empty() && (self.gone || now != self.names)
    }
}

/// Scales and converts BGRA to NV12 on the GPU.
struct Converter {
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// The encoder may still be reading the previous picture while the next is made.
    out: Vec<ID3D11Texture2D>,
    turn: usize,
}

pub struct Pipe {
    gpu: Gpu,
    source: Source,
    /// Empty for the test picture.
    outputs: Vec<Output>,
    displays: Vec<Display>,
    attached: Attached,
    /// The one that is captured.
    at: usize,
    turner: Option<Turner>,
    /// The desktop as last received, without the pointer.
    clean: Option<ID3D11Texture2D>,
    /// The same with the pointer drawn in.
    work: Option<ID3D11Texture2D>,
    size: (u32, u32),
    have_picture: bool,
    dirty: bool,
    conv: Option<Converter>,
    enc: Option<Encoder>,
    enc_size: (u32, u32),
    failures: Failures,
    /// A codec whose encoder keeps failing, and how.
    bad: Option<(Codec, anyhow::Error)>,
    age: Option<Duration>,
}

// D3D11 multithread protection is on, and a Pipe has one owner at a time.
unsafe impl Send for Pipe {}

/// The time since a reading of the performance counter.
fn since(then: i64) -> Option<Duration> {
    let (mut now, mut per_second) = (0, 0);
    // SAFETY: both only fill in a number.
    unsafe {
        QueryPerformanceCounter(&mut now).ok()?;
        QueryPerformanceFrequency(&mut per_second).ok()?;
    }
    (then > 0 && now >= then).then(|| Duration::from_secs_f64((now - then) as f64 / per_second as f64))
}

fn enumerate() -> Result<Vec<Output>> {
    let mut all = vec![];
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Ok(adapter) = f.EnumAdapters1(a) else { break };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                let desc = output.GetDesc()?;
                if desc.AttachedToDesktop.as_bool() {
                    all.push((adapter.clone(), output.cast()?, desc.DesktopCoordinates));
                }
            }
        }
    }
    Ok(all)
}

/// The names of the displays in use, such as \\.\DISPLAY1. Much quicker than `enumerate`.
fn attached() -> Vec<[u16; 32]> {
    let mut all = vec![];
    for n in 0.. {
        let mut d = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        // SAFETY: it only fills in `d`, whose size it was told.
        if !unsafe { EnumDisplayDevicesW(None, n, &mut d, 0) }.as_bool() {
            break;
        }
        if d.StateFlags.contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) {
            all.push(d.DeviceName);
        }
    }
    all.sort();
    all
}

fn turn_of(r: DXGI_MODE_ROTATION) -> D3D11_VIDEO_PROCESSOR_ROTATION {
    match r {
        DXGI_MODE_ROTATION_ROTATE90 => D3D11_VIDEO_PROCESSOR_ROTATION_90,
        DXGI_MODE_ROTATION_ROTATE180 => D3D11_VIDEO_PROCESSOR_ROTATION_180,
        DXGI_MODE_ROTATION_ROTATE270 => D3D11_VIDEO_PROCESSOR_ROTATION_270,
        _ => D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY,
    }
}

/// The size of a picture once it is turned.
fn turned((w, h): (u32, u32), by: D3D11_VIDEO_PROCESSOR_ROTATION) -> (u32, u32) {
    if [D3D11_VIDEO_PROCESSOR_ROTATION_90, D3D11_VIDEO_PROCESSOR_ROTATION_270].contains(&by) { (h, w) } else { (w, h) }
}

/// Bit fields: RGB_Range at bit 1, YCbCr_Matrix at bit 2 (1 = BT.709), Nominal_Range at bits 4-5.
const FULL_RGB: D3D11_VIDEO_PROCESSOR_COLOR_SPACE = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
const BT709_TV: D3D11_VIDEO_PROCESSOR_COLOR_SPACE = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 2 | 1 << 4 };

impl Gpu {
    /// Makes pictures of one size and kind from RGB ones of another.
    fn processor(&self, from: (u32, u32), to: (u32, u32), fps: u32, kind: &D3D11_VIDEO_PROCESSOR_COLOR_SPACE) -> Result<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor)> {
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: from.0,
            InputHeight: from.1,
            OutputFrameRate: rate,
            OutputWidth: to.0,
            OutputHeight: to.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        unsafe {
            let enumerator = self.video.CreateVideoProcessorEnumerator(&desc)?;
            let processor = self.video.CreateVideoProcessor(&enumerator, 0)?;
            let v = &self.vctx;
            v.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Drivers may otherwise "improve" the picture, which costs time and changes it.
            v.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            v.VideoProcessorSetStreamColorSpace(&processor, 0, &FULL_RGB);
            v.VideoProcessorSetOutputColorSpace(&processor, kind);
            Ok((enumerator, processor))
        }
    }

    fn process(&self, by: (&ID3D11VideoProcessorEnumerator, &ID3D11VideoProcessor), from: &ID3D11Texture2D, to: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            let mut iv = None;
            let mut id = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            id.Anonymous.Texture2D = D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 };
            self.video.CreateVideoProcessorInputView(from, by.0, &id, Some(&mut iv))?;
            let mut ov = None;
            let od = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
            self.video.CreateVideoProcessorOutputView(to, by.0, &od, Some(&mut ov))?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: std::mem::ManuallyDrop::new(iv), ..Default::default() };
            let r = self.vctx.VideoProcessorBlt(by.1, &ov.unwrap(), 0, std::slice::from_ref(&stream));
            std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
            Ok(r?)
        }
    }

    /// Whether the card can turn pictures, which not every driver offers.
    fn turns(&self) -> Result<bool> {
        let (enumerator, _) = self.processor((1920, 1080), (1080, 1920), 60, &FULL_RGB)?;
        let mut caps = D3D11_VIDEO_PROCESSOR_CAPS::default();
        unsafe { enumerator.GetVideoProcessorCaps(&mut caps)? };
        Ok(caps.FeatureCaps & D3D11_VIDEO_PROCESSOR_FEATURE_CAPS_ROTATION.0 as u32 != 0)
    }
}

fn make_gpu(adapter: &IDXGIAdapter1) -> Result<Gpu> {
    let (mut device, mut ctx) = (None, None);
    unsafe {
        D3D11CreateDevice(
            &adapter.cast::<IDXGIAdapter>()?,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .context("cannot open the graphics card")?;
        let (device, ctx) = (device.unwrap(), ctx.unwrap());
        // The encoder uses the device from its own threads.
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        // Capture should win against a game that keeps the GPU full. Needs no special rights at 7.
        let _ = device.cast::<IDXGIDevice>()?.SetGPUThreadPriority(7);
        Ok(Gpu { video: device.cast()?, vctx: ctx.cast()?, device, ctx })
    }
}

thread_local! {
    static DESKTOP: std::cell::Cell<HDESK> = const { std::cell::Cell::new(HDESK(std::ptr::null_mut())) };
}

/// Moves this thread to the desktop that is shown. The lock screen and questions about administrator
/// rights have one of their own, which only the system may enter: for anybody else this does nothing.
fn follow_desktop() -> bool {
    // SAFETY: a desktop is closed only once this thread has left it.
    unsafe {
        let Ok(d) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(GENERIC_ALL.0)) else { return false };
        if SetThreadDesktop(d).is_err() {
            let _ = CloseDesktop(d);
            return false;
        }
        let old = DESKTOP.replace(d);
        if !old.is_invalid() {
            let _ = CloseDesktop(old);
        }
        true
    }
}

/// Opens the display. Asynchronous only to match Linux.
pub async fn open(opt: &Options) -> Result<(Pipe, Option<Injector>)> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
    }
    // Before they are listed, so that a change in between is noticed.
    let attached = Attached::new();
    let mut screens = enumerate()?;
    if let Some(p) = Pattern::all(&opt.display, opt.fps) {
        let f: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        let adapter = match screens.first() {
            Some(s) => s.0.clone(),
            None => unsafe { f.EnumAdapters1(0) }.context("this machine has no graphics card")?,
        };
        let displays = p.iter().map(|p| Display { width: p.w as u32, height: p.h as u32 }).collect();
        return Ok((Pipe::new(make_gpu(&adapter)?, Source::Test(p), vec![], displays, attached, 0), None));
    }
    // The primary display is the one at the origin.
    screens.sort_by_key(|(_, _, r)| ((r.left, r.top) != (0, 0), r.left, r.top));
    let n = match opt.display.as_str() {
        "primary" => 0,
        s => s.parse::<usize>().map_err(|_| anyhow!("display must be \"primary\" or a number, not {s:?}"))?,
    };
    let count = screens.len();
    if n >= count {
        bail!("there is no display {n}; this machine has {count}");
    }
    let rects: Vec<RECT> = screens.iter().map(|s| s.2).collect();
    let names = screens.iter().map(|s| Ok(unsafe { s.1.GetDesc()? }.DeviceName)).collect::<Result<Vec<_>>>()?;
    let displays = rects.iter().map(|r| Display { width: (r.right - r.left) as u32, height: (r.bottom - r.top) as u32 }).collect();
    let pipe = Pipe::of_output(screens, displays, attached, n)?;
    Ok((pipe, opt.input.then_some(Injector { names, rects, at: n, looked: Instant::now(), hands: opt.devices.then(Hands::new) })))
}

/// Windows has no system button that ends a capture.
/// Nobody is asked there.
pub fn asks() -> bool {
    false
}

#[derive(Debug)]
pub struct Declined;

impl std::fmt::Display for Declined {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("declined")
    }
}

pub fn stopped_by_user() -> bool {
    false
}

impl Pipe {
    fn new(gpu: Gpu, source: Source, outputs: Vec<Output>, displays: Vec<Display>, attached: Attached, at: usize) -> Self {
        Self { gpu, source, outputs, displays, attached, at, turner: None, clean: None, work: None, size: (0, 0), have_picture: false, dirty: false, conv: None, enc: None, enc_size: (0, 0), failures: Failures::default(), bad: None, age: None }
    }

    /// Displays may hang on different graphics cards, so each gets its own device.
    fn of_output(outputs: Vec<Output>, displays: Vec<Display>, attached: Attached, at: usize) -> Result<Self> {
        let (adapter, output, rect) = outputs[at].clone();
        let gpu = make_gpu(&adapter)?;
        let screen = Screen { output, dup: None, retry_at: Instant::now(), rect, turn: D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY };
        Ok(Self::new(gpu, Source::Screen(screen), outputs, displays, attached, at))
    }

    /// How old the last new picture was when it was captured.
    pub fn age(&self) -> Option<Duration> {
        self.age
    }

    /// Frames that the encoder still holds.
    pub fn behind(&self) -> Option<i64> {
        self.enc.as_ref().map(Encoder::behind)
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
        self.have_picture = false;
        if let Source::Screen(_) = self.source {
            let attached = Attached { names: self.attached.names.clone(), ..self.attached };
            *self = Self::of_output(self.outputs.clone(), self.displays.clone(), attached, to)?;
        }
        self.at = to;
        Ok(())
    }

    fn texture(&self, w: u32, h: u32, format: DXGI_FORMAT, misc: D3D11_RESOURCE_MISC_FLAG) -> Result<ID3D11Texture2D> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: misc.0 as u32,
        };
        let mut t = None;
        unsafe { self.gpu.device.CreateTexture2D(&d, None, Some(&mut t)) }.context("cannot create a texture")?;
        Ok(t.unwrap())
    }

    fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        if self.size != (w, h) || self.clean.is_none() {
            self.clean = Some(self.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_RESOURCE_MISC_FLAG(0))?);
            // GDI access is what lets Windows draw the pointer for us, in every shape it has.
            self.work = Some(self.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_RESOURCE_MISC_GDI_COMPATIBLE)?);
            self.size = (w, h);
            self.conv = None;
        }
        Ok(())
    }

    /// Keeps a picture of the screen, the way the desktop is seen.
    fn take(&mut self, tex: &ID3D11Texture2D, turn: D3D11_VIDEO_PROCESSOR_ROTATION) -> Result<()> {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut d) };
        let from = (d.Width, d.Height);
        let to = turned(from, turn);
        self.resize(to.0, to.1)?;
        let clean = self.clean.as_ref().unwrap();
        if turn == D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY {
            unsafe { self.gpu.ctx.CopyResource(clean, tex) };
            return Ok(());
        }
        if self.turner.as_ref().is_none_or(|t| (t.from, t.by) != (from, turn)) {
            let (enumerator, processor) = self.gpu.processor(from, to, 60, &FULL_RGB)?;
            unsafe { self.gpu.vctx.VideoProcessorSetStreamRotation(&processor, 0, true, turn) };
            let flat = self.texture(from.0, from.1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_RESOURCE_MISC_FLAG(0))?;
            self.turner = Some(Turner { enumerator, processor, from, by: turn, flat });
        }
        let t = self.turner.as_ref().unwrap();
        unsafe { self.gpu.ctx.CopyResource(&t.flat, tex) };
        self.gpu.process((&t.enumerator, &t.processor), &t.flat, clean).context("the picture could not be turned")
    }

    /// Waits for a change on screen. Returns whether there was one.
    pub fn wait(&mut self, timeout: Duration) -> Result<bool> {
        if let Source::Test(all) = &mut self.source {
            let p = &mut all[self.at];
            if !p.wait(timeout) {
                return Ok(false);
            }
            let (w, h) = (p.w as u32, p.h as u32);
            self.resize(w, h)?;
            let Source::Test(all) = &self.source else { unreachable!() };
            let p = &all[self.at];
            unsafe {
                self.gpu.ctx.UpdateSubresource(self.clean.as_ref().unwrap(), 0, None, p.buf.as_ptr().cast(), w * 4, 0);
            }
            self.have_picture = true;
            self.dirty = true;
            return Ok(true);
        }
        let Source::Screen(s) = &mut self.source else { unreachable!() };
        let Some(dup) = s.dup.clone() else {
            // Lost to a lock screen, a UAC prompt or a mode change. Keep trying.
            let now = Instant::now();
            if now < s.retry_at {
                std::thread::sleep(timeout.min(s.retry_at - now));
                return Ok(false);
            }
            follow_desktop();
            match unsafe { s.output.DuplicateOutput(&self.gpu.device) } {
                Ok(d) => {
                    s.turn = turn_of(unsafe { d.GetDesc() }.Rotation);
                    if s.turn != D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY && !self.gpu.turns().unwrap_or(false) {
                        eprintln!("the graphics card cannot turn the picture of this display, so it is shown as it comes");
                        s.turn = D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY;
                    }
                    s.dup = Some(d);
                    s.rect = unsafe { s.output.GetDesc()? }.DesktopCoordinates;
                }
                Err(e) if e.code() == DXGI_ERROR_UNSUPPORTED => {
                    bail!("this display cannot be captured by its graphics card; on a laptop, run deskstream on the GPU that drives the display")
                }
                Err(_) => s.retry_at = now + Duration::from_millis(250),
            }
            return Ok(false);
        };
        let turn = s.turn;
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        let ms = timeout.as_micros().div_ceil(1000) as u32;
        match unsafe { dup.AcquireNextFrame(ms, &mut info, &mut res) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
            Err(_) => {
                s.dup = None;
                return Ok(false);
            }
        }
        let r = (|| {
            if info.LastPresentTime == 0 && self.have_picture {
                // Only the pointer moved.
                return Ok(info.LastMouseUpdateTime != 0);
            }
            self.age = since(info.LastPresentTime);
            let tex: ID3D11Texture2D = res.context("no picture in the frame")?.cast()?;
            self.take(&tex, turn)?;
            self.have_picture = true;
            Ok(true)
        })();
        let _ = unsafe { dup.ReleaseFrame() };
        if matches!(r, Ok(true)) {
            self.dirty = true;
        }
        r
    }

    pub fn size(&self) -> (u32, u32) {
        if self.have_picture { self.size } else { (0, 0) }
    }

    /// Only Linux has something to say here.
    pub fn note(&self) -> Option<&'static str> {
        None
    }

    pub fn ready(&self) -> bool {
        self.enc.is_some() && self.enc_size == self.size
    }

    pub fn set_active(&mut self, on: bool) {
        // A sleeping display cannot be captured.
        let keep = if on { ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { Default::default() };
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | keep) };
        if !on && let Source::Screen(s) = &mut self.source {
            s.dup = None;
            self.have_picture = false;
        }
    }

    pub fn open_encoder(&mut self, cfg: EncoderConfig) -> Result<Option<String>> {
        self.close_encoder();
        if let Some((codec, why)) = self.bad.take()
            && codec == cfg.codec
        {
            bail!("{why:#}, also after it was opened again. Leaving {codec:?} alone for now");
        }
        self.conv = Some(self.converter(cfg.width, cfg.height, cfg.fps)?);
        let e = Encoder::open(&self.gpu.device, cfg)?;
        let name = e.name.clone();
        self.enc = Some(e);
        self.enc_size = self.size;
        self.dirty = true;
        Ok(Some(name))
    }

    pub fn close_encoder(&mut self) {
        self.enc = None;
        self.conv = None;
    }

    /// Encodes the picture as it is now. Returns whether it is a keyframe, or nothing when there is
    /// none. Then `ready` tells whether the encoder has to be opened again.
    pub fn encode(&mut self, key: bool, out: &mut Vec<u8>) -> Result<Option<bool>> {
        if !self.ready() || !self.have_picture {
            return Ok(None);
        }
        match self.enc.as_mut().unwrap().listen() {
            Ok(true) => {}
            Ok(false) => {
                self.card_works()?;
                return Ok(None);
            }
            Err(e) => return self.give_up(e).map(|()| None),
        }
        if self.dirty {
            self.compose()?;
            self.dirty = false;
        }
        let c = self.conv.as_ref().unwrap();
        let r = self.enc.as_mut().unwrap().encode(&c.out[c.turn], key, out);
        r.or_else(|e| self.give_up(e).map(|()| None))
    }

    /// An error once the driver has reset the graphics card. Then nothing of ours on it works any more.
    fn card_works(&self) -> Result<()> {
        unsafe { self.gpu.device.GetDeviceRemovedReason() }.context("the graphics card was reset")
    }

    /// Closes the encoder that just failed, to be opened again. Its codec is left alone when that did
    /// not help the last time.
    fn give_up(&mut self, why: anyhow::Error) -> Result<()> {
        self.card_works()?;
        let codec = self.enc.as_ref().map(|e| e.codec);
        self.close_encoder();
        if self.failures.enough(Instant::now()) {
            self.bad = codec.map(|c| (c, why));
        } else {
            eprintln!("{why:#}; opening it again");
        }
        Ok(())
    }

    pub fn set_bitrate(&mut self, bps: u32) -> bool {
        self.enc.as_mut().is_some_and(|e| e.set_bitrate(bps))
    }

    /// Whether other displays are in use than when it was opened, so that it has to be opened anew. A
    /// display that only moved or changed its size is followed while this runs.
    pub fn outdated(&mut self, _idle: bool) -> bool {
        if matches!(self.source, Source::Test(_)) || self.attached.looked.elapsed() < Duration::from_secs(1) {
            return false;
        }
        self.attached.looked = Instant::now();
        self.attached.changed(attached())
    }

    /// No encoder rests there.
    pub fn no_rest(&mut self) -> bool {
        false
    }

    /// Only Linux has encoders that need this.
    pub fn restart(&mut self, _bps: u32) -> bool {
        false
    }

    fn converter(&self, w: u32, h: u32, fps: u32) -> Result<Converter> {
        let (enumerator, processor) = self.gpu.processor(self.size, (w, h), fps, &BT709_TV)?;
        let out = (0..4)
            .map(|_| self.texture(w, h, DXGI_FORMAT_NV12, D3D11_RESOURCE_MISC_FLAG(0)))
            .collect::<Result<_>>()?;
        Ok(Converter { enumerator, processor, out, turn: 0 })
    }

    fn compose(&mut self) -> Result<()> {
        let (clean, work) = (self.clean.as_ref().unwrap(), self.work.as_ref().unwrap());
        unsafe {
            self.gpu.ctx.CopyResource(work, clean);
            if let Source::Screen(s) = &self.source {
                // A picture without the pointer is better than no picture.
                let _ = draw_pointer(work, &s.rect);
            }
        }
        let c = self.conv.as_mut().unwrap();
        c.turn = (c.turn + 1) % c.out.len();
        self.gpu.process((&c.enumerator, &c.processor), work, &c.out[c.turn]).context("colour conversion failed")
    }
}

unsafe fn draw_pointer(tex: &ID3D11Texture2D, screen: &RECT) -> Result<()> {
    unsafe {
        let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut ci)?;
        let POINT { x, y } = ci.ptScreenPos;
        let near = x >= screen.left - 256 && x < screen.right + 256 && y >= screen.top - 256 && y < screen.bottom + 256;
        if ci.flags != CURSOR_SHOWING || !near {
            return Ok(());
        }
        let mut ii = ICONINFO::default();
        let (mut hx, mut hy) = (0, 0);
        if GetIconInfo(ci.hCursor.into(), &mut ii).is_ok() {
            (hx, hy) = (ii.xHotspot as i32, ii.yHotspot as i32);
            for b in [ii.hbmMask, ii.hbmColor] {
                if !b.is_invalid() {
                    let _ = windows::Win32::Graphics::Gdi::DeleteObject(b.into());
                }
            }
        }
        let surface: IDXGISurface1 = tex.cast()?;
        let dc = surface.GetDC(false)?;
        let r = DrawIconEx(dc, x - screen.left - hx, y - screen.top - hy, ci.hCursor.into(), 0, 0, 0, None, DI_NORMAL);
        surface.ReleaseDC(None)?;
        Ok(r?)
    }
}

// ---------------------------------------------------------------- input

pub struct Injector {
    /// Such as \\.\DISPLAY1.
    names: Vec<[u16; 32]>,
    rects: Vec<RECT>,
    at: usize,
    /// When the place of the display was last asked for.
    looked: Instant,
    /// Goes before SendInput, which many games do not hear.
    hands: Option<Hands>,
}

/// Where a display is now, among all of them.
fn place(name: &[u16; 32]) -> Option<RECT> {
    let mut m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: the name ends with a zero, and for a display the position is what the union holds.
    let at = unsafe {
        if !EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut m).as_bool() {
            return None;
        }
        m.Anonymous1.Anonymous2.dmPosition
    };
    let (w, h) = (m.dmPelsWidth as i32, m.dmPelsHeight as i32);
    (w > 0 && h > 0).then_some(RECT { left: at.x, top: at.y, right: at.x + w, bottom: at.y + h })
}

/// evdev key code to scan code; the flag marks keys sent with an E0 prefix.
fn scancode(evdev: u16) -> Option<(u16, bool)> {
    Some(match evdev {
        1..=83 | 86..=88 => (evdev, false),
        89 => (0x73, false),
        92 => (0x79, false),
        93 => (0x70, false),
        94 => (0x7B, false),
        117 => (0x59, false),
        121 => (0x7E, false),
        124 => (0x7D, false),
        96 => (0x1C, true),
        97 => (0x1D, true),
        98 => (0x35, true),
        99 => (0x37, true),
        100 => (0x38, true),
        102..=104 => (evdev - 102 + 0x47, true),
        105 => (0x4B, true),
        106 => (0x4D, true),
        107..=111 => (evdev - 107 + 0x4F, true),
        113 => (0x20, true),
        114 => (0x2E, true),
        115 => (0x30, true),
        125..=127 => (evdev - 125 + 0x5B, true),
        _ => return None,
    })
}

impl Injector {
    /// Positions refer to this display from now on.
    pub fn select(&mut self, display: usize) {
        self.at = display.min(self.rects.len() - 1);
        self.look();
    }

    /// Games change the resolution, which moves and resizes displays while they are shared.
    fn look(&mut self) {
        self.looked = Instant::now();
        if let Some(r) = place(&self.names[self.at]) {
            self.rects[self.at] = r;
        }
    }

    fn mouse(&self, dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
        INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } } }
    }

    /// To be called again and again, with whether anybody watches.
    pub fn attend(&mut self, someone: bool) {
        if let Some(h) = &mut self.hands {
            h.attend(someone);
        }
    }

    /// The point on the display, and the display.
    fn point(&mut self, x: u16, y: u16) -> (f64, f64, RECT) {
        if self.looked.elapsed() > Duration::from_millis(200) {
            self.look();
        }
        let r = self.rects[self.at];
        let px = r.left as f64 + x as f64 / 65535.0 * (r.right - r.left - 1) as f64;
        let py = r.top as f64 + y as f64 / 65535.0 * (r.bottom - r.top - 1) as f64;
        (px, py, r)
    }

    /// Windows wants positions as a fraction of all displays together.
    fn move_to(&mut self, x: u16, y: u16) -> INPUT {
        let m = |i| unsafe { GetSystemMetrics(i) } as f64;
        let (px, py, _) = self.point(x, y);
        let f = |p: f64, from: f64, size: f64| (((p - from + 0.5) / size) * 65536.0) as i32;
        self.mouse(
            f(px, m(SM_XVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN)),
            f(py, m(SM_YVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN)),
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        )
    }

    /// Moves with the device. Windows ties its positions to the main display, which is the one at 0, 0.
    fn device_to(&mut self, x: u16, y: u16) -> bool {
        if !self.hands.as_ref().is_some_and(Hands::ready) {
            return false;
        }
        let (px, py, r) = self.point(x, y);
        let f = |p: f64, size: i32| ((p + 0.5) / size as f64 * 32768.0) as u16;
        (r.left, r.top) == (0, 0) && self.hands.as_mut().is_some_and(|h| h.place(f(px, r.right), f(py, r.bottom)))
    }

    /// Gives it to the devices, and returns what is left for SendInput.
    fn by_device(&mut self, ev: Input) -> Option<Input> {
        let done = match ev {
            Input::Move { x, y } => self.device_to(x, y),
            Input::Button { button: button @ 0..=4, down, pos } if self.hands.is_some() => {
                if let Some((x, y)) = pos
                    && !self.device_to(x, y)
                {
                    let to = self.move_to(x, y);
                    send(&[to]);
                }
                let done = self.hands.as_mut()?.button(button, down);
                return (!done).then_some(Input::Button { button, down, pos: None });
            }
            _ => match (&mut self.hands, ev) {
                (Some(h), Input::Relative { dx, dy }) => h.relative(dx, dy),
                (Some(h), Input::Wheel { dx, dy }) => h.wheel(dy.saturating_neg(), dx),
                (Some(h), Input::Key { code, down, repeat }) => h.key(code, down, repeat),
                _ => false,
            },
        };
        (!done).then_some(ev)
    }

    pub async fn apply(&mut self, ev: Input) -> Result<()> {
        let Some(ev) = self.by_device(ev) else { return Ok(()) };
        let mut out = vec![];
        match ev {
            Input::Move { x, y } => out.push(self.move_to(x, y)),
            Input::Relative { dx, dy } => out.push(self.mouse(dx as i32, dy as i32, 0, MOUSEEVENTF_MOVE)),
            Input::Button { button, down, pos } => {
                if let Some((x, y)) = pos {
                    out.push(self.move_to(x, y));
                }
                let (press, release, data) = match button {
                    0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
                    1 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
                    2 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
                    3 | 4 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, button as i32 - 2),
                    _ => return Ok(()),
                };
                out.push(self.mouse(0, 0, data, if down { press } else { release }));
            }
            Input::Wheel { dx, dy } => {
                if dy != 0 {
                    out.push(self.mouse(0, 0, -(dy as i32), MOUSEEVENTF_WHEEL));
                }
                if dx != 0 {
                    out.push(self.mouse(0, 0, dx as i32, MOUSEEVENTF_HWHEEL));
                }
            }
            Input::Key { code, down, .. } => {
                let mut k = KEYBDINPUT { dwFlags: if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP }, ..Default::default() };
                if code == 119 {
                    k.wVk = VK_PAUSE; // has no single scan code
                } else {
                    let Some((sc, ext)) = scancode(code) else { return Ok(()) };
                    k.wScan = sc;
                    k.dwFlags |= KEYEVENTF_SCANCODE;
                    if ext {
                        k.dwFlags |= KEYEVENTF_EXTENDEDKEY;
                    }
                }
                out.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: k } });
            }
            Input::ReleaseAll => {}
        }
        send(&out);
        Ok(())
    }
}

fn send(out: &[INPUT]) {
    // Windows refuses input from another desktop than the one shown, such as that of the lock screen.
    // This thread can have been on any, as nothing ties this to one thread.
    let sent = unsafe { SendInput(out, size_of::<INPUT>() as i32) } as usize;
    if sent < out.len() && follow_desktop() {
        unsafe { SendInput(&out[sent..], size_of::<INPUT>() as i32) };
    }
}

// ---------------------------------------------------------------- sound

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AudioCapture {
    pub fn start(mut sink: impl FnMut(&[f32]) + Send + 'static) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::Builder::new().name("ds-audio".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            // Runs again after errors, because the default device can change at any time.
            while !s.load(Relaxed) {
                if let Err(e) = record(&s, &mut sink) {
                    if !s.load(Relaxed) {
                        eprintln!("sound: {e:#}; trying again");
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        })?;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn record(stop: &AtomicBool, sink: &mut dyn FnMut(&[f32])) -> Result<()> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = all.GetDefaultAudioEndpoint(eRender, eConsole).context("no sound output")?;
        let id = dev.GetId()?.to_string()?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: 3, // IEEE float
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 48000 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let mut checked = Instant::now();
        let mut silence = vec![];
        while !stop.load(Relaxed) {
            while cap.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut fl) = (std::ptr::null_mut(), 0, 0);
                cap.GetBuffer(&mut data, &mut frames, &mut fl, None, None)?;
                let n = frames as usize * 2;
                if fl & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    silence.resize(n, 0.0);
                    sink(&silence[..n]);
                } else {
                    sink(std::slice::from_raw_parts(data as *const f32, n));
                }
                cap.ReleaseBuffer(frames)?;
            }
            if checked.elapsed() > Duration::from_secs(2) {
                checked = Instant::now();
                if all.GetDefaultAudioEndpoint(eRender, eConsole)?.GetId()?.to_string()? != id {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- microphone

/// Windows apps see a microphone only if a driver provides one. A virtual cable does: what is
/// played into its output comes out of its microphone.
pub(crate) struct MicDevice {
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The output whose name contains `name`.
fn output_named(name: &str) -> Result<IMMDevice> {
    // PKEY_Device_FriendlyName
    let key = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let list = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..list.GetCount()? {
            let d = list.Item(i)?;
            let found = d.OpenPropertyStore(STGM_READ)?.GetValue(&key)?.to_string();
            if found.to_lowercase().contains(&name.to_lowercase()) {
                return Ok(d);
            }
        }
    }
    bail!("there is no sound output named {name:?}. Install a virtual cable such as VB-CABLE, or set microphone_device in the config")
}

impl MicDevice {
    pub fn open(device: &str, player: Arc<Mutex<Player>>) -> Result<Self> {
        let (active, stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (a, s, name) = (active.clone(), stop.clone(), device.to_string());
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("ds-mic".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let found = output_named(&name).map(drop);
            let ok = found.is_ok();
            let _ = tx.send(found);
            while ok && !s.load(Relaxed) {
                // Closed while nobody speaks, as open sound keeps Windows from sleeping.
                if !a.load(Relaxed) {
                    std::thread::sleep(Duration::from_millis(20));
                } else if let Err(e) = speak(&name, &a, &s, &player) {
                    eprintln!("microphone: {e:#}; trying again");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        })?;
        rx.recv().context("the microphone thread ended")??;
        Ok(Self { active, stop, thread: Some(thread) })
    }

    pub fn set_active(&self, on: bool) {
        self.active.store(on, Relaxed);
    }
}

impl Drop for MicDevice {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn speak(name: &str, active: &AtomicBool, stop: &AtomicBool, player: &Mutex<Player>) -> Result<()> {
    unsafe {
        let client: IAudioClient = output_named(name)?.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: 3, // IEEE float
            nChannels: 1,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 48000 * 4,
            nBlockAlign: 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)?;
        let out: IAudioRenderClient = client.GetService()?;
        // 20 ms ahead, which leaves room for this thread to be woken late.
        let ahead = client.GetBufferSize()?.min(960);
        client.Start()?;
        while active.load(Relaxed) && !stop.load(Relaxed) {
            let n = ahead.saturating_sub(client.GetCurrentPadding()?);
            if n > 0 {
                let p = out.GetBuffer(n)?;
                player.lock().unwrap().fill(std::slice::from_raw_parts_mut(p as *mut f32, n as usize));
                out.ReleaseBuffer(n, 0)?;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        client.Stop()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll, Waker};
    use windows::Win32::{Foundation::{HWND, LPARAM, LRESULT, WPARAM}, UI::Input::*};
    use windows::core::w;
    use windows::Win32::Graphics::Gdi::{CDS_TYPE, ChangeDisplaySettingsW, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH};

    #[test]
    fn other_displays_are_noticed() {
        let name = |n: u16| [n; 32];
        let mut a = Attached { names: vec![name(1), name(2)], gone: false, looked: Instant::now() };
        assert!(!a.changed(vec![name(1), name(2)]));
        assert!(a.changed(vec![name(1)]) && a.changed(vec![name(1), name(2), name(3)]) && a.changed(vec![name(1), name(3)]));
        assert!(!a.changed(vec![]), "nothing else to open");
        assert!(a.changed(vec![name(1), name(2)]), "they are back");
    }

    #[test]
    fn a_picture_on_its_side_changes_places() {
        assert_eq!(turned((1920, 1080), turn_of(DXGI_MODE_ROTATION_ROTATE90)), (1080, 1920));
        assert_eq!(turned((1920, 1080), turn_of(DXGI_MODE_ROTATION_ROTATE270)), (1080, 1920));
        assert_eq!(turned((1920, 1080), turn_of(DXGI_MODE_ROTATION_ROTATE180)), (1920, 1080));
        assert_eq!(turn_of(DXGI_MODE_ROTATION_UNSPECIFIED), D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY);
    }

    /// cargo test -p media -- --ignored turned_the_right_way
    #[test]
    #[ignore = "needs a graphics card that can turn pictures"]
    fn pictures_are_turned_the_right_way() {
        const W: u32 = 256;
        const H: u32 = 128;
        let adapter = unsafe { CreateDXGIFactory1::<IDXGIFactory1>().unwrap().EnumAdapters1(0).unwrap() };
        let mut p = Pipe::new(make_gpu(&adapter).unwrap(), Source::Test(vec![]), vec![], vec![], Attached::new(), 0);
        assert!(p.gpu.turns().unwrap());
        // White in the top left quarter, and black elsewhere.
        let from: Vec<u32> = (0..W * H).map(|i| if i % W < W / 2 && i / W < H / 2 { 0xFFFF_FFFF } else { 0xFF00_0000 }).collect();
        let tex = p.texture(W, H, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_RESOURCE_MISC_FLAG(0)).unwrap();
        unsafe { p.gpu.ctx.UpdateSubresource(&tex, 0, None, from.as_ptr().cast(), W * 4, 0) };
        // Which quarter is white then: to the right, and below.
        for (r, white) in [
            (DXGI_MODE_ROTATION_IDENTITY, (false, false)),
            (DXGI_MODE_ROTATION_ROTATE90, (true, false)),
            (DXGI_MODE_ROTATION_ROTATE180, (true, true)),
            (DXGI_MODE_ROTATION_ROTATE270, (false, true)),
        ] {
            p.take(&tex, turn_of(r)).unwrap();
            let (w, h) = p.size;
            assert_eq!((w, h), turned((W, H), turn_of(r)));
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut copy = None;
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                p.gpu.device.CreateTexture2D(&desc, None, Some(&mut copy)).unwrap();
                let copy = copy.unwrap();
                p.gpu.ctx.CopyResource(&copy, p.clean.as_ref().unwrap());
                p.gpu.ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            }
            for (right, below) in [(false, false), (true, false), (false, true), (true, true)] {
                let (x, y) = (w / 4 + if right { w / 2 } else { 0 }, h / 4 + if below { h / 2 } else { 0 });
                // SAFETY: the point is inside the picture, which stays mapped until its texture is gone.
                let green = unsafe { *m.pData.cast::<u8>().add((y * m.RowPitch + x * 4 + 1) as usize) };
                assert_eq!(green > 128, (right, below) == white, "{r:?} at {x} {y}: {green}");
            }
        }
    }

    /// cargo test -p media -- --ignored positions
    #[test]
    #[ignore = "changes the resolution for a moment"]
    fn positions_follow_a_new_resolution() {
        let mut name = [0; 32];
        name.iter_mut().zip(r"\\.\DISPLAY1".encode_utf16()).for_each(|(to, c)| *to = c);
        let before = place(&name).expect("a display");
        let mut inj = Injector { names: vec![name], rects: vec![before], at: 0, looked: Instant::now(), hands: None };
        let mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
            dmPelsWidth: 800,
            dmPelsHeight: 600,
            ..Default::default()
        };
        assert_eq!(unsafe { ChangeDisplaySettingsW(Some(&mode), CDS_TYPE(0)) }, DISP_CHANGE_SUCCESSFUL);
        std::thread::sleep(Duration::from_millis(500));
        // It never waits, so asking once is enough.
        let moved = std::pin::pin!(inj.apply(Input::Move { x: 32768, y: 32768 })).poll(&mut Context::from_waker(Waker::noop()));
        std::thread::sleep(Duration::from_millis(200));
        let mut p = POINT::default();
        let read = unsafe { GetCursorPos(&mut p) };
        unsafe { ChangeDisplaySettingsW(None, CDS_TYPE(0)) };
        assert!(matches!(moved, Poll::Ready(Ok(()))));
        read.unwrap();
        assert!((p.x - 400).abs() < 3 && (p.y - 300).abs() < 3, "{p:?}, and before {before:?}");
    }

    /// A window that hears devices as games do, and what a hook sees of the same input.
    struct Game {
        window: HWND,
    }

    #[derive(Debug, PartialEq, Clone)]
    enum Heard {
        /// Name of the device, scan code, E0, E1, let go.
        Key(String, u16, bool, bool, bool),
        /// Name of the device, position, whether it is absolute, buttons and wheels, and their data.
        Mouse(String, i32, i32, bool, u16, i16),
        /// Whether the hook was told that a program made it.
        Hook(bool),
    }

    static HOOKED: Mutex<Vec<Heard>> = Mutex::new(vec![]);

    unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
            HOOKED.lock().unwrap().push(Heard::Hook(k.flags.contains(LLKHF_INJECTED)));
            CallNextHookEx(None, code, w, l)
        }
    }

    unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            let m = &*(l.0 as *const MSLLHOOKSTRUCT);
            HOOKED.lock().unwrap().push(Heard::Hook(m.flags & LLMHF_INJECTED != 0));
            CallNextHookEx(None, code, w, l)
        }
    }

    impl Game {
        fn new() -> Self {
            unsafe {
                let window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE, w!("STATIC"), w!("game"), WS_POPUP, 0, 0, 5000, 5000, None, None, None, None).unwrap();
                let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
                let device = |usage| RAWINPUTDEVICE { usUsagePage: 1, usUsage: usage, dwFlags: RIDEV_INPUTSINK, hwndTarget: window };
                RegisterRawInputDevices(&[device(2), device(6)], size_of::<RAWINPUTDEVICE>() as u32).unwrap();
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), None, 0).unwrap();
                SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0).unwrap();
                Self { window }
            }
        }

        /// Where games are. Windows does not call the hooks of a program there that hears devices, and
        /// makes one that is not there wait for the mouse.
        fn to_front(&self) {
            let began = Instant::now();
            while unsafe { GetForegroundWindow() } != self.window {
                assert!(began.elapsed() < Duration::from_secs(5), "another window is in front");
                // While Alt is held, Windows lets any program do this.
                let mut inj = injector(None);
                apply(&mut inj, Input::Key { code: 56, down: true, repeat: false });
                let _ = unsafe { SetForegroundWindow(self.window) };
                apply(&mut inj, Input::Key { code: 56, down: false, repeat: false });
                self.hear(100);
            }
        }

        /// What comes in, until nothing did for this time.
        fn hear(&self, ms: u64) -> Vec<Heard> {
            let (mut last, mut all) = (Instant::now(), vec![]);
            while last.elapsed() < Duration::from_millis(ms) {
                let mut m = MSG::default();
                while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                    last = Instant::now();
                    if m.message == WM_INPUT {
                        all.push(raw(m.lParam));
                    }
                    unsafe { DispatchMessageW(&m) };
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            all.append(&mut HOOKED.lock().unwrap());
            all
        }
    }

    impl Drop for Game {
        fn drop(&mut self) {
            unsafe { DestroyWindow(self.window) }.unwrap();
        }
    }

    fn raw(l: LPARAM) -> Heard {
        let mut r = RAWINPUT::default();
        let mut n = size_of::<RAWINPUT>() as u32;
        unsafe {
            GetRawInputData(HRAWINPUT(l.0 as _), RID_INPUT, Some((&raw mut r).cast()), &mut n, size_of::<RAWINPUTHEADER>() as u32);
            let name = if r.header.hDevice.is_invalid() { String::new() } else { crate::windows_hid::device_name(r.header.hDevice) };
            if r.header.dwType == RIM_TYPEKEYBOARD.0 {
                let k = r.data.keyboard;
                Heard::Key(name, k.MakeCode, k.Flags & 2 != 0, k.Flags & 4 != 0, k.Flags & 1 != 0)
            } else {
                let m = r.data.mouse;
                let b = m.Anonymous.Anonymous;
                Heard::Mouse(name, m.lLastX, m.lLastY, m.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 != 0, b.usButtonFlags, b.usButtonData as i16)
            }
        }
    }

    fn injector(hands: Option<Hands>) -> Injector {
        let mut name = [0; 32];
        name.iter_mut().zip(r"\\.\DISPLAY1".encode_utf16()).for_each(|(to, c)| *to = c);
        Injector { names: vec![name], rects: vec![place(&name).expect("a display")], at: 0, looked: Instant::now(), hands }
    }

    fn apply(inj: &mut Injector, ev: Input) {
        let done = std::pin::pin!(inj.apply(ev)).poll(&mut Context::from_waker(Waker::noop()));
        assert!(matches!(done, Poll::Ready(Ok(()))));
    }

    fn with_devices() -> Injector {
        let mut inj = injector(Some(Hands::new()));
        let began = Instant::now();
        while !inj.hands.as_ref().unwrap().ready() {
            assert!(began.elapsed() < Duration::from_secs(60), "no devices");
            inj.attend(true);
            std::thread::sleep(Duration::from_millis(10));
        }
        eprintln!("ready after {:?}", began.elapsed());
        inj
    }

    /// As administrator, with the driver installed: cargo test -p media -- --ignored --test-threads 1 devices
    #[test]
    #[ignore = "needs the driver, and takes over mouse and keyboard for a moment"]
    fn devices_are_heard_by_games() {
        let game = Game::new();
        game.hear(300);

        // What it is all about: a game sees no device behind what programs send.
        let mut inj = injector(None);
        apply(&mut inj, Input::Key { code: 30, down: true, repeat: false });
        apply(&mut inj, Input::Key { code: 30, down: false, repeat: false });
        let h = game.hear(200);
        assert!(h.contains(&Heard::Key(String::new(), 0x1E, false, false, false)) && h.contains(&Heard::Hook(true)), "{h:?}");

        let mut inj = with_devices();
        game.hear(300);
        apply(&mut inj, Input::Key { code: 30, down: true, repeat: false });
        apply(&mut inj, Input::Key { code: 30, down: false, repeat: false });
        apply(&mut inj, Input::Relative { dx: 1, dy: 1 });
        let h = game.hear(200);
        assert!(h.iter().filter(|h| **h == Heard::Hook(false)).count() == 3 && !h.contains(&Heard::Hook(true)), "{h:?}");

        game.to_front();
        let mut wrong = vec![];
        let ours = |n: &str, product: &str| n.to_uppercase().contains(&format!("VID_4453&PID_{product}"));
        // On another display, the position comes from SendInput and the click still from the device.
        let main = (inj.names[0], inj.rects[0]);
        inj.names[0] = [0; 32];
        inj.rects[0] = RECT { left: 10, top: 10, right: 500, bottom: 500 };
        apply(&mut inj, Input::Button { button: 0, down: true, pos: Some((0, 0)) });
        apply(&mut inj, Input::Button { button: 0, down: false, pos: None });
        let mut h = game.hear(60);
        (inj.names[0], inj.rects[0]) = main;
        h.retain(|h| matches!(h, Heard::Mouse(..)));
        if !matches!(&h[..], [Heard::Mouse(a, .., true, 0, _), Heard::Mouse(b, .., 1, _), Heard::Mouse(c, .., 2, _)] if a.is_empty() && ours(b, "0002") && ours(c, "0002")) {
            wrong.push(format!("other display: {h:?}"));
        }

        // The way through the driver costs next to nothing.
        let mut took: Vec<_> = (0..200)
            .map(|i| {
                let began = Instant::now();
                apply(&mut inj, Input::Relative { dx: if i % 2 == 0 { 5 } else { -5 }, dy: 0 });
                let mut m = MSG::default();
                while m.message != WM_INPUT && began.elapsed() < Duration::from_millis(500) {
                    let _ = unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) };
                }
                began.elapsed()
            })
            .collect();
        took.sort();
        eprintln!("median {:?}, 99% {:?}, longest {:?}", took[100], took[198], took[199]);
        if took[100] > Duration::from_millis(5) {
            wrong.push(format!("slow: {:?}", took[100]));
        }

        let mut go = |what: &str, evs: &[Input], want: &mut dyn FnMut(&[Heard]) -> bool| {
            for ev in evs {
                apply(&mut inj, *ev);
            }
            let h = game.hear(60);
            let ours = h.iter().all(|h| match h {
                Heard::Key(n, ..) => ours(n, "0001"),
                Heard::Mouse(n, ..) => ours(n, "0002"),
                Heard::Hook(_) => true,
            });
            if h.is_empty() || !ours || !want(&h) {
                wrong.push(format!("{what}: {h:?}"));
            }
        };

        let mouse = |h: &[Heard]| h.iter().filter_map(|h| if let Heard::Mouse(_, x, y, abs, b, d) = h { Some((*x, *y, *abs, *b, *d)) } else { None }).collect::<Vec<_>>();
        go("relative", &[Input::Relative { dx: 10, dy: -5 }, Input::Relative { dx: -300, dy: 1 }], &mut |h| {
            mouse(h) == [(10, -5, false, 0, 0), (-300, 1, false, 0, 0)]
        });
        go("wheel", &[Input::Wheel { dx: 0, dy: -120 }, Input::Wheel { dx: 0, dy: 7 }], &mut |h| {
            mouse(h) == [(0, 0, false, RI_MOUSE_WHEEL as u16, 120), (0, 0, false, RI_MOUSE_WHEEL as u16, -7)]
        });
        go("wheel sideways", &[Input::Wheel { dx: 120, dy: 0 }], &mut |h| mouse(h) == [(0, 0, false, RI_MOUSE_HWHEEL as u16, 120)]);
        for (button, flag) in [(0, 0x1), (1, 0x10), (2, 0x4), (3, 0x40), (4, 0x100)] {
            let evs = [true, false].map(|down| Input::Button { button, down, pos: None });
            go(&format!("button {button}"), &evs, &mut |h| mouse(h).iter().map(|m| m.3).collect::<Vec<_>>() == [flag, flag << 1]);
        }
        let r = place(&name_of_first()).unwrap();
        for (x, y) in [(0, 0), (65535, 65535), (32768, 32768), (0, 65535), (12345, 54321)] {
            let mut p = POINT::default();
            let want = [(x, r.right), (y, r.bottom)].map(|(v, size)| (v as f64 / 65535.0 * (size - 1) as f64).round() as i32);
            go(&format!("position {x} {y} wants {want:?}"), &[Input::Move { x, y }], &mut |h| {
                unsafe { GetCursorPos(&mut p) }.unwrap();
                eprintln!("{want:?} {p:?}");
                mouse(h).iter().all(|m| m.2) && (p.x - want[0]).abs() <= 1 && (p.y - want[1]).abs() <= 1
            });
        }
        // With the position of a click, both go through the device.
        go("click at", &[Input::Button { button: 0, down: true, pos: Some((20000, 20000)) }, Input::Button { button: 0, down: false, pos: None }], &mut |h| {
            mouse(h).iter().map(|m| (m.2, m.3)).collect::<Vec<_>>() == [(true, 0), (false, 1), (false, 2)]
        });

        // Every key gives the same scan code as with SendInput. These come last, as some open the Start menu
        // and such, which stay in front.
        for code in (1..=127).filter(|c| scancode(*c).is_some_and(|_| !(113..=115).contains(c))) {
            let (sc, ext) = scancode(code).unwrap();
            let evs = [Input::Key { code, down: true, repeat: false }, Input::Key { code, down: true, repeat: true }, Input::Key { code, down: false, repeat: false }];
            go(&format!("key {code}"), &evs, &mut |h| {
                let mut keys: Vec<_> = h.iter().filter_map(|h| if let Heard::Key(_, sc, e0, e1, up) = h { Some((*sc, *e0, *e1, *up)) } else { None }).collect();
                // Real keyboards put a shift around some keys that is none, and so does Windows for this one.
                keys.retain(|k| (k.0, k.1) != (0x2A, true));
                // Windows keeps Print Screen going down to itself.
                keys.ends_with(&[(sc, ext, false, true)]) && (code == 99 || keys == [(sc, ext, false, false), (sc, ext, false, true)])
            });
        }
        go("pause", &[Input::Key { code: 119, down: true, repeat: false }, Input::Key { code: 119, down: false, repeat: false }], &mut |h| {
            matches!(h[0], Heard::Key(_, 0x1D, false, true, false))
        });
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    fn name_of_first() -> [u16; 32] {
        injector(None).names[0]
    }

    fn held(key: VIRTUAL_KEY) -> bool {
        unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
    }

    /// Whoever holds a key when this program ends, however it does, does not hold it for ever, and the
    /// pointer stays where it is.
    #[test]
    #[ignore = "needs the driver, and takes over mouse and keyboard for a moment"]
    fn devices_let_go() {
        if std::env::var_os("HOLD").is_some() {
            let mut inj = with_devices();
            apply(&mut inj, Input::Move { x: 32768, y: 32768 });
            apply(&mut inj, Input::Key { code: 30, down: true, repeat: false });
            apply(&mut inj, Input::Button { button: 2, down: true, pos: None });
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        for round in 0..5 {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "windows::tests::devices_let_go", "--nocapture"])
                .env("HOLD", "1")
                .spawn()
                .unwrap();
            let began = Instant::now();
            while !(held(VK_A) && held(VK_RBUTTON)) {
                assert!(began.elapsed() < Duration::from_secs(60), "never held");
                std::thread::sleep(Duration::from_millis(10));
            }
            let at = || {
                let mut p = POINT::default();
                unsafe { GetCursorPos(&mut p) }.unwrap();
                (p.x, p.y)
            };
            let before = at();
            child.kill().unwrap();
            child.wait().unwrap();
            std::thread::sleep(Duration::from_secs(1));
            assert!(!held(VK_A) && !held(VK_RBUTTON), "still held in round {round}");
            assert_eq!(at(), before, "the pointer moved in round {round}");
        }
    }
}
