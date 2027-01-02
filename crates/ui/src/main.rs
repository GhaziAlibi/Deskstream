//! `deskstream-ui`: a window and an icon beside the clock for what `deskstream` does, so that everyday
//! use needs no terminal. It does nothing itself: every button runs a `deskstream` command, and
//! `deskstream status` tells it how things are.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod autostart;
mod command;
mod icon;
mod jobs;
mod list;
mod pages;
mod theme;
mod tray;
mod watch;

use anyhow::{Context, Result, bail};
use eframe::egui;
use look::glyph;
use std::{fs::File, path::{Path, PathBuf}, process::{Command, Stdio}, time::{Duration, Instant}};

const USAGE: &str = "\
deskstream-ui           open the window
deskstream-ui tray      only the icon beside the clock

Both take [--config FILE].";

/// Another copy asks the one with the window to show it.
const SHOW: &str = "window.show";
/// The icon asks it to end, as everything does.
const QUIT: &str = "window.quit";

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str| -> Result<Option<String>> {
        let Some(i) = args.iter().position(|a| a == flag) else { return Ok(None) };
        if i + 1 >= args.len() {
            bail!("{flag} needs a value");
        }
        args.remove(i);
        Ok(Some(args.remove(i)))
    };
    let path = take("--config")?.map_or_else(client::config::default_path, PathBuf::from);
    let path = std::path::absolute(path)?;
    let notice = take("--notice")?;
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => window(path, notice),
        // `share`: also where the config does not say so, as the installer does not know it.
        ["tray", ref more @ ..] if matches!(more, [] | ["share"]) => {
            let held = only(&path, "tray.lock")?;
            let start = (held.is_some() || !more.is_empty()).then(|| tray::share_on_start(&path, !more.is_empty())).flatten();
            if held.is_some() {
                return tray::run(path);
            }
            start.map(std::thread::JoinHandle::join);
            Ok(())
        }
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["version" | "--version" | "-V"] => {
            println!("deskstream-ui {}", client::VERSION);
            Ok(())
        }
        _ => bail!("unknown command\n\n{USAGE}"),
    }
}

/// `None`: another copy has it. The first one keeps it until it ends.
fn only(path: &Path, name: &str) -> Result<Option<File>> {
    let dir = path.parent().context("bad config path")?;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let f = File::options().write(true).create(true).truncate(false).open(dir.join(name)).with_context(|| format!("cannot write in {}", dir.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn window(path: PathBuf, notice: Option<String>) -> Result<()> {
    let show = path.with_file_name(SHOW);
    let Some(_held) = only(&path, "window.lock")? else {
        return client::config::write_private(&show, notice.unwrap_or_default().as_bytes());
    };
    let _ = std::fs::remove_file(show);
    let _ = std::fs::remove_file(path.with_file_name(QUIT));
    if let Err(e) = start_tray(&path) {
        eprintln!("no icon: {e:#}");
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Deskstream")
            .with_app_id("deskstream")
            .with_inner_size([860.0, 640.0])
            .with_min_inner_size([700.0, 480.0])
            .with_icon(egui::IconData { rgba: icon::draw(64, icon::Look::On), width: 64, height: 64 }),
        ..Default::default()
    };
    eframe::run_native("Deskstream", options, Box::new(|cc| {
        theme::set(&cc.egui_ctx, true);
        #[cfg(target_os = "linux")]
        theme::follow(&cc.egui_ctx);
        Ok(Box::new(app::App::new(path, notice, &cc.egui_ctx)))
    }))
    .map_err(|e| anyhow::anyhow!("cannot open a window: {e}"))
}

/// Ends the window, if there is one, and waits until it has.
fn close_window(path: &Path) -> Result<()> {
    let quit = path.with_file_name(QUIT);
    let until = Instant::now() + Duration::from_secs(5);
    while only(path, "window.lock")?.is_none() {
        if Instant::now() > until {
            bail!("the window does not close");
        }
        client::config::write_private(&quit, b"")?;
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(quit);
    Ok(())
}

/// Ends at once if there is one already.
fn start_tray(path: &Path) -> Result<()> {
    let mut c = Command::new(client::this_program()?);
    c.arg("--config").arg(path).arg("tray").stdin(Stdio::null());
    // It stays when the window, or the terminal it was started from, is closed.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let mut child = c.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
