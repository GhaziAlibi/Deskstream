//! Windows: what starts when somebody logs in, in the same place as the installer uses. `""` is
//! sharing, and `"Tray"` the icon beside the clock. Both are the icon, which has no window of its own and
//! shares where `on_start` says so.

use crate::config;
use anyhow::Result;
use std::path::{Path, PathBuf};
use windows::{
    Win32::{Foundation::ERROR_FILE_NOT_FOUND, System::Registry::*},
    core::{HSTRING, w},
};

const RUN: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn get(what: &str) -> bool {
    read(what).is_some()
}

/// The command that starts. Cut off where it is longer than any path.
fn read(what: &str) -> Option<String> {
    let name = HSTRING::from(format!("Deskstream{what}"));
    let mut text = vec![0u16; 40_000];
    let mut size = size_of_val(&text[..]) as u32;
    // SAFETY: the call is given the size of the buffer, and sets how much of it is used.
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, &name, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
    text.truncate(size as usize / 2);
    Some(String::from_utf16_lossy(&text).trim_end_matches('\0').into())
}

fn line(exe: &Path, arg: &str) -> String {
    format!("\"{}\" {arg}", exe.display())
}

pub fn set(what: &str, run: Option<(PathBuf, &str)>) -> Result<()> {
    let name = HSTRING::from(format!("Deskstream{what}"));
    // SAFETY: the text ends with a zero and outlives the call that is given its size.
    unsafe {
        match run {
            Some((exe, arg)) => {
                let text: Vec<u16> = (line(&exe, arg) + "\0").encode_utf16().collect();
                RegSetKeyValueW(HKEY_CURRENT_USER, RUN, &name, REG_SZ.0, Some(text.as_ptr().cast()), size_of_val(&text[..]) as u32).ok()?;
            }
            None => {
                let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, &name);
                if r != ERROR_FILE_NOT_FOUND {
                    r.ok()?;
                }
            }
        }
    }
    Ok(())
}

/// The icon, in the folder of this program.
fn icon() -> Result<(PathBuf, &'static str)> {
    Ok((crate::this_program()?.with_file_name(format!("{}.exe", crate::WINDOW)), "tray"))
}

/// It knows only the usual config.
fn usual(path: &Path) -> bool {
    std::path::absolute(path).ok() == std::path::absolute(config::default_path()).ok()
}

/// Whether sharing starts after every login.
pub fn share(path: &Path, on: bool) -> Result<()> {
    if !usual(path) {
        return Ok(());
    }
    set("", if on { Some(icon()?) } else { None })
}

/// The installer knows no config yet, and versions before this one noted nothing there. Brings what they
/// set up into the config.
pub fn adopt(path: &Path) -> Result<()> {
    let Some(now) = read("").filter(|_| usual(path) && path.exists()) else { return Ok(()) };
    let (exe, arg) = icon()?;
    if now != line(&exe, arg) && exe.is_file() {
        config::save_share(path, &[("on_start", "true".into())])?;
        share(path, true)?;
    }
    Ok(())
}
