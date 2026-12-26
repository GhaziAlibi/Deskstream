//! Plain `deskstream`: shares this screen, whatever that takes. It asks for the server the first
//! time, starts at login if that is wanted, and replaces a running copy that is out of date.

use crate::{
    config::{self, Config, Server},
    join, net, share,
};
use anyhow::{Context, Result, bail};
use std::{
    io::{IsTerminal, Write, stdin, stdout},
    path::Path,
    time::{Duration, Instant},
};

pub async fn run(path: &Path) -> Result<()> {
    if !path.exists() {
        println!("Which server should this computer be on? For example https://stream.example.com");
        let address = line("Address: ")?.unwrap_or_default();
        if address.is_empty() {
            bail!("no server yet. Run: deskstream join ADDRESS");
        }
        return join::run(path, &address).await;
    }
    let cfg = config::load(path)?;
    if !cfg.share.enabled {
        bail!("sharing is off; set enabled = true under [share] in {}", path.display());
    }
    if stdin().is_terminal() {
        for s in cfg.servers().iter().filter(|s| s.login_opens.is_none()) {
            offer_login(path, s).await?;
        }
    }
    go(path, None).await
}

/// `None`: there is nobody to ask.
fn line(what: &str) -> Result<Option<String>> {
    print!("{what}");
    stdout().flush()?;
    let mut l = String::new();
    Ok((stdin().read_line(&mut l)? > 0).then(|| l.trim().into()))
}

/// The server may have begun to let in everybody who logs in. For a machine that joined before,
/// that is for its owner to decide.
async fn offer_login(path: &Path, s: &Server) -> Result<()> {
    let ask = async {
        let mut c = net::connect(&s.url, s.key.as_deref(), 10).await?;
        let r = c.auth(&s.identity(false)?, "join", None).await?;
        c.session.close("done");
        anyhow::Ok(r.login_opens)
    };
    // Not reachable now: then it is asked another time.
    if !matches!(tokio::time::timeout(Duration::from_secs(6), ask).await, Ok(Ok(true))) {
        return Ok(());
    }
    println!("{} can now show this computer to every browser that logs in there, without pairing.", s.page());
    println!("Whoever has that login, or controls that server, can then open it.");
    loop {
        match line("Allow that? [y/n] ")?.map(|a| a.to_lowercase()).as_deref() {
            Some("y" | "yes") => return config::set_login_opens(path, s, true),
            Some("n" | "no") => return config::set_login_opens(path, s, false),
            Some(_) => {}
            None => return Ok(()),
        }
    }
}

/// Notes that logging in is enough at a server that says so and was just joined.
pub fn agree(path: &Path, url: &str, login_opens: bool) -> Result<bool> {
    let s = config::load(path)?.find(url).context("the server is not in the config")?;
    if login_opens && s.login_opens.is_none() {
        config::set_login_opens(path, &s, true)?;
    }
    Ok(login_opens && s.login_opens != Some(false))
}

/// Shares with the config as it is now. `said` is shown in place of the usual words.
pub async fn go(path: &Path, said: Option<String>) -> Result<()> {
    let cfg = config::load(path)?;
    let runs = config::lock(&cfg.dir)?.is_none();
    if runs && !out_of_date(path, &cfg) {
        println!("{}", status(&cfg));
        return Ok(());
    }
    let service = service::wanted(path, &cfg)?;
    if runs {
        stop(&cfg.dir).await?;
    }
    if service {
        cfg.servers().iter().for_each(Server::forget_state);
        service::start()?;
        let until = Instant::now() + Duration::from_secs(12);
        while Instant::now() < until && !cfg.servers().iter().any(|s| matches!(s.state(), Some(Ok(())))) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if config::lock(&cfg.dir)?.is_some() {
            bail!("it did not stay running. To see why: journalctl --user -u deskstream -n 20");
        }
        println!("{}", said.unwrap_or_else(|| status(&cfg)));
        println!("It keeps running when you close this window, and starts at every login. To stop: deskstream stop");
        return Ok(());
    }
    if let Some(said) = said {
        println!("{said}");
    }
    println!("Press Ctrl+C to stop sharing.\n");
    share::run(cfg).await
}

fn status(cfg: &Config) -> String {
    let mut l = vec!["This screen is being shared.".to_string()];
    for s in cfg.servers() {
        let (name, page) = (s.name().unwrap_or("this computer".into()), s.page());
        l.push(match s.state() {
            Some(Ok(())) => format!("  {name} is online at {page}"),
            Some(Err(e)) => format!("  {name} is not online at {page}: {e}"),
            None => format!("  {name} is connecting to {page}"),
        });
    }
    if cfg.servers().iter().any(|s| s.login_opens != Some(true)) {
        l.push("To add a browser: deskstream pair".into());
    }
    l.push("To stop: deskstream stop".into());
    l.join("\n")
}

/// The running copy began before the config was last changed, or before the program was updated.
fn out_of_date(path: &Path, cfg: &Config) -> bool {
    let changed = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let edited = matches!((changed(path), changed(&config::lock_file(&cfg.dir))), (Some(a), Some(b)) if a > b);
    edited || holder(&cfg.dir).is_some_and(|pid| {
        std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|p| p.to_string_lossy().ends_with(" (deleted)"))
    })
}

/// The process that shares.
#[cfg(target_os = "linux")]
fn holder(dir: &Path) -> Option<i32> {
    use std::os::unix::fs::MetadataExt;
    let file = config::lock_file(dir).canonicalize().ok()?;
    let inode = std::fs::metadata(&file).ok()?.ino().to_string();
    let locks = std::fs::read_to_string("/proc/locks").ok()?;
    locks.lines().find_map(|l| {
        // 1: FLOCK  ADVISORY  WRITE 1234 00:2b:5678 0 EOF
        let f: Vec<&str> = l.split_whitespace().collect();
        let pid: i32 = f.get(4)?.parse().ok().filter(|p| *p > 1)?;
        if f.get(5)?.rsplit(':').next()? != inode {
            return None;
        }
        // The same number may stand for a file on another disk.
        let mut open = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?.flatten();
        open.any(|d| std::fs::read_link(d.path()).is_ok_and(|p| p == file)).then_some(pid)
    })
}

#[cfg(not(target_os = "linux"))]
fn holder(_: &Path) -> Option<i32> {
    None
}

/// Ends the copy that shares, and waits until it has. `false`: there was none.
pub async fn stop(dir: &Path) -> Result<bool> {
    if config::lock(dir)?.is_some() {
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    if let Some(pid) = holder(dir) {
        // SAFETY: a plain system call.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    #[cfg(not(target_os = "linux"))]
    config::write_private(&stop_file(dir), b"")?;
    let until = Instant::now() + Duration::from_secs(6);
    while config::lock(dir)?.is_none() {
        if Instant::now() > until {
            let which = holder(dir).map(|p| format!(" (process {p})")).unwrap_or_default();
            bail!("this screen is already being shared by another `deskstream`{which}, which does not stop; close it first");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(true)
}

/// Where there are no signals, this file asks the running copy to stop.
#[cfg(not(target_os = "linux"))]
fn stop_file(dir: &Path) -> std::path::PathBuf {
    dir.join("stop")
}

/// Returns when another command asks this copy to stop. A signal does that on Linux.
pub async fn asked_to_stop(_dir: &Path) {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = std::fs::remove_file(stop_file(_dir));
        while !stop_file(_dir).exists() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let _ = std::fs::remove_file(stop_file(_dir));
    }
    #[cfg(target_os = "linux")]
    std::future::pending::<()>().await
}

/// `deskstream stop`
pub async fn end(path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    let service = service::stop(path)?;
    let other = stop(&cfg.dir).await?;
    println!("{}", match (service, other) {
        (true, _) => "Stopped. It does not start at login any more, until you run `deskstream` again.",
        (_, true) => "Stopped.",
        _ => "This screen is not being shared.",
    });
    Ok(())
}

/// Starting at login, as a systemd user unit.
#[cfg(target_os = "linux")]
mod service {
    use super::*;
    use std::process::{Command, Output, Stdio};

    const UNIT: &str = "deskstream.service";

    fn systemctl(args: &[&str]) -> Result<Output> {
        Command::new("systemctl").arg("--user").args(args).stdin(Stdio::null()).output().context("cannot run systemctl")
    }

    fn ok(args: &[&str]) -> bool {
        systemctl(args).is_ok_and(|o| o.status.success())
    }

    fn must(args: &[&str]) -> Result<()> {
        let o = systemctl(args)?;
        if !o.status.success() {
            bail!("systemctl --user {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(())
    }

    /// The unit knows only the usual config file.
    fn possible(path: &Path) -> bool {
        std::path::absolute(path).ok() == std::path::absolute(config::default_path()).ok() && ok(&["show-environment"])
    }

    /// Asked once.
    pub fn wanted(path: &Path, cfg: &Config) -> Result<bool> {
        if !possible(path) {
            return Ok(false);
        }
        let file = cfg.dir.join("at-login");
        if let Ok(t) = std::fs::read_to_string(&file) {
            return Ok(t.trim() == "yes");
        }
        if ok(&["is-enabled", UNIT]) {
            return Ok(true);
        }
        if !stdin().is_terminal() {
            return Ok(false);
        }
        let yes = loop {
            match line("Share this screen after every login? [Y/n] ")?.map(|a| a.to_lowercase()).as_deref() {
                Some("" | "y" | "yes") => break true,
                Some("n" | "no") => break false,
                Some(_) => {}
                None => return Ok(false),
            }
        };
        config::write_private(&file, if yes { b"yes" } else { b"no" })?;
        Ok(yes)
    }

    pub fn start() -> Result<()> {
        if !ok(&["cat", UNIT]) {
            // Not installed by a package.
            let base = config::default_path().parent().and_then(Path::parent).context("no config folder")?.join("systemd/user");
            std::fs::create_dir_all(&base)?;
            let me = std::env::current_exe()?;
            let me = me.to_str().context("the path of this program is not plain text")?;
            let quoted = format!("\"{}\"", me.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"));
            let unit = include_str!("../../../deploy/deskstream.service").replace("/usr/local/bin/deskstream", &quoted);
            std::fs::write(base.join(UNIT), unit)?;
            must(&["daemon-reload"])?;
        }
        must(&["enable", UNIT])?;
        must(&["restart", UNIT])
    }

    /// `false`: it was not in use.
    pub fn stop(path: &Path) -> Result<bool> {
        if !possible(path) || !ok(&["is-enabled", UNIT]) && !ok(&["is-active", UNIT]) {
            return Ok(false);
        }
        must(&["disable", "--now", UNIT])?;
        Ok(true)
    }
}

/// On Windows, the installer sets this up.
#[cfg(not(target_os = "linux"))]
mod service {
    use super::*;

    pub fn wanted(_: &Path, _: &Config) -> Result<bool> {
        Ok(false)
    }
    pub fn start() -> Result<()> {
        Ok(())
    }
    pub fn stop(_: &Path) -> Result<bool> {
        Ok(false)
    }
}
