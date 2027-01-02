//! Draws egui with the renderer of SDL, and tells it what happens in the window. What was drawn is kept,
//! so that pictures from a machine can be shown under it without making it anew.

use crate::window::Screen;
use egui::{CursorIcon, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, TextureId, Theme, TouchPhase, Ui, ViewportId, epaint, pos2, vec2};
use sdl3_sys::everything::*;
use std::{
    collections::HashMap,
    ffi::{CStr, CString},
    time::{Duration, Instant},
};

/// Parts of a picture are not drawn more often than this.
const FASTEST: Duration = Duration::from_millis(8);

/// Triangles with one texture, ready for SDL.
struct Batch {
    clip: SDL_Rect,
    texture: TextureId,
    vertices: Vec<SDL_Vertex>,
    indices: Vec<i32>,
}

pub struct Paint {
    pub ctx: egui::Context,
    events: Vec<Event>,
    mods: Modifiers,
    focused: bool,
    pointer: Pos2,
    textures: HashMap<TextureId, *mut SDL_Texture>,
    /// No longer needed once the next ones are drawn.
    old: Vec<TextureId>,
    batches: Vec<Batch>,
    cursors: HashMap<i32, *mut SDL_Cursor>,
    cursor: CursorIcon,
    /// Whether SDL turns keys into text.
    typing: bool,
    start: Instant,
    again: Option<Instant>,
}

fn theme() -> Option<Theme> {
    // SAFETY: a plain call.
    match unsafe { SDL_GetSystemTheme() } {
        SDL_SYSTEM_THEME_LIGHT => Some(Theme::Light),
        SDL_SYSTEM_THEME_DARK => Some(Theme::Dark),
        _ => None,
    }
}

fn mods(m: SDL_Keymod) -> Modifiers {
    let held = |k: SDL_Keymod| m.0 & k.0 != 0;
    Modifiers { alt: held(SDL_KMOD_ALT), ctrl: held(SDL_KMOD_CTRL), shift: held(SDL_KMOD_SHIFT), mac_cmd: false, command: held(SDL_KMOD_CTRL) }
}

fn key(k: &SDL_KeyboardEvent) -> Option<egui::Key> {
    let named = |name: *const std::ffi::c_char| {
        // SAFETY: SDL always returns a text.
        let n = unsafe { CStr::from_ptr(name) }.to_str().unwrap_or_default();
        egui::Key::from_name(n.strip_prefix("Keypad ").unwrap_or(n))
    };
    // By its place where the layout has no Latin letters, so that Ctrl+V works there too.
    // SAFETY: plain calls.
    unsafe { named(SDL_GetKeyName(k.key)).or_else(|| named(SDL_GetScancodeName(k.scancode))) }
}

pub fn clipboard() -> String {
    // SAFETY: SDL returns a text that is ours to free.
    unsafe {
        let p = SDL_GetClipboardText();
        if p.is_null() {
            return String::new();
        }
        let t = CStr::from_ptr(p).to_string_lossy().into_owned();
        SDL_free(p.cast());
        t
    }
}

impl Paint {
    pub fn new() -> Self {
        let ctx = egui::Context::default();
        look::theme::set(&ctx, true);
        ctx.options_mut(|o| {
            o.fallback_theme = Theme::Dark;
            o.zoom_with_keyboard = false;
        });
        Self {
            ctx,
            events: vec![],
            mods: Modifiers::NONE,
            focused: true,
            pointer: Pos2::ZERO,
            textures: HashMap::new(),
            old: vec![],
            batches: vec![],
            cursors: HashMap::new(),
            cursor: CursorIcon::Default,
            typing: false,
            start: Instant::now(),
            again: None,
        }
    }

    /// How long until something moves by itself.
    pub fn rest(&self) -> Option<Duration> {
        self.again.map(|t| t.saturating_duration_since(Instant::now()))
    }

    /// Passes on something that happened. Whether it was something to draw for.
    pub fn event(&mut self, e: &SDL_Event, screen: &Screen) -> bool {
        // From the units of the window to those of egui.
        let f = screen.room().1 / screen.scale();
        // SAFETY: the type says which part of the union is filled in, and texts end with a zero.
        unsafe {
            match SDL_EventType(e.r#type) {
                SDL_EVENT_MOUSE_MOTION => {
                    self.pointer = pos2(e.motion.x * f, e.motion.y * f);
                    self.events.push(Event::PointerMoved(self.pointer));
                }
                SDL_EVENT_MOUSE_BUTTON_DOWN | SDL_EVENT_MOUSE_BUTTON_UP => {
                    let button = match e.button.button {
                        1 => PointerButton::Primary,
                        2 => PointerButton::Middle,
                        3 => PointerButton::Secondary,
                        _ => return false,
                    };
                    self.pointer = pos2(e.button.x * f, e.button.y * f);
                    self.events.push(Event::PointerMoved(self.pointer));
                    self.events.push(Event::PointerButton { pos: self.pointer, button, pressed: e.button.down, modifiers: self.mods });
                }
                SDL_EVENT_MOUSE_WHEEL => {
                    let delta = vec2(-e.wheel.x, e.wheel.y);
                    self.events.push(Event::MouseWheel { unit: MouseWheelUnit::Line, delta, phase: TouchPhase::Move, source: MouseWheelSource::Unknown, modifiers: self.mods });
                }
                SDL_EVENT_WINDOW_MOUSE_LEAVE => self.events.push(Event::PointerGone),
                SDL_EVENT_KEY_DOWN | SDL_EVENT_KEY_UP => {
                    self.mods = mods(e.key.r#mod);
                    let Some(k) = key(&e.key) else { return false };
                    let (down, m) = (e.key.down, self.mods);
                    let only = |shift: bool| m.ctrl && !m.alt && m.shift == shift;
                    match k {
                        egui::Key::C if down && only(false) => self.events.push(Event::Copy),
                        egui::Key::X if down && only(false) => self.events.push(Event::Cut),
                        egui::Key::V if down && only(false) => self.events.push(Event::Paste(clipboard())),
                        _ => self.events.push(Event::Key { key: k, physical_key: None, pressed: down, repeat: false, modifiers: m }),
                    }
                }
                SDL_EVENT_TEXT_INPUT => {
                    let t: String = CStr::from_ptr(e.text.text).to_string_lossy().chars().filter(|c| !c.is_control()).collect();
                    if t.is_empty() || self.mods.ctrl && !self.mods.alt {
                        return false;
                    }
                    self.events.push(Event::Text(t));
                }
                SDL_EVENT_WINDOW_FOCUS_GAINED | SDL_EVENT_WINDOW_FOCUS_LOST => {
                    self.focused = e.r#type == SDL_EVENT_WINDOW_FOCUS_GAINED.0;
                    self.mods = Modifiers::NONE;
                    self.events.push(Event::WindowFocused(self.focused));
                }
                SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED | SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED | SDL_EVENT_WINDOW_EXPOSED | SDL_EVENT_SYSTEM_THEME_CHANGED => {}
                _ => return false,
            }
        }
        true
    }

    /// The pointer is on the machine's picture now, so nothing here is under it any more.
    pub fn leave(&mut self) {
        self.events.push(Event::PointerGone);
    }

    /// Lets `add` describe what is to be seen, and prepares it for `draw`.
    pub fn run(&mut self, screen: &Screen, add: impl FnMut(&mut Ui)) {
        let (((w, h), _), scale) = (screen.room(), screen.scale());
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, h) / scale)),
            time: Some(self.start.elapsed().as_secs_f64()),
            max_texture_side: Some(screen.largest_texture()),
            events: std::mem::take(&mut self.events),
            focused: self.focused,
            system_theme: theme(),
            ..Default::default()
        };
        input.viewports.entry(ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
        let mut out = self.ctx.run_ui(input, add);
        for id in self.old.drain(..) {
            if let Some(t) = self.textures.remove(&id) {
                // SAFETY: nothing that is drawn from now on uses it.
                unsafe { SDL_DestroyTexture(t) };
            }
        }
        for (id, parts) in out.textures_delta.set.drain() {
            for p in parts {
                let epaint::ImageData::Color(i) = &p.image;
                self.load(screen, id, i, p.pos);
            }
        }
        self.old.extend(out.textures_delta.free.drain());
        self.batches = self.ctx.tessellate(out.shapes, out.pixels_per_point).into_iter().filter_map(|p| batch(p, scale)).collect();
        let delay = out.viewport_output.get(&ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        self.again = Instant::now().checked_add(delay.max(FASTEST)).filter(|_| delay < Duration::from_secs(3600));
        for c in out.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = c
                && let Ok(t) = CString::new(t)
            {
                // SAFETY: SDL copies the text.
                unsafe { SDL_SetClipboardText(t.as_ptr()) };
            }
        }
        self.point(out.platform_output.cursor_icon);
        self.listen(screen, out.platform_output.ime.map(|i| i.cursor_rect), scale);
    }

    fn load(&mut self, screen: &Screen, id: TextureId, i: &egui::ColorImage, at: Option<[usize; 2]>) {
        let [w, h] = i.resolution().map(|v| v as i32);
        // SAFETY: the pixels are as many as the size says, and SDL copies them.
        unsafe {
            if at.is_none() {
                let t = SDL_CreateTexture(screen.ren, SDL_PIXELFORMAT_RGBA32, SDL_TEXTUREACCESS_STATIC, w, h);
                if t.is_null() {
                    return eprintln!("cannot draw: {}", crate::window::error());
                }
                SDL_SetTextureBlendMode(t, SDL_BLENDMODE_BLEND_PREMULTIPLIED);
                SDL_SetTextureScaleMode(t, SDL_SCALEMODE_LINEAR);
                if let Some(old) = self.textures.insert(id, t) {
                    SDL_DestroyTexture(old);
                }
            }
            let Some(t) = self.textures.get(&id) else { return };
            let [x, y] = at.unwrap_or_default().map(|v| v as i32);
            SDL_UpdateTexture(*t, &SDL_Rect { x, y, w, h }, i.pixels().as_ptr().cast(), w * 4);
        }
    }

    /// The graphics card has forgotten everything.
    pub fn lost(&mut self, screen: &Screen) {
        let letters = self.ctx.fonts(|f| f.image());
        self.load(screen, TextureId::default(), &letters, None);
    }

    fn point(&mut self, icon: CursorIcon) {
        if icon == self.cursor {
            return;
        }
        self.cursor = icon;
        let kind = match icon {
            CursorIcon::Text => SDL_SYSTEM_CURSOR_TEXT,
            CursorIcon::PointingHand => SDL_SYSTEM_CURSOR_POINTER,
            CursorIcon::NotAllowed | CursorIcon::NoDrop => SDL_SYSTEM_CURSOR_NOT_ALLOWED,
            _ => SDL_SYSTEM_CURSOR_DEFAULT,
        };
        // SAFETY: plain calls. Without a cursor, SDL draws the last one again.
        unsafe { SDL_SetCursor(*self.cursors.entry(kind.0 as i32).or_insert_with(|| SDL_CreateSystemCursor(kind))) };
    }

    /// Keys become text only while there is a field for it.
    fn listen(&mut self, screen: &Screen, at: Option<Rect>, scale: f32) {
        // SAFETY: the window is open.
        unsafe {
            if let Some(r) = at {
                let f = scale / screen.room().1;
                let r = SDL_Rect { x: (r.min.x * f) as i32, y: (r.min.y * f) as i32, w: (r.width() * f).max(1.0) as i32, h: (r.height() * f).max(1.0) as i32 };
                SDL_SetTextInputArea(screen.win, &r, 0);
            }
            // On the way from one field to the next, none of them wants text for a moment.
            let typing = at.is_some() || self.typing && self.ctx.memory(|m| m.focused()).is_some();
            if typing != self.typing {
                self.typing = typing;
                if self.typing { SDL_StartTextInput(screen.win) } else { SDL_StopTextInput(screen.win) };
            }
        }
    }

    /// Over whatever is there already.
    pub fn draw(&self, screen: &Screen) {
        // SAFETY: the textures are alive, and indices are within the vertices, as egui made both.
        unsafe {
            for b in &self.batches {
                let Some(t) = self.textures.get(&b.texture) else { continue };
                SDL_SetRenderClipRect(screen.ren, &b.clip);
                SDL_RenderGeometry(screen.ren, *t, b.vertices.as_ptr(), b.vertices.len() as i32, b.indices.as_ptr(), b.indices.len() as i32);
            }
            SDL_SetRenderClipRect(screen.ren, std::ptr::null());
        }
    }

    /// Before the window closes, as the textures belong to it.
    pub fn close(&mut self) {
        self.batches.clear();
        // SAFETY: each was made here, and is gone after this.
        unsafe {
            self.textures.drain().for_each(|(_, t)| SDL_DestroyTexture(t));
            self.cursors.drain().for_each(|(_, c)| SDL_DestroyCursor(c));
        }
    }
}

fn batch(p: epaint::ClippedPrimitive, scale: f32) -> Option<Batch> {
    let epaint::Primitive::Mesh(m) = p.primitive else { return None };
    let c = p.clip_rect;
    let (x, y) = ((c.min.x * scale).round().max(0.0), (c.min.y * scale).round().max(0.0));
    let (w, h) = ((c.max.x * scale).round().min(65535.0) - x, (c.max.y * scale).round().min(65535.0) - y);
    if m.indices.is_empty() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let part = |v: u8| v as f32 / 255.0;
    Some(Batch {
        clip: SDL_Rect { x: x as i32, y: y as i32, w: w as i32, h: h as i32 },
        texture: m.texture_id,
        vertices: m.vertices.iter().map(|v| SDL_Vertex {
            position: SDL_FPoint { x: v.pos.x * scale, y: v.pos.y * scale },
            color: SDL_FColor { r: part(v.color.r()), g: part(v.color.g()), b: part(v.color.b()), a: part(v.color.a()) },
            tex_coord: SDL_FPoint { x: v.uv.x, y: v.uv.y },
        }).collect(),
        indices: m.indices.into_iter().map(|i| i as i32).collect(),
    })
}
