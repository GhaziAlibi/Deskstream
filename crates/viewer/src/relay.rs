//! The server: what it is asked before a machine is opened, and who it is known as.

use crate::{
    ask::{self, Asks},
    state::{self, State},
};
use anyhow::{Context, Result, bail};
use net::{Answer, Extra, Known};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use wire::{e2e, e2e::Identity, msg::HostEntry};

/// What this program remembers. One for everything that goes on at the same time.
pub type Shared = Arc<Mutex<State>>;

/// Whom to open.
#[derive(Debug, PartialEq)]
pub struct Machine {
    pub name: String,
    pub key: [u8; 32],
    /// From a pairing code or link.
    pub secret: Option<Vec<u8>>,
}

/// A pairing link: the server and the machine.
pub fn parse_link(l: &str) -> Result<Option<(String, Machine)>> {
    let Some((server, rest)) = l.split_once("#pair=") else { return Ok(None) };
    let broken = || format!("this pairing link is incomplete; copy all of it, in quotes: '{}#pair=...'", server);
    let mut p = rest.split('.');
    let (Some(name), Some(key), Some(secret), None) = (p.next(), p.next(), p.next(), p.next()) else { bail!(broken()) };
    let key = wire::unb64_32(key).with_context(broken)?;
    let secret = wire::unb64(secret).filter(|s| s.len() == 16).with_context(broken)?;
    Ok(Some((server.trim_end_matches('/').into(), Machine { name: name.into(), key, secret: Some(secret) })))
}

/// A pairing code as it was typed, without what only makes it easier to read.
pub fn code(typed: &str) -> Result<String> {
    let c: String = typed.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_uppercase();
    if c.len() != 8 {
        bail!("a pairing code has 8 letters and digits");
    }
    Ok(c)
}

/// What the page is told, see the server's `/config.json`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
    tcp: bool,
    #[serde(default)]
    ticket: Option<String>,
}

pub struct Relay {
    state: Shared,
    asks: Asks,
    pub url: String,
    pub known: Known,
    pub tcp: bool,
    pub ticket: Option<String>,
}

impl Relay {
    pub fn asks(&self) -> &Asks {
        &self.asks
    }

    pub fn identity(&self) -> Result<Identity> {
        self.state.lock().unwrap().identity(&self.url)
    }

    fn remembered(&self) -> state::Server {
        self.state.lock().unwrap().servers.get(&self.url).cloned().unwrap_or_default()
    }

    fn remember(&self, what: impl FnOnce(&mut state::Server)) -> Result<()> {
        // While nobody asked for it, it must not bring back a server that was just forgotten.
        let new = !matches!(self.asks, Asks::Nobody);
        self.state.lock().unwrap().change(|all| {
            if new || all.contains_key(&self.url) {
                what(all.entry(self.url.clone()).or_default());
            }
        })
    }

    /// The machine let this viewer in, so this is its key from now on.
    pub fn entered(&self, name: &str, key: &[u8; 32]) -> Result<()> {
        self.remember(|s| drop(s.machines.insert(name.into(), wire::b64(key))))
    }

    async fn request(&self, path: &str, json: Option<String>) -> Result<Answer> {
        net::request(&self.url, &self.known, path, self.remembered().cookie.as_deref(), json).await
    }

    /// Finds out what the server wants. The first time, asks about a certificate that nobody vouches for.
    pub async fn meet(state: Shared, address: &str, tcp: bool, asks: Asks) -> Result<Self> {
        let (url, own) = net::parse(address)?;
        let key = state.lock().unwrap().servers.get(&url).and_then(|s| s.key.clone());
        let known = match key {
            Some(k) => Known::Key(k),
            None if own => Known::New(Arc::new(Mutex::new(None))),
            None => Known::Public,
        };
        let mut relay = Self { state, asks, url, known, tcp, ticket: None };
        let page = relay.page().await?;
        let mut new = None;
        if let Known::New(slot) = &relay.known {
            let key = slot.lock().unwrap().clone().context("the server showed no certificate")?;
            relay.asks.trust(&relay.url, &key).await?;
            relay.known = Known::Key(key.clone());
            new = Some(key);
        }
        relay.tcp |= page.tcp;
        relay.ticket = page.ticket;
        relay.remember(|s| s.key = new.or(s.key.take()))?;
        Ok(relay)
    }

    async fn page(&self) -> Result<Page> {
        let a = self.request("/config.json", None).await?;
        let hint = "is there a deskstream server, or a proxy with a login of its own in front of it? That only works in a browser";
        serde_json::from_slice(&a.body).ok().filter(|_| a.status == 200).with_context(|| format!("{} answered {}; {hint}", self.url, a.status))
    }

    pub async fn log_in(&mut self, why: &str) -> Result<()> {
        // In the window, people see what was wrong and can stop whenever they like.
        let tries = if matches!(self.asks, Asks::Terminal) { 3 } else { usize::MAX };
        let mut why = why;
        for n in 0..tries {
            let (user, password) = self.asks.login(&self.url, why, n > 0).await?;
            let a = self.request("/login", Some(serde_json::json!({ "user": user, "password": password }).to_string())).await?;
            match a.status {
                204 | 200 => {
                    let cookie = a.header("set-cookie").and_then(|c| c.split(';').next()).context("the server sent no login")?.to_string();
                    self.remember(|s| s.cookie = Some(cookie))?;
                    self.ticket = self.page().await?.ticket;
                    return if self.ticket.is_some() { Ok(()) } else { bail!("the server did not accept the login") };
                }
                403 => why = "The user or the password is wrong.",
                429 => bail!("too many wrong tries; wait 15 minutes, then try again"),
                s => bail!("the server answered {s}"),
            }
        }
        eprintln!("{why}");
        bail!("not logged in")
    }

    /// Asks the relay something, after logging in if it wants that.
    async fn ask(&mut self, role: &str, pair: Option<String>) -> Result<wire::msg::AuthResult> {
        loop {
            let mut c = net::connect_to_page(&self.url, &self.known, self.tcp).await?;
            let r = c.ask(&self.identity()?, role, Extra { pair: pair.clone(), login: self.ticket.clone(), ..Default::default() }).await?;
            c.session.close("done");
            if r.ok {
                return Ok(r);
            }
            let why = r.error.unwrap_or("the server refused".into());
            if !r.login {
                bail!(why);
            }
            self.log_in(&why).await?;
        }
    }

    pub async fn list(&mut self) -> Result<Vec<HostEntry>> {
        Ok(self.ask("list", None).await?.hosts)
    }

    /// Finds the machine that made a code.
    pub async fn find(&mut self, code: &str) -> Result<Machine> {
        let secret = e2e::code_secret(code).to_vec();
        let r = self.ask("find", Some(e2e::pair_id(&secret))).await?;
        let h = r.hosts.into_iter().next().context("the server found no machine")?;
        let key = wire::unb64_32(&h.key).context("bad key")?;
        // The relay names the machine; only the machine itself can prove that it knows the code.
        if r.proof.as_deref() != Some(e2e::host_proof(&secret, &h.name, &key).as_str()) {
            bail!("the machine could not prove that this code is its own");
        }
        Ok(Machine { name: h.name, key, secret: Some(secret) })
    }

    /// The key to expect of a machine: the one it had before, or what the server says of a new one.
    fn known_as(&self, h: &HostEntry) -> Result<Machine> {
        let k = self.remembered().machines.remove(&h.name).unwrap_or(h.key.clone());
        Ok(Machine { name: h.name.clone(), key: wire::unb64_32(&k).context("bad key")?, secret: None })
    }

    pub async fn named(&mut self, name: &str) -> Result<Machine> {
        // Without asking for the list if possible, as those who came with a link may have no login.
        let key = match self.remembered().machines.remove(name) {
            Some(k) => k,
            None => self.list().await?.into_iter().find(|h| h.name == *name)
                .with_context(|| format!("there is no machine {name} for you on {}; pair with it first", self.url))?.key,
        };
        Ok(Machine { name: name.into(), key: wire::unb64_32(&key).context("bad key")?, secret: None })
    }

    /// Lets the person choose in the terminal.
    pub async fn choose(&mut self) -> Result<Machine> {
        loop {
            let mut all = self.list().await?;
            if all.is_empty() {
                eprintln!("There is no machine for you on {} yet.\nRun `deskstream pair` on the one you want to see.", self.url);
                return self.find(&code(&ask::line("Pairing code:")?)?).await;
            }
            all.sort_by_key(|h| !h.online);
            if all.len() == 1 && all[0].online {
                return self.known_as(&all[0]);
            }
            for (i, h) in all.iter().enumerate() {
                eprintln!("{:3}  {}{}", i + 1, h.name, if h.online { "" } else { "  (offline)" });
            }
            let a = ask::line("Which one?")?;
            if let Some(h) = a.parse::<usize>().ok().and_then(|n| all.get(n.wrapping_sub(1))).or_else(|| all.iter().find(|h| h.name == a)) {
                return self.known_as(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_codes() {
        let (key, secret) = (wire::b64(&[1; 32]), wire::b64(&[2; 16]));
        let l = parse_link(&format!("https://h:8443/#pair=desk.{key}.{secret}")).unwrap().unwrap();
        assert_eq!(l, ("https://h:8443".into(), Machine { name: "desk".into(), key: [1; 32], secret: Some(vec![2; 16]) }));
        assert!(parse_link("https://h:8443").unwrap().is_none());
        for bad in ["", "desk", "desk.x.y", &format!("desk.{key}"), &format!("desk.{key}.{secret}.z")] {
            assert!(parse_link(&format!("https://h/#pair={bad}")).is_err(), "{bad}");
        }
        assert_eq!(code("ab2c-d3ef ").unwrap(), "AB2CD3EF");
        assert!(code("abc").is_err());
    }
}
