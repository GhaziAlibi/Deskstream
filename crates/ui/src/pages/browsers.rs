//! Which browsers may open this computer.

use crate::{app::{App, Dialog, begin}, glyph::Glyph, jobs::Job, theme::{self, Row, colors}};
use client::{status::Paired, trust};
use eframe::egui::{Align, Button, Context, Frame, Label, Layout, RichText, Spinner, Ui};
use std::time::Instant;

/// Beside the title.
pub fn action(app: &mut App, ui: &mut Ui) {
    let idle = !app.doing(|j| matches!(j, Job::Offer(_)));
    if ui.add_enabled_ui(idle, |ui| theme::primary(ui, "Pair a browser").clicked()).inner {
        app.job(Job::Offer(app.pair_at.clone()), "Making a code");
    }
    super::servers::which(ui, "pair", &app.state.places, &mut app.pair_at, Some("On all servers"));
}

pub fn draw(app: &mut App, ui: &mut Ui) {
    if !app.state.joined {
        return super::join_first(app, ui);
    }
    theme::section(ui, "Paired");
    let mut all = std::mem::take(&mut app.browsers);
    theme::group(ui, |ui| all.draw(ui, |ui| nothing(ui, "No browser is paired yet"), |ui, v| browser(app, ui, v)));
    app.browsers = all;
    theme::small(ui, "A browser shows its own fingerprint on the page of the server.");
    for p in app.state.places.iter().filter(|p| p.login_opens == Some(true)) {
        theme::small(ui, format!("Every browser that logs in at {} can open this computer too.", p.page));
    }

    theme::section(ui, "PIN");
    theme::group(ui, |ui| {
        let more = match (app.state.pin, app.state.locked_out) {
            (_, true) => "There were too many wrong PINs from browsers that only logged in. Set the PIN again to let them try",
            (true, _) => "Browsers must enter it on every visit",
            _ => "Without one, a paired browser is enough to open this computer",
        };
        let row = Row::new(if app.state.pin { "A PIN is set" } else { "No PIN" }).more(more).bad(app.state.locked_out).glyph(Glyph::Lock).right(if app.state.pin { 180.0 } else { 110.0 });
        row.show(ui, |ui| {
            let idle = !app.doing(|j| matches!(j, Job::SetPin(_) | Job::RemovePin));
            ui.add_enabled_ui(idle, |ui| {
                if app.state.pin && theme::sign(ui, Glyph::Bin, "Remove the PIN", true).clicked() {
                    app.sure("Remove the PIN?", "A paired browser is then enough to open this computer.", "Remove", |app| app.job(Job::RemovePin, "Removing the PIN"));
                }
                if ui.button(if app.state.pin { "Change the PIN" } else { "Set a PIN" }).clicked() {
                    app.ask_in(Dialog::Pin);
                }
            });
        });
    });
    guests(app, ui);
}

/// In place of a list with nothing in it.
pub fn nothing(ui: &mut Ui, text: &str) {
    ui.with_layout(Layout::left_to_right(Align::Center), |ui| theme::small(ui, text));
}

fn browser(app: &mut App, ui: &mut Ui, v: &Paired) {
    let fp = &v.fingerprint;
    let watching = app.state.watching.iter().any(|w| w.fingerprint == *fp);
    let when = trust::ago(v.added);
    let more = match (v.guest, watching) {
        (true, _) => format!("Guest since {when}"),
        (_, true) => format!("Watching now. Paired {when}"),
        _ => format!("Paired {when}"),
    };
    entry(app, ui, fp, &more, if v.guest { Glyph::Person } else { Glyph::Browser }, Some(v.guest));
}

/// A line for one browser. `guest`: which way it is removed, if it can be.
pub fn entry(app: &mut App, ui: &mut Ui, fp: &str, more: &str, sign: Glyph, guest: Option<bool>) {
    let going = app.doing(|j| matches!(j, Job::Unpair(f) | Job::Kick(f) if f == fp));
    // It is closing already.
    let gone = !ui.is_enabled();
    let line = ui.scope(|ui| {
        if going || gone {
            ui.multiply_opacity(0.55);
        }
        Row::new(fp).more(more).glyph(sign).right(48.0).one().show(ui, |ui| {
            if going {
                ui.add_space(6.0);
                ui.add(Spinner::new().size(15.0));
                return false;
            }
            !gone && guest.is_some() && theme::sign(ui, Glyph::Bin, "Remove", true).clicked()
        })
    });
    let mut remove = line.inner;
    if !going && !gone {
        line.response.container_context_menu(|ui| {
            if ui.button("Copy the fingerprint").clicked() {
                app.copy(fp);
            }
            if guest.is_some() && ui.button("Remove\u{2026}").clicked() {
                remove = true;
            }
        });
    }
    if remove && let Some(guest) = guest {
        let watching = app.state.watching.iter().any(|w| w.fingerprint == *fp);
        let now = if watching { " It is watching now, and will be cut off." } else { "" };
        let (title, text) = if guest {
            ("Remove this guest?", format!("{fp} can no longer watch.{now} To come back, it needs a new link."))
        } else {
            ("Remove this browser?", format!("{fp} can no longer open this computer.{now} To let it in again, pair it again."))
        };
        let fp = fp.to_string();
        app.sure(title, text, "Remove", move |app| app.job(if guest { Job::Kick(fp) } else { Job::Unpair(fp) }, "Removing"));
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
        app.job(Job::Offer(app.pair_at.clone()), "Making a code");
    }
}

pub fn pin(app: &mut App, ctx: &Context) {
    let going = app.doing(|j| matches!(j, Job::SetPin(_)));
    let ((set, stop), left) = theme::dialog(ctx, "pin", if app.state.pin { "Change the PIN" } else { "Set a PIN" }, 360.0, |ui| {
        ui.label("Browsers must enter it on every visit.");
        let first = theme::field(ui, "New PIN, at least 6 characters", &mut app.typed.pin, "", true);
        begin(ui, &first);
        let r = theme::field(ui, "Again", &mut app.typed.again, "", true);
        let same = app.typed.pin == app.typed.again;
        if !same && !app.typed.again.is_empty() && !app.typed.pin.starts_with(&app.typed.again) {
            theme::wrong(ui, "The two are different.");
        }
        app.trouble(ui);
        let ready = app.typed.pin.chars().count() >= 6 && same && !going;
        let enter = ready && theme::entered(ui, &r);
        theme::buttons(ui, |ui| {
            let stop = ui.button("Cancel").clicked();
            (ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Set the PIN").clicked()).inner || enter, stop)
        })
    });
    if set {
        app.job(Job::SetPin(app.typed.pin.clone()), "Setting the PIN");
    }
    if stop || left {
        app.close();
    }
}

fn guests(app: &mut App, ui: &mut Ui) {
    theme::section(ui, "Guests");
    if !app.state.guests {
        theme::small(ui, "Guests only watch, while you share with them. To begin, open this computer in a paired browser and click Share there.");
        return;
    }
    theme::group(ui, |ui| {
        let more = if app.invite.is_some() { "The link lets one guest watch, and works for 5 minutes" } else { "A link lets one guest watch" };
        Row::new("You are sharing with guests").more(more).right(230.0).show(ui, |ui| {
            let idle = !app.doing(|j| *j == Job::Invite);
            if ui.add_enabled(idle, Button::new(if app.invite.is_some() { "New link" } else { "New link for a guest" })).clicked() {
                app.job(Job::Invite, "Making a link");
            }
            if let Some(link) = app.invite.clone()
                && theme::primary(ui, "Copy the link").clicked()
            {
                app.copy(link);
            }
        });
        theme::rule(ui);
        let mut all = std::mem::take(&mut app.guests);
        all.draw(ui, |ui| nothing(ui, "No guest has used a link yet"), |ui, v| browser(app, ui, v));
        app.guests = all;
    });
}
