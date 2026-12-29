//! Desktop Duplication for the picture, WASAPI loopback for sound, SendInput for control.

use crate::{Display, EncoderConfig, Options, mic::Player, test_pattern::Pattern, windows_mf::Encoder};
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
            Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW},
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
    /// The one that is captured.
    at: usize,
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
    let mut screens = enumerate()?;
    if let Some(p) = Pattern::all(&opt.display, opt.fps) {
        let f: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        let adapter = match screens.first() {
            Some(s) => s.0.clone(),
            None => unsafe { f.EnumAdapters1(0) }.context("this machine has no graphics card")?,
        };
        let displays = p.iter().map(|p| Display { width: p.w as u32, height: p.h as u32 }).collect();
        return Ok((Pipe::new(make_gpu(&adapter)?, Source::Test(p), vec![], displays, 0), None));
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
    let pipe = Pipe::of_output(screens, displays, n)?;
    Ok((pipe, opt.input.then_some(Injector { names, rects, at: n, looked: Instant::now() })))
}

/// Windows has no system button that ends a capture.
pub fn stopped_by_user() -> bool {
    false
}

impl Pipe {
    fn new(gpu: Gpu, source: Source, outputs: Vec<Output>, displays: Vec<Display>, at: usize) -> Self {
        Self { gpu, source, outputs, displays, at, clean: None, work: None, size: (0, 0), have_picture: false, dirty: false, conv: None, enc: None, enc_size: (0, 0), age: None }
    }

    /// Displays may hang on different graphics cards, so each gets its own device.
    fn of_output(outputs: Vec<Output>, displays: Vec<Display>, at: usize) -> Result<Self> {
        let (adapter, output, rect) = outputs[at].clone();
        let gpu = make_gpu(&adapter)?;
        let screen = Screen { output, dup: None, retry_at: Instant::now(), rect };
        Ok(Self::new(gpu, Source::Screen(screen), outputs, displays, at))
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
            *self = Self::of_output(self.outputs.clone(), self.displays.clone(), to)?;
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
            let mut d = D3D11_TEXTURE2D_DESC::default();
            unsafe { tex.GetDesc(&mut d) };
            self.resize(d.Width, d.Height)?;
            unsafe { self.gpu.ctx.CopyResource(self.clean.as_ref().unwrap(), &tex) };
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

    pub fn open_encoder(&mut self, cfg: EncoderConfig) -> Result<String> {
        self.close_encoder();
        self.conv = Some(self.converter(cfg.width, cfg.height, cfg.fps)?);
        let e = Encoder::open(&self.gpu.device, cfg)?;
        let name = e.name.clone();
        self.enc = Some(e);
        self.enc_size = self.size;
        self.dirty = true;
        Ok(name)
    }

    pub fn close_encoder(&mut self) {
        self.enc = None;
        self.conv = None;
    }

    pub fn encode(&mut self, key: bool, out: &mut Vec<u8>) -> Result<Option<bool>> {
        if !self.ready() || !self.have_picture {
            return Ok(None);
        }
        if self.dirty {
            self.compose()?;
            self.dirty = false;
        }
        let c = self.conv.as_ref().unwrap();
        self.enc.as_mut().unwrap().encode(&c.out[c.turn], key, out)
    }

    pub fn set_bitrate(&mut self, bps: u32) -> bool {
        self.enc.as_mut().is_some_and(|e| e.set_bitrate(bps))
    }

    fn converter(&self, w: u32, h: u32, fps: u32) -> Result<Converter> {
        let (sw, sh) = self.size;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: sw,
            InputHeight: sh,
            OutputFrameRate: rate,
            OutputWidth: w,
            OutputHeight: h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        unsafe {
            let enumerator = self.gpu.video.CreateVideoProcessorEnumerator(&desc)?;
            let processor = self.gpu.video.CreateVideoProcessor(&enumerator, 0)?;
            let v = &self.gpu.vctx;
            v.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Drivers may otherwise "improve" the picture, which costs time and changes it.
            v.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // Bit fields: RGB_Range at bit 1, YCbCr_Matrix at bit 2 (1 = BT.709), Nominal_Range at bits 4-5.
            let full_rgb = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let bt709_tv = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 2 | 1 << 4 };
            v.VideoProcessorSetStreamColorSpace(&processor, 0, &full_rgb);
            v.VideoProcessorSetOutputColorSpace(&processor, &bt709_tv);
            let out = (0..4)
                .map(|_| self.texture(w, h, DXGI_FORMAT_NV12, D3D11_RESOURCE_MISC_FLAG(0)))
                .collect::<Result<_>>()?;
            Ok(Converter { enumerator, processor, out, turn: 0 })
        }
    }

    fn compose(&mut self) -> Result<()> {
        let (clean, work) = (self.clean.as_ref().unwrap(), self.work.as_ref().unwrap());
        unsafe {
            self.gpu.ctx.CopyResource(work, clean);
            if let Source::Screen(s) = &self.source {
                // A picture without the pointer is better than no picture.
                let _ = draw_pointer(work, &s.rect);
            }
            let c = self.conv.as_mut().unwrap();
            c.turn = (c.turn + 1) % c.out.len();
            let mut iv = None;
            let mut id = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            id.Anonymous.Texture2D = D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 };
            self.gpu.video.CreateVideoProcessorInputView(work, &c.enumerator, &id, Some(&mut iv))?;
            let mut ov = None;
            let od = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
            self.gpu.video.CreateVideoProcessorOutputView(&c.out[c.turn], &c.enumerator, &od, Some(&mut ov))?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: std::mem::ManuallyDrop::new(iv), ..Default::default() };
            let r = self.gpu.vctx.VideoProcessorBlt(&c.processor, &ov.unwrap(), 0, std::slice::from_ref(&stream));
            std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
            r.context("colour conversion failed")
        }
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

    /// Windows wants positions as a fraction of all displays together.
    fn move_to(&mut self, x: u16, y: u16) -> INPUT {
        if self.looked.elapsed() > Duration::from_millis(200) {
            self.look();
        }
        let m = |i| unsafe { GetSystemMetrics(i) } as f64;
        let r = &self.rects[self.at];
        let px = r.left as f64 + x as f64 / 65535.0 * (r.right - r.left - 1) as f64;
        let py = r.top as f64 + y as f64 / 65535.0 * (r.bottom - r.top - 1) as f64;
        let f = |p: f64, from: f64, size: f64| (((p - from + 0.5) / size) * 65536.0) as i32;
        self.mouse(
            f(px, m(SM_XVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN)),
            f(py, m(SM_YVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN)),
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        )
    }

    pub async fn apply(&mut self, ev: Input) -> Result<()> {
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
        // Windows refuses input from another desktop than the one shown, such as that of the lock screen.
        // This thread can have been on any, as nothing ties this to one thread.
        let sent = unsafe { SendInput(&out, size_of::<INPUT>() as i32) } as usize;
        if sent < out.len() && follow_desktop() {
            unsafe { SendInput(&out[sent..], size_of::<INPUT>() as i32) };
        }
        Ok(())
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
    use windows::Win32::Graphics::Gdi::{CDS_TYPE, ChangeDisplaySettingsW, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH};

    /// cargo test -p media -- --ignored positions
    #[test]
    #[ignore = "changes the resolution for a moment"]
    fn positions_follow_a_new_resolution() {
        let mut name = [0; 32];
        name.iter_mut().zip(r"\\.\DISPLAY1".encode_utf16()).for_each(|(to, c)| *to = c);
        let before = place(&name).expect("a display");
        let mut inj = Injector { names: vec![name], rects: vec![before], at: 0, looked: Instant::now() };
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
}
