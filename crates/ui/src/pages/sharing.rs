//! Whether this screen is shared, who is watching, and guests.

use crate::{app::{App, Page, begin}, glyph::{self, Glyph}, jobs::Job, theme::{self, Row, colors, strong}};
use client::{status::{ANSWER, Place}, trust};
use eframe::egui::{Align, Button, Label, Layout, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

pub fn draw(app: &mut App, ui: &mut Ui) {
    if !app.state.joined {
        return first(app, ui);
    }
    screen(app, ui);
    if app.state.asks {
        theme::group(ui, |ui| theme::block(ui, |ui| ui.label(ANSWER)));
    }
    if let Some(why) = &app.state.ended {
        theme::group(ui, |ui| theme::block(ui, |ui| theme::wrong(ui, format!("Sharing ended: {why}"))));
    }

    theme::section(ui, "Watching now");
    let mut all = std::mem::take(&mut app.watchers);
    theme::group(ui, |ui| all.draw(ui, |ui| super::nothing(ui, "Nobody"), |ui, w| {
        let what = if w.guest { "Guest" } else if w.by_login { "Logged in to the server" } else { "Paired browser" };
        let more = format!("{what}, since {}, through {}", trust::ago(w.since), w.page);
        // One that only logged in can come back at any time, so there is nothing to take away.
        super::entry(app, ui, &w.fingerprint, &more, if w.guest { Glyph::Person } else { Glyph::Browser }, (!w.by_login).then_some(w.guest));
    }));
    app.watchers = all;
    guests(app, ui);

    theme::section(ui, "Viewers can");
    theme::group(ui, |ui| {
        let s = &app.state.share;
        let mut can = vec!["Watch"];
        for (on, what) in [(s.allow_input, "use the mouse and keyboard"), (s.clipboard, "copy and paste"), (s.files, "send and get files"), (s.audio, "hear the sound"), (s.microphone, "speak")] {
            if on {
                can.push(what);
            }
        }
        if Row::new(&can.join(", ")).right(110.0).show(ui, |ui| ui.button("Change").clicked()) {
            app.go(Page::Settings);
        }
    });

    if app.state.shared {
        theme::section(ui, if app.state.places.len() > 1 { "Servers" } else { "Server" });
        theme::group(ui, |ui| {
            for (i, p) in app.state.places.iter().enumerate() {
                if i > 0 {
                    theme::rule(ui);
                }
                let (words, bad) = how(p, true);
                Row::new(&p.page).more(&words).bad(bad).glyph(Glyph::Server).right(0.0).show(ui, |_| {});
            }
        });
    }
    // The times above grow.
    ui.ctx().request_repaint_after_secs(30.0);
}

fn guests(app: &mut App, ui: &mut Ui) {
    theme::section(ui, "Guests");
    if !app.state.guests {
        theme::small(ui, "Guests watch through a link, for as long as you share with them. To begin, open this computer in a browser and click Share there.");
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
        all.draw(ui, |ui| super::nothing(ui, "No guest has used a link yet"), |ui, v| super::browser(app, ui, v));
        app.guests = all;
    });
}

/// Whether it is reached, and whether that is bad.
pub fn how(p: &Place, shared: bool) -> (String, bool) {
    match &p.state {
        _ if !shared => ("Not shared".into(), false),
        Some(Ok(())) => ("Online".into(), false),
        Some(Err(e)) => (format!("Not online: {e}"), true),
        None => ("Connecting".into(), false),
    }
}

/// This computer, how it is, and the one button that matters.
fn screen(app: &mut App, ui: &mut Ui) {
    let c = colors(ui);
    ui.add_space(4.0);
    theme::group(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 116.0), Sense::hover());
        let watched = !app.state.watching.is_empty();
        // In a narrow window the words need the room, and the menu shows the same picture.
        let drawn = rect.width() > 500.0;
        if drawn {
            glyph::screen(ui.painter(), Rect::from_center_size(pos2(rect.left() + 56.0, rect.center().y), vec2(96.0, 78.0)), app.lit(ui), watched);
        }

        let on = app.state.shared;
        let going = app.doing(|j| matches!(j, Job::Start | Job::Stop | Job::Leave(_) | Job::Join(_)));
        ui.scope_builder(UiBuilder::new().max_rect(rect.with_min_x(rect.left() + if drawn { 126.0 } else { 4.0 })).layout(Layout::right_to_left(Align::Center)), |ui| {
            ui.add_enabled_ui(!going && app.state.problem.is_none(), |ui| {
                ui.spacing_mut().button_padding = vec2(16.0, 8.0);
                if app.state.open() && ui.button("Stop sharing").clicked() {
                    app.job(Job::Stop, "Stopping");
                }
                if !on && theme::primary(ui, "Share this screen").clicked() {
                    app.job(Job::Start, "Starting to share");
                }
            });
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.add_space(34.0);
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.add(Label::new(strong(app.state.name().unwrap_or("This computer")).size(19.0)).truncate());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    let (dot, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
                    if watched {
                        ui.painter().circle_filled(dot.center(), 4.5, theme::LIVE);
                    } else if app.state.service_runs || on && app.state.online() {
                        ui.painter().circle_filled(dot.center(), 4.5, c.accent);
                    } else {
                        ui.painter().circle_stroke(dot.center(), 3.8, Stroke::new(1.5, c.dim));
                    }
                    ui.add(Label::new(RichText::new(app.state.words()).color(c.dim)).truncate());
                });
            });
        });
        theme::rule(ui);
        again(app, ui);
    });
}

/// Without this, sharing ends when somebody logs out. Saved at once, as sharing need not start again for it.
fn again(app: &mut App, ui: &mut Ui) {
    // What was chosen, also before it is saved.
    let chosen = [true, false].into_iter().find(|on| app.doing(|j| *j == Job::OnStart(*on)));
    let mut on = chosen.unwrap_or(app.state.share.on_start);
    // What starts at login knows only the usual config.
    let usual = app.path == client::config::default_path();
    let more = match (on, usual) {
        (_, false) => "Whenever Deskstream starts",
        (true, _) => "After you log in to this computer, and whenever Deskstream starts",
        (false, _) => "Sharing ends when you log out, and then only starts when you start it",
    };
    ui.add_enabled_ui(chosen.is_none() && app.state.problem.is_none(), |ui| {
        if theme::switch(ui, &mut on, "Share again by itself", more).changed() {
            app.job(Job::OnStart(on), "Saving");
        }
    });
}

/// Before this computer is on a server.
fn first(app: &mut App, ui: &mut Ui) {
    const WIDTH: f32 = 400.0;
    ui.add_space(((ui.clip_rect().height() - 430.0) / 2.0).max(8.0));
    let side = ((ui.available_width() - WIDTH) / 2.0).max(0.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(104.0, 84.0), Sense::hover());
        glyph::screen(ui.painter(), rect, 1.0, false);
        ui.add_space(6.0);
        ui.label(strong("Share this screen").size(19.0));
        ui.label(RichText::new("Put this computer on your server. Then you can watch and use it from any browser.").color(colors(ui).dim));
    });
    ui.add_space(10.0);
    ui.horizontal_top(|ui| {
        ui.add_space(side);
        ui.vertical(|ui| {
            ui.set_width(WIDTH.min(ui.available_width()));
            let enter = form(app, ui);
            app.trouble(ui);
            ui.add_space(4.0);
            let ready = can_join(app);
            if ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Join").clicked()).inner || ready && enter {
                join(app);
            }
            theme::small(ui, "Whoever may open this computer can also use its mouse and keyboard. You can change that in Settings.");
        });
    });
}

pub fn joining(app: &App) -> bool {
    app.doing(|j| matches!(j, Job::Join(_) | Job::Enroll { .. }))
}

pub fn can_join(app: &App) -> bool {
    !app.typed.address.trim().is_empty() && !joining(app)
}

/// The fields for one more server, or the first. `true`: Enter was pressed in one.
pub fn form(app: &mut App, ui: &mut Ui) -> bool {
    let r = theme::field(ui, "Address of the server", &mut app.typed.address, "203.0.113.5 or stream.example.com", false);
    // Not behind a question, which has a field of its own.
    if app.ask.is_none() && app.offered.is_none() && !joining(app) {
        begin(ui, &r);
    }
    let mut enter = theme::entered(ui, &r);
    theme::small(ui, "Joining also starts sharing this screen.");
    ui.collapsing("I have a code from the server", |ui| {
        theme::small(ui, "From `deskstream-server enroll`. Without one, the server says here if it needs a code.");
        let code = theme::field(ui, "Code from the server", &mut app.typed.enroll, "ABCD-EFGH-JKLM", false);
        let key = theme::field(ui, "Key of the server", &mut app.typed.key, "only if it made its own certificate", false);
        enter |= theme::entered(ui, &code) || theme::entered(ui, &key);
    });
    enter
}

pub fn join(app: &mut App) {
    let address = app.typed.address.trim().to_string();
    match net::parse(&address) {
        Ok((address, _)) if !app.typed.enroll.trim().is_empty() => {
            let (code, key) = (app.typed.enroll.trim().to_string(), app.typed.key.trim().to_string());
            app.job(Job::Enroll { address, code, key }, "Joining");
        }
        Ok(_) => app.job(Job::Join(address), "Joining"),
        Err(e) => app.fail(format!("{e:#}")),
    }
}
