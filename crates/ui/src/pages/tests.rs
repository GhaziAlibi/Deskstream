//! Clicks through the pages without a window, on files of their own.

use crate::{app::{App, Page}, state::tests::folder, theme};
use client::{config, trust::{Role, Trust}, watching::{self, Watcher}};
use eframe::egui::{Role as What, Vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{path::{Path, PathBuf}, time::{Duration, Instant}};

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
    assert!(w.query_by_label_contains("must start with https").is_some());
    for (_, page) in [(0, Page::Browsers), (1, Page::Servers), (2, Page::Settings), (3, Page::More)] {
        go(&mut w, page);
    }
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
    click(&mut w, "Browsers");
    assert!(w.query_by_label(&fp).is_some());
    click(&mut w, "Remove");
    assert_eq!(t.all().len(), 1, "asked again first");
    click(&mut w, "Really remove?");
    until(&mut w, "it is gone", |w| w.query_by_label(&fp).is_none());
    assert!(t.all().is_empty());

    click(&mut w, "Pair a browser");
    until(&mut w, "a code", |w| w.query_by_label("Copy the link").is_some());
    assert!(w.query_by_label_contains("does not work yet").is_some());
    let secret = w.state().as_ref().unwrap().offered.as_ref().unwrap().offer.secret;
    t.add(&[8; 32], Role::Owner).unwrap();
    assert!(t.redeem(&secret));
    let new = wire::e2e::fingerprint(&[8; 32]);
    until(&mut w, "it was used", |w| w.query_by_label(&format!("Paired with {new}.")).is_some());
    click(&mut w, "Done");

    for (label, text) in [("New PIN, at least 6 characters", "246810"), ("Again", "246810")] {
        let f = w.get_by_role_and_label(What::PasswordInput, label);
        f.focus();
        f.type_text(text);
        w.run_steps(3);
    }
    click(&mut w, "Set the PIN");
    until(&mut w, "a PIN", |w| w.state().as_ref().unwrap().state.pin);
    assert!(client::pin::matches(&client::pin::stored(&dir).unwrap(), "246810"));
    until(&mut w, "the fields are empty", |w| w.state().as_ref().unwrap().typed.pin.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shows_who_is_watching() {
    let (dir, path) = configured();
    config::save_share(&path, &[("enabled", "true".into())]).unwrap();
    let held = config::lock(&dir).unwrap();
    config::load(&path).unwrap().servers()[0].set_state(None);
    let mut w = window(&path);
    assert!(w.query_by_label("Stop sharing").is_some() && w.query_by_label("Nobody.").is_some());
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
