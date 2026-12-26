//! `start` and `stop`: installs the relay as a systemd service, with no setup beforehand.

use crate::{config, store::Store};
use anyhow::{Context, Result, bail};
use std::{os::unix::process::CommandExt, path::Path, process::Command, time::{Duration, Instant}};

const BIN: &str = "/usr/local/bin/deskstream-server";
const UNIT: &str = "/etc/systemd/system/deskstream-server.service";
const NAME: &str = "deskstream-server";
const TEMPLATE: &str = include_str!("../../../deploy/deskstream-server.service");

fn run(cmd: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(cmd).args(args).output().with_context(|| format!("cannot run {cmd}"))?;
    if !out.status.success() {
        bail!("{cmd} {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

fn ok(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).output().is_ok_and(|o| o.status.success())
}

/// Installing a service needs root, so ask for it instead of failing.
fn become_root() -> Result<()> {
    let uid = Command::new("id").arg("-u").output()?.stdout;
    if uid.trim_ascii() == b"0" {
        return Ok(());
    }
    let e = Command::new("sudo").arg(std::env::current_exe()?).args(std::env::args_os().skip(1)).exec();
    bail!("this needs root, and sudo did not start: {e}")
}

/// Copies through a temporary name, because a running program cannot be overwritten in place.
fn replace(from: &[u8], to: &str, mode: u32) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::read(to).is_ok_and(|old| old == from) {
        return Ok(false);
    }
    if let Some(d) = Path::new(to).parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = format!("{to}.new");
    std::fs::write(&tmp, from).with_context(|| format!("cannot write {to}"))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    std::fs::rename(&tmp, to)?;
    Ok(true)
}

pub fn start(path: &str) -> Result<()> {
    become_root()?;
    if !Path::new("/run/systemd/system").exists() {
        bail!("this system does not use systemd; use `deskstream-server run`, and `deskstream-server allow` to let computers join");
    }
    // Keep a config somebody wrote. The example from deploy/ does not count.
    let old = std::fs::read_to_string(path).unwrap_or_default();
    if old.trim().is_empty() || old.contains("stream.example.com") {
        let text = format!("# Written by `deskstream-server start`.\n{}", config::default_text());
        replace(text.as_bytes(), path, 0o644)?;
    }
    let path = std::path::absolute(path)?;
    let cfg = config::load(path.to_str().context("bad config path")?)?;

    // Runs as whoever called sudo.
    let user = std::env::var("SUDO_USER").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| "root".into());
    let unit: String = TEMPLATE
        .lines()
        .map(|l| match l.split_once('=') {
            Some(("User", _)) => format!("User={user}\n"),
            Some(("ExecStart", _)) => format!("ExecStart={BIN} --config {} run\n", path.display()),
            _ => format!("{l}\n"),
        })
        .collect();
    let mut changed = replace(&std::fs::read(std::env::current_exe()?)?, BIN, 0o755)?;
    changed |= replace(unit.as_bytes(), UNIT, 0o644)?;

    let was_running = ok("systemctl", &["is-active", "--quiet", NAME]);
    if !was_running && std::net::UdpSocket::bind(("0.0.0.0", cfg.port())).is_err() {
        bail!("port {0} is taken, probably by `deskstream-server run` in another terminal. Close it and try again.", cfg.port());
    }
    run("systemctl", &["daemon-reload"])?;
    run("systemctl", &["enable", NAME])?;
    // Leave a running server alone unless something about it is new.
    if changed || !was_running {
        run("systemctl", &["restart", NAME])?;
    }
    // It may listen on one address only, such as that of a VPN.
    let own = cfg.listen.parse::<std::net::SocketAddr>().ok().filter(|a| !a.ip().is_unspecified());
    let own = own.unwrap_or_else(|| ([127, 0, 0, 1], cfg.port()).into());
    let until = Instant::now() + Duration::from_secs(5);
    while std::net::TcpStream::connect(own).is_err() {
        if Instant::now() > until {
            let log = Command::new("journalctl").args(["-u", NAME, "-n", "10", "--no-pager", "-o", "cat"]).output()?;
            bail!("the server did not come up:\n{}", String::from_utf8_lossy(&log.stdout));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Store::new(&cfg.state_dir)?.open_joining()?;

    let address = match (&cfg.public_url, cfg.port()) {
        (Some(url), _) => url.clone(),
        (None, wire::DEFAULT_PORT) if cfg.self_signed => cfg.host(),
        _ => cfg.url(),
    };
    println!("\nThe server is running, and starts by itself after a reboot.\n");
    println!("On each computer to share, within 10 minutes:\n\n  deskstream join {address}\n");
    let host = cfg.host();
    let private = host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_private());
    if private && cfg.public_url.is_none() {
        println!("{} is this server's address on its own network. From outside, use its public address.", host);
    }
    match &cfg.public_url {
        Some(url) => {
            println!("Browsers open {url}. Point the proxy at https://127.0.0.1:{}.", cfg.port());
            println!("If the proxy asks for a login, let computers past it at {url}{}. No port has to be open.", wire::ws::COMPUTERS);
        }
        None => println!("It uses port {} for TCP and UDP. If a firewall is in the way, open it yourself.", cfg.port()),
    }
    println!("Later, run `deskstream-server allow` to let more computers join.");
    Ok(())
}

pub fn stop() -> Result<()> {
    become_root()?;
    run("systemctl", &["disable", "--now", NAME])?;
    println!("Stopped. It stays off until `deskstream-server start`.");
    Ok(())
}
