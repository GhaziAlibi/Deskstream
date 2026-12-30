//! Which browsers may open this computer.

use crate::{app::App, jobs::Job, theme::{self, colors, strong}};
use client::trust;
use eframe::egui::{RichText, Ui};
use std::time::Instant;

pub fn draw(app: &mut App, ui: &mut Ui) {
    theme::title(ui, "Browsers");
    if !app.state.joined {
        ui.label("Join a server first.");
        return;
    }
    for p in app.state.places.iter().filter(|p| p.login_opens == Some(true)) {
        ui.label(format!("Every browser that logs in at {} can open this computer.", p.page));
    }
    offer(app, ui);
    paired(app, ui);
    ui.add_space(8.0);
    pin(app, ui);
    ui.add_space(8.0);
    guests(app, ui);
}

fn offer(app: &mut App, ui: &mut Ui) {
    let idle = app.busy.is_none();
    let Some(o) = &app.offered else {
        ui.horizontal(|ui| {
            if ui.add_enabled_ui(idle, |ui| theme::primary(ui, "Pair a browser").clicked()).inner {
                app.job(Job::Offer(app.pair_at.clone()), "Making a code");
            }
            super::servers::which(ui, "pair", &app.state.places, &mut app.pair_at, Some("On all servers"));
        });
        return;
    };
    let (mut close, mut open, mut again) = (false, None, false);
    theme::card(ui, |ui| {
        if let Some(end) = &o.end {
            ui.label(strong(end));
            ui.horizontal(|ui| {
                close = theme::primary(ui, "Done").clicked();
                again = ui.button("Another code").clicked();
            });
            return;
        }
        ui.label("On the device to watch from, open");
        for s in &o.offer.at {
            if ui.link(&s.page).clicked() {
                open = Some(s.page.clone());
            }
        }
        ui.label("and type this code:");
        ui.label(RichText::new(&o.offer.code).monospace().size(26.0));
        ui.label("Or open this link there:");
        for s in &o.offer.at {
            let name = if o.offer.at.len() > 1 { format!("Copy the link for {}", s.page) } else { "Copy the link".into() };
            if ui.button(name).clicked() {
                ui.ctx().copy_text(s.link.clone());
            }
        }
        let left = o.until.saturating_duration_since(Instant::now()).as_secs();
        theme::small(ui, format!("Works once, for {}:{:02} more, while this screen is shared. Whoever has it can use it, so keep it private.", left / 60, left % 60));
        if !app.state.shared {
            ui.label(RichText::new("This screen is not shared now, so the code does not work yet.").color(colors(ui).bad));
        }
        close = ui.button("Close").clicked();
    });
    if let Some(page) = open {
        app.open(&page);
    }
    if close || again {
        app.offered = None;
    }
    if again {
        app.job(Job::Offer(app.pair_at.clone()), "Making a code");
    }
}

fn paired(app: &mut App, ui: &mut Ui) {
    ui.add_space(8.0);
    ui.label(strong("Paired"));
    let all: Vec<_> = app.state.paired.iter().filter(|v| !v.guest).cloned().collect();
    if all.is_empty() {
        theme::small(ui, "None yet.");
        return;
    }
    theme::card(ui, |ui| {
        for (i, v) in all.iter().enumerate() {
            if i > 0 {
                theme::rule(ui);
            }
            let now = if app.state.watching.iter().any(|w| w.fingerprint == v.fingerprint) { ", watching now" } else { "" };
            theme::row(ui, &v.fingerprint, &format!("Paired {}{now}", trust::ago(v.added)), |ui| {
                if theme::sure(ui, &v.fingerprint, "Remove", "Really remove?") {
                    app.job(Job::Unpair(v.fingerprint.clone()), "Removing");
                }
            });
        }
    });
    theme::small(ui, "A browser shows its own fingerprint on the page of the server.");
}

fn pin(app: &mut App, ui: &mut Ui) {
    ui.label(strong("PIN"));
    theme::card(ui, |ui| {
        ui.label(if app.state.pin { "Browsers must enter the PIN on every visit." } else { "Without a PIN, a paired browser is enough to open this computer." });
        if app.state.locked_out {
            ui.label(RichText::new("There were too many wrong PINs from browsers that only logged in. Set the PIN again to let them try.").color(colors(ui).bad));
        }
        theme::field(ui, "New PIN, at least 6 characters", &mut app.typed.pin, "", true);
        let r = theme::field(ui, "Again", &mut app.typed.again, "", true);
        let long = app.typed.pin.chars().count() >= 6;
        let same = app.typed.pin == app.typed.again;
        if !same && !app.typed.again.is_empty() && !app.typed.pin.starts_with(&app.typed.again) {
            ui.label(RichText::new("The two are different.").color(colors(ui).bad));
        }
        ui.horizontal(|ui| {
            let ready = long && same && app.busy.is_none();
            if ui.add_enabled_ui(ready, |ui| theme::primary(ui, if app.state.pin { "Change the PIN" } else { "Set the PIN" }).clicked()).inner || ready && theme::entered(ui, &r) {
                app.job(Job::SetPin(app.typed.pin.clone()), "Setting the PIN");
            }
            if app.state.pin && theme::sure(ui, "pin", "Remove the PIN", "Really remove it?") {
                app.job(Job::RemovePin, "Removing the PIN");
            }
        });
    });
}

fn guests(app: &mut App, ui: &mut Ui) {
    ui.label(strong("Guests"));
    if !app.state.guests {
        theme::small(ui, "Guests only watch, while you share with them. To begin, open this computer in a paired browser and click Share there.");
        return;
    }
    theme::card(ui, |ui| {
        ui.label("You are sharing with guests.");
        if let Some(link) = app.invite.clone() {
            ui.horizontal(|ui| {
                if theme::primary(ui, "Copy the link").clicked() {
                    ui.ctx().copy_text(link);
                }
                theme::small(ui, "It lets one guest watch, and works for 5 minutes.");
            });
        }
        if ui.add_enabled(app.busy.is_none(), eframe::egui::Button::new("New link for a guest")).clicked() {
            app.job(Job::Invite, "Making a link");
        }
        for g in app.state.paired.clone().into_iter().filter(|v| v.guest) {
            theme::rule(ui);
            theme::row(ui, &g.fingerprint, &format!("Guest since {}", trust::ago(g.added)), |ui| {
                if theme::sure(ui, &g.fingerprint, "Remove", "Really remove?") {
                    app.job(Job::Kick(g.fingerprint.clone()), "Removing");
                }
            });
        }
    });
}
