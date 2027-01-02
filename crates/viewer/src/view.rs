//! One machine in the window: its pictures, what is typed and clicked for it, and the controls over it.

use crate::{
    keys,
    link::{self, Fresh, Offer, Stats, ToNet, ToWindow, Ui, Visit, tell},
    paint::clipboard,
    window::{Screen, error},
};
use anyhow::{Result, bail};
use egui::{Align2, Area, Color32, Frame, Id, Margin, Order, Rect, RichText, Stroke, pos2, vec2};
use look::theme::{self, colors};
use sdl3_sys::everything::*;
use std::{
    ffi::CString,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::mpsc::UnboundedSender, task::JoinHandle};
use wire::msg::{Display, ToHost};

/// How long the machine gets to take over the clipboard before the keys that paste it.
const PASTE: Duration = Duration::from_millis(120);
/// How long a message stays.
const READ: Duration = Duration::from_secs(6);
/// The controls before they were drawn: as large as they usually are.
const BAR: egui::Vec2 = vec2(560.0, 46.0);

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

/// What can be done while watching, by a key or in the controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Do {
    Full,
    Capture,
    Display,
    Statistics,
    Attention,
    Leave,
}

fn shortcut(k: SDL_Scancode) -> Option<Do> {
    Some(match k {
        SDL_SCANCODE_F => Do::Full,
        SDL_SCANCODE_G => Do::Capture,
        SDL_SCANCODE_D => Do::Display,
        SDL_SCANCODE_S => Do::Statistics,
        SDL_SCANCODE_Q => Do::Leave,
        // The desktop here keeps Ctrl+Alt+Del for itself.
        SDL_SCANCODE_END => Do::Attention,
        _ => return None,
    })
}

struct Texture {
    raw: *mut SDL_Texture,
    w: i32,
    h: i32,
    planes: usize,
}

pub struct View {
    /// As it was called here before it said its own name.
    pub name: String,
    rx: Receiver<ToWindow>,
    ui: Arc<Ui>,
    net: UnboundedSender<ToNet>,
    task: JoinHandle<()>,
    /// `None` until the machine lets this viewer in.
    offer: Option<Offer>,
    tex: Option<Texture>,
    /// Of the machine's screen.
    size: (u16, u16),
    displays: (Vec<Display>, usize),
    hands: Hands,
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
    pub pictures: u32,
    /// Whether the controls are there, and where.
    bar: bool,
    bar_at: Rect,
    /// What lies over the picture has to be drawn again.
    pub changed: bool,
    pub leaving: bool,
}

impl View {
    /// `visit` finds out whom to visit, which may take a while.
    pub fn open(rt: &Runtime, name: String, visit: impl Future<Output = Result<Visit>> + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let ui = Arc::new(Ui { tx, picture: Mutex::new(None), decoding: AtomicU32::new(0) });
        let (net, up) = tokio::sync::mpsc::unbounded_channel();
        let (u, back) = (ui.clone(), net.clone());
        let task = rt.spawn(async move {
            match visit.await {
                Ok(v) => link::stay(v, up, back, u).await,
                Err(e) => u.end(link::reason(&e)),
            }
        });
        Self {
            name,
            rx,
            ui,
            net,
            task,
            offer: None,
            tex: None,
            size: (16, 9),
            displays: (vec![], 0),
            hands: Hands::default(),
            captured: false,
            clip: String::new(),
            notice: Some(("The controls are at the top edge. Ctrl+Alt+F: full screen. Ctrl+Alt+Q: leave.".into(), Instant::now())),
            away: None,
            stats: Stats::default(),
            decoding: 0.0,
            playing: String::new(),
            show_stats: false,
            shown: (0, Instant::now(), 0.0),
            pictures: 0,
            bar: false,
            bar_at: Rect::NOTHING,
            changed: true,
            leaving: false,
        }
    }

    /// The machine let this viewer in.
    pub fn on(&self) -> bool {
        self.offer.is_some()
    }

    pub fn title(&self) -> &str {
        self.offer.as_ref().map_or(&self.name, |o| &o.name)
    }

    /// Whether the controls are there.
    pub fn controls(&self) -> bool {
        self.bar
    }

    fn may(&self, what: impl Fn(&Offer) -> bool) -> bool {
        self.offer.as_ref().is_some_and(what)
    }

    fn send(&self, m: ToNet) {
        let _ = self.net.send(m);
    }

    /// Input that must arrive.
    fn input(&self, b: Option<Vec<u8>>) {
        if let Some(b) = b.filter(|_| self.may(|o| o.input)) {
            self.send(ToNet::Send(b));
        }
    }

    fn say(&mut self, t: impl Into<String>) {
        self.notice = Some((t.into(), Instant::now()));
        self.changed = true;
    }

    fn at(&self, screen: &Screen, x: f32, y: f32) -> (u16, u16) {
        let (room, d) = screen.room();
        place(fit(room, (self.size.0 as f32, self.size.1 as f32)), x * d, y * d)
    }

    fn capture(&mut self, screen: &Screen, on: bool) {
        self.captured = on;
        self.bar = false;
        self.changed = true;
        // SAFETY: the window is open.
        unsafe { SDL_SetWindowRelativeMouseMode(screen.win, on) };
        screen.grab(on || screen.full);
    }

    /// Lets go of everything, as the keys and the mouse are for something else now.
    pub fn release(&mut self, screen: &Screen) {
        let r = self.hands.release();
        self.input(r);
        if self.captured {
            self.capture(screen, false);
        }
    }

    /// Does something for the person. `false`: it does not apply here.
    pub fn act(&mut self, screen: &mut Screen, what: Do) -> bool {
        match what {
            Do::Full => {
                screen.set_full(!screen.full);
                screen.grab(screen.full || self.captured);
            }
            Do::Capture if self.may(|o| o.input) => {
                self.capture(screen, !self.captured);
                if self.captured {
                    self.say("Ctrl+Alt+G gives the mouse back.");
                }
            }
            Do::Display => {
                let (list, current) = &self.displays;
                if list.len() > 1 {
                    self.send(tell(&ToHost::Display { id: (current + 1) % list.len() }));
                } else {
                    self.say("This machine has one display.");
                }
            }
            Do::Statistics => self.show_stats = !self.show_stats,
            Do::Leave => self.leaving = true,
            Do::Attention if self.may(|o| o.attention) => self.send(tell(&ToHost::Attention)),
            _ => return false,
        }
        self.changed = true;
        true
    }

    /// Hands over the clipboard before the keys that paste it.
    fn paste(&mut self) {
        let text = clipboard();
        if !text.is_empty() && text != self.clip && text.len() < 200_000 {
            self.clip = text.clone();
            self.send(tell(&ToHost::Clip { text }));
            self.send(ToNet::Wait(PASTE));
        }
    }

    /// Shows the controls while the pointer is at the top, and says whether it is on them.
    fn on_bar(&mut self, screen: &Screen, x: f32, y: f32) -> bool {
        // Something that is being dragged on the machine may come along here.
        if self.captured || !self.hands.buttons.is_empty() {
            return false;
        }
        let (p, wide) = (screen.point(x, y), screen.size().x);
        let open = if self.bar { self.bar_at.expand(20.0).contains(p) } else { p.y <= 3.0 && (p.x - wide / 2.0).abs() < wide / 6.0 };
        if open != self.bar {
            (self.bar, self.changed) = (open, true);
            self.bar_at = Rect::from_center_size(pos2(wide / 2.0, BAR.y / 2.0), BAR);
        }
        open
    }

    /// Something that happened in the window. `asked`: a question is open, which gets what is typed.
    /// `false`: it was not for the machine.
    pub fn event(&mut self, screen: &mut Screen, e: &SDL_Event, asked: bool) -> bool {
        // SAFETY: the type says which part of the union is filled in.
        unsafe {
            match SDL_EventType(e.r#type) {
                SDL_EVENT_WINDOW_FOCUS_LOST => {
                    self.release(screen);
                    return false;
                }
                SDL_EVENT_WINDOW_MOUSE_LEAVE => {
                    self.changed |= std::mem::take(&mut self.bar);
                    return false;
                }
                SDL_EVENT_KEY_DOWN | SDL_EVENT_KEY_UP => {
                    let k = e.key;
                    let held = |m: SDL_Keymod| (k.r#mod.0 & m.0) != 0;
                    if k.down && !k.repeat && held(SDL_KMOD_CTRL) && held(SDL_KMOD_ALT)
                        && let Some(what) = shortcut(k.scancode).filter(|d| !asked || matches!(d, Do::Full | Do::Leave))
                        && self.act(screen, what)
                    {
                        // The machine has seen Ctrl and Alt go down.
                        let r = self.hands.release();
                        self.input(r);
                        return true;
                    }
                    if asked {
                        return false;
                    }
                    if k.down && !k.repeat && k.scancode == SDL_SCANCODE_V && self.may(|o| o.clipboard) && held(SDL_KMOD_CTRL) {
                        self.paste();
                    }
                    if let Some(c) = keys::code(k.scancode) {
                        let b = self.hands.key(c, k.down, k.repeat);
                        self.input(b);
                    }
                }
                _ if asked => return false,
                SDL_EVENT_MOUSE_MOTION => {
                    let m = e.motion;
                    if self.on_bar(screen, m.x, m.y) {
                        return false;
                    }
                    if self.may(|o| o.input) {
                        let b = if self.captured { self.hands.moved_by(m.xrel, m.yrel) } else { Some(keys::moved(self.at(screen, m.x, m.y))) };
                        if let Some(b) = b {
                            self.send(ToNet::Fast(b));
                        }
                    }
                }
                SDL_EVENT_MOUSE_BUTTON_DOWN | SDL_EVENT_MOUSE_BUTTON_UP => {
                    let b = e.button;
                    if self.on_bar(screen, b.x, b.y) {
                        return false;
                    }
                    let at = (!self.captured).then(|| self.at(screen, b.x, b.y));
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
                _ => return false,
            }
        }
        true
    }

    /// Takes what came from the network. Whether it is over, and why.
    pub fn hear(&mut self, screen: Option<&Screen>) -> Option<Option<String>> {
        while let Ok(m) = self.rx.try_recv() {
            self.changed = true;
            match m {
                ToWindow::Offer(o) => {
                    if self.offer.is_none() {
                        // It is read from now on.
                        self.notice.iter_mut().for_each(|n| n.1 = Instant::now());
                        (self.shown.0, self.shown.1) = (0, Instant::now());
                    }
                    self.offer = Some(o);
                }
                ToWindow::Control(on) => {
                    if let Some(s) = screen.filter(|_| !on && self.captured) {
                        self.capture(s, false);
                    }
                    self.offer.iter_mut().for_each(|o| o.input = on);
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
                ToWindow::Stats(s) => {
                    self.stats = s;
                    let t = self.shown.1.elapsed().as_secs_f64();
                    self.shown = (0, Instant::now(), self.shown.0 as f64 / t.max(0.001));
                }
                ToWindow::End(why) => return Some(why),
            }
        }
        if self.notice.as_ref().is_some_and(|n| self.offer.is_some() && n.1.elapsed() > READ) {
            (self.notice, self.changed) = (None, true);
        }
        None
    }

    /// Takes the newest picture, if there is one.
    pub fn look(&mut self, screen: &Screen) -> Result<bool> {
        let fresh = self.ui.picture.lock().unwrap().take();
        let Some(f) = fresh else { return Ok(false) };
        self.load(screen, &f)?;
        self.decoding = self.ui.decoding.load(Relaxed) as f64 / 1000.0;
        self.shown.0 += 1;
        self.pictures += 1;
        Ok(true)
    }

    /// Hands a picture to the graphics card.
    fn load(&mut self, screen: &Screen, f: &Fresh) -> Result<()> {
        let p = &f.picture;
        self.size = (f.size.0.min(p.w as u16), f.size.1.min(p.h as u16));
        self.playing = format!("{:?} with {}", f.codec, f.decoder);
        // Without what the encoder added at the edges, which would shine through.
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        // SAFETY: the planes are at least as large as the texture, which was made for this size and format.
        unsafe {
            if self.tex.as_ref().is_none_or(|t| (t.w, t.h, t.planes) != (w, h, p.planes.len())) {
                self.forget();
                let props = SDL_CreateProperties();
                let format = if p.planes.len() == 2 { SDL_PIXELFORMAT_NV12 } else { SDL_PIXELFORMAT_IYUV };
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_COLORSPACE_NUMBER, SDL_COLORSPACE_BT709_LIMITED.0 as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_FORMAT_NUMBER, format.0 as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_ACCESS_NUMBER, SDL_TEXTUREACCESS_STREAMING.0 as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_WIDTH_NUMBER, w as i64);
                SDL_SetNumberProperty(props, SDL_PROP_TEXTURE_CREATE_HEIGHT_NUMBER, h as i64);
                let raw = SDL_CreateTextureWithProperties(screen.ren, props);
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

    /// Lets go of the last picture, whose memory belongs to the window.
    pub fn forget(&mut self) {
        if let Some(t) = self.tex.take() {
            // SAFETY: made by `load`, and gone after this.
            unsafe { SDL_DestroyTexture(t.raw) };
        }
    }

    pub fn draw(&self, screen: &Screen) {
        let Some(t) = &self.tex else { return };
        let (x, y, w, h) = fit(screen.room().0, (self.size.0 as f32, self.size.1 as f32));
        // SAFETY: the window and the texture are there.
        unsafe { SDL_RenderTexture(screen.ren, t.raw, std::ptr::null(), &SDL_FRect { x, y, w, h }) };
    }

    pub fn lines(&self) -> [String; 3] {
        let s = &self.stats;
        [
            format!("{:.0} fps, {}x{}, {}, {:.1} ms each", self.shown.2, self.size.0, self.size.1, self.playing, self.decoding),
            format!("{:.1} Mbps over {}, round trip {:.0} ms, queue {:.0} ms", s.mbps, s.via, s.rtt, s.delay),
            format!("lost {}, repaired {}", s.lost, s.repaired),
        ]
    }

    /// What lies over the picture.
    pub fn over(&mut self, ui: &mut egui::Ui, full: bool, acts: &mut Vec<Do>) {
        let (ctx, all) = (ui.ctx().clone(), ui.max_rect());
        let c = colors(ui);
        if self.bar {
            let r = Area::new(Id::unique("bar")).order(Order::Foreground).pivot(Align2::CENTER_TOP).fixed_pos(all.center_top()).show(&ctx, |ui| {
                Frame::new().fill(c.side).stroke(Stroke::new(1.0, c.line)).corner_radius(egui::CornerRadius { nw: 0, ne: 0, sw: 10, se: 10 }).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                    ui.set_max_width(all.width() - 24.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let mut button = |ui: &mut egui::Ui, text: &str, keys: &str, what: Do| {
                            if ui.button(text).on_hover_text(keys).clicked() {
                                acts.push(what);
                            }
                        };
                        button(ui, if full { "Leave full screen" } else { "Full screen" }, "Ctrl+Alt+F", Do::Full);
                        if self.may(|o| o.input) {
                            button(ui, "Capture mouse", "For games. Ctrl+Alt+G gives it back", Do::Capture);
                        }
                        if self.displays.0.len() > 1 {
                            button(ui, &format!("Display {} of {}", self.displays.1 + 1, self.displays.0.len()), "Show the next one: Ctrl+Alt+D", Do::Display);
                        }
                        if self.may(|o| o.attention) {
                            button(ui, "Ctrl+Alt+Del", "Ctrl+Alt+End", Do::Attention);
                        }
                        button(ui, "Statistics", "Ctrl+Alt+S", Do::Statistics);
                        if theme::primary(ui, "Leave").on_hover_text("Ctrl+Alt+Q").clicked() {
                            acts.push(Do::Leave);
                        }
                    });
                });
            });
            self.bar_at = r.response.rect;
        }
        let card = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
            Frame::new().fill(Color32::from_black_alpha(200)).corner_radius(8).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| add(ui));
        };
        let white = |t: &str| RichText::new(t).color(Color32::WHITE);
        if self.show_stats {
            Area::new(Id::unique("statistics")).order(Order::Middle).interactable(false).fixed_pos(all.min + vec2(10.0, 10.0)).show(&ctx, |ui| card(ui, &mut |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                self.lines().iter().for_each(|l| drop(ui.add(egui::Label::new(white(l).monospace()).extend())));
            }));
        }
        let texts: Vec<&String> = self.away.iter().chain(self.notice.iter().map(|n| &n.0)).collect();
        if !texts.is_empty() {
            Area::new(Id::unique("messages")).order(Order::Middle).interactable(false).pivot(Align2::CENTER_BOTTOM).fixed_pos(all.center_bottom() - vec2(0.0, 18.0)).show(&ctx, |ui| {
                ui.set_max_width((all.width() - 40.0).min(620.0));
                ui.vertical_centered(|ui| texts.iter().for_each(|t| card(ui, &mut |ui| drop(ui.add(egui::Label::new(white(t)).wrap())))));
            });
        }
    }

    /// Says goodbye, or gives up where nobody was met yet. What is returned ends soon.
    pub fn close(mut self, screen: &Screen) -> JoinHandle<()> {
        self.release(screen);
        self.forget();
        if self.on() {
            self.send(ToNet::Close);
        } else {
            self.task.abort();
        }
        self.task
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
}
