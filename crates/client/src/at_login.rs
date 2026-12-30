//! Windows: what starts when somebody logs in, in the same place as the installer uses. `""` is
//! sharing, and `"Tray"` the icon beside the clock.

use anyhow::Result;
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

pub fn set_sharing(on: bool) -> Result<()> {
    let it = crate::command()?;
    set("", on.then(|| (it, "share")))
}
