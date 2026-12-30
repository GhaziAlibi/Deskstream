//! What is needed once, or when something is wrong.

use crate::{app::App, autostart, command, jobs::Job, theme::{self, strong}};
use eframe::egui::{DragValue, Label, RichText, Ui};

pub fn draw(app: &mut App, ui: &mut Ui) {
    theme::title(ui, "More");
    login(app, ui);
    if app.state.joined {
        measure(app, ui);
    }
    special(app, ui);
    password(app, ui);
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
        match app.state.at_login {
            Some(mut on) => {
                let idle = app.busy.is_none();
                ui.add_enabled_ui(idle, |ui| {
                    if theme::switch(ui, &mut on, "Share this screen", "Works once this computer has joined a server").changed() {
                        app.job(Job::AtLogin(on), "Saving");
                    }
                });
            }
            None => {
                theme::small(ui, "Sharing starts again by itself, unless you stopped it.");
            }
        }
    });
}

fn run(app: &mut App, title: &'static str, command: anyhow::Result<std::process::Command>, pauses: bool) {
    let ctx = app.ctx.clone();
    app.notice = None;
    match command {
        Ok(c) => app.running = Some(command::run(title, c, (pauses && app.state.shared).then(|| app.path.clone()), move || ctx.request_repaint())),
        Err(e) => app.fail(format!("{e:#}")),
    }
}

fn measure(app: &mut App, ui: &mut Ui) {
    ui.label(strong("Speed"));
    theme::card(ui, |ui| {
        ui.add_enabled_ui(app.busy.is_none(), |ui| {
            theme::row(ui, "Find the best settings", "Tests the line to the server and the encoder. Takes about a minute, and sharing pauses", |ui| {
                for (name, args) in [("Find and save", &["tune", "--apply", "--pause"][..]), ("Find", &["tune", "--pause"])] {
                    if ui.button(name).clicked() {
                        let c = command::deskstream(&app.path, args);
                        run(app, "Best settings", c, true);
                    }
                }
            });
            theme::rule(ui);
            theme::row(ui, "Measure this computer", "Takes pictures of the screen with each format, and sends nothing. Sharing pauses", |ui| {
                if ui.button("Measure").clicked() {
                    let c = command::deskstream(&app.path, &["bench", &app.seconds.to_string(), "--pause"]);
                    run(app, "Measurement", c, true);
                }
                ui.add(DragValue::new(&mut app.seconds).range(1..=120).suffix(" s"));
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

/// The login of a server's page. Only whoever runs the server needs it.
fn password(app: &mut App, ui: &mut Ui) {
    ui.label(strong("Login for the page of your server"));
    theme::card(ui, |ui| {
        ui.collapsing("Make a user and a password", |ui| {
            theme::field(ui, "User", &mut app.typed.user, "", false);
            theme::field(ui, "New password", &mut app.typed.password, "at least 8 characters", true);
            let r = theme::field(ui, "Password again", &mut app.typed.password_again, "", true);
            let t = &app.typed;
            let ready = !t.user.trim().is_empty() && t.password.chars().count() >= 8 && t.password == t.password_again && app.busy.is_none();
            if ui.add_enabled_ui(ready, |ui| ui.button("Make the login").clicked()).inner || ready && theme::entered(ui, &r) {
                app.job(Job::Password { user: app.typed.user.trim().into(), password: app.typed.password.clone() }, "Making the login");
            }
            if let Some(text) = &app.login {
                ui.label("Put this at the end of server.toml on the server, in place of any [login] there, and restart it:");
                ui.add(Label::new(RichText::new(text).monospace().size(12.0)).selectable(true).wrap());
                if ui.button("Copy the login").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
            }
        });
    });
}

/// How much of a log is shown.
const LINES: usize = 300;

fn log(app: &mut App, ui: &mut Ui) {
    ui.label(strong("When something is wrong"));
    theme::card(ui, |ui| {
        ui.add_enabled_ui(app.busy.is_none(), |ui| {
            ui.horizontal(|ui| {
                if ui.button("Show what sharing had to say").clicked() {
                    app.job(Job::Log, "Reading");
                }
                if ui.button("Show how long each step took").clicked() {
                    app.job(Job::Timing, "Reading");
                }
            });
        });
        if !app.state.share.timing_log {
            theme::small(ui, "How long each step takes is only noted while that is on in Settings.");
        }
        if let Some(text) = &app.log {
            let cut = text.rmatch_indices('\n').nth(LINES).map_or(0, |(i, _)| i + 1);
            if cut > 0 {
                theme::small(ui, format!("The last {LINES} lines. Copy takes all of it."));
            }
            ui.add(Label::new(RichText::new(&text[cut..]).monospace().size(12.0)).selectable(true).wrap());
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(text.clone());
            }
        }
    });
}
