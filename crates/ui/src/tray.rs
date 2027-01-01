//! The icon beside the clock: shows whether this screen is shared and watched, also while the window is
//! closed. A program of its own, as a window that is closed then costs nothing.

use crate::{close_window, icon::{self, Look}, jobs, watch::Watch};
use anyhow::{Context, Result};
use client::status::State;
use std::{path::{Path, PathBuf}, process::{Command, Stdio}, thread::JoinHandle, time::Duration};

const EVERY: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Open,
    Start,
    Stop,
    Quit,
}

/// What the menu offers. The first line only says how things are.
fn menu(s: &State) -> Vec<(String, Option<Act>)> {
    let mut m = vec![(s.words(), None), ("Open Deskstream".to_string(), Some(Act::Open))];
    let own = s.joined && s.problem.is_none();
    if own && !s.shared || !s.joined && s.service && !s.service_runs {
        m.push(("Share this screen".into(), Some(Act::Start)));
    }
    if own && s.shared || s.service_runs {
        m.push(("Stop sharing".into(), Some(Act::Stop)));
    }
    m.push((if s.open() { "Quit, and stop sharing" } else { "Quit" }.into(), Some(Act::Quit)));
    m
}

/// Opens the window, or brings an open one up. `token` lets it take the focus on Wayland.
fn open(path: &Path, notice: Option<&str>, token: Option<String>) -> Result<()> {
    let mut c = Command::new(client::this_program()?);
    c.arg("--config").arg(path);
    if let Some(n) = notice {
        c.args(["--notice", n]);
    }
    if let Some(t) = token {
        c.env("XDG_ACTIVATION_TOKEN", t);
    }
    let mut child = c.stdin(Stdio::null()).spawn().context("cannot open the window")?;
    // Or it would stay in the list of processes when it is closed.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Ends all of Deskstream. The window goes first, as what runs there may begin to share again.
fn quit(path: &Path) -> Result<()> {
    let closed = close_window(path);
    // Whatever came of that, the screen must not stay shared.
    if path.exists() || client::status::look(path).service_runs {
        jobs::simply(path, &["share", "stop"])?;
    }
    closed
}

/// Shares this screen without being asked, where the settings or `asked` say so.
pub fn share_on_start(path: &Path, asked: bool) -> Option<JoinHandle<()>> {
    let s = client::status::look(path);
    (!s.shared && (s.share.starts() || asked && s.joined && s.share.enabled)).then(|| act(path, Act::Start, None))
}

/// Starts and stops on a thread, as both take a moment. What goes wrong is shown in the window.
fn act(path: &Path, act: Act, token: Option<String>) -> JoinHandle<()> {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let sharing = |what: &str| jobs::simply(&path, &["share", what]).map(drop);
        let r = match act {
            Act::Open => open(&path, None, token),
            Act::Start => sharing("start"),
            Act::Stop => sharing("stop"),
            Act::Quit => quit(&path).map(|()| std::process::exit(0)),
        };
        if let Err(e) = r {
            eprintln!("{e:#}");
            let _ = open(&path, Some(&format!("{e:#}")), None);
        }
    })
}

#[cfg(target_os = "linux")]
pub fn run(path: PathBuf) -> Result<()> {
    use ksni::{Icon, MenuItem, ToolTip, blocking::TrayMethods, menu::StandardItem};

    #[derive(Clone)]
    struct Tray {
        path: PathBuf,
        state: State,
    }

    impl ksni::Tray for Tray {
        fn id(&self) -> String {
            "deskstream".into()
        }
        fn title(&self) -> String {
            "Deskstream".into()
        }
        fn icon_pixmap(&self) -> Vec<Icon> {
            [22, 32, 48].into_iter().map(|size| {
                let mut data = icon::draw(size, Look::of(&self.state));
                // Alpha comes first here.
                data.chunks_exact_mut(4).for_each(|p| p.rotate_right(1));
                Icon { width: size as i32, height: size as i32, data }
            }).collect()
        }
        fn tool_tip(&self) -> ToolTip {
            ToolTip { title: "Deskstream".into(), description: self.state.words(), ..Default::default() }
        }
        fn activate(&mut self, _: i32, _: i32, token: Option<String>) {
            act(&self.path, Act::Open, token);
        }
        fn menu(&self) -> Vec<MenuItem<Self>> {
            menu(&self.state).into_iter().map(|(label, what)| StandardItem {
                label,
                enabled: what.is_some(),
                activate: Box::new(move |t: &mut Self, token| if let Some(a) = what { act(&t.path, a, token); }),
                ..Default::default()
            }.into()).collect()
        }
    }

    let watch = Watch::new(path.clone(), || {});
    let first = watch.now();
    let tray = Tray { path: path.clone(), state: first.clone() };
    // Right after a login, the desktop may not be ready for it yet.
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let handle = loop {
        match tray.clone().spawn() {
            Ok(h) => break h,
            Err(_) if std::time::Instant::now() < until => std::thread::sleep(Duration::from_secs(2)),
            Err(e) => return Err(e).context("this desktop has no place for the icon"),
        }
    };
    let mut last = first;
    while !handle.is_stopped() {
        std::thread::sleep(EVERY);
        let now = watch.now();
        if now != last {
            last = now.clone();
            handle.update(|t| t.state = now);
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn run(path: PathBuf) -> Result<()> {
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent, menu::{Menu, MenuEvent, MenuItem}};
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, SetTimer, TranslateMessage};

    let draw = |s: &State| Icon::from_rgba(icon::draw(32, Look::of(s)), 32, 32);
    let build = |s: &State| -> Result<(Menu, Vec<(tray_icon::menu::MenuId, Act)>)> {
        let (m, mut ids) = (Menu::new(), vec![]);
        for (label, what) in menu(s) {
            let item = MenuItem::new(label, what.is_some(), None);
            m.append(&item)?;
            ids.extend(what.map(|a| (item.id().clone(), a)));
        }
        Ok((m, ids))
    };
    let watch = Watch::new(path.clone(), || {});
    let mut last = watch.now();
    let (m, mut ids) = build(&last)?;
    let tip = |s: &State| format!("Deskstream: {}", s.words());
    let icon = TrayIconBuilder::new().with_menu(Box::new(m)).with_menu_on_left_click(false).with_icon(draw(&last)?).with_tooltip(tip(&last)).build()?;
    // SAFETY: plain calls on the thread that owns the icon, whose events they deliver.
    unsafe {
        SetTimer(None, 0, EVERY.as_millis() as u32, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            while let Ok(e) = MenuEvent::receiver().try_recv() {
                if let Some((_, a)) = ids.iter().find(|(id, _)| *id == e.id) {
                    act(&path, *a, None);
                }
            }
            while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                if matches!(e, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
                    act(&path, Act::Open, None);
                }
            }
            let now = watch.now();
            if now != last {
                let (m, i) = build(&now)?;
                icon.set_menu(Some(Box::new(m)));
                icon.set_icon(Some(draw(&now)?))?;
                icon.set_tooltip(Some(tip(&now)))?;
                (ids, last) = (i, now);
            }
        }
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn run(_: PathBuf) -> Result<()> {
    anyhow::bail!("there is no icon on this system")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_fits_what_goes_on() {
        let acts = |s: &State| menu(s).into_iter().filter_map(|m| m.1).collect::<Vec<_>>();
        let mut s = State::default();
        assert_eq!(acts(&s), [Act::Open, Act::Quit]);
        s.joined = true;
        assert_eq!(acts(&s), [Act::Open, Act::Start, Act::Quit]);
        s.shared = true;
        assert_eq!(acts(&s), [Act::Open, Act::Stop, Act::Quit]);
        assert!(menu(&s)[0].1.is_none() && menu(&s)[3].0.contains("stop sharing"));
        s.problem = Some("x".into());
        assert_eq!(acts(&s), [Act::Open, Act::Quit]);

        // The service shares without this screen, and also where this user has joined nothing.
        let mut s = State { joined: true, service: true, service_runs: true, ..State::default() };
        assert_eq!(acts(&s), [Act::Open, Act::Start, Act::Stop, Act::Quit]);
        assert!(menu(&s)[4].0.contains("stop sharing"));
        s.joined = false;
        assert_eq!(acts(&s), [Act::Open, Act::Stop, Act::Quit]);
        s.service_runs = false;
        assert_eq!(acts(&s), [Act::Open, Act::Start, Act::Quit]);
    }
}
