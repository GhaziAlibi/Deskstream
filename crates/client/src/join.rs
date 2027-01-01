//! `deskstream join SERVER`: everything from nothing to sharing, in one command.

use crate::{config, config::Server, pair, start, trust::Trust};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::Path, process::Stdio};
use wire::msg::AuthResult;

/// This computer's name in the form the server accepts.
pub fn hostname() -> String {
    let raw = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_default();
    let name: String = raw.trim().to_lowercase().chars()
        .map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '-' })
        .take(28).collect();
    let name = name.trim_matches('-');
    if name.is_empty() { "pc".into() } else { name.into() }
}

/// What came of joining.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Joined {
    pub name: String,
    /// Where browsers find the page.
    pub page: String,
    /// Whether the certificate is one the server made itself.
    pub own: bool,
    /// Whether this computer was not on that server before.
    pub new: bool,
    /// Whether logging in there is enough to open this computer.
    pub login_opens: bool,
}

/// A server wants a code from a computer that is new to it.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Ask {
    /// Gives one to whoever logs in there.
    pub page: String,
    /// Whether browsers will warn about the certificate there.
    pub own: bool,
    /// What was wrong with the code before.
    pub wrong: Option<String>,
}

/// Opens the page that gives a code to whoever logs in there.
fn send_for_code(url: &str, own: bool) {
    println!("This computer is new there. Log in on this page, on any device, to get a code:\n\n  {url}\n");
    if own {
        println!("The browser warns about the certificate, because the server made its own: choose Advanced, then Proceed.\n");
    }
    if may_open_browser() {
        // What a browser prints would end up in the question. Without one, the address above does.
        let _ = crate::browser(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
}

/// Not as root or administrator, and not over SSH, where a browser in the terminal could open.
fn may_open_browser() -> bool {
    #[cfg(windows)]
    return !crate::service::elevated();
    #[cfg(not(windows))]
    // SAFETY: only reads the user of this process.
    return unsafe { libc::geteuid() } != 0
        && ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()));
}

/// What it says when it waits for the code.
pub const CODE: &str = "Code: ";

pub fn ask_in_terminal(a: Ask) -> Result<String> {
    match a.wrong {
        None => send_for_code(&a.page, a.own),
        Some(why) => println!("{why}"),
    }
    loop {
        print!("{CODE}");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line)? == 0 {
            bail!("no code was given, so this computer has not joined");
        }
        if !line.trim().is_empty() {
            return Ok(line.trim().into());
        }
    }
}

/// Puts this computer on a server and into the config, as `name` if that is free there.
pub async fn enter(path: &Path, address: &str, name: String, ask: &mut dyn FnMut(Ask) -> Result<String>) -> Result<(Joined, Server)> {
    let (server, own) = net::parse(address)?;
    let path = &std::path::absolute(path)?;
    let dir = path.parent().context("bad config path")?;
    std::fs::create_dir_all(dir)?;
    let old = path.exists().then(|| config::load(path)).transpose()?;
    if old.is_some() {
        // Before the server hears of it, as this may be written in a way that cannot be edited.
        config::edit_share(path, &[("enabled", "true".into())])?;
    }
    let mut place = Server::place(dir, old.as_ref(), &server);
    // Joined by its IP address before, and now by the public one.
    let moved = !place.is(&server);
    let new = old.as_ref().is_none_or(|c| c.find(&server).is_none());
    let id = place.identity(true)?;

    // The key seen the first time is the only one accepted from then on.
    let known = place.key.clone().filter(|_| !moved);
    let (mut c, pin) = match known {
        Some(k) => (net::connect(&server, Some(&k), 10).await?, Some(k)),
        None if own => net::connect_first(&server).await.map(|(c, k)| (c, Some(k)))?,
        None => (net::connect(&server, None, 10).await?, None),
    };
    let mut code = None;
    let r = loop {
        let extra = net::Extra { host: Some(name.clone()), code: code.clone(), ..Default::default() };
        let r: AuthResult = c.ask(&id, "join", extra).await?;
        c.session.close("done");
        if r.ok {
            break r;
        }
        let why = r.error.as_deref().unwrap_or("no reason given");
        if !r.login {
            bail!("the server refused: {why}");
        }
        let page = r.url.as_deref().filter(|u| u.starts_with("https://")).unwrap_or(&server);
        code = Some(ask(Ask { page: format!("{page}/?join"), own, wrong: code.is_some().then(|| why.into()) })?);
        c = net::connect(&server, pin.as_deref(), 10).await?;
    };
    let name = r.name.context("the server sent no name")?;
    place.save(&name, r.url.as_deref())?;

    if moved {
        config::readdress(path, &place, &server, pin.as_deref())?;
        place = config::load(path)?.find(&server).context("the server is not in the config")?;
    }

    let text = match &old {
        // Joining means sharing. Everything else stays as it was set, other servers included.
        Some(_) => {
            let text = config::edit_share(path, &[("enabled", "true".into())])?;
            if new { config::add_server(&text, &server, pin.as_deref()) } else { text }
        }
        None => {
            let kept;
            (place, kept) = config::create(path, &place, &server, pin.as_deref())?;
            let mut on = vec![("enabled", "true".to_string())];
            if !kept {
                on.push(("allow_input", "true".into()));
            }
            config::edit_share(path, &on)?
        }
    };
    config::write(path, &text)?;
    let login_opens = start::agree(path, &server, r.login_opens)?;
    let own = own && server == place.page();
    Ok((Joined { name, page: place.page(), own, new, login_opens }, place))
}

/// This computer's name with something behind it. The server cuts names at 28 characters, which
/// would lose the end.
pub fn name_with(end: &str) -> String {
    let host: String = hostname().chars().take(28 - end.len()).collect();
    format!("{}{end}", host.trim_end_matches('-'))
}

/// Waits until a service that shares with this config is online.
pub async fn came_online(cfg: &config::Config) -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while !cfg.servers().iter().any(|s| matches!(s.state(), Some(Ok(())))) {
        if std::time::Instant::now() > until {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    true
}

/// How to open what a service shares. `command` is the one that manages it.
pub fn tell(cfg: &config::Config, joined: Option<(Joined, Server)>, command: &str) -> Result<()> {
    let t = Trust::new(&cfg.dir);
    match joined {
        Some((j, _)) if j.login_opens => println!("Open {}, log in, and choose {}.", j.page, j.name),
        Some((j, place)) if j.new || t.all().is_empty() => {
            let (code, secret) = t.offer()?;
            println!("{}\nThe code and the link work once, for 5 minutes.", pair::text(&[place], &code, &secret)?);
        }
        Some((j, _)) => println!("To watch, open {} in a browser you paired with {} before.", j.page, j.name),
        None => {}
    }
    println!("\nFor one more browser: deskstream {command} pair\nTo stop: deskstream {command} off");
    Ok(())
}

pub async fn run(path: &Path, address: &str) -> Result<()> {
    let path = &std::path::absolute(path)?;
    let (Joined { name, page, own, new, login_opens }, place) = enter(path, address, hostname(), &mut ask_in_terminal).await?;
    let cfg = config::load(path)?;

    let can = if cfg.share.allow_input { "see and use" } else { "see" };
    let mut said = format!("Joined as {name}. Sharing this screen.\n");
    let others: Vec<String> = cfg.servers().into_iter().filter(|s| !s.is(&place.url)).map(|s| s.page()).collect();
    if !others.is_empty() {
        said += &format!("\nAlso online at {}. While somebody watches through one server, the others say it is busy.\n", others.join(", "));
    }
    let trust = Trust::new(&cfg.dir);
    // A browser is paired with one address, so none knows a new server yet.
    if login_opens {
        said += &format!("\nOpen {page} and log in. Whoever has that login can {can} this computer.\n");
    } else if new || trust.all().is_empty() {
        let (code, secret) = trust.offer()?;
        said += &format!("\n{}\nThe code and the link work once, for 5 minutes.\n", pair::text(&[place.clone()], &code, &secret)?);
    } else {
        said += &format!("\nTo watch, open {page} in a browser you paired before.\nTo add another browser, run: deskstream pair\n");
    }
    if own {
        said += "\nThe browser warns about the certificate, because the server made its own: choose Advanced, then Proceed.\n";
    }
    if !cfg.share.starts() {
        said += "\nSharing ends when you log out. To share after every login: deskstream set on_start=true\n";
    }
    start::start(path, Some(said.trim_end().into())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(name_with("-login").ends_with("-login") && name_with("-login").len() <= 28);
        let h = hostname();
        assert!(!h.is_empty() && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    }
}
