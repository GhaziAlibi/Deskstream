//! The colours of the page in `web/` in the shape of a desktop program, and the few controls that egui does
//! not have.

use crate::glyph::{self, Glyph};
use eframe::egui::{
    self, Align, Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Id, Label, Layout, Margin, Rect, Response, RichText, Role, Sense, Shadow, Stroke,
    StrokeKind, TextEdit, TextStyle, Theme, Ui, UiBuilder, WidgetInfo, vec2,
};
use std::sync::Arc;

pub struct Colors {
    /// Behind the content, the menu beside it, groups of settings, and fields.
    pub bg: Color32,
    pub side: Color32,
    pub card: Color32,
    pub well: Color32,
    pub fg: Color32,
    pub dim: Color32,
    pub line: Color32,
    pub edge: Color32,
    /// Buttons, as they are, under the pointer, and pressed.
    pub button: Color32,
    pub over: Color32,
    pub down: Color32,
    /// The page that is open, in the menu.
    pub here: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub bad: Color32,
    pub on_bad: Color32,
}

const fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const LIGHT: Colors = Colors {
    bg: c(0xf5f6f5), side: c(0xe8ebe9), card: c(0xffffff), well: c(0xffffff), fg: c(0x1b2023), dim: c(0x5a6468), line: c(0xdde1df), edge: c(0x87918f),
    button: c(0xfbfcfb), over: c(0xeef1ef), down: c(0xdfe4e1), here: c(0xd3dad6), accent: c(0x0b6b5d), on_accent: c(0xffffff), bad: c(0xa8321d), on_bad: c(0xffffff),
};
const DARK: Colors = Colors {
    bg: c(0x1b1f21), side: c(0x15181a), card: c(0x23282a), well: c(0x15181a), fg: c(0xe6e9e8), dim: c(0x9ca7aa), line: c(0x31383b), edge: c(0x667276),
    button: c(0x2f3639), over: c(0x3a4346), down: c(0x272d30), here: c(0x2c3336), accent: c(0x4fc3ae), on_accent: c(0x10201d), bad: c(0xff9d8a), on_bad: c(0x2b0f09),
};
/// The red dot of something that is being watched.
pub const LIVE: Color32 = c(0xe5604a);

pub fn colors(ui: &Ui) -> &'static Colors {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

const BODY: f32 = 14.0;
const SMALL: f32 = 12.5;

/// The widest a page gets, so that its lines can still be read.
pub const PAGE: f32 = 680.0;

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// `own`: with the font of this desktop.
pub fn set(ctx: &Context, own: bool) {
    ctx.set_fonts(fonts(own));
    for (theme, c) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        ctx.style_mut_of(theme, |s| {
            let body = FontFamily::Proportional;
            s.text_styles = [
                (TextStyle::Small, FontId::new(SMALL, body.clone())),
                (TextStyle::Body, FontId::new(BODY, body.clone())),
                (TextStyle::Button, FontId::new(BODY, body)),
                (TextStyle::Heading, FontId::new(17.0, bold())),
                (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
            ].into();
            s.spacing.item_spacing = vec2(8.0, 8.0);
            s.spacing.button_padding = vec2(12.0, 5.0);
            s.spacing.interact_size = vec2(40.0, 30.0);
            s.spacing.combo_width = 150.0;
            s.spacing.slider_width = 150.0;
            let v = &mut s.visuals;
            (v.panel_fill, v.window_fill, v.extreme_bg_color, v.faint_bg_color) = (c.bg, c.card, c.well, c.card);
            v.window_stroke = Stroke::new(1.0, c.line);
            v.popup_shadow = Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(60) };
            v.weak_text_color = Some(c.dim);
            v.hyperlink_color = c.accent;
            v.error_fg_color = c.bad;
            v.selection.bg_fill = c.accent.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, c.fg);
            v.slider_trailing_fill = true;
            let r = CornerRadius::same(6);
            (v.menu_corner_radius, v.window_corner_radius) = (r, CornerRadius::same(12));
            let w = &mut v.widgets;
            for (w, edge, fill) in [
                (&mut w.noninteractive, c.line, c.card), (&mut w.inactive, c.button.lerp_to_gamma(c.edge, 0.35), c.button), (&mut w.hovered, c.edge, c.over), (&mut w.active, c.accent, c.down), (&mut w.open, c.edge, c.down),
            ] {
                (w.corner_radius, w.expansion) = (r, 0.0);
                w.bg_stroke = Stroke::new(1.0, edge);
                w.fg_stroke = Stroke::new(1.0, c.fg);
                (w.weak_bg_fill, w.bg_fill) = (fill, c.line);
            }
            // The words of a program are not a text to select. Where they are, the label says so.
            s.interaction.selectable_labels = false;
            s.animation_time = 0.14;
        });
    }
}

/// Light or dark like the rest of the desktop, also when that changes. The window library tells on Windows,
/// but not on Linux, where the portal knows. Without a portal it stays dark.
#[cfg(target_os = "linux")]
pub fn follow(ctx: &Context) {
    use eframe::egui::ThemePreference;
    use zbus::{blocking::{Connection, Proxy}, zvariant::OwnedValue};
    const OF: (&str, &str) = ("org.freedesktop.appearance", "color-scheme");
    let ctx = ctx.clone();
    let set = move |v: OwnedValue| {
        if let Ok(n) = u32::try_from(v) {
            ctx.set_theme(if n == 1 { ThemePreference::Dark } else { ThemePreference::Light });
            ctx.request_repaint();
        }
    };
    let watch = move || -> zbus::Result<()> {
        let bus = Connection::session()?;
        let portal = Proxy::new(&bus, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings")?;
        let changes = portal.receive_signal("SettingChanged")?;
        set(portal.call("ReadOne", &OF)?);
        for m in changes {
            let (space, key, value): (String, String, OwnedValue) = m.body().deserialize()?;
            if (space.as_str(), key.as_str()) == OF {
                set(value);
            }
        }
        Ok(())
    };
    std::thread::spawn(move || {
        if let Err(e) = watch() {
            eprintln!("cannot follow light and dark: {e}");
        }
    });
}

/// The font of this desktop, before those that come with egui, which have more signs.
fn fonts(own: bool) -> FontDefinitions {
    let mut f = FontDefinitions::default();
    let rest = f.families[&FontFamily::Proportional].clone();
    for (weight, family) in [("regular", FontFamily::Proportional), ("semibold", bold())] {
        let mut list = rest.clone();
        if let Some(d) = system_font(weight).filter(|_| own) {
            f.font_data.insert(weight.into(), Arc::new(d));
            list.insert(0, weight.into());
        }
        f.families.insert(family, list);
    }
    f
}

fn system_font(weight: &str) -> Option<FontData> {
    #[cfg(windows)]
    let (file, index) = {
        let name = if weight == "regular" { "segoeui.ttf" } else { "seguisb.ttf" };
        (std::path::Path::new(&std::env::var_os("WINDIR")?).join("Fonts").join(name), 0)
    };
    #[cfg(not(windows))]
    let (file, index) = {
        let out = std::process::Command::new("fc-match").args(["-f", "%{file}\n%{index}\n%{variable}", &format!("system-ui:{weight}")]).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let mut l = text.lines();
        let (file, index) = (l.next()?.to_string(), l.next()?.parse::<u32>().ok()?);
        // All weights in one file would need the right one picked from it.
        if l.next() == Some("True") || !(file.ends_with(".ttf") || file.ends_with(".otf") || file.ends_with(".ttc")) || index > 0xffff {
            return None;
        }
        (file, index)
    };
    Some(FontData { index, ..FontData::from_owned(std::fs::read(file).ok()?) })
}

pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold())
}

pub fn small(ui: &mut Ui, text: impl Into<String>) -> Response {
    let dim = colors(ui).dim;
    ui.label(RichText::new(text).size(SMALL).color(dim))
}

pub fn wrong(ui: &mut Ui, text: impl Into<String>) -> Response {
    let bad = colors(ui).bad;
    ui.add(Label::new(RichText::new(text).color(bad)).selectable(true).wrap())
}

/// Above a group.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(12.0);
    ui.label(strong(text));
}

/// Lines that belong together. `line` separates them.
pub fn group<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let c = colors(ui);
    let r = Frame::new().fill(c.card).stroke(Stroke::new(1.0, c.line)).corner_radius(9).inner_margin(Margin::symmetric(14, 0)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui)
    });
    r.inner
}

/// Text or fields in a group, which need more room than a line.
pub fn block<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new().inner_margin(Margin::symmetric(0, 12)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        add(ui)
    }).inner
}

pub fn primary(ui: &mut Ui, text: &str) -> Response {
    let c = colors(ui);
    filled(ui, text, c.accent, c.on_accent)
}

/// Does what cannot be undone.
pub fn danger(ui: &mut Ui, text: &str) -> Response {
    let c = colors(ui);
    filled(ui, text, c.bad, c.on_bad)
}

fn filled(ui: &mut Ui, text: &str, fill: Color32, on: Color32) -> Response {
    let (c, dark) = (colors(ui), ui.visuals().dark_mode);
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        let to = if dark { Color32::WHITE } else { Color32::BLACK };
        for (w, t, edge) in [(&mut w.inactive, 0.0, fill), (&mut w.hovered, 0.12, fill), (&mut w.active, 0.2, c.fg)] {
            w.weak_bg_fill = fill.lerp_to_gamma(to, t);
            w.bg_stroke = Stroke::new(1.0, if edge == fill { w.weak_bg_fill } else { edge });
        }
        ui.add(Button::new(RichText::new(text).color(on)))
    }).inner
}

/// A button that is only a sign. `name` is what it says when the pointer rests on it.
pub fn sign(ui: &mut Ui, what: Glyph, name: &str, bad: bool) -> Response {
    let c = colors(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), name));
    let hot = r.hovered() || r.has_focus();
    let p = ui.painter();
    if hot {
        p.rect_filled(rect, 6.0, if r.is_pointer_button_down_on() { c.down } else { c.over });
    }
    glyph::draw(p, what, rect.center(), 17.0, match (hot, bad) {
        (true, true) => c.bad,
        (true, false) => c.fg,
        _ => c.dim,
    });
    ring(ui, &r, rect, 6.0);
    r.on_hover_text(name)
}

/// Around what has the keyboard.
pub fn ring(ui: &Ui, r: &Response, rect: Rect, round: f32) {
    if r.has_focus() {
        ui.painter().rect_stroke(rect, round, Stroke::new(1.5, colors(ui).accent), StrokeKind::Inside);
    }
}

/// A line with a switch at its end. Clicking the words works too.
pub fn switch(ui: &mut Ui, on: &mut bool, text: &str, more: &str) -> Response {
    let c = colors(ui);
    let id = ui.next_auto_id().with(text);
    let line = ui.scope(|ui| Row::new(text).more(more).right(52.0).show(ui, |ui| ui.allocate_exact_size(vec2(36.0, 20.0), Sense::hover()).0));
    let mut r = ui.interact(line.response.rect, id, Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let (rect, on) = (line.inner, *on);
    let t = ui.ctx().animate_bool_responsive(id, on);
    let p = ui.painter();
    let off = if r.hovered() { c.over } else { c.button };
    let edge = c.edge.lerp_to_gamma(c.accent, t);
    p.rect(rect, 10.0, off.lerp_to_gamma(c.accent, t), Stroke::new(1.0, edge), StrokeKind::Inside);
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    p.circle_filled(egui::pos2(x, rect.center().y), 6.5, c.dim.lerp_to_gamma(c.on_accent, t));
    if r.has_focus() {
        p.rect_stroke(rect.expand(3.0), 13.0, Stroke::new(1.5, c.accent), StrokeKind::Inside);
    }
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), on, text));
    r
}

/// A line of a group: words on the left, with an explanation under them, and something on the right.
pub struct Row<'a> {
    text: &'a str,
    more: &'a str,
    glyph: Option<Glyph>,
    right: f32,
    bad: bool,
    one: bool,
}

impl<'a> Row<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, more: "", glyph: None, right: 210.0, bad: false, one: false }
    }

    pub fn more(self, more: &'a str) -> Self {
        Self { more, ..self }
    }

    pub fn glyph(self, glyph: Glyph) -> Self {
        Self { glyph: Some(glyph), ..self }
    }

    /// How much room there is on the right.
    pub fn right(self, right: f32) -> Self {
        Self { right, ..self }
    }

    /// The explanation says what is wrong.
    pub fn bad(self, bad: bool) -> Self {
        Self { bad, ..self }
    }

    /// In a `List`, where every line is as high as the others. What does not fit is cut off.
    pub fn one(self) -> Self {
        Self { one: true, ..self }
    }

    /// With one field or menu on the right, which a screen reader then calls by the words on the left.
    pub fn control(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> Response) -> Response {
        let (r, words) = self.both(ui, add);
        r.labelled_by(words)
    }

    pub fn show<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
        self.both(ui, add).0
    }

    /// Also returns which widget the words are.
    fn both<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> (R, Id) {
        let c = colors(ui);
        let (full, before) = (ui.available_width(), if self.glyph.is_some() { 32.0 } else { 0.0 });
        let width = (full - before - self.right).max(140.0);
        // Measured first, so that both sides can be centred on the same line.
        let height = |text: &str, size: f32| ui.painter().layout(text.into(), FontId::proportional(size), c.dim, if self.one { f32::INFINITY } else { width }).size().y;
        let words = height(self.text, BODY) + if self.more.is_empty() { 0.0 } else { 1.0 + height(self.more, SMALL) };
        let (rect, _) = ui.allocate_exact_size(vec2(full, if self.one { crate::list::HEIGHT } else { (words + 16.0).max(44.0) }), Sense::hover());
        if let Some(g) = self.glyph {
            glyph::draw(ui.painter(), g, egui::pos2(rect.left() + 10.0, rect.center().y), 20.0, c.dim);
        }
        let left = Rect::from_min_size(egui::pos2(rect.left() + before, rect.center().y - words / 2.0), vec2(width, words));
        let words = within(ui, "words", left, Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let say = |ui: &mut Ui, text: RichText| {
                let l = Label::new(text);
                ui.add(if self.one { l.truncate() } else { l.wrap() }).id
            };
            let words = say(ui, RichText::new(self.text));
            if !self.more.is_empty() {
                say(ui, RichText::new(self.more).size(SMALL).color(if self.bad { c.bad } else { c.dim }));
            }
            words
        });
        let right = rect.with_min_x(left.right());
        (within(ui, "right", right, Layout::right_to_left(Align::Center), add), words)
    }
}

/// In a place that was taken before, which stays as large as it is whatever is put there.
pub fn within<R>(ui: &mut Ui, id: &str, rect: Rect, layout: Layout, add: impl FnOnce(&mut Ui) -> R) -> R {
    add(&mut ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect).layout(layout)))
}

/// A field with its name above, for a line of text.
pub fn field(ui: &mut Ui, name: &str, text: &mut String, hint: &str, secret: bool) -> Response {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let l = small(ui, name);
        input(ui, text, hint, secret, ui.available_width().min(440.0)).labelled_by(l.id)
    }).inner
}

/// Without a name. The caller says what it is for.
pub fn input(ui: &mut Ui, text: &mut String, hint: &str, secret: bool, width: f32) -> Response {
    let c = colors(ui);
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.bg_stroke.color = c.edge;
        ui.visuals_mut().selection.stroke = Stroke::new(1.5, c.accent);
        ui.add(TextEdit::singleline(text).hint_text(RichText::new(hint).color(c.dim)).password(secret).margin(Margin::symmetric(9, 6)).desired_width(width))
    }).inner
}

/// Enter in a field that has just been left.
pub fn entered(ui: &Ui, r: &Response) -> bool {
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

pub fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, colors(ui).line);
}

/// The same without taking any room.
pub fn rule_at_top(ui: &Ui) {
    let r = ui.max_rect();
    ui.painter().rect_filled(r.with_max_y(r.top() + 1.0), 0.0, colors(ui).line);
}

/// Text of a program, as in a terminal, which scrolls by itself.
pub fn terminal(ui: &mut Ui, text: &str, height: f32) {
    let c = colors(ui);
    Frame::new().fill(c.well).stroke(Stroke::new(1.0, c.line)).corner_radius(6).inner_margin(Margin { left: 12, right: 4, top: 8, bottom: 8 }).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("terminal").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).stick_to_bottom(true).show(ui, |ui| {
            ui.add(Label::new(RichText::new(text).monospace().size(SMALL)).selectable(true).wrap());
        });
    });
}

/// A window over this one. The second value: Escape was pressed. A click beside it does nothing, as what
/// was typed or shown would be lost.
pub fn dialog<R>(ctx: &Context, id: &str, title: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> (R, bool) {
    let c = if ctx.global_style().visuals.dark_mode { &DARK } else { &LIGHT };
    let frame = Frame::new().fill(c.bg).stroke(Stroke::new(1.0, c.line)).corner_radius(11).inner_margin(Margin::same(20))
        .shadow(Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(90) });
    let r = egui::Modal::new(egui::Id::unique(id)).backdrop_color(Color32::from_black_alpha(110)).frame(frame).show(ctx, |ui| {
        ui.set_width(width.min(ctx.content_rect().width() - 80.0));
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(strong(title).size(16.0));
        add(ui)
    });
    let left = r.is_top_modal && !r.any_popup_open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    (r.inner, left)
}

/// The buttons at the end of a dialog, from the right.
pub fn buttons<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(6.0);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 30.0), Layout::right_to_left(Align::Center), add).inner
}
