//! The window: shows pictures as soon as they are there, and passes on what is typed and clicked.

use crate::{
    Look,
    keys,
    link::{Fresh, Offer, Stats, ToNet, ToWindow, Ui, tell},
};
use anyhow::{Result, bail};
use sdl3_sys::everything::*;
use std::{
    ffi::{CStr, CString},
    path::PathBuf,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc::UnboundedSender;
use wire::msg::{Display, ToHost};

/// How long the machine gets to take over the clipboard before the keys that paste it.
const PASTE: Duration = Duration::from_millis(120);
const HELP: &str = "Ctrl+Alt with: F full screen, G capture the mouse, D next display, S statistics, Q leave";

static WAKE: AtomicU32 = AtomicU32::new(0);
static WAKING: AtomicBool = AtomicBool::new(false);

pub fn error() -> String {
    // SAFETY: SDL always returns a text.
    unsafe { CStr::from_ptr(SDL_GetError()) }.to_string_lossy().into_owned()
}

/// Tells the window that there is something for it. For any thread.
pub fn wake() {
    let kind = WAKE.load(Relaxed);
    if kind != 0 && !WAKING.swap(true, Relaxed) {
        let mut e = SDL_Event { user: SDL_UserEvent { r#type: kind, ..Default::default() } };
        // SAFETY: SDL copies the event, and takes them from any thread.
        unsafe { SDL_PushEvent(&mut e) };
    }
}

/// Before any other use of SDL, on the main thread.
pub fn init() {
    // SAFETY: plain calls. Without sound, the picture is still worth it.
    unsafe {
        SDL_SetHint(SDL_HINT_NO_SIGNAL_HANDLERS, c"1".as_ptr());
        SDL_SetHint(SDL_HINT_VIDEO_ALLOW_SCREENSAVER, c"0".as_ptr());
        SDL_SetHint(SDL_HINT_MOUSE_FOCUS_CLICKTHROUGH, c"1".as_ptr());
        SDL_SetAppMetadata(c"Deskstream".as_ptr(), std::ptr::null(), c"deskstream-view".as_ptr());
        SDL_SetHint(SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES, c"240".as_ptr());
        SDL_InitSubSystem(SDL_INIT_AUDIO);
    }
}

/// Where the picture goes in the window, as large as it fits: left, top, width, height.
fn fit((w, h): (f32, f32), (pw, ph): (f32, f32)) -> (f32, f32, f32, f32) {
    let s = (w / pw).min(h / ph);
    let (a, b) = ((pw * s).round().min(w), (ph * s).round().min(h));
    (((w - a) / 2.0).floor(), ((h - b) / 2.0).floor(), a, b)
}

/// The place on the machine's screen under a point of the window.
fn place(r: (f32, f32, f32, f32), x: f32, y: f32) -> (u16, u16) {
    let f = |v: f32, from: f32, size: f32| (((v - from) / size.max(1.0)).clamp(0.0, 1.0) * 65535.0).round() as u16;
    (f(x, r.0, r.2), f(y, r.1, r.3))
}

/// What is held on the machine, so that nothing stays held.
#[derive(Default)]
struct Hands {
    keys: Vec<u16>,
    buttons: Vec<u8>,
    /// Parts of a step of the captured mouse and of the wheel that are too small to send yet.
    rest: (f32, f32),
    scroll: (f32, f32),
}

impl Hands {
    fn key(&mut self, code: u16, down: bool, repeat: bool) -> Option<Vec<u8>> {
        let held = self.keys.contains(&code);
        // What was let go here already, or went down in another window, is not the machine's business.
        if !down && !held || repeat && !held {
            return None;
        }
        self.keys.retain(|k| *k != code);
        if down {
            self.keys.push(code);
        }
        Some(keys::key(code, down, repeat))
    }

    fn button(&mut self, which: u8, down: bool, at: Option<(u16, u16)>) -> Option<Vec<u8>> {
        if !down && !self.buttons.contains(&which) {
            return None;
        }
        self.buttons.retain(|b| *b != which);
        if down {
            self.buttons.push(which);
        }
        Some(keys::button(which, down, at))
    }

    fn whole(rest: &mut (f32, f32), x: f32, y: f32) -> Option<(i16, i16)> {
        let (x, y) = (rest.0 + x, rest.1 + y);
        let (a, b) = (x.trunc().clamp(-32000.0, 32000.0), y.trunc().clamp(-32000.0, 32000.0));
        *rest = (x.fract(), y.fract());
        (a != 0.0 || b != 0.0).then_some((a as i16, b as i16))
    }

    fn moved_by(&mut self, x: f32, y: f32) -> Option<Vec<u8>> {
        Self::whole(&mut self.rest, x, y).map(|(x, y)| keys::moved_by(x, y))
    }

    /// In notches, right and up being positive as SDL has it.
    fn wheel(&mut self, x: f32, y: f32) -> Option<Vec<u8>> {
        Self::whole(&mut self.scroll, x * 120.0, -y * 120.0).map(|(x, y)| keys::wheel(x, y))
    }

    fn release(&mut self) -> Option<Vec<u8>> {
        let any = !self.keys.is_empty() || !self.buttons.is_empty();
        self.keys.clear();
        self.buttons.clear();
        any.then(|| keys::RELEASE_ALL.to_vec())
    }
}

struct Texture {
    raw: *mut SDL_Texture,
    w: i32,
    h: i32,
    planes: usize,
}

pub struct Window {
    win: *mut SDL_Window,
    ren: *mut SDL_Renderer,
    tex: Option<Texture>,
    /// Of the machine's screen.
    size: (u16, u16),
    net: UnboundedSender<ToNet>,
    offer: Offer,
    displays: (Vec<Display>, usize),
    hands: Hands,
    full: bool,
    captured: bool,
    /// The clipboard as both sides have it.
    clip: String,
    notice: Option<(String, Instant)>,
    /// Why there is no connection right now.
    away: Option<String>,
    stats: Stats,
    /// Time to decode a picture, in milliseconds.
    decoding: f64,
    playing: String,
    show_stats: bool,
    /// Pictures shown since the last statistics, and how many that is each second.
    shown: (u32, Instant, f64),
    leaving: bool,
}

impl Window {
    fn open(offer: Offer, full: bool, net: UnboundedSender<ToNet>) -> Result<Self> {
        // SAFETY: plain calls on the main thread, with errors checked.
        unsafe {
            if !SDL_InitSubSystem(SDL_INIT_VIDEO) {
                bail!("cannot open a window: {}", error());
            }
            WAKE.store(SDL_RegisterEvents(1), Relaxed);
            let (mut win, mut ren) = (null_mut(), null_mut());
            let title = CString::new(format!("{} - Deskstream", offer.name)).unwrap_or_default();
            let mut flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY;
            if full {
                flags |= SDL_WINDOW_FULLSCREEN;
            }
            if !SDL_CreateWindowAndRenderer(title.as_ptr(), 1280, 720, flags, &mut win, &mut ren) {
                bail!("cannot open a window: {}", error());
            }
            // Waiting for the screen would only make pictures older.
            SDL_SetRenderVSync(ren, SDL_RENDERER_VSYNC_DISABLED);
            SDL_SetWindowKeyboardGrab(win, full);
            Ok(Self {
                win,
                ren,
                tex: None,
                size: (16, 9),
                net,
                offer,
                displays: (vec![], 0),
                hands: Hands::default(),
                full,
                captured: false,
                clip: String::new(),
                notice: Some((HELP.into(), Instant::now())),
                away: None,
                stats: Stats::default(),
                decoding: 0.0,
                playing: String::new(),
                show_stats: false,
                shown: (0, Instant::now(), 0.0),
                leaving: false,
            })
        }
    }

    fn send(&self, m: ToNet) {
        let _ = self.net.send(m);
    }

    /// Input that must arrive.
    fn input(&self, b: Option<Vec<u8>>) {
        if let Some(b) = b.filter(|_| self.offer.input) {
            self.send(ToNet::Send(b));
        }
    }

    fn say(&mut self, t: impl Into<String>) {
        self.notice = Some((t.into(), Instant::now()));
    }

    /// Size of the window in pixels, and how many of those a unit of the mouse's position is.
    fn room(&self) -> ((f32, f32), f32) {
        let (mut w, mut h) = (0, 0);
        // SAFETY: both pointers are valid.
        let density = unsafe {
            SDL_GetRenderOutputSize(self.ren, &mut w, &mut h);
            SDL_GetWindowPixelDensity(self.win)
        };
        ((w.max(1) as f32, h.max(1) as f32), if density > 0.0 { density } else { 1.0 })
    }

    fn at(&self, x: f32, y: f32) -> (u16, u16) {
        let (room, d) = self.room();
        place(fit(room, (self.size.0 as f32, self.size.1 as f32)), x * d, y * d)
    }

    fn capture(&mut self, on: bool) {
        self.captured = on;
        // SAFETY: the window is open.
        unsafe {
            SDL_SetWindowRelativeMouseMode(self.win, on);
            SDL_SetWindowKeyboardGrab(self.win, on || self.full);
        }
    }

    /// What Ctrl+Alt and a key do here. `false`: the machine gets the key.
    fn shortcut(&mut self, k: SDL_Scancode) -> bool {
        match k {
            SDL_SCANCODE_F => {
                self.full = !self.full;
                // SAFETY: the window is open.
                unsafe {
                    SDL_SetWindowFullscreen(self.win, self.full);
                    SDL_SetWindowKeyboardGrab(self.win, self.full || self.captured);
                }
            }
            SDL_SCANCODE_G if self.offer.input => self.capture(!self.captured),
            SDL_SCANCODE_D => {
                let (list, current) = &self.displays;
                if list.len() > 1 {
                    self.send(tell(&ToHost::Display { id: (current + 1) % list.len() }));
                } else {
                    self.say("This machine has one display.");
                }
            }
            SDL_SCANCODE_S => self.show_stats = !self.show_stats,
            SDL_SCANCODE_Q => self.leaving = true,
            // The desktop here keeps Ctrl+Alt+Del for itself.
            SDL_SCANCODE_END if self.offer.attention => self.send(tell(&ToHost::Attention)),
            _ => return false,
        }
        // The machine has seen Ctrl and Alt go down.
        let r = self.hands.release();
        self.input(r);
        true
    }

    /// Hands over the clipboard before the keys that paste it.
    fn paste(&mut self) {
        // SAFETY: SDL returns a text that is ours to free.
        let text = unsafe {
            let p = SDL_GetClipboardText();
            if p.is_null() {
                return;
            }
            let t = CStr::from_ptr(p).to_string_lossy().into_owned();
            SDL_free(p.cast());
            t
        };
        if !text.is_empty() && text != self.clip && text.len() < 200_000 {
            self.clip = text.clone();
            self.send(tell(&ToHost::Clip { text }));
            self.send(ToNet::Wait(PASTE));
        }
    }

    fn event(&mut self, e: &SDL_Event) {
        // SAFETY: the type says which part of the union is filled in.
        unsafe {
            match SDL_EventType(e.r#type) {
                SDL_EVENT_QUIT | SDL_EVENT_WINDOW_CLOSE_REQUESTED => self.leaving = true,
                SDL_EVENT_WINDOW_FOCUS_LOST => {
                    let r = self.hands.release();
                    self.input(r);
                    if self.captured {
                        self.capture(false);
                    }
                }
                SDL_EVENT_KEY_DOWN | SDL_EVENT_KEY_UP => {
                    let k = e.key;
                    let held = |m: SDL_Keymod| (k.r#mod.0 & m.0) != 0;
                    if k.down && !k.repeat && held(SDL_KMOD_CTRL) && held(SDL_KMOD_ALT) && self.shortcut(k.scancode) {
                        return;
                    }
                    if k.down && !k.repeat && k.scancode == SDL_SCANCODE_V && self.offer.clipboard && held(SDL_KMOD_CTRL) {
                        self.paste();
                    }
                    if let Some(c) = keys::code(k.scancode) {
                        let b = self.hands.key(c, k.down, k.repeat);
                        self.input(b);
                    }
                }
                SDL_EVENT_MOUSE_MOTION if self.offer.input => {
                    let m = e.motion;
                    let b = if self.captured { self.hands.moved_by(m.xrel, m.yrel) } else { Some(keys::moved(self.at(m.x, m.y))) };
                    if let Some(b) = b {
                        self.send(ToNet::Fast(b));
                    }
                }
                SDL_EVENT_MOUSE_BUTTON_DOWN | SDL_EVENT_MOUSE_BUTTON_UP => {
                    let b = e.button;
                    let at = (!self.captured).then(|| self.at(b.x, b.y));
                    if let Some(which) = keys::which(b.button) {
                        let b = self.hands.button(which, b.down, at);
                        self.input(b);
                    }
                }
                SDL_EVENT_MOUSE_WHEEL => {
                    let w = e.wheel;
                    let b = self.hands.wheel(w.x, w.y);
                    self.input(b);
                }
                _ => {}
            }
        }
    }

    /// Something from the network. Whether it is over, and why.
    fn hear(&mut self, m: ToWindow) -> Option<Option<String>> {
        match m {
            ToWindow::Offer(o) => self.offer = o,
            ToWindow::Control(on) => {
                if !on && self.captured {
                    self.capture(false);
                }
                self.offer.input = on;
            }
            ToWindow::Displays(list, current) => {
                if self.displays.0.len() > 1 && self.displays.1 != current
                    && let Some(d) = list.get(current)
                {
                    self.say(format!("Display {} of {}, {}x{}", current + 1, list.len(), d.width, d.height));
                }
                self.displays = (list, current);
            }
            ToWindow::Clip(t) => {
                if let Ok(c) = CString::new(t.clone()) {
                    // SAFETY: SDL copies the text.
                    unsafe { SDL_SetClipboardText(c.as_ptr()) };
                    self.clip = t;
                }
            }
            ToWindow::Notice(t) => self.say(t),
            ToWindow::Again(why) => {
                self.away = why.map(|w| format!("Connecting again: {w}"));
                // The machine lets go of everything when a viewer is gone.
                self.hands.release();
            }
            // Until it was right, as nothing else happens before.
            ToWindow::Pin => self.away = Some("Type the PIN in the terminal where you started this program.".into()),
            ToWindow::Stats(s) => {
                self.stats = s;
                let t = self.shown.1.elapsed().as_secs_f64();
                self.shown = (0, Instant::now(), self.shown.0 as f64 / t.max(0.001));
            }
            ToWindow::End(why) => return Some(why),
        }
        None
    }

    /// Hands a picture to the graphics card.
    fn load(&mut self, f: &Fresh) -> Result<()> {
        let p = &f.picture;
        self.size = (f.size.0.min(p.w as u16), f.size.1.min(p.h as u16));
        self.playing = format!("{:?} with {}", f.codec, f.decoder);
        // Without what the encoder added at the edges, which would shine through.
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        // SAFETY: the planes are at least as large as the texture, which was made for this size and format.
        unsafe {
            if self.tex.as_ref().is_none_or(|t| (t.w, t.h, t.planes) != (w, h, p.planes.len())) {
                if let Some(t) = self.tex.take() {
                    SDL_DestroyTexture(t.raw);
                }
                let props = SDL_CreateProperties();
                let format = if p.planes.len() == 2 { SDL_PIXELFORMAT_NV12 } else { SDL_PIXELFORMAT_IYUV };
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_COLORSPACE_NUMBER, SDL_COLORSPACE_BT709_LIMITED.0 as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_FORMAT_NUMBER, format.0 as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_ACCESS_NUMBER, SDL_TEXTUREACCESS_STREAMING.0 as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_WIDTH_NUMBER, w as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_HEIGHT_NUMBER, h as i64);
                let raw = SDL_CreateTextureWithProperties(self.ren, props);
                SDL_DestroyProperties(props);
                if raw.is_null() {
                    bail!("cannot show pictures: {}", error());
                }
                self.tex = Some(Texture { raw, w, h, planes: p.planes.len() });
            }
            let t = self.tex.as_ref().unwrap().raw;
            let ok = match p.planes[..] {
                [y, uv] => SDL_UpdateNVTexture(t, std::ptr::null(), y.0, y.1, uv.0, uv.1),
                [y, u, v] => SDL_UpdateYUVTexture(t, std::ptr::null(), y.0, y.1, u.0, u.1, v.0, v.1),
                _ => bail!("unknown kind of picture"),
            };
            if !ok {
                bail!("cannot show pictures: {}", error());
            }
        }
        Ok(())
    }

    fn lines(&self, stats: bool) -> Vec<String> {
        let mut l = vec![];
        if stats {
            let s = &self.stats;
            l.push(format!("{:.0} fps, {}x{}, {}, {:.1} ms each", self.shown.2, self.size.0, self.size.1, self.playing, self.decoding));
            l.push(format!("{:.1} Mbps over {}, round trip {:.0} ms, queue {:.0} ms", s.mbps, s.via, s.rtt, s.delay));
            l.push(format!("lost {}, repaired {}", s.lost, s.repaired));
        }
        l
    }

    /// Draws everything. `file`: also saves it there, without the texts.
    fn draw(&mut self, file: Option<&PathBuf>) -> Result<()> {
        let (room, density) = self.room();
        let (x, y, w, h) = fit(room, (self.size.0 as f32, self.size.1 as f32));
        // SAFETY: all pointers are valid, and SDL copies the texts.
        unsafe {
            SDL_SetRenderDrawColor(self.ren, 0, 0, 0, 255);
            SDL_RenderClear(self.ren);
            if let Some(t) = &self.tex {
                SDL_RenderTexture(self.ren, t.raw, std::ptr::null(), &SDL_FRect { x, y, w, h });
            }
            if let Some(f) = file {
                let s = SDL_RenderReadPixels(self.ren, std::ptr::null());
                let name = CString::new(f.as_os_str().as_encoded_bytes())?;
                let ok = !s.is_null() && SDL_SavePNG(s, name.as_ptr());
                SDL_DestroySurface(s);
                if !ok {
                    bail!("cannot save the picture: {}", error());
                }
            }
            let mut lines = self.lines(self.show_stats);
            lines.extend(self.away.clone());
            lines.extend(self.notice.iter().map(|n| n.0.clone()));
            if !lines.is_empty() {
                // The letters are 8 pixels wide and high.
                let scale = (density * 1.5).round().max(1.0);
                let wide = (room.0 / scale / 8.0) as usize;
                SDL_SetRenderScale(self.ren, scale, scale);
                SDL_SetRenderDrawBlendMode(self.ren, SDL_BLENDMODE_BLEND);
                let mut row = 4.0;
                for l in lines.iter().flat_map(|l| wrap(l, wide.saturating_sub(2).max(8))) {
                    SDL_SetRenderDrawColor(self.ren, 0, 0, 0, 190);
                    SDL_RenderFillRect(self.ren, &SDL_FRect { x: 4.0, y: row, w: l.len() as f32 * 8.0 + 8.0, h: 14.0 });
                    SDL_SetRenderDrawColor(self.ren, 255, 255, 255, 255);
                    let text = CString::new(l).unwrap_or_default();
                    SDL_RenderDebugText(self.ren, 8.0, row + 3.0, text.as_ptr());
                    row += 14.0;
                }
                SDL_SetRenderScale(self.ren, 1.0, 1.0);
            }
            SDL_RenderPresent(self.ren);
        }
        Ok(())
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: made by `open`, and gone after this.
        unsafe {
            WAKE.store(0, Relaxed);
            if let Some(t) = self.tex.take() {
                SDL_DestroyTexture(t.raw);
            }
            SDL_DestroyRenderer(self.ren);
            SDL_DestroyWindow(self.win);
            SDL_QuitSubSystem(SDL_INIT_VIDEO);
        }
    }
}

/// Breaks a text into rows. The letters SDL has are only those of ASCII.
fn wrap(text: &str, wide: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    for word in text.split_whitespace() {
        let word: String = word.chars().map(|c| if c.is_ascii_graphic() { c } else { '?' }).collect();
        let row = rows.last_mut().unwrap();
        if !row.is_empty() && row.len() + 1 + word.len() > wide {
            rows.push(word);
        } else {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(&word);
        }
    }
    rows.retain(|r| !r.is_empty());
    rows
}

/// Runs until the person leaves or the connection ends for good. Returns the reason for the latter.
pub fn run(rx: Receiver<ToWindow>, ui: Arc<Ui>, net: UnboundedSender<ToNet>, look: &Look) -> Result<Option<String>> {
    // Until the machine lets this viewer in, there are only questions in the terminal.
    let offer = loop {
        match rx.recv() {
            Ok(ToWindow::Offer(o)) => break o,
            Ok(ToWindow::End(why)) => return Ok(why),
            Ok(_) => {}
            Err(_) => return Ok(None),
        }
    };
    let mut w = Window::open(offer, look.full, net)?;
    let (mut pictures, start) = (0, Instant::now());
    let mut dirty = true;
    loop {
        let mut e = SDL_Event::default();
        // SAFETY: `e` is valid. Everything that happened is taken at once.
        unsafe {
            let mut some = SDL_WaitEventTimeout(&mut e, 100);
            WAKING.store(false, Relaxed);
            while some {
                dirty |= e.r#type != WAKE.load(Relaxed) && e.r#type != SDL_EVENT_MOUSE_MOTION.0;
                w.event(&e);
                some = SDL_PollEvent(&mut e);
            }
        }
        for m in rx.try_iter() {
            dirty = true;
            if let Some(why) = w.hear(m) {
                return Ok(why);
            }
        }
        if w.leaving {
            let r = w.hands.release();
            w.input(r);
            w.send(ToNet::Close);
            // What was still held is let go before the connection ends.
            let end = Instant::now() + Duration::from_millis(700);
            while let Ok(m) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                if matches!(m, ToWindow::End(_)) {
                    break;
                }
            }
            return Ok(None);
        }
        let fresh = ui.picture.lock().unwrap().take();
        if let Some(f) = fresh {
            w.load(&f)?;
            w.decoding = ui.decoding.load(Relaxed) as f64 / 1000.0;
            w.shown.0 += 1;
            pictures += 1;
            dirty = true;
        }
        if w.notice.as_ref().is_some_and(|n| n.1.elapsed() > Duration::from_secs(6)) {
            w.notice = None;
            dirty = true;
        }
        // The first pictures are often of low quality.
        let save = look.picture.as_ref().filter(|_| pictures > 0 && start.elapsed() > Duration::from_secs(2));
        if std::mem::take(&mut dirty) || save.is_some() {
            w.draw(save)?;
        }
        if save.is_some() {
            if look.stats {
                w.lines(true).iter().for_each(|l| eprintln!("{l}"));
            }
            w.leaving = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mouse_points_where_the_picture_is() {
        // Bars on the left and right.
        let r = fit((2000.0, 900.0), (1920.0, 1080.0));
        assert_eq!(r, (200.0, 0.0, 1600.0, 900.0));
        assert_eq!(place(r, 200.0, 0.0), (0, 0));
        assert_eq!(place(r, 1000.0, 450.0), (32768, 32768));
        assert_eq!(place(r, 1990.0, 900.0), (65535, 65535));
        // Bars above and below.
        assert_eq!(fit((1000.0, 1000.0), (2000.0, 1000.0)), (0.0, 250.0, 1000.0, 500.0));
        assert_eq!(fit((1280.0, 720.0), (640.0, 360.0)), (0.0, 0.0, 1280.0, 720.0));
    }

    #[test]
    fn nothing_stays_held() {
        let mut h = Hands::default();
        assert!(h.key(30, false, false).is_none(), "went down elsewhere");
        assert!(h.key(30, true, true).is_none());
        assert_eq!(h.key(30, true, false).unwrap(), [5, 0, 30, 1]);
        assert_eq!(h.key(30, true, true).unwrap(), [5, 0, 30, 2]);
        assert_eq!(h.button(0, true, None).unwrap(), [3, 0, 1]);
        assert_eq!(h.release().unwrap(), [6]);
        assert!(h.release().is_none() && h.key(30, false, false).is_none() && h.button(0, false, None).is_none());
    }

    #[test]
    fn small_steps_add_up() {
        let mut h = Hands::default();
        assert!(h.moved_by(0.4, -0.4).is_none());
        assert_eq!(h.moved_by(0.7, -0.7).unwrap(), keys::moved_by(1, -1));
        // One notch up.
        assert_eq!(h.wheel(0.0, 1.0).unwrap(), keys::wheel(0, -120));
        assert!(h.wheel(0.0, 0.005).is_none());
    }

    #[test]
    fn long_texts_are_broken() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("caf\u{e9}", 7), ["caf?"]);
        assert!(wrap("", 7).is_empty());
    }
}
