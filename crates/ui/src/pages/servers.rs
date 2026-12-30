//! The servers this computer is on, and who may open it through them.

use crate::{app::{App, Dialog, begin}, glyph::Glyph, jobs::Job, theme::{self, Row, colors}};
use client::status::Place;
use eframe::egui::{Button, Context, Frame, Label, RichText, Spinner, Ui};
use std::time::Instant;

/// Beside the title.
pub fn action(app: &mut App, ui: &mut Ui) {
    if theme::primary(ui, "Join another").clicked() {
        app.ask_in(Dialog::Join);
    }
}

pub fn draw(app: &mut App, ui: &mut Ui) {
    if !app.state.joined {
        return super::join_first(app, ui);
    }
    let many = app.state.places.len() > 1;
    if many {
        theme::small(ui, "This computer is online at all of them. While somebody watches through one, the others say it is busy.");
    }
    ui.add_space(4.0);
    for p in app.state.places.clone() {
        let leaving = app.doing(|j| *j == Job::Leave(p.url.clone()));
        ui.push_id(&p.url, |ui| ui.add_enabled_ui(!leaving, |ui| theme::group(ui, |ui| server(app, ui, &p, many))));
    }
    // Where logging in is enough, pairing adds nothing.
    if app.state.places.iter().any(|p| p.login_opens != Some(true)) {
        paired(app, ui);
    }
}

fn server(app: &mut App, ui: &mut Ui, p: &Place, many: bool) {
    let (how, bad) = super::sharing::how(p, app.state.shared);
    let more = p.name.as_ref().map(|n| format!("As {n}. ")).unwrap_or_default() + &how;
    Row::new(&p.page).more(&more).bad(bad).glyph(Glyph::Server).right(190.0).show(ui, |ui| {
        if ui.button("Leave").clicked() {
            let url = p.url.clone();
            let stops = if !many && app.state.shared { " This screen is then no longer shared." } else { "" };
            let text = format!("This computer can no longer be opened through {}.{stops} You can join it again later.", p.page);
            app.sure("Leave this server?", text, "Leave the server", |app| app.job(Job::Leave(url), "Leaving"));
        }
        let idle = !app.doing(|j| matches!(j, Job::Open(_)));
        if ui.add_enabled(idle, Button::new("Open its page")).clicked() {
            app.job(Job::Open(p.url.clone()), "Opening");
        }
    });
    theme::rule(ui);
    // What was chosen, also before it is saved.
    let chosen = [true, false].into_iter().find(|on| app.doing(|j| *j == Job::LoginOpens(p.url.clone(), *on)));
    let mut on = chosen.unwrap_or(p.login_opens == Some(true));
    let r = theme::switch(ui, &mut on, "Logging in there is enough", "Whoever logs in to its page can open this computer, if the server allows that. Otherwise browsers have to be paired");
    if r.changed() && chosen.is_none() {
        app.job(Job::LoginOpens(p.url.clone(), on), "Saving");
    }
    if on {
        return;
    }
    theme::rule(ui);
    Row::new("Let in a browser").more("With a code or a link, which works once").right(150.0).show(ui, |ui| {
        let idle = !app.doing(|j| matches!(j, Job::Offer(_)));
        if ui.add_enabled(idle, Button::new("Pair a browser")).clicked() {
            app.pair(Some(p.url.clone()));
        }
    });
}

/// The same browsers at all servers.
fn paired(app: &mut App, ui: &mut Ui) {
    theme::section(ui, "Paired browsers");
    let mut all = std::mem::take(&mut app.browsers);
    theme::group(ui, |ui| all.draw(ui, |ui| super::nothing(ui, "No browser is paired yet"), |ui, v| super::browser(app, ui, v)));
    app.browsers = all;
    theme::small(ui, "A browser shows its own fingerprint on the page of the server.");
}

/// One more server.
pub fn join(app: &mut App, ctx: &Context) {
    let ((go, stop), left) = theme::dialog(ctx, "join", "Join another server", 420.0, |ui| {
        let enter = super::sharing::form(app, ui);
        app.trouble(ui);
        let ready = super::sharing::can_join(app);
        theme::buttons(ui, |ui| {
            let stop = ui.button("Cancel").clicked();
            let go = ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Join").clicked()).inner || ready && enter;
            if super::sharing::joining(app) {
                ui.add(Spinner::new().size(15.0));
            }
            (go, stop)
        })
    });
    if go {
        super::sharing::join(app);
    }
    if stop || left {
        app.close();
    }
}

/// A code to pair with, until it is used.
pub fn offered(app: &mut App, ctx: &Context) {
    let Some(o) = &app.offered else { return };
    let (mut open, mut copy) = (None, None);
    let ((close, again), left) = theme::dialog(ctx, "offered", "Pair a browser", 420.0, |ui| {
        if let Some(end) = &o.end {
            ui.label(end);
            return theme::buttons(ui, |ui| {
                let close = theme::primary(ui, "Done");
                begin(ui, &close);
                (close.clicked(), ui.button("Another code").clicked())
            });
        }
        ui.label("On the device to watch from, open");
        for s in &o.offer.at {
            if ui.link(&s.page).clicked() {
                open = Some(s.page.clone());
            }
        }
        ui.label("and type this code:");
        let c = colors(ui);
        Frame::new().fill(c.well).stroke((1.0, c.line)).corner_radius(8).inner_margin(12).show(ui, |ui| {
            ui.vertical_centered(|ui| ui.add(Label::new(RichText::new(&o.offer.code).monospace().size(27.0)).selectable(true)));
        });
        ui.label("Or open the link there, which needs no typing:");
        for s in &o.offer.at {
            let name = if o.offer.at.len() > 1 { format!("Copy the link for {}", s.page) } else { "Copy the link".into() };
            if ui.button(name).clicked() {
                copy = Some(s.link.clone());
            }
        }
        if !app.state.shared {
            theme::wrong(ui, "This screen is not shared now, so the code does not work yet.");
        }
        let time = o.until.saturating_duration_since(Instant::now()).as_secs();
        theme::small(ui, format!("Works once, for {}:{:02} more, while this screen is shared. Whoever has it can use it, so keep it private.", time / 60, time % 60));
        theme::buttons(ui, |ui| (ui.button("Close").clicked(), false))
    });
    if let Some(page) = open {
        app.open(&page);
    }
    if let Some(link) = copy {
        app.copy(link);
    }
    if close || again || left {
        app.offered = None;
    }
    if again {
        app.pair(app.pair_at.clone());
    }
}
