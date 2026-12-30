//! `deskstream login-screen`: a service that shares the login screen of a Linux computer, where nobody
//! is there yet to share their desktop. It is a machine of its own, with its own key and browsers, as
//! it runs as root and must not depend on what a user can write.

use crate::{config, join, pair, pin, share};
use anyhow::{Context, Result, bail};
use std::{
    os::unix::{fs::{MetadataExt, PermissionsExt}, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

/// Said before it asks for one.
pub const NEEDS_PIN: &str = "Whoever sees the login screen can try passwords, so it needs a PIN of its own.";
const DIR: &str = "/etc/deskstream/login";
const UNIT: &str = "/etc/systemd/system/deskstream-login.service";
const NAME: &str = "deskstream-login";
/// Where a copy goes when this program is in a place that others can write to.
const COPY: &str = "/usr/local/lib/deskstream/deskstream";

fn config_file() -> PathBuf {
    Path::new(DIR).join("client.toml")
}

fn systemctl(args: &[&str]) -> Result<()> {
    let out = Command::new("systemctl").args(args).output().context("cannot run systemctl")?;
    if !out.status.success() {
        bail!("systemctl {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

fn become_root() -> Result<()> {
    // SAFETY: a plain system call.
    if unsafe { libc::geteuid() } == 0 {
        return Ok(());
    }
    let e = Command::new("sudo").arg(std::env::current_exe()?).args(std::env::args_os().skip(1)).exec();
    bail!("this needs root, and sudo did not start: {e}")
}

/// Whether only root can change what is at this path. Or any user could run programs as root by
/// replacing this one.
fn safe(path: &Path) -> bool {
    path.ancestors().all(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.uid() == 0 && (m.is_symlink() || m.mode() & 0o022 == 0)))
}

fn replace(from: &[u8], to: &Path, mode: u32) -> Result<()> {
    std::fs::create_dir_all(to.parent().context("no folder")?)?;
    // A running program cannot be written to, but it can be replaced.
    let tmp = to.with_extension("new");
    std::fs::write(&tmp, from).with_context(|| format!("cannot write {}", to.display()))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    std::fs::rename(&tmp, to)?;
    Ok(())
}

/// The unit with the program at `exe`.
fn unit(exe: &Path) -> Result<String> {
    let exe = exe.to_str().context("the path of this program is not plain text")?;
    let quoted = format!("\"{}\"", exe.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"));
    Ok(include_str!("../../../deploy/deskstream-login.service").replace("/usr/bin/deskstream", &quoted))
}

pub async fn on(address: Option<&str>) -> Result<()> {
    become_root()?;
    if !Path::new("/run/systemd/system").exists() {
        bail!("this needs systemd, which this computer does not use");
    }
    let path = config_file();
    std::fs::create_dir_all(DIR)?;
    std::fs::set_permissions(DIR, std::fs::Permissions::from_mode(0o700))?;
    if address.is_none() && !path.exists() {
        bail!("say on which server to show it: deskstream login-screen on SERVER");
    }
    if pin::stored(Path::new(DIR)).is_none() {
        println!("{NEEDS_PIN}");
        pin::set(Path::new(DIR), &pin::prompt("New PIN, at least 6 characters")?)?;
    }
    let joined = match address {
        Some(a) => Some(join::enter(&path, a, join::name_with("-login"), &mut join::ask_in_terminal).await?),
        None => None,
    };

    let me = std::env::current_exe()?;
    let exe = if safe(&me) {
        me
    } else {
        replace(&std::fs::read(&me)?, Path::new(COPY), 0o755)?;
        COPY.into()
    };
    replace(unit(&exe)?.as_bytes(), Path::new(UNIT), 0o644)?;
    let cfg = config::load(&path)?;
    cfg.servers().iter().for_each(config::Server::forget_state);
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", NAME])?;
    systemctl(&["restart", NAME])?;
    if !join::came_online(&cfg).await {
        bail!("the service did not come online. To see why: journalctl -u {NAME} -n 20");
    }
    println!("The login screen of this computer is shared, whenever it is shown.\n");
    join::tell(&cfg, joined, "login-screen")?;
    if exe == Path::new(COPY) {
        println!("After an update of deskstream, run this again: deskstream login-screen on");
    }
    Ok(())
}

pub fn pair() -> Result<()> {
    become_root()?;
    if !config_file().exists() {
        bail!("the login screen is not shared; to change that: deskstream login-screen on SERVER");
    }
    let cfg = config::load(&config_file())?;
    pair::run(&cfg, cfg.servers(), false)
}

pub fn off() -> Result<()> {
    become_root()?;
    if !is_on() {
        println!("The login screen is not shared.");
        return Ok(());
    }
    systemctl(&["disable", "--now", NAME])?;
    std::fs::remove_file(UNIT)?;
    systemctl(&["daemon-reload"])?;
    if Path::new(COPY).exists() {
        std::fs::remove_file(COPY)?;
        // Only when nothing else is in it.
        let _ = std::fs::remove_dir(Path::new(COPY).parent().unwrap());
    }
    println!("Stopped. Its key, PIN and browsers stay in {DIR}.");
    Ok(())
}

/// Whether it is shared. Anyone may know.
pub fn is_on() -> bool {
    Path::new(UNIT).exists()
}

/// The service itself.
pub async fn run(path: Option<PathBuf>) -> Result<()> {
    let mut cfg = config::load(&path.unwrap_or_else(config_file))?;
    if pin::stored(&cfg.dir).is_none() {
        bail!("no PIN is set for the login screen; run: deskstream login-screen on");
    }
    // Nobody is logged in who could own any of these.
    let s = &mut cfg.share;
    s.display = "login".into();
    (s.audio, s.files, s.clipboard, s.microphone) = (false, false, false, false);
    share::run(cfg).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_root_may_change_what_root_runs() {
        assert!(safe(Path::new("/usr")));
        let mine = std::env::temp_dir().join(format!("ds-safe-{}", wire::b64(&wire::random::<6>())));
        std::fs::write(&mine, "").unwrap();
        assert!(!safe(&mine) && !safe(Path::new("/nothing/here")));
        std::fs::remove_file(mine).unwrap();
    }

    #[test]
    fn the_unit() {
        let u = unit(Path::new("/opt/my apps/100%/deskstream")).unwrap();
        assert!(u.contains("ExecStart=\"/opt/my apps/100%%/deskstream\" login-screen run\n") && !u.contains("/usr/bin/"));
    }
}
