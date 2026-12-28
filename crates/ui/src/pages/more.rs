//! What is needed once, or when something is wrong.

use crate::{app::App, autostart, command, jobs::Job, theme::{self, strong}};
use eframe::egui::{Label, RichText, Ui};

pub fn draw(app: &mut App, ui: &mut Ui) {
    theme::title(ui, "More");
    login(app, ui);
    if app.state.joined {
        measure(app, ui);
    }
    special(app, ui);
    if app.state.joined {
        log(app, ui);
    }
    ui.add_space(8.0);
    theme::small(ui, format!("Deskstream {}. Settings are in {}", client::VERSION, app.path.display()));
}

fn login(app: &mut App, ui: &mut Ui) {
    // What starts then knows only the usual config.
    if app.path != client::config::default_path() {
        return;
    }
    ui.label(strong("When you log in to this computer"));
    theme::card(ui, |ui| {
        let mut icon = autostart::icon();
        if theme::switch(ui, &mut icon, "Show the icon beside the clock", "It tells whether this screen is shared and watched").changed()
            && let Err(e) = autostart::set_icon(icon)
        {
            app.fail(format!("{e:#}"));
        }
        theme::rule(ui);
        #[cfg(windows)]
        {
            let mut on = autostart::sharing();
            if theme::switch(ui, &mut on, "Share this screen", "Works once this computer has joined a server").changed()
                && let Err(e) = autostart::set_sharing(on)
            {
                app.fail(format!("{e:#}"));
            }
        }
        #[cfg(not(windows))]
        theme::small(ui, "Sharing starts again by itself, unless you stopped it.");
    });
}

fn run(app: &mut App, title: &'static str, command: anyhow::Result<std::process::Command>, alone: bool) {
    let ctx = app.ctx.clone();
    app.notice = None;
    match command {
        Ok(c) => app.running = Some(command::run(title, c, alone.then(|| app.path.clone()), move || ctx.request_repaint())),
        Err(e) => app.fail(format!("{e:#}")),
    }
}

fn measure(app: &mut App, ui: &mut Ui) {
    ui.label(strong("Speed"));
    theme::card(ui, |ui| {
        ui.add_enabled_ui(app.busy.is_none(), |ui| {
            theme::row(ui, "Find and save the best settings", "Tests the line to the server and the encoder. Takes about a minute, and sharing pauses", |ui| {
                if ui.button("Start").clicked() {
                    let c = command::deskstream(&app.path, &["tune", "--apply"]);
                    run(app, "Best settings", c, true);
                }
            });
            theme::rule(ui);
            theme::row(ui, "Measure this computer", "Takes pictures of the screen for 10 seconds with each format, and sends nothing. Sharing pauses", |ui| {
                if ui.button("Measure").clicked() {
                    let c = command::deskstream(&app.path, &["bench"]);
                    run(app, "Measurement", c, true);
                }
            });
        });
    });
}

/// The login screen on Linux. It is a machine of its own, which only root can change.
#[cfg(target_os = "linux")]
fn special(app: &mut App, ui: &mut Ui) {
    ui.label(strong("Login screen"));
    let on = app.state.login_screen;
    theme::card(ui, |ui| {
        ui.label("Shares the login screen as a machine of its own, with a PIN, for when nobody is logged in here.");
        theme::small(ui, "This asks for your password, as it runs as root. Your own screen is never shown this way.");
        if on {
            ui.horizontal(|ui| {
                if theme::primary(ui, "Pair a browser with it").clicked() {
                    run(app, "Pair with the login screen", command::as_root(&["login-screen", "pair"]), false);
                }
                if theme::sure(ui, "login", "Stop sharing it", "Really stop?") {
                    run(app, "Login screen", command::as_root(&["login-screen", "off"]), false);
                }
            });
            return;
        }
        if let Some(address) = server(app, ui) {
            run(app, "Login screen", command::as_root(&["login-screen", "on", &address]), false);
        }
    });
}

/// The service on Windows. It asks its questions in a terminal, as an administrator has to answer them.
#[cfg(windows)]
fn special(app: &mut App, ui: &mut Ui) {
    ui.label(strong("Login and lock screen"));
    theme::card(ui, |ui| {
        ui.label("Shares the whole computer from a service, as a machine of its own with a PIN. It also shows the login and lock screens, and questions about administrator rights.");
        theme::small(ui, "This opens a terminal as administrator.");
        let mut go = |args: &str| {
            if let Err(e) = as_admin(args) {
                app.fail(format!("{e:#}"));
            }
        };
        ui.horizontal(|ui| {
            if ui.button("Pair a browser with it").clicked() {
                go("service pair");
            }
            if ui.button("Remove the service").clicked() {
                go("service off");
            }
        });
        if let Some(address) = server(app, ui)
            && let Err(e) = as_admin(&format!("service on {address}"))
        {
            app.fail(format!("{e:#}"));
        }
    });
}

#[cfg(windows)]
fn as_admin(args: &str) -> anyhow::Result<()> {
    use windows::{Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL}, core::{HSTRING, w}};
    let line = HSTRING::from(format!("/k \"\"{}\" {args}\"", client::command()?.display()));
    // SAFETY: every text outlives the call.
    let r = unsafe { ShellExecuteW(None, w!("runas"), w!("cmd.exe"), &line, None, SW_SHOWNORMAL) };
    // Not a real handle: up to 32 means that it failed.
    anyhow::ensure!(r.0 as usize > 32, "the terminal did not open");
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn special(_: &mut App, _: &mut Ui) {}

/// Asks for a server. What comes back is a plain address, safe to put in a command.
#[cfg(any(windows, target_os = "linux"))]
fn server(app: &mut App, ui: &mut Ui) -> Option<String> {
    let known = app.state.places.first().map(|p| p.page.clone());
    if app.typed.special.is_empty() && let Some(k) = known {
        app.typed.special = k;
    }
    theme::field(ui, "On this server", &mut app.typed.special, "203.0.113.5 or stream.example.com", false);
    let ready = !app.typed.special.trim().is_empty();
    if !ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Turn it on").clicked()).inner {
        return None;
    }
    match net::parse(app.typed.special.trim()) {
        Ok((address, _)) => Some(address),
        Err(e) => {
            app.fail(format!("{e:#}"));
            None
        }
    }
}

fn log(app: &mut App, ui: &mut Ui) {
    ui.label(strong("When something is wrong"));
    theme::card(ui, |ui| {
        if ui.add_enabled(app.busy.is_none(), eframe::egui::Button::new("Show what sharing had to say")).clicked() {
            app.job(Job::Log, "Reading");
        }
        if let Some(text) = &app.log {
            ui.add(Label::new(RichText::new(text).monospace().size(12.0)).selectable(true).wrap());
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(text.clone());
            }
        }
    });
}
