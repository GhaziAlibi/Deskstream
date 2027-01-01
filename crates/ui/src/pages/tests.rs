//! Clicks through the pages without a window, on files of their own.

use crate::{app::{App, Page}, command::tests::folder, theme};
use client::{config, trust::{Role, Trust}, watching::{self, Watcher}};
use eframe::egui::{Role as What, Vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{path::{Path, PathBuf}, sync::Mutex, time::{Duration, Instant}};

type Window = Harness<'static, Option<App>>;

fn window(path: &Path) -> Window {
    let path: PathBuf = path.into();
    let mut set = false;
    let mut w = Harness::builder().with_size(Vec2::new(820.0, 1500.0)).with_max_steps(200).build_ui_state(move |ui, app: &mut Option<App>| {
        if !std::mem::replace(&mut set, true) {
            theme::set(ui.ctx(), false);
            *app = Some(App::new(path.clone(), None, ui.ctx()));
            return ui.ctx().request_repaint();
        }
        app.as_mut().unwrap().draw(ui);
    }, None);
    w.run_ok();
    w
}

/// Draws until something is so. The files are read and written on other threads.
fn until(w: &mut Window, what: &str, f: impl Fn(&Window) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        w.run_steps(2);
        if f(w) {
            return;
        }
        assert!(Instant::now() < end, "{what}: {:?}", w.state().as_ref().unwrap().notice.as_ref().map(|n| &n.text));
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn click(w: &mut Window, name: &str) {
    w.get_by_role_and_label(What::Button, name).click();
    w.run_steps(3);
}

fn go(w: &mut Window, page: Page) {
    w.state_mut().as_mut().unwrap().page = page;
    w.run_steps(3);
}

fn configured() -> (PathBuf, PathBuf) {
    let dir = folder();
    let path = dir.join("client.toml");
    std::fs::write(&path, config::template("https://a.example", None)).unwrap();
    let s = config::load(&path).unwrap().servers().remove(0);
    s.identity(true).unwrap();
    s.save("desk", None).unwrap();
    (dir, path)
}

#[test]
fn a_new_computer_is_asked_for_a_server() {
    let dir = folder();
    let mut w = window(&dir.join("client.toml"));
    assert!(w.query_by_label("Share this screen").is_some());
    let field = w.get_by_label("Address of the server");
    field.focus();
    field.type_text("http://a.example");
    w.run_steps(3);
    click(&mut w, "Join");
    // Above the button, and nothing lies over the fields.
    let wrong = w.get_by_label_contains("must start with https").rect();
    assert!(wrong.top() > w.get_by_label("Address of the server").rect().top() && wrong.bottom() < w.get_by_role_and_label(What::Button, "Join").rect().top());
    for page in [Page::Servers, Page::Settings, Page::More] {
        go(&mut w, page);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_question_has_the_keyboard_to_itself() {
    let dir = folder();
    let mut w = window(&dir.join("client.toml"));
    let (tx, answer) = std::sync::mpsc::channel();
    let field = w.get_by_label("Address of the server");
    field.focus();
    field.type_text("a.example");
    w.run_steps(3);
    let ask = client::join::Ask { page: "https://a.example".into(), own: false, wrong: Some("not that one".into()) };
    w.state().as_ref().unwrap().tell(crate::jobs::News::Code(ask, tx));
    until(&mut w, "the question", |w| w.query_by_label("Code").is_some());
    w.run_steps(3);
    assert!(w.get_by_label("Code").is_focused());
    w.get_by_label("Code").type_text("ABCD");
    w.run_steps(3);
    let typed = &w.state().as_ref().unwrap().typed;
    assert_eq!((typed.code.as_str(), typed.address.as_str()), ("ABCD", "a.example"));
    // Giving up is no mistake.
    click(&mut w, "Cancel");
    assert!(answer.recv().is_err());
    w.state().as_ref().unwrap().tell(crate::jobs::News::Done(Err(anyhow::anyhow!("no code"))));
    w.run_steps(5);
    assert!(w.query_by_label("Code").is_none() && w.query_by_label_contains("no code").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn says_why_sharing_ended_or_waits() {
    let (dir, path) = configured();
    config::save_share(&path, &[("enabled", "true".into())]).unwrap();
    watching::ended(&dir, Some("the display is gone"));
    let mut w = window(&path);
    assert!(w.query_by_label("Sharing ended: the display is gone").is_some());
    let held = config::lock(&dir).unwrap();
    config::load(&path).unwrap().servers()[0].set_state(None);
    watching::ended(&dir, None);
    watching::ask(&dir, true);
    until(&mut w, "it asks", |w| w.query_by_label(client::status::ANSWER).is_some());
    watching::ask(&dir, false);
    until(&mut w, "it was answered", |w| w.query_by_label(client::status::ANSWER).is_none());
    // All of it on the page, and what fits in the menu.
    assert!(w.query_by_label("Shared, nobody is watching").is_some() && w.query_by_label("Shared").is_some());
    drop(held);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sharing_can_begin_by_itself() {
    let (dir, path) = configured();
    let mut w = window(&path);
    for on in [true, false] {
        w.get_by_role_and_label(What::CheckBox, "Share again by itself").click();
        until(&mut w, "it is saved", |w| {
            let app = w.state().as_ref().unwrap();
            app.idle() && app.state.share.on_start == on
        });
        assert!(w.state().as_ref().unwrap().changes().is_empty());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn settings_work_with_the_keyboard() {
    let (dir, path) = configured();
    let mut w = window(&path);
    w.set_size(Vec2::new(820.0, 480.0));
    go(&mut w, Page::Settings);
    for (what, name) in [(What::ComboBox, "Largest resolution"), (What::ComboBox, "Lowest resolution"), (What::ComboBox, "Display to begin with"), (What::SpinButton, "Frame rate"), (What::SpinButton, "Highest bitrate")] {
        assert!(w.query_by_role_and_label(what, name).is_some(), "{name}");
    }
    let low = |w: &Window| w.get_by_role_and_label(What::CheckBox, "Log how long each step takes").rect();
    assert!(low(&w).top() > 480.0);
    for _ in 0..40 {
        if w.get_by_role_and_label(What::CheckBox, "Log how long each step takes").is_focused() {
            break;
        }
        w.key_press(eframe::egui::Key::Tab);
        w.run_steps(2);
    }
    w.run_steps(40);
    assert!(w.get_by_role_and_label(What::CheckBox, "Log how long each step takes").is_focused() && low(&w).bottom() <= 480.0, "{:?}", low(&w));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn switches_are_saved_with_everything_else_left_alone() {
    let (dir, path) = configured();
    let before = std::fs::read_to_string(&path).unwrap();
    let mut w = window(&path);
    click(&mut w, "Settings");
    assert!(w.query_by_label("Save").is_none(), "nothing to save");
    w.get_by_role_and_label(What::CheckBox, "Copy and paste text").click();
    w.run_steps(3);
    assert!(w.state().as_ref().unwrap().edited.clipboard);
    // Somebody else changes something in between.
    std::fs::write(&path, before.replace("fps = 120", "fps = 50    # by hand")).unwrap();
    until(&mut w, "the change arrives", |w| w.state().as_ref().unwrap().state.share.fps == 50);
    assert_eq!(std::fs::read_to_string(&path).unwrap().matches("clipboard = false").count(), 1, "not before it is saved");
    click(&mut w, "Save");
    until(&mut w, "it is saved", |w| w.state().as_ref().unwrap().state.share.clipboard);
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after, before.replace("fps = 120", "fps = 50    # by hand").replace("clipboard = false       #", "clipboard = true  #"));
    assert!(w.query_by_label("Save").is_none());

    w.get_by_role_and_label(What::CheckBox, "Send and get files").click();
    w.run_steps(3);
    click(&mut w, "Undo");
    assert!(w.query_by_label("Save").is_none() && !w.state().as_ref().unwrap().edited.files);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn browsers_are_paired_and_removed() {
    let (dir, path) = configured();
    let t = Trust::new(&dir);
    t.add(&[7; 32], Role::Owner).unwrap();
    let fp = wire::e2e::fingerprint(&[7; 32]);
    let mut w = window(&path);
    click(&mut w, "Servers");
    assert!(w.query_by_label(&fp).is_some());
    click(&mut w, "Remove");
    assert_eq!(t.all().len(), 1, "asked first");
    click(&mut w, "Cancel");
    assert!(w.query_by_label("Remove this browser?").is_none() && t.all().len() == 1);
    click(&mut w, "Remove");
    let sure = w.get_all_by_role_and_label(What::Button, "Remove").last().unwrap();
    sure.click();
    until(&mut w, "it is gone", |w| w.query_by_label(&fp).is_none());
    assert!(t.all().is_empty() && w.query_by_label("No browser is paired yet").is_some());

    click(&mut w, "Pair a browser");
    until(&mut w, "a code", |w| w.query_by_label("Copy the link").is_some());
    assert!(w.query_by_label_contains("does not work yet").is_some());
    let link = w.state().as_ref().unwrap().offered.as_ref().unwrap().offer.at[0].link.clone();
    let secret = wire::unb64(link.rsplit('.').next().unwrap()).unwrap();
    t.add(&[8; 32], Role::Owner).unwrap();
    assert!(t.redeem(&secret));
    let new = wire::e2e::fingerprint(&[8; 32]);
    until(&mut w, "it was used", |w| w.query_by_label(&format!("Paired with {new}.")).is_some());
    click(&mut w, "Done");
    until(&mut w, "it is in the list", |w| w.query_by_label(&new).is_some());

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_pin_is_set_and_removed() {
    let (dir, path) = configured();
    let mut w = window(&path);
    click(&mut w, "Settings");
    click(&mut w, "Set a PIN");
    for (label, text) in [("New PIN, at least 6 characters", "246810"), ("Again", "246810")] {
        let f = w.get_by_role_and_label(What::PasswordInput, label);
        f.focus();
        f.type_text(text);
        w.run_steps(3);
    }
    click(&mut w, "Set the PIN");
    until(&mut w, "a PIN", |w| w.state().as_ref().unwrap().state.pin);
    assert!(client::pin::matches(&client::pin::stored(&dir).unwrap(), "246810"));
    until(&mut w, "the dialog is closed", |w| w.state().as_ref().unwrap().dialog.is_none());
    assert!(w.state().as_ref().unwrap().typed.pin.is_empty());
    w.run_steps(3);
    assert!(w.query_by_label("Save").is_none(), "it is saved already");
    click(&mut w, "Remove the PIN");
    assert!(client::pin::stored(&dir).is_some(), "asked first");
    click(&mut w, "Remove");
    until(&mut w, "no PIN", |w| !w.state().as_ref().unwrap().state.pin);
    assert!(client::pin::stored(&dir).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nothing_moves_while_a_browser_is_removed() {
    let (dir, path) = configured();
    let t = Trust::new(&dir);
    (1..=3).for_each(|n| t.add(&[n; 32], Role::Owner).unwrap());
    let fp = [1, 2, 3].map(|n| wire::e2e::fingerprint(&[n; 32]));
    let mut w = window(&path);
    click(&mut w, "Servers");
    const BELOW: &str = "A browser shows its own fingerprint on the page of the server.";
    let place = |w: &Window, label: &str| w.get_by_label(label).rect().left_top();
    let title = |w: &Window| w.get_all_by_label("Servers").last().unwrap().rect();
    let (top, first, second, below) = (title(&w), place(&w, &fp[0]), place(&w, &fp[1]), place(&w, BELOW));
    w.get_all_by_role_and_label(What::Button, "Remove").nth(1).unwrap().click();
    w.run_steps(3);
    assert!(w.query_by_label_contains(&format!("{} can no longer open", fp[1])).is_some());
    w.get_all_by_role_and_label(What::Button, "Remove").last().unwrap().click();
    w.step();
    w.step();
    // The command is slower than two pictures.
    assert_eq!((place(&w, &fp[1]), place(&w, BELOW)), (second, below));
    let mut last = below.y;
    until(&mut w, "it is gone", |w| w.query_by_label(&fp[1]).is_none());
    w.run_steps(20);
    for _ in 0..3 {
        let now = place(&w, BELOW).y;
        assert!(now <= last, "it only ever moves up");
        last = now;
        w.step();
    }
    assert_eq!((title(&w), place(&w, &fp[0]), place(&w, &fp[2])), (top, first, second), "the next one takes its place");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shows_who_is_watching() {
    let (dir, path) = configured();
    config::save_share(&path, &[("enabled", "true".into())]).unwrap();
    let held = config::lock(&dir).unwrap();
    config::load(&path).unwrap().servers()[0].set_state(None);
    let mut w = window(&path);
    assert!(w.query_by_label("Stop sharing").is_some() && w.query_by_label("Nobody").is_some());
    watching::save(&dir, vec![Watcher { fingerprint: "1234-abcd".into(), guest: true, by_login: false, since: 1, page: "https://a.example".into() }]);
    until(&mut w, "somebody watches", |w| w.query_by_label("1234-abcd").is_some());
    go(&mut w, Page::Settings);
    w.get_by_role_and_label(What::CheckBox, "Hear the sound").click();
    w.run_steps(3);
    assert!(w.query_by_label_contains("cuts off whoever is watching").is_some());
    drop(held);
    until(&mut w, "it ended", |w| !w.state().as_ref().unwrap().state.shared);
    go(&mut w, Page::Sharing);
    assert!(w.query_by_label("1234-abcd").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_only_server_can_be_left() {
    let (dir, path) = configured();
    let mut w = window(&path);
    click(&mut w, "Servers");
    click(&mut w, "Leave");
    assert!(path.exists(), "asked again first");
    click(&mut w, "Leave the server");
    until(&mut w, "it is left", |w| !w.state().as_ref().unwrap().state.joined);
    w.run_steps(3);
    assert!(!path.exists() && w.state().as_ref().unwrap().notice.is_none());
    assert!(w.query_by_label("Join a server").is_some() && w.query_by_label("Leave").is_none());
    click(&mut w, "Join a server");
    assert!(w.query_by_label("Address of the server").is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn logs_and_logins_are_shown() {
    let (dir, path) = configured();
    std::fs::write(dir.join("timing.log"), "first\n".to_string() + &"x\n".repeat(400) + "last").unwrap();
    let mut w = window(&path);
    go(&mut w, Page::More);
    click(&mut w, "Show the times");
    until(&mut w, "the log", |w| w.state().as_ref().unwrap().log.is_some());
    w.run_steps(3);
    assert!(w.state().as_ref().unwrap().log.as_ref().unwrap().starts_with("first") && w.query_by_label_contains("The last 300 lines").is_some());

    click(&mut w, "Close");
    assert!(w.state().as_ref().unwrap().log.is_none());
    click(&mut w, "Make a login");
    for (what, label, text) in [(What::TextInput, "User", "me"), (What::PasswordInput, "New password", "long enough"), (What::PasswordInput, "Password again", "long enough")] {
        let f = w.get_by_role_and_label(what, label);
        f.focus();
        f.type_text(text);
        w.run_steps(3);
    }
    click(&mut w, "Make the login");
    until(&mut w, "a login", |w| w.query_by_label("Copy the login").is_some());
    let app = w.state().as_ref().unwrap();
    assert!(app.login.as_ref().unwrap().contains("user = \"me\"") && app.typed.password.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn each_server_makes_its_own_codes() {
    let (dir, path) = configured();
    std::fs::write(&path, config::add_server(&std::fs::read_to_string(&path).unwrap(), "https://b.example", None)).unwrap();
    let mut w = window(&path);
    go(&mut w, Page::Servers);
    w.get_all_by_role_and_label(What::Button, "Pair a browser").nth(1).unwrap().click();
    until(&mut w, "it was never there", |w| w.state().as_ref().unwrap().notice.as_ref().is_some_and(|n| n.text.contains("knows its name")));
    w.get_all_by_role_and_label(What::Button, "Pair a browser").next().unwrap().click();
    until(&mut w, "a code", |w| w.query_by_label("Copy the link").is_some());
    assert!(w.state().as_ref().unwrap().offered.as_ref().unwrap().offer.at.iter().all(|s| s.page.contains("a.example")));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nothing_is_paired_where_logging_in_is_enough() {
    let (dir, path) = configured();
    Trust::new(&dir).add(&[7; 32], Role::Owner).unwrap();
    let mut w = window(&path);
    click(&mut w, "Servers");
    assert!(w.query_by_label("Pair a browser").is_some() && w.query_by_label("Paired browsers").is_some());
    for on in [true, false] {
        w.get_by_role_and_label(What::CheckBox, "Logging in there is enough").click();
        until(&mut w, "it is saved", |w| {
            let app = w.state().as_ref().unwrap();
            app.idle() && (app.state.places[0].login_opens == Some(true)) == on
        });
        w.run_steps(3);
        assert_eq!((w.query_by_label("Pair a browser").is_none(), w.query_by_label("Paired browsers").is_none()), (on, on));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_service_can_be_stopped() {
    let (dir, path) = configured();
    // Without what looks at this computer all the time, as there is no service here.
    let mut w: Window = Harness::builder().with_size(Vec2::new(820.0, 900.0)).build_ui_state(move |ui, app: &mut Option<App>| {
        let app = app.get_or_insert_with(|| {
            theme::set(ui.ctx(), false);
            App::new(path.clone(), None, ui.ctx())
        });
        app.state.joined = true;
        super::sharing::draw(app, ui);
    }, None);
    let mut set = |on| {
        let s = &mut w.state_mut().as_mut().unwrap().state;
        (s.service, s.service_runs) = (true, on);
        w.run_steps(3);
        (w.query_by_label("Share this screen").is_some(), w.query_by_label("Stop sharing").is_some(), w.query_all_by_label("Shared by the service").count() > 0)
    };
    assert_eq!(set(true), (true, true, true));
    assert_eq!(set(false), (true, false, false));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn games_hear_viewers_only_after_a_warning() {
    static RUN: Mutex<Vec<String>> = Mutex::new(vec![]);
    let dir = folder();
    let path = dir.join("client.toml");
    let mut w: Window = Harness::builder().with_size(Vec2::new(820.0, 600.0)).build_ui_state(move |ui, app: &mut Option<App>| {
        let app = app.get_or_insert_with(|| {
            theme::set(ui.ctx(), false);
            App::new(path.clone(), None, ui.ctx())
        });
        super::more::games(app, ui, |what| {
            RUN.lock().unwrap().push(what.into());
            anyhow::ensure!(!what.ends_with("off"), "the terminal did not open");
            Ok(())
        });
        app.dialogs();
    }, None);
    let set = |w: &mut Window, service, games| {
        let s = &mut w.state_mut().as_mut().unwrap().state;
        (s.service, s.games) = (service, games);
        w.run_steps(3);
    };
    let flip = |w: &mut Window| {
        w.get_by_role_and_label(What::CheckBox, "Mouse and keyboard in games").click();
        w.run_steps(3);
    };
    let ran = || std::mem::take(&mut *RUN.lock().unwrap());

    set(&mut w, false, false);
    flip(&mut w);
    assert!(w.query_by_label("Turn it on").is_none() && w.query_by_label_contains("Needs the service").is_some());

    set(&mut w, true, false);
    flip(&mut w);
    assert!(w.query_by_label_contains("ban your account").is_some() && ran().is_empty());
    click(&mut w, "Cancel");
    assert!(w.query_by_label("Turn it on").is_none() && ran().is_empty());
    flip(&mut w);
    click(&mut w, "Turn it on");
    assert_eq!(ran(), ["service games on"]);

    set(&mut w, true, true);
    flip(&mut w);
    assert_eq!(ran(), ["service games off"]);
    assert!(w.state().as_ref().unwrap().notice.as_ref().is_some_and(|n| n.bad));
    std::fs::remove_dir_all(dir).unwrap();
}
