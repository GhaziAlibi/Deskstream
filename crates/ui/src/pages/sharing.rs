//! Whether this screen is shared, and who is watching.

use crate::{app::App, jobs::Job, theme::{self, LIVE, strong}};
use client::trust;
use eframe::egui::{self, Align2, Button, Color32, FontId, Mesh, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};

pub fn draw(app: &mut App, ui: &mut Ui) {
    if !app.state.joined {
        theme::title(ui, "Share this screen");
        ui.label("Put this computer on your server. Then you can watch and use it from any browser.");
        ui.add_space(6.0);
        return join(app, ui);
    }
    screen(app, ui);
    ui.add_space(12.0);
    ui.label(strong("Watching now"));
    if app.state.watching.is_empty() {
        theme::small(ui, "Nobody.");
    }
    for w in app.state.watching.clone() {
        theme::card(ui, |ui| {
            let what = if w.guest { "Guest" } else if w.by_login { "Logged in to the server" } else { "Paired browser" };
            let more = format!("{what}, since {}, through {}", trust::ago(w.since), w.page);
            theme::row(ui, &w.fingerprint, &more, |ui| {
                // One that only logged in can come back at any time, so there is nothing to take away.
                if !w.by_login && theme::sure(ui, &w.fingerprint, "Remove", "Really remove?") {
                    let fp = w.fingerprint.clone();
                    app.job(if w.guest { Job::Kick(fp) } else { Job::Unpair(fp) }, "Removing");
                }
            });
        });
    }
    let away: Vec<_> = app.state.places.iter().filter_map(|p| Some((p.page.clone(), p.state.clone()?.err()?))).collect();
    if !away.is_empty() {
        ui.add_space(12.0);
        ui.label(strong("Not reached"));
        for (page, why) in away {
            theme::small(ui, format!("{page}: {why}"));
        }
    }
    // The times above grow.
    ui.ctx().request_repaint_after_secs(30.0);
}

/// Like the page in the browser: a machine is a screen, lit while it is shared.
fn screen(app: &mut App, ui: &mut Ui) {
    let width = ui.available_width().min(520.0);
    let left = ((ui.available_width() - width) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(left);
        let (rect, _) = ui.allocate_exact_size(vec2(width, width * 0.5), Sense::hover());
        let lit = ui.ctx().animate_bool_responsive(ui.scope_id().with("lit"), app.state.shared);
        let p = ui.painter().clone();
        p.rect_filled(rect, 16.0, Color32::from_rgb(0x0a, 0x0c, 0x0d));
        if ui.visuals().dark_mode {
            p.rect_stroke(rect, 16.0, Stroke::new(1.0, Color32::from_rgb(0x34, 0x3c, 0x3f)), StrokeKind::Outside);
        }
        let inner = rect.shrink(7.0);
        p.rect_filled(inner, 9.0, Color32::from_rgb(0x1c, 0x22, 0x24));
        if lit > 0.0 {
            let (a, b) = (Color32::from_rgb(0x12, 0x75, 0x65).gamma_multiply(lit), Color32::from_rgb(0x0a, 0x4d, 0x43).gamma_multiply(lit));
            glow(&p, inner, 9.0, a, b);
        }
        let mid = inner.center();
        let text = Color32::from_rgb(0xe6, 0xe9, 0xe8);
        let name = app.state.name().unwrap_or("This computer").to_string();
        p.text(pos2(mid.x, inner.top() + inner.height() * 0.30), Align2::CENTER_CENTER, name, FontId::new(27.0, theme::bold()), text);

        let words = app.state.words();
        let color = if app.state.shared { Color32::from_rgb(0xd3, 0xef, 0xe8) } else { Color32::from_rgb(0xa9, 0xb4, 0xb6) };
        let g = p.layout_no_wrap(words, FontId::proportional(15.0), color);
        let at = pos2(mid.x + 7.0, inner.top() + inner.height() * 0.49);
        let dot = pos2(at.x - g.size().x / 2.0 - 12.0, at.y);
        if !app.state.watching.is_empty() {
            p.circle_filled(dot, 4.0, LIVE);
        } else if app.state.shared && app.state.online() {
            p.circle_filled(dot, 4.0, Color32::from_rgb(0x7d, 0xf0, 0xcf));
        } else {
            p.circle_stroke(dot, 3.5, Stroke::new(1.5, color));
        }
        p.galley(at - g.size() / 2.0, g, color);

        let on = app.state.shared;
        let b = Button::new(strong(if on { "Stop sharing" } else { "Share this screen" }).color(if on { text } else { Color32::from_rgb(0x0a, 0x4d, 0x43) }))
            .fill(if on { Color32::TRANSPARENT } else { Color32::WHITE })
            .stroke(Stroke::new(1.0, if on { Color32::from_white_alpha(0x60) } else { Color32::WHITE }));
        let place = egui::Rect::from_center_size(pos2(mid.x, inner.top() + inner.height() * 0.73), vec2(170.0, 36.0));
        let ready = app.busy.is_none() && app.state.problem.is_none();
        if ui.add_enabled_ui(ready, |ui| ui.put(place, b)).inner.clicked() {
            if on { app.job(Job::Stop, "Stopping") } else { app.job(Job::Start, "Starting to share") }
        }
    });
}

/// Fills a rounded rectangle from one corner to the other.
fn glow(p: &egui::Painter, rect: egui::Rect, round: f32, from: Color32, to: Color32) {
    let mut edge = vec![];
    egui::epaint::tessellator::path::rounded_rectangle(&mut edge, egui::epaint::RoundedRect::new(rect, round));
    let color = |at: egui::Pos2| {
        let t = ((at.x - rect.left()) / rect.width() * 0.3 + (at.y - rect.top()) / rect.height() * 0.7).clamp(0.0, 1.0);
        from.lerp_to_gamma(to, t)
    };
    let mut m = Mesh::default();
    m.colored_vertex(rect.center(), color(rect.center()));
    for q in &edge {
        m.colored_vertex(*q, color(*q));
    }
    let n = edge.len() as u32;
    (0..n).for_each(|i| m.add_triangle(0, 1 + i, 1 + (i + 1) % n));
    p.add(Shape::mesh(m));
}

/// The form for one more server, or the first.
pub fn join(app: &mut App, ui: &mut Ui) {
    theme::card(ui, |ui| {
        let r = theme::field(ui, "Address of the server", &mut app.typed.address, "203.0.113.5 or stream.example.com", false);
        theme::small(ui, if cfg!(windows) { "Joining also starts sharing this screen." } else { "Joining also starts sharing this screen, now and after every login." });
        ui.collapsing("I have a code from the server", |ui| {
            theme::small(ui, "From `deskstream-server enroll`. Without one, the server says here if it needs a code.");
            theme::field(ui, "Code from the server", &mut app.typed.enroll, "ABCD-EFGH-JKLM", false);
            theme::field(ui, "Key of the server", &mut app.typed.key, "only if it made its own certificate", false);
        });
        let address = app.typed.address.trim().to_string();
        let ready = !address.is_empty() && app.busy.is_none();
        if ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Join").clicked()).inner || ready && theme::entered(ui, &r) {
            match net::parse(&address) {
                Ok((address, _)) if !app.typed.enroll.trim().is_empty() => {
                    let (code, key) = (app.typed.enroll.trim().to_string(), app.typed.key.trim().to_string());
                    app.job(Job::Enroll { address, code, key }, "Joining");
                }
                Ok(_) => app.job(Job::Join(address), "Joining"),
                Err(e) => app.fail(format!("{e:#}")),
            }
        }
        if !app.state.joined {
            theme::small(ui, "Whoever may open this computer can also use its mouse and keyboard. You can change that in Settings.");
        }
    });
}
