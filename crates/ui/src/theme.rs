//! The colours and shapes of the page in `web/`, and the few controls that egui does not have.

use eframe::egui::{
    self, Align, Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Layout, Margin, Rect, Response, RichText, Role, Sense, Shadow, Stroke,
    StrokeKind, TextEdit, TextStyle, Theme, Ui, UiBuilder, WidgetInfo, vec2,
};
use std::sync::Arc;

pub struct Colors {
    pub bg: Color32,
    pub fg: Color32,
    pub dim: Color32,
    pub line: Color32,
    pub card: Color32,
    pub edge: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub bad: Color32,
}

const fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const LIGHT: Colors = Colors {
    bg: c(0xf3f4f2), fg: c(0x1b2023), dim: c(0x5a6468), line: c(0xcfd4d2), card: c(0xffffff), edge: c(0x87918f), accent: c(0x0b6b5d), on_accent: c(0xffffff), bad: c(0xa8321d),
};
const DARK: Colors = Colors {
    bg: c(0x15181a), fg: c(0xe6e9e8), dim: c(0x98a3a6), line: c(0x30373a), card: c(0x1d2224), edge: c(0x626e72), accent: c(0x4fc3ae), on_accent: c(0x10201d), bad: c(0xff9d8a),
};
/// The red dot of something that is being watched.
pub const LIVE: Color32 = c(0xe5604a);

pub fn colors(ui: &Ui) -> &'static Colors {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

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
                (TextStyle::Small, FontId::new(12.5, body.clone())),
                (TextStyle::Body, FontId::new(14.5, body.clone())),
                (TextStyle::Button, FontId::new(14.5, body)),
                (TextStyle::Heading, FontId::new(22.0, bold())),
                (TextStyle::Monospace, FontId::new(13.5, FontFamily::Monospace)),
            ].into();
            s.spacing.item_spacing = vec2(8.0, 8.0);
            s.spacing.button_padding = vec2(14.0, 7.0);
            s.spacing.interact_size = vec2(40.0, 32.0);
            s.spacing.combo_width = 150.0;
            s.spacing.slider_width = 150.0;
            let v = &mut s.visuals;
            (v.panel_fill, v.window_fill, v.extreme_bg_color, v.faint_bg_color) = (c.bg, c.card, c.card, c.card);
            v.window_stroke = Stroke::new(1.0, c.line);
            v.popup_shadow = Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(60) };
            v.weak_text_color = Some(c.dim);
            v.hyperlink_color = c.accent;
            v.error_fg_color = c.bad;
            v.selection.bg_fill = c.accent.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, c.fg);
            v.slider_trailing_fill = true;
            let r = CornerRadius::same(8);
            (v.menu_corner_radius, v.window_corner_radius) = (r, CornerRadius::same(12));
            let w = &mut v.widgets;
            for (w, edge, text) in [
                (&mut w.noninteractive, c.line, c.fg), (&mut w.inactive, c.line, c.fg), (&mut w.hovered, c.accent, c.fg), (&mut w.active, c.accent, c.fg), (&mut w.open, c.accent, c.fg),
            ] {
                (w.corner_radius, w.expansion) = (r, 0.0);
                w.bg_stroke = Stroke::new(1.0, edge);
                w.fg_stroke = Stroke::new(1.0, text);
                (w.weak_bg_fill, w.bg_fill) = (c.card, c.line);
            }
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

pub fn title(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).heading());
    ui.add_space(4.0);
}

pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold())
}

pub fn small(ui: &mut Ui, text: impl Into<String>) -> Response {
    let dim = colors(ui).dim;
    ui.label(RichText::new(text).size(13.0).color(dim))
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let c = colors(ui);
    let r = Frame::new().fill(c.card).stroke(Stroke::new(1.0, c.line)).corner_radius(12).inner_margin(Margin::same(16)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        add(ui)
    });
    ui.add_space(6.0);
    r.inner
}

pub fn primary(ui: &mut Ui, text: &str) -> Response {
    let c = colors(ui);
    ui.add(Button::new(strong(text).color(c.on_accent)).fill(c.accent).stroke(Stroke::new(1.0, c.accent)))
}

/// A button that has to be clicked twice, for what cannot be undone. `true`: it was.
pub fn sure(ui: &mut Ui, id: impl egui::AsIdSalt, text: &str, really: &str) -> bool {
    let id = ui.scope_id().with(id);
    let now = ui.input(|i| i.time);
    let asked = ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|t| now - t < 4.0);
    let bad = colors(ui).bad;
    let b = ui.button(if asked { strong(really).color(bad) } else { RichText::new(text) });
    if asked {
        ui.ctx().request_repaint_after_secs(1.0);
    }
    if b.clicked() {
        if asked {
            ui.data_mut(|d| d.remove::<f64>(id));
            return true;
        }
        ui.data_mut(|d| d.insert_temp(id, now));
    }
    false
}

/// A line with a switch at its end. Clicking the words works too.
pub fn switch(ui: &mut Ui, on: &mut bool, text: &str, more: &str) -> Response {
    let c = colors(ui);
    let id = ui.next_auto_id().with(text);
    let line = ui.scope(|ui| {
        // Or selecting the words would take the click.
        ui.style_mut().interaction.selectable_labels = false;
        row(ui, text, more, |ui| ui.allocate_exact_size(vec2(40.0, 22.0), Sense::hover()).0)
    });
    let mut r = ui.interact(line.response.rect, id, Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let (rect, on) = (line.inner, *on);
    let t = ui.ctx().animate_bool_responsive(id, on);
    let p = ui.painter();
    p.rect(rect, 11.0, if on { c.accent } else { c.card }, Stroke::new(1.5, if on || r.hovered() { c.accent } else { c.edge }), StrokeKind::Inside);
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    p.circle_filled(egui::pos2(x, rect.center().y), 7.0, if on { c.on_accent } else { c.edge });
    if r.has_focus() {
        p.rect_stroke(rect.expand(3.0), 14.0, Stroke::new(2.0, c.accent), StrokeKind::Outside);
    }
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), on, text));
    r
}

/// Words on the left, with an explanation under them, and something on the right.
pub fn row<R>(ui: &mut Ui, text: &str, more: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    const RIGHT: f32 = 210.0;
    let (full, dim) = (ui.available_width(), colors(ui).dim);
    let width = (full - RIGHT).max(160.0);
    // Measured first, so that both sides can be centred on the same line.
    let height = |text: &str, size: f32| ui.painter().layout(text.into(), FontId::proportional(size), dim, width).size().y;
    let words = height(text, 14.5) + if more.is_empty() { 0.0 } else { 1.0 + height(more, 13.0) };
    let (rect, _) = ui.allocate_exact_size(vec2(full, words.max(32.0)), Sense::hover());
    let left = Rect::from_min_size(egui::pos2(rect.left(), rect.center().y - words / 2.0), vec2(width, words));
    ui.scope_builder(UiBuilder::new().max_rect(left).layout(Layout::top_down(Align::Min)), |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(text);
        if !more.is_empty() {
            small(ui, more);
        }
    });
    let right = rect.with_min_x(left.right());
    ui.scope_builder(UiBuilder::new().max_rect(right).layout(Layout::right_to_left(Align::Center)), add).inner
}

/// A field with its name above, for a line of text.
pub fn field(ui: &mut Ui, name: &str, text: &mut String, hint: &str, secret: bool) -> Response {
    let l = ui.label(strong(name));
    let edge = colors(ui).edge;
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.bg_stroke.color = edge;
        ui.add(TextEdit::singleline(text).hint_text(hint).password(secret).margin(Margin::symmetric(10, 7)).desired_width(300.0))
    })
    .inner
    .labelled_by(l.id)
}

/// Enter in a field that has just been left.
pub fn entered(ui: &Ui, r: &Response) -> bool {
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

pub fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, colors(ui).line);
}
