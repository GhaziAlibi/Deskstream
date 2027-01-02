//! `deskstream pair`: lets one more browser open this machine.

use crate::{config::{Config, Server}, say::{self, Said, say}, trust};
use anyhow::{Context, Result, bail};
use std::time::{Duration, Instant};

/// Where a browser can be paired, of the servers in the config: all that people know by a name, or
/// else all.
pub fn places(cfg: &Config) -> Vec<Server> {
    let mut at = cfg.servers();
    // An IP address is of no use to those who have a better one.
    if at.iter().any(|s| s.name().is_some() && s.named()) {
        at.retain(Server::named);
    }
    at
}

pub fn link(at: &Server, secret: &[u8]) -> Result<String> {
    let name = at.name().with_context(|| format!("this machine was not connected to {} yet", at.url))?;
    let key = wire::b64(&at.identity(false)?.public());
    Ok(format!("{}/#pair={name}.{key}.{}", at.page(), wire::b64(secret)))
}

/// A link that lets one guest watch, while an owner shares with guests.
pub fn invite(cfg: &Config) -> Result<String> {
    let t = trust::Trust::new(&cfg.dir);
    if !t.sharing() {
        bail!("sharing with guests is off; open this machine in a paired browser and click Share");
    }
    // Guests come the way the owner did.
    let at = t.sharing_at().and_then(|u| cfg.find(&u)).unwrap_or_else(|| cfg.servers().remove(0));
    link(&at, &t.invite()?)
}

/// How to pair one browser with this machine: by typing a code, or with a link.
pub fn text(at: &[Server], code: &str, secret: &[u8]) -> Result<String> {
    let pages: Vec<String> = at.iter().map(Server::page).collect();
    let links = at.iter().map(|s| link(s, secret)).collect::<Result<Vec<_>>>()?;
    let these = if links.len() == 1 { "this link" } else { "one of these links" };
    Ok(format!(
        "On the device to watch from, open  {}  and type this code:\n\n  {code}\n\nOr open {these}:\n\n  {}\n",
        pages.join("  or  "), links.join("\n  ")
    ))
}

/// A code that waits to be used, and what goes with it.
pub struct Offer {
    pub at: Vec<Server>,
    pub code: String,
    pub secret: [u8; 16],
    /// Browsers that were paired before.
    before: usize,
}

pub fn offer(cfg: &Config, at: Vec<Server>) -> Result<Offer> {
    let at: Vec<_> = at.into_iter().filter(|s| s.name().is_some()).collect();
    if at.is_empty() {
        bail!("run `deskstream share start` once before pairing, so that this machine knows its name");
    }
    let t = trust::Trust::new(&cfg.dir);
    // First, as a browser could not be added to a list that cannot be read.
    let before = t.read()?.len();
    let (code, secret) = t.offer()?;
    Ok(Offer { at, code, secret, before })
}

impl Offer {
    /// `None` while it waits. Then the fingerprint of the browser that used it, if there is one.
    pub fn used(&self, cfg: &Config) -> Option<Option<String>> {
        let t = trust::Trust::new(&cfg.dir);
        if t.offered(&self.secret) {
            return None;
        }
        let all = t.all();
        Some(all.last().filter(|_| all.len() > self.before).map(|v| wire::e2e::fingerprint(&v.key())))
    }
}

pub fn run(cfg: &Config, at: Vec<Server>, json: bool) -> Result<()> {
    let o = offer(cfg, at)?;
    if json {
        let at = o.at.iter().map(|s| Ok(say::At { page: s.page(), link: link(s, &o.secret)? })).collect::<Result<_>>()?;
        say(&Said::Offer(say::Offer { code: o.code.clone(), seconds: trust::OFFER_SECS, at }))?;
        let end = Instant::now() + Duration::from_secs(trust::OFFER_SECS);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(300));
            if let Some(by) = o.used(cfg) {
                return say(&Said::Used(by));
            }
        }
        return say(&Said::Expired);
    }
    println!("{}", text(&o.at, &o.code, &o.secret)?);
    println!("They work once, for 5 minutes, while sharing runs. Anyone who has them can use them, so keep them private.");
    for _ in 0..trust::OFFER_SECS {
        std::thread::sleep(Duration::from_secs(1));
        if let Some(by) = o.used(cfg) {
            if let Some(fp) = by {
                println!("Paired with {fp}.");
            }
            return Ok(());
        }
    }
    println!("The code has expired.");
    Ok(())
}
