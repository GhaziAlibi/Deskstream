//! `deskstream share start` and `share stop`: sharing in the background, and with `on_start` also after every login.
//! `join` ends with the first. Nothing here asks anything.

use crate::{config::{self, Config, Server}, watching};
use anyhow::{Context, Result, bail};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};

/// The service of Windows shares this computer too, as a machine of its own. Whoever starts or stops
/// sharing means all of it.
#[cfg(windows)]
use crate::service as whole;
#[cfg(not(windows))]
mod whole {
    use anyhow::Result;

    pub fn runs() -> Option<bool> {
        None
    }
    pub fn resume() -> Result<()> {
        Ok(())
    }
    pub fn pause() -> Result<bool> {
        Ok(false)
    }
}

/// Plain `deskstream`: how things are, and the few commands there are.
pub fn overview(path: &Path, usage: &str) -> Result<()> {
    if path.exists() {
        let cfg = config::load(path)?;
        if config::shared(&cfg.dir)? {
            println!("{}\n", status(&cfg));
        } else {
            println!("This screen is not being shared.\n");
        }
    }
    if whole::runs() == Some(true) {
        println!("The service shares this computer, with its login and lock screens.\n");
    }
    println!("{usage}");
    Ok(())
}

/// `deskstream list`: the servers, with the numbers that other commands take.
pub fn list(path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    let shared = config::shared(&cfg.dir)?;
    for (i, s) in cfg.servers().iter().enumerate() {
        let how = match s.state() {
            _ if !shared => "not sharing",
            Some(Ok(())) => "online",
            _ => "not online",
        };
        println!("{}\t{}\t{}\t{how}", i + 1, s.page(), s.name().unwrap_or("not connected yet".into()));
    }
    Ok(())
}

/// Notes that logging in is enough at a server that says so and was just joined.
pub fn agree(path: &Path, url: &str, login_opens: bool) -> Result<bool> {
    let s = config::load(path)?.find(url).context("the server is not in the config")?;
    if login_opens && s.login_opens.is_none() {
        config::set_login_opens(path, &s, true)?;
    }
    Ok(login_opens && s.login_opens != Some(false))
}

/// Shares in the background with the config as it is now, and takes over from a copy that is out of
/// date.
pub async fn begin(path: &Path) -> Result<Config> {
    if !path.exists() {
        bail!("this computer is on no server yet. Run: deskstream join SERVER");
    }
    let cfg = config::load(path)?;
    if !cfg.share.enabled {
        bail!("sharing is off; set enabled = true under [share] in {}", path.display());
    }
    service::at_login(path, cfg.share.starts())?;
    if !config::shared(&cfg.dir)? || out_of_date(path, &cfg) {
        stop(&cfg.dir).await?;
        cfg.servers().iter().for_each(Server::forget_state);
        let log = if service::possible(path) {
            service::start()?;
            "journalctl --user -u deskstream -n 20".to_string()
        } else {
            let log = background(path, &cfg)?;
            format!("see {}", log.display())
        };
        let until = Instant::now() + Duration::from_secs(12);
        while Instant::now() < until && !cfg.servers().iter().any(|s| matches!(s.state(), Some(Ok(())))) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Capturing the screen may fail just after the server was reached.
        tokio::time::sleep(Duration::from_millis(700)).await;
        if !config::shared(&cfg.dir)? {
            match watching::why_ended(&cfg.dir) {
                Some(why) => bail!("sharing ended again: {why}"),
                None => bail!("sharing began and ended again. To see why: {log}"),
            }
        }
    }
    Ok(cfg)
}

/// Shares all of this computer: this screen, and through the service where there is one.
pub async fn everything(path: &Path) -> Result<Option<Config>> {
    if !path.exists() && whole::runs().is_some() {
        whole::resume().context("the service does not start")?;
        return Ok(None);
    }
    let cfg = begin(path).await?;
    whole::resume().context("this screen is shared, but the service does not start")?;
    Ok(Some(cfg))
}

/// `deskstream share start`. `said` is shown in place of the usual words.
pub async fn start(path: &Path, said: Option<String>) -> Result<()> {
    let cfg = begin(path).await?;
    println!("{}", said.unwrap_or_else(|| status(&cfg)));
    println!("\nTo stop: deskstream share stop");
    Ok(())
}

fn log_file(dir: &Path) -> std::path::PathBuf {
    dir.join("share.log")
}

/// The last things that the program that shares had to say.
pub fn log(path: &Path) -> Result<String> {
    if service::possible(path) {
        return service::log();
    }
    let file = log_file(&config::load(path)?.dir);
    let text = std::fs::read(&file).with_context(|| format!("cannot read {}", file.display()))?;
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.lines().collect();
    Ok(lines[lines.len().saturating_sub(LOG_LINES)..].join("\n"))
}

const LOG_LINES: usize = 60;

/// Where there is no service for it. Returns where it writes what it has to say.
fn background(path: &Path, cfg: &Config) -> Result<std::path::PathBuf> {
    let log = log_file(&cfg.dir);
    let out = std::fs::File::create(&log).with_context(|| format!("cannot write {}", log.display()))?;
    let mut c = Command::new(crate::command()?);
    c.arg("--config").arg(std::path::absolute(path)?).arg("share");
    c.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
    // So that closing this window, or Ctrl+C in it, does not end it.
    #[cfg(unix)]
    // SAFETY: setsid is safe to call between fork and exec.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut c, || {
            libc::setsid();
            Ok(())
        });
    }
    #[cfg(windows)]
    {
        use std::os::windows::{io::AsRawHandle, process::CommandExt};
        use windows::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        // Or it would hold them open, and who reads what this prints would wait for as long as it shares.
        for h in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
            // SAFETY: handles of this program. Where there is none, it fails and nothing happens.
            let _ = unsafe { SetHandleInformation(HANDLE(h), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
        }
    }
    c.spawn().context("cannot start sharing")?;
    Ok(log)
}

fn status(cfg: &Config) -> String {
    let mut l = vec!["Sharing this screen.".to_string()];
    for s in cfg.servers() {
        let (name, page) = (s.name().unwrap_or("this computer".into()), s.page());
        l.push(match s.state() {
            Some(Ok(())) => format!("  {name} is online at {page}"),
            Some(Err(e)) => format!("  {name} is not online at {page}: {e}"),
            None => format!("  {name} is connecting to {page}"),
        });
    }
    if watching::asks(&cfg.dir) {
        l.push(format!("\n{}", crate::status::ANSWER));
    }
    l.join("\n")
}

/// The running copy began before the config was last changed, or before the program was updated.
/// Takes a change of the config as known to the program that shares, as it has no use for it.
pub fn still_current(dir: &Path) -> Result<()> {
    std::fs::File::options().write(true).open(config::lock_file(dir))?.set_modified(std::time::SystemTime::now())?;
    Ok(())
}

pub fn out_of_date(path: &Path, cfg: &Config) -> bool {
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
        // Others may be looking whether it runs, see `config::shared`.
        if f.get(3) != Some(&"WRITE") || f.get(5)?.rsplit(':').next()? != inode {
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
    if !config::shared(dir)? {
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
    while config::shared(dir)? {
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

/// Ends sharing, also through the service. `false`: there was none.
pub async fn halt(path: &Path) -> Result<bool> {
    let own = if !path.exists() && whole::runs().is_some() { Ok(false) } else { halt_own(path).await };
    // Whatever came of that.
    let service = whole::pause().context("the service still shares this computer");
    Ok(own? | service?)
}

/// The same without the service. It starts again by itself only where `on_start` says so.
async fn halt_own(path: &Path) -> Result<bool> {
    if !path.exists() {
        bail!("this computer is on no server yet. Run: deskstream join SERVER");
    }
    // Without reading the config, as a mistake in it must not keep sharing going.
    let path = std::path::absolute(path)?;
    let again = config::load(&path).is_ok_and(|c| c.share.starts());
    let service = service::stop(&path, again)?;
    let other = stop(path.parent().context("bad config path")?).await?;
    Ok(service || other)
}

/// `deskstream share stop`
pub async fn end(path: &Path) -> Result<()> {
    println!("{}", if halt(path).await? { "Stopped." } else { "This screen is not being shared." });
    Ok(())
}

/// Takes this computer off a server. Without any there is nothing to share through, so that ends first.
pub async fn leave(path: &Path, url: &str) -> Result<Server> {
    let cfg = config::load(path)?;
    if cfg.servers().len() == 1 && cfg.find(url).is_some() {
        halt_own(path).await?;
        service::at_login(path, false)?;
    }
    config::remove_server(path, url)
}

/// Applies a change of the config, if this screen is being shared. `false`: it is not, any more.
pub async fn refresh(path: &Path) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let cfg = config::load(path)?;
    service::at_login(path, cfg.share.starts())?;
    if !config::shared(&cfg.dir)? {
        return Ok(false);
    }
    if !cfg.share.enabled {
        halt(path).await?;
        return Ok(false);
    }
    begin(path).await?;
    Ok(true)
}

/// Starts because somebody asked for it, so it is also allowed from now on.
pub async fn allow(path: &Path) -> Result<()> {
    if path.exists() && !config::load(path)?.share.enabled {
        config::save_share(path, &[("enabled", "true".into())])?;
    }
    Ok(())
}

/// Runs this command while this screen is not shared, as both need the encoder and the line, and then
/// goes on sharing if it was. Ctrl+C ends only the command.
#[cfg(unix)]
pub async fn paused(path: &Path, args: &[&str]) -> Result<()> {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let was = stop(&config::load(path)?.dir).await?;
    if was {
        println!("Sharing pauses for this.\n");
    }
    let mut c = Command::new(crate::command()?);
    c.arg("--config").arg(std::path::absolute(path)?).args(args);
    #[cfg(target_os = "linux")]
    // SAFETY: a plain system call. It must not go on when this is ended.
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    let (mut int, mut term) = (signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?);
    let r = async {
        let mut child = c.spawn().context("cannot start it")?;
        loop {
            if let Some(end) = child.try_wait()? {
                return match end.signal() {
                    Some(libc::SIGINT) => bail!("stopped"),
                    Some(s) => bail!("it crashed (signal {s}). The driver of the graphics card may have failed"),
                    // It has said why.
                    None if !end.success() => bail!("that did not work"),
                    None => Ok(()),
                };
            }
            tokio::select! {
                // A terminal tells it itself, but others may only know this process.
                // SAFETY: a plain system call, for a child that was not waited for yet.
                _ = int.recv() => { unsafe { libc::kill(child.id() as i32, libc::SIGINT) }; }
                _ = term.recv() => { let _ = child.kill(); }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
    };
    let r = r.await;
    if was {
        println!("\nSharing again.");
        begin(path).await?;
    }
    r
}

/// Does `work` while this screen is not shared, as both need the encoder and the line, and then goes
/// on sharing if it was. Ctrl+C ends only the work.
#[cfg(not(unix))]
pub async fn paused(path: &Path, work: impl Future<Output = Result<()>>) -> Result<()> {
    let was = stop(&config::load(path)?.dir).await?;
    if was {
        println!("Sharing pauses for this.\n");
    }
    let r = tokio::select! {
        r = work => r,
        _ = tokio::signal::ctrl_c() => Err(anyhow::anyhow!("stopped")),
    };
    if was {
        println!("\nSharing again.");
        begin(path).await?;
    }
    r
}

/// In the background and at login, as a systemd user unit.
#[cfg(target_os = "linux")]
mod service {
    use super::*;
    use std::process::Output;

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
    pub fn possible(path: &Path) -> bool {
        std::path::absolute(path).ok() == std::path::absolute(config::default_path()).ok() && ok(&["show-environment"])
    }

    fn install() -> Result<()> {
        if !ok(&["cat", UNIT]) {
            // Not installed by a package.
            let base = config::default_path().parent().and_then(Path::parent).context("no config folder")?.join("systemd/user");
            std::fs::create_dir_all(&base)?;
            let me = crate::command()?;
            let me = me.to_str().context("the path of this program is not plain text")?;
            let quoted = format!("\"{}\"", me.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"));
            let unit = include_str!("../../../deploy/deskstream.service").replace("/usr/local/bin/deskstream", &quoted);
            std::fs::write(base.join(UNIT), unit)?;
            must(&["daemon-reload"])?;
        }
        Ok(())
    }

    pub fn start() -> Result<()> {
        install()?;
        must(&["restart", UNIT])
    }

    /// Whether it starts after every login. Leaves alone what runs now.
    pub fn at_login(path: &Path, on: bool) -> Result<()> {
        if !possible(path) || ok(&["is-enabled", UNIT]) == on {
            return Ok(());
        }
        if on {
            install()?;
        }
        must(&[if on { "enable" } else { "disable" }, UNIT])
    }

    pub fn log() -> Result<String> {
        let lines = LOG_LINES.to_string();
        let o = Command::new("journalctl").args(["--user", "-u", UNIT, "-o", "cat", "--no-pager", "-n", &lines]).stdin(Stdio::null()).output();
        Ok(String::from_utf8_lossy(&o.context("cannot run journalctl")?.stdout).into_owned())
    }

    /// `again`: after the next login. `false`: it was not in use.
    pub fn stop(path: &Path, again: bool) -> Result<bool> {
        if !possible(path) {
            return Ok(false);
        }
        // Also between two tries, where it fails again and again.
        let state = systemctl(&["is-active", UNIT])?.stdout;
        let ran = matches!(state.trim_ascii(), b"active" | b"activating" | b"reloading" | b"deactivating");
        if !ran && !ok(&["is-enabled", UNIT]) {
            return Ok(false);
        }
        must(if again { &["stop", UNIT] } else { &["disable", "--now", UNIT] })?;
        Ok(ran || !again)
    }
}

/// Without a service for this, as on Windows, where the icon starts it.
#[cfg(not(target_os = "linux"))]
mod service {
    use super::*;

    pub fn possible(_: &Path) -> bool {
        false
    }
    pub fn start() -> Result<()> {
        Ok(())
    }
    pub fn log() -> Result<String> {
        Ok(String::new())
    }
    #[cfg(windows)]
    pub use crate::at_login::share as at_login;
    #[cfg(not(windows))]
    pub fn at_login(_: &Path, _: bool) -> Result<()> {
        Ok(())
    }
    pub fn stop(_: &Path, _: bool) -> Result<bool> {
        Ok(false)
    }
}
