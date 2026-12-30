//! One file for each page of the window.

pub mod browsers;
pub mod more;
pub mod servers;
pub mod settings;
pub mod sharing;

#[cfg(test)]
mod tests;

use crate::{app::{App, Page}, theme};
use eframe::egui::Ui;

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
