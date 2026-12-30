//! The servers this computer is on.

use crate::{app::App, jobs::Job, theme::{self, colors, strong}};
use client::status::Place;
use eframe::egui::{ComboBox, RichText, Ui};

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
                        app.job(Job::Open(p.url.clone()), "Opening");
                    }
                    let ask = if many || !app.state.shared { "Really leave it?" } else { "Stop sharing and leave?" };
                    if theme::sure(ui, &p.url, "Leave", ask) {
                        app.job(Job::Leave(p.url.clone()), "Leaving");
                    }
                });
            });
        });
    }
    view(app, ui);
    ui.add_space(8.0);
    ui.label(strong(if app.state.joined { "Join another" } else { "Join a server" }));
    super::sharing::join(app, ui);
}

/// Watches another machine from here.
fn view(app: &mut App, ui: &mut Ui) {
    if !app.state.joined || app.state.places.is_empty() {
        return;
    }
    ui.add_space(8.0);
    ui.label(strong("Open another computer"));
    theme::card(ui, |ui| {
        let r = theme::field(ui, "Its name", &mut app.typed.machine, "as on the page of the server", false);
        ui.horizontal(|ui| {
            let name = app.typed.machine.trim().to_string();
            let ready = !name.is_empty() && app.busy.is_none();
            if ui.add_enabled_ui(ready, |ui| ui.button("Open it").clicked()).inner || ready && theme::entered(ui, &r) {
                let at = app.view_at.clone().unwrap_or_else(|| app.state.places[0].url.clone());
                app.job(Job::View(name, at), "Opening");
            }
            which(ui, "view", &app.state.places, &mut app.view_at, None);
        });
    });
}

/// Chooses one of several servers. `all`: what to call none of them in particular, where that is
/// possible. Otherwise that is the first.
pub fn which(ui: &mut Ui, id: &str, places: &[Place], at: &mut Option<String>, all: Option<&str>) {
    // It may have been left.
    if at.as_ref().is_some_and(|u| !places.iter().any(|p| p.url == *u)) {
        *at = None;
    }
    if places.len() < 2 {
        return;
    }
    let page = |u: &str| places.iter().find(|p| p.url == u).map(|p| p.page.as_str());
    let now = at.as_deref().and_then(page).or(all).unwrap_or(&places[0].page).to_string();
    ComboBox::from_id_salt(id).selected_text(now).show_ui(ui, |ui| {
        if let Some(all) = all {
            ui.selectable_value(at, None, all);
        }
        for p in places {
            ui.selectable_value(at, Some(p.url.clone()), &p.page);
        }
    });
}
