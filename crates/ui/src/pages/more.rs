//! What is needed once, or when something is wrong.

use crate::{app::{App, Dialog, begin}, autostart, command, jobs::Job, theme::{self, Row}};
use eframe::egui::{Context, DragValue, Ui};

pub fn draw(app: &mut App, ui: &mut Ui) {
    login(app, ui);
    if app.state.joined {
        measure(app, ui);
    }
    special(app, ui);
    password(app, ui);
    if app.state.joined {
        log(app, ui);
    }
    theme::section(ui, "About");
    theme::group(ui, |ui| {
        let path = app.path.display().to_string();
        if Row::new(&format!("Deskstream {}", client::VERSION)).more(&format!("Settings are in {path}")).right(110.0).show(ui, |ui| ui.button("Copy path").clicked()) {
            app.copy(path);
        }
    });
}

fn login(app: &mut App, ui: &mut Ui) {
    // What starts then knows only the usual config.
    if app.path != client::config::default_path() {
        return;
    }
    theme::section(ui, "When you log in to this computer");
    theme::group(ui, |ui| {
        let mut icon = autostart::icon();
        if theme::switch(ui, &mut icon, "Show the icon beside the clock", "It tells whether this screen is shared and watched").changed()
            && let Err(e) = autostart::set_icon(icon)
        {
            app.fail(format!("{e:#}"));
        }
        // Elsewhere that is under Settings.
        if let Some(now) = app.state.at_login {
            theme::rule(ui);
            let chosen = [true, false].into_iter().find(|on| app.doing(|j| *j == Job::AtLogin(*on)));
            let mut on = chosen.unwrap_or(now);
            ui.add_enabled_ui(chosen.is_none(), |ui| {
                if theme::switch(ui, &mut on, "Share this screen", "Works once this computer has joined a server").changed() {
                    app.job(Job::AtLogin(on), "Saving");
                }
            });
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
    theme::section(ui, "Speed");
    theme::group(ui, |ui| {
        ui.add_enabled_ui(app.idle(), |ui| {
            Row::new("Find the best settings").more("Tests the line to the server and the encoder. Takes about a minute, and sharing pauses").show(ui, |ui| {
                for (name, args) in [("Find and save", &["tune", "--apply", "--pause"][..]), ("Find", &["tune", "--pause"])] {
                    if ui.button(name).clicked() {
                        let c = command::deskstream(&app.path, args);
                        run(app, "Best settings", c, true);
                    }
                }
            });
            theme::rule(ui);
            Row::new("Measure this computer").more("Takes pictures of the screen with each format, and sends nothing. Sharing pauses").show(ui, |ui| {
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
    theme::section(ui, "Login screen");
    theme::group(ui, |ui| {
        let on = app.state.login_screen;
        let more = "For when nobody is logged in here. It is a machine of its own with a PIN, and your own screen is never shown this way";
        Row::new(if on { "The login screen is shared" } else { "Share the login screen" }).more(more).right(if on { 230.0 } else { 120.0 }).show(ui, |ui| {
            if !on {
                if ui.button("Turn it on").clicked() {
                    app.ask_in(Dialog::LoginScreen);
                }
                return;
            }
            if ui.button("Turn it off").clicked() {
                app.sure("Stop sharing the login screen?", "This asks for your password, as it runs as root.", "Turn it off", |app| {
                    run(app, "Login screen", command::as_root(&["login-screen", "off"]), false);
                });
            }
            if ui.button("Pair a browser").clicked() {
                run(app, "Pair with the login screen", command::as_root(&["login-screen", "pair"]), false);
            }
        });
    });
}

#[cfg(target_os = "linux")]
fn turn_on(app: &mut App, address: &str) {
    run(app, "Login screen", command::as_root(&["login-screen", "on", address]), false);
}

/// The service on Windows. It asks its questions in a terminal, as an administrator has to answer them.
#[cfg(windows)]
fn special(app: &mut App, ui: &mut Ui) {
    theme::section(ui, "Login and lock screen");
    theme::group(ui, |ui| {
        let more = "A service shares the whole computer as a machine of its own with a PIN, also its login and lock screens and questions about administrator rights";
        Row::new("Share them too").more(more).right(120.0).show(ui, |ui| {
            if ui.button("Turn it on").clicked() {
                app.ask_in(Dialog::LoginScreen);
            }
        });
        theme::rule(ui);
        Row::new("When it is on").more("These open a terminal as administrator").right(260.0).show(ui, |ui| {
            for (name, args) in [("Remove the service", "service off"), ("Pair a browser", "service pair")] {
                if ui.button(name).clicked() && let Err(e) = as_admin(args) {
                    app.fail(format!("{e:#}"));
                }
            }
        });
        theme::rule(ui);
        games(app, ui, as_admin);
    });
}

/// `admin` runs a command as administrator. The switch moves when that has done something.
#[cfg(any(windows, test))]
pub fn games(app: &mut App, ui: &mut Ui, admin: fn(&str) -> anyhow::Result<()>) {
    let (there, mut on) = (app.state.service, app.state.games);
    let more = if there { "For games that ignore viewers of the service. Online games may ban you for it" } else { "Needs the service above. Online games may ban you for it" };
    if !ui.add_enabled_ui(there, |ui| theme::switch(ui, &mut on, "Mouse and keyboard in games", more).changed()).inner {
        return;
    }
    let go = move |app: &mut App| {
        if let Err(e) = admin(if on { "service games on" } else { "service games off" }) {
            app.fail(format!("{e:#}"));
        }
    };
    if !on {
        return go(app);
    }
    let text = "Online games may refuse it, or ban your account for it. Read the rules of yours first.\n\nThis installs a small driver, in a terminal as administrator. Whoever is watching through the service is cut off until that is done.";
    app.sure("Let games hear viewers?", text, "Turn it on", go);
}

#[cfg(windows)]
fn turn_on(app: &mut App, address: &str) {
    if let Err(e) = as_admin(&format!("service on {address}")) {
        app.fail(format!("{e:#}"));
    }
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

#[cfg(not(any(windows, target_os = "linux")))]
fn turn_on(_: &mut App, _: &str) {}

/// Asks for a server. What is used of it is a plain address, safe to put in a command.
pub fn login_screen(app: &mut App, ctx: &Context) {
    let ((go, stop), left) = theme::dialog(ctx, "login screen", "Share the login screen", 420.0, |ui| {
        ui.label(if cfg!(windows) { "This opens a terminal as administrator." } else { "This asks for your password, as it runs as root." });
        let first = app.state.places.first().map(|p| p.page.clone()).unwrap_or_default();
        let r = theme::field(ui, "On this server", &mut app.typed.special, if first.is_empty() { "203.0.113.5 or stream.example.com" } else { &first }, false);
        begin(ui, &r);
        if app.typed.special.is_empty() && !first.is_empty() {
            theme::small(ui, format!("Leave it empty for {first}."));
        }
        app.trouble(ui);
        let ready = !app.typed.special.trim().is_empty() || !first.is_empty();
        let enter = ready && theme::entered(ui, &r);
        theme::buttons(ui, |ui| {
            let stop = ui.button("Cancel").clicked();
            (ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Turn it on").clicked()).inner || enter, stop)
        })
    });
    if go {
        let typed = app.typed.special.trim().to_string();
        let address = if typed.is_empty() { app.state.places[0].page.clone() } else { typed };
        match net::parse(&address) {
            Ok((address, _)) => {
                app.close();
                turn_on(app, &address);
            }
            Err(e) => app.fail(format!("{e:#}")),
        }
    }
    if stop || left {
        app.close();
    }
}

/// The login of a server's page. Only whoever runs the server needs it.
fn password(app: &mut App, ui: &mut Ui) {
    theme::section(ui, "Your server");
    theme::group(ui, |ui| {
        Row::new("Login for its page").more("Makes a user and a password to put in server.toml. Only for whoever runs the server").right(130.0).show(ui, |ui| {
            if ui.button("Make a login").clicked() {
                app.ask_in(Dialog::Login);
            }
        });
    });
}

pub fn make_login(app: &mut App, ctx: &Context) {
    if let Some(text) = app.login.clone() {
        let ((copy, close), left) = theme::dialog(ctx, "login", "The login is made", 480.0, |ui| {
            ui.label("Put this at the end of server.toml on the server, in place of any [login] there, and restart it:");
            theme::terminal(ui, text.trim_end(), 120.0);
            theme::buttons(ui, |ui| {
                let close = ui.button("Close").clicked();
                (theme::primary(ui, "Copy the login").clicked(), close)
            })
        });
        if copy {
            app.copy(text);
        }
        if close || left {
            app.close();
        }
        return;
    }
    let ((go, stop), left) = theme::dialog(ctx, "login", "Make a login", 380.0, |ui| {
        let r = theme::field(ui, "User", &mut app.typed.user, "", false);
        begin(ui, &r);
        theme::field(ui, "New password", &mut app.typed.password, "at least 8 characters", true);
        let r = theme::field(ui, "Password again", &mut app.typed.password_again, "", true);
        let t = &app.typed;
        if !t.password_again.is_empty() && !t.password.starts_with(&t.password_again) {
            theme::wrong(ui, "The two are different.");
        }
        app.trouble(ui);
        let ready = !t.user.trim().is_empty() && t.password.chars().count() >= 8 && t.password == t.password_again && !app.doing(|j| matches!(j, Job::Password { .. }));
        let enter = ready && theme::entered(ui, &r);
        theme::buttons(ui, |ui| {
            let stop = ui.button("Cancel").clicked();
            (ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Make the login").clicked()).inner || enter, stop)
        })
    });
    if go {
        app.job(Job::Password { user: app.typed.user.trim().into(), password: app.typed.password.clone() }, "Making the login");
    }
    if stop || left {
        app.close();
    }
}

/// How much of a log is shown.
const LINES: usize = 300;

fn log(app: &mut App, ui: &mut Ui) {
    theme::section(ui, "When something is wrong");
    theme::group(ui, |ui| {
        let idle = !app.doing(|j| matches!(j, Job::Log | Job::Timing));
        let timing = if app.state.share.timing_log { "Capture, encoding, sending and input, every two seconds" } else { "Only noted while that is on in Settings" };
        for (i, (name, more, button, job)) in [
            ("Log of sharing", "What sharing had to say", "Show the log", Job::Log),
            ("How long each step took", timing, "Show the times", Job::Timing),
        ].into_iter().enumerate() {
            if i > 0 {
                theme::rule(ui);
            }
            Row::new(name).more(more).right(140.0).show(ui, |ui| {
                if ui.add_enabled(idle, eframe::egui::Button::new(button)).clicked() {
                    app.job(job, "Reading");
                }
            });
        }
    });
}

pub fn show_log(app: &mut App, ctx: &Context) {
    let Some(text) = &app.log else { return app.close() };
    let cut = text.rmatch_indices('\n').nth(LINES).map_or(0, |(i, _)| i + 1);
    let ((copy, close), left) = theme::dialog(ctx, "log", "Log", 900.0, |ui| {
        theme::terminal(ui, &text[cut..], (ctx.content_rect().height() - 230.0).max(120.0));
        if cut > 0 {
            theme::small(ui, format!("The last {LINES} lines. Copy takes all of it."));
        }
        theme::buttons(ui, |ui| {
            let close = ui.button("Close").clicked();
            (ui.button("Copy").clicked(), close)
        })
    });
    if copy {
        app.copy(text.clone());
    }
    if close || left {
        app.close();
    }
}
