//! What starts when somebody logs in to this computer.

use anyhow::Result;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};

/// The icon beside the clock.
pub fn icon() -> bool {
    os::get("Tray")
}

pub fn set_icon(on: bool) -> Result<()> {
    let me = client::this_program()?;
    os::set("Tray", on.then(|| (me, "tray")))
}

/// Sharing. On Linux, that goes with starting and stopping it.
#[cfg(windows)]
pub fn sharing() -> bool {
    os::get("")
}

#[cfg(windows)]
pub fn set_sharing(on: bool) -> Result<()> {
    let it = client::command()?;
    os::set("", on.then(|| (it, "share")))
}

#[cfg(target_os = "linux")]
fn file(base: &Path) -> PathBuf {
    base.join("autostart/deskstream-tray.desktop")
}

/// The path as a desktop file wants it: quoted, and then with every backslash doubled.
#[cfg(target_os = "linux")]
fn entry(exe: &str, arg: &str) -> String {
    let mut quoted = String::new();
    for c in exe.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
        if c == '%' {
            quoted.push(c);
        }
    }
    let quoted = quoted.replace('\\', "\\\\");
    format!("[Desktop Entry]\nType=Application\nName=Deskstream\nComment=Shows whether this screen is shared\nExec=\"{quoted}\" {arg}\nIcon=deskstream\nNoDisplay=true\n")
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;
    use anyhow::Context;

    fn base() -> Option<PathBuf> {
        client::config::default_path().parent().and_then(Path::parent).map(Into::into)
    }

    pub fn get(_: &str) -> bool {
        base().is_some_and(|b| file(&b).exists())
    }

    pub fn set(_: &str, run: Option<(PathBuf, &str)>) -> Result<()> {
        let to = file(&base().context("no config folder")?);
        match run {
            Some((exe, arg)) => {
                std::fs::create_dir_all(to.parent().unwrap())?;
                std::fs::write(&to, entry(exe.to_str().context("the path of this program is not plain text")?, arg))?;
            }
            None if to.exists() => std::fs::remove_file(&to)?,
            None => {}
        }
        Ok(())
    }
}

/// The same place as the installer uses for sharing at login.
#[cfg(windows)]
mod os {
    use super::*;
    use windows::{
        Win32::{Foundation::ERROR_FILE_NOT_FOUND, System::Registry::*},
        core::{HSTRING, w},
    };

    const RUN: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

    pub fn get(what: &str) -> bool {
        let name = HSTRING::from(format!("Deskstream{what}"));
        // SAFETY: only asks whether it is there.
        unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, &name, RRF_RT_REG_SZ, None, None, None) }.is_ok()
    }

    pub fn set(what: &str, run: Option<(std::path::PathBuf, &str)>) -> Result<()> {
        let name = HSTRING::from(format!("Deskstream{what}"));
        // SAFETY: the text ends with a zero and outlives the call that is given its size.
        unsafe {
            match run {
                Some((exe, arg)) => {
                    let text: Vec<u16> = format!("\"{}\" {arg}\0", exe.display()).encode_utf16().collect();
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
}

#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    use super::*;

    pub fn get(_: &str) -> bool {
        false
    }
    pub fn set(_: &str, _: Option<(std::path::PathBuf, &str)>) -> Result<()> {
        anyhow::bail!("not on this system")
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn any_path_can_be_started() {
        assert!(entry("/usr/bin/deskstream-ui", "tray").contains("\nExec=\"/usr/bin/deskstream-ui\" tray\n"));
        assert!(entry(r#"/a b/100%/$x"\"#, "tray").contains(r#"Exec="/a b/100%%/\\$x\\"\\\\" tray"#));
    }
}
