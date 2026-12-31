//! What `deskstream` does, for the command itself and for the window in `crates/ui`.

#[cfg(windows)]
pub mod at_login;
pub mod bench;
pub mod cli;
mod clipboard;
pub mod config;
#[cfg(windows)]
mod driver;
mod files;
pub mod join;
#[cfg(target_os = "linux")]
pub mod login_screen;
pub mod pair;
pub mod pin;
mod rate;
pub mod say;
#[cfg(windows)]
pub mod service;
pub mod share;
pub mod start;
pub mod status;
pub mod timing;
pub mod trust;
pub mod tune;
pub mod watching;

use anyhow::{Context, Result, bail};
use std::path::PathBuf;

/// Set for releases, whose number comes from the tag.
pub const VERSION: &str = match option_env!("DESKSTREAM_VERSION") {
    Some(v) => v,
    None => "built from source",
};

/// The window, which starts the command for everything that has to go on without it.
pub const WINDOW: &str = "deskstream-ui";

/// Where this program is, also after an update has replaced it.
pub fn this_program() -> Result<PathBuf> {
    let p = std::env::current_exe().context("cannot tell where this program is")?;
    #[cfg(target_os = "linux")]
    if let Some(p) = p.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        return Ok(p.into());
    }
    Ok(p)
}

/// The `deskstream` command: this program, or the one beside it for the window.
pub fn command() -> Result<PathBuf> {
    let me = this_program()?;
    if me.file_stem().is_none_or(|n| n != WINDOW) {
        return Ok(me);
    }
    let it = me.with_file_name(format!("deskstream{}", std::env::consts::EXE_SUFFIX));
    if !it.is_file() {
        bail!("the `deskstream` command is missing; it belongs in {}", it.parent().unwrap_or(&it).display());
    }
    Ok(it)
}

pub fn browser(url: &str) -> std::process::Command {
    #[cfg(windows)]
    let (program, args) = ("rundll32", ["url.dll,FileProtocolHandler", url]);
    #[cfg(not(windows))]
    let (program, args) = ("xdg-open", [url]);
    let mut c = std::process::Command::new(program);
    c.args(args);
    c
}

pub fn open_browser(url: &str) -> Result<()> {
    browser(url).spawn().with_context(|| format!("cannot open a browser; go to {url}"))?;
    Ok(())
}
