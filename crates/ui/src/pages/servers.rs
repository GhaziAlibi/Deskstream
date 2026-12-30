//! The servers this computer is on.

use crate::{app::{App, Dialog}, glyph::Glyph, jobs::Job, theme::{self, Row}};
use client::status::Place;
use eframe::egui::{Align, Button, ComboBox, Context, Layout, Spinner, Ui, vec2};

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
    view(app, ui);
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
    let r = theme::switch(ui, &mut on, "Logging in there is enough", "Browsers that log in to its page need no pairing, if the server allows that");
    if r.changed() && chosen.is_none() {
        app.job(Job::LoginOpens(p.url.clone(), on), "Saving");
    }
}

/// Watches another machine from here.
fn view(app: &mut App, ui: &mut Ui) {
    if app.state.places.is_empty() {
        return;
    }
    theme::section(ui, "Open another computer");
    theme::group(ui, |ui| theme::block(ui, |ui| {
        let l = theme::small(ui, "Its name, as on the page of the server");
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), Layout::right_to_left(Align::Center), |ui| {
            let name = app.typed.machine.trim().to_string();
            let ready = !name.is_empty() && !app.doing(|j| matches!(j, Job::View(..)));
            let open = ui.add_enabled_ui(ready, |ui| ui.button("Open it").clicked()).inner;
            which(ui, "view", &app.state.places, &mut app.view_at, None);
            let r = theme::input(ui, &mut app.typed.machine, "", false, ui.available_width()).labelled_by(l.id);
            if open || ready && theme::entered(ui, &r) {
                let at = app.view_at.clone().unwrap_or_else(|| app.state.places[0].url.clone());
                app.job(Job::View(name, at), "Opening");
            }
        });
    }));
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
