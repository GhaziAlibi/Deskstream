//! The driver behind the keyboard and mouse that games hear, see crates/input-driver. Goes in and out with
//! the service, as both take an administrator, and as only the service may use it.

use crate::service;
use anyhow::{Context, Result, bail};
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
use windows::Win32::{
    System::{Com::CoTaskMemFree, Threading::CREATE_NO_WINDOW},
    UI::Shell::{FOLDERID_System, FOLDERID_Windows, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
};
use windows::core::GUID;

/// Beside deskstream.exe.
pub const DLL: &str = "deskstream-input.dll";
const INF: &str = include_str!("../../input-driver/deskstream-input.inf");
const SCRIPT: &str = include_str!("driver.ps1");

/// Asked from Windows, as anything a user sets could point elsewhere.
pub fn known(folder: &GUID) -> Result<PathBuf> {
    // SAFETY: the text is copied before it is freed.
    unsafe {
        let p = SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None)?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.as_ptr().cast()));
        Ok(s?.into())
    }
}

fn run(vars: &[(&str, &str)]) -> Result<String> {
    let o = Command::new(known(&FOLDERID_System)?.join(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .envs(vars.iter().copied())
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()?;
    if !o.status.success() {
        bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// What was installed: the name that Windows gave it, its certificate, and what it was made of.
struct Installed {
    inf: String,
    certificate: String,
    made_of: String,
}

/// Everyone can read it, so that the window knows, and only administrators can write there.
fn note() -> Result<PathBuf> {
    Ok(service::folder()?.join("driver.txt"))
}

/// Up to v0.1.26 only administrators could read it. A copy, as a moved file keeps its permissions.
fn move_note() -> Result<()> {
    let old = service::state()?.join("driver.txt");
    if old.exists() {
        std::fs::copy(&old, note()?)?;
        std::fs::remove_file(old)?;
    }
    Ok(())
}

fn installed() -> Option<Installed> {
    let t = std::fs::read_to_string(note().ok()?).ok()?;
    let mut l = t.lines().map(String::from);
    Some(Installed { inf: l.next()?, certificate: l.next()?, made_of: l.next()? })
}

/// Whether Windows still has it.
fn there(i: &Installed) -> bool {
    known(&FOLDERID_Windows).is_ok_and(|d| d.join("INF").join(&i.inf).exists())
}

/// Anyone may ask this.
pub fn is_on() -> bool {
    installed().is_some_and(|i| there(&i))
}

/// Whether this process may have the devices.
pub fn ready() -> bool {
    service::elevated() && installed().is_some()
}

/// Returns whether it did anything, which is not so if this one is installed. Call it while the service
/// is stopped, as that uses the old one.
pub fn install(dll: &Path) -> Result<bool> {
    let code = std::fs::read(dll).with_context(|| format!("cannot read {}", dll.display()))?;
    let mut all = ring::digest::Context::new(&ring::digest::SHA256);
    [&code, INF.as_bytes(), SCRIPT.as_bytes()].into_iter().for_each(|b| all.update(b));
    let made_of = wire::b64(all.finish().as_ref());
    move_note()?;
    if installed().is_some_and(|i| i.made_of == made_of && there(&i)) {
        return Ok(false);
    }
    remove()?;

    // Only administrators can write there.
    let dir = service::state()?.join("driver");
    std::fs::create_dir_all(&dir)?;
    let r = (|| {
        std::fs::write(dir.join("deskstream-input.inf"), INF)?;
        std::fs::write(dir.join(DLL), &code)?;
        let said = run(&[("DO", "install"), ("DIR", dir.to_str().context("odd folder")?)])?;
        let [inf, certificate] = said.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>()[..] else { bail!("{said}") };
        std::fs::write(note()?, format!("{inf}\n{certificate}\n{made_of}\n"))?;
        // So that viewers do not wait for what Windows does the first time.
        media::try_devices()
    })();
    let _ = std::fs::remove_dir_all(&dir);
    if r.is_err() {
        // A driver that does not work is of no use, and this one is tried again next time.
        let _ = remove();
    }
    r.map(|()| true)
}

/// Takes back all that `install` did.
pub fn remove() -> Result<()> {
    move_note()?;
    if let Some(i) = installed() {
        run(&[("DO", "remove"), ("INF", &i.inf), ("CERTIFICATE", &i.certificate)])?;
        std::fs::remove_file(note()?)?;
    }
    Ok(())
}
