//! The servers this computer is on.

use crate::{app::App, jobs::Job, theme::{self, colors, strong}};
use eframe::egui::{RichText, Ui};

pub fn draw(app: &mut App, ui: &mut Ui) {
    theme::title(ui, "Servers");
    let many = app.state.places.len() > 1;
    if many {
        ui.label("This computer is online at all of them. While somebody watches through one, the others say it is busy.");
    }
    for p in app.state.places.clone() {
        theme::card(ui, |ui| {
            ui.label(strong(&p.page));
            let name = p.name.as_ref().map(|n| format!("As {n}. ")).unwrap_or_default();
            match &p.state {
                _ if !app.state.shared => theme::small(ui, format!("{name}This screen is not shared.")),
                Some(Ok(())) => theme::small(ui, format!("{name}Online.")),
                Some(Err(e)) => ui.label(RichText::new(format!("{name}Not online: {e}")).color(colors(ui).bad)),
                None => theme::small(ui, format!("{name}Connecting.")),
            };
            let idle = app.busy.is_none();
            ui.add_enabled_ui(idle, |ui| {
                let mut on = p.login_opens == Some(true);
                if theme::switch(ui, &mut on, "Logging in there is enough", "Browsers that log in to its page need no pairing, if the server allows that").changed() {
                    app.job(Job::LoginOpens(p.url.clone(), on), "Saving");
                }
                ui.horizontal(|ui| {
                    if ui.button("Open its page").clicked() {
                        app.open(&p.page);
                    }
                    if many && theme::sure(ui, &p.url, "Leave", "Really leave it?") {
                        app.job(Job::Leave(p.url.clone()), "Leaving");
                    }
                });
            });
        });
    }
    ui.add_space(8.0);
    ui.label(strong(if app.state.joined { "Join another" } else { "Join a server" }));
    super::sharing::join(app, ui);
}
