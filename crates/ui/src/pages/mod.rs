//! One file for each page of the window.

pub mod more;
pub mod servers;
pub mod settings;
pub mod sharing;

#[cfg(test)]
mod tests;

use crate::{app::{App, Page}, glyph::Glyph, jobs::Job, theme::{self, Row}};
use client::{status::Paired, trust};
use eframe::egui::{Align, Layout, Spinner, Ui};

/// On pages that mean nothing before this computer is on a server.
fn join_first(app: &mut App, ui: &mut Ui) {
    ui.add_space(ui.clip_rect().height() * 0.3);
    ui.vertical_centered(|ui| {
        theme::small(ui, "This computer is not on a server yet.");
        if ui.button("Join a server").clicked() {
            app.go(Page::Sharing);
        }
    });
}

/// In place of a list with nothing in it.
fn nothing(ui: &mut Ui, text: &str) {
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
fn entry(app: &mut App, ui: &mut Ui, fp: &str, more: &str, sign: Glyph, guest: Option<bool>) {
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
