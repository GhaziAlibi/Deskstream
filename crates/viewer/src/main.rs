//! `deskstream-view`: opens a shared machine in a window of its own, without a browser.

mod ask;
#[cfg_attr(windows, path = "decode_windows.rs")]
mod decode;
mod keys;
mod link;
mod sound;
mod state;
mod stream;
mod window;

use anyhow::{Context, Result, bail};
use net::{Answer, Extra, Known};
use serde::Deserialize;
use state::State;
use std::{
    collections::BTreeMap,
    io::IsTerminal,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicU32, mpsc},
};
use wire::{e2e, msg::HostEntry};

const HELP: &str = "\
deskstream-view: see and use a shared machine

  deskstream-view                     choose a machine on the server used before
  deskstream-view SERVER [MACHINE]    open a machine; SERVER is its address
  deskstream-view LINK                open the machine that made this pairing link
  deskstream-view list [SERVER]       print the machines
  deskstream-view pair [SERVER] CODE  open the machine that made this pairing code
  deskstream-view forget SERVER       forget a server, its login and its machines

  --full-screen      start with that
  --height N         at most this many lines, for a slow connection
  --mbps N           at most this many megabits a second
  --tcp              do not try QUIC
  --picture FILE     save one picture of the screen as PNG, and leave
  --statistics       with --picture: print how well it went
  --state FILE       where to remember things

In the window, Ctrl+Alt and
  F  full screen        G  capture the mouse, for games     D  next display
  S  statistics         Q  leave                            End  Ctrl+Alt+Del on the machine";

/// How to show it.
pub struct Look {
    pub full: bool,
    pub picture: Option<PathBuf>,
    pub stats: bool,
}

#[derive(Default)]
struct Args {
    words: Vec<String>,
    values: BTreeMap<&'static str, String>,
    flags: Vec<&'static str>,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args::default();
    let mut args = args.peekable();
    while let Some(w) = args.next() {
        if let Some(v) = ["--height", "--mbps", "--picture", "--state"].into_iter().find(|v| *v == w) {
            a.values.insert(v, args.next().with_context(|| format!("{v} needs a value"))?);
        } else if let Some(f) = ["--full-screen", "--tcp", "--statistics", "--help", "--version"].into_iter().find(|f| *f == w) {
            a.flags.push(f);
        } else if w == "-h" {
            a.flags.push("--help");
        } else if w.starts_with("--") {
            bail!("unknown option {w}; see --help");
        } else {
            a.words.push(w);
        }
    }
    Ok(a)
}

/// Whom to open.
#[derive(Debug, PartialEq)]
struct Machine {
    name: String,
    key: [u8; 32],
    /// From a pairing code or link.
    secret: Option<Vec<u8>>,
}

/// A pairing link: the server and the machine.
fn parse_link(l: &str) -> Result<Option<(String, Machine)>> {
    let Some((server, rest)) = l.split_once("#pair=") else { return Ok(None) };
    let broken = || format!("this pairing link is incomplete; copy all of it, in quotes: '{}#pair=...'", server);
    let mut p = rest.split('.');
    let (Some(name), Some(key), Some(secret), None) = (p.next(), p.next(), p.next(), p.next()) else { bail!(broken()) };
    let key = wire::unb64_32(key).with_context(broken)?;
    let secret = wire::unb64(secret).filter(|s| s.len() == 16).with_context(broken)?;
    Ok(Some((server.trim_end_matches('/').into(), Machine { name: name.into(), key, secret: Some(secret) })))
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

struct App {
    state: State,
    url: String,
    known: Known,
    tcp: bool,
    ticket: Option<String>,
}

impl App {
    fn server(&mut self) -> &mut state::Server {
        self.state.servers.entry(self.url.clone()).or_default()
    }

    async fn request(&mut self, path: &str, json: Option<String>) -> Result<Answer> {
        let cookie = self.server().cookie.clone();
        net::request(&self.url, &self.known, path, cookie.as_deref(), json).await
    }

    /// Finds out what the server wants. The first time, asks about a certificate that nobody vouches for.
    async fn meet(mut state: State, address: &str, tcp: bool) -> Result<Self> {
        let (url, own) = net::parse(address)?;
        let known = match state.servers.get(&url).and_then(|s| s.key.clone()) {
            Some(k) => Known::Key(k),
            None if own => Known::New(Arc::new(Mutex::new(None))),
            None => Known::Public,
        };
        state.servers.entry(url.clone()).or_default();
        let mut app = Self { state, url, known, tcp, ticket: None };
        let page = app.page().await?;
        if let Known::New(slot) = &app.known {
            let key = slot.lock().unwrap().clone().context("the server showed no certificate")?;
            if std::io::stdin().is_terminal() {
                eprintln!("{} has a certificate of its own, with this key:\n  {key}", app.url);
                eprintln!("It should be the server_key that the server prints when it starts.");
                if !ask::line("Go on, and trust it from now on? [y/N]")?.to_lowercase().starts_with('y') {
                    bail!("stopped");
                }
            }
            app.known = Known::Key(key.clone());
            app.server().key = Some(key);
        }
        app.tcp |= page.tcp;
        app.ticket = page.ticket;
        app.state.save()?;
        Ok(app)
    }

    async fn page(&mut self) -> Result<Page> {
        let a = self.request("/config.json", None).await?;
        let hint = "is there a deskstream server, or a proxy with a login of its own in front of it? That only works in a browser";
        serde_json::from_slice(&a.body).ok().filter(|_| a.status == 200).with_context(|| format!("{} answered {}; {hint}", self.url, a.status))
    }

    async fn log_in(&mut self, why: &str) -> Result<()> {
        eprintln!("{why}");
        for _ in 0..3 {
            let user = ask::line("User:")?;
            let password = ask::secret("Password:")?;
            let a = self.request("/login", Some(serde_json::json!({ "user": user, "password": password }).to_string())).await?;
            match a.status {
                204 | 200 => {
                    let cookie = a.header("set-cookie").and_then(|c| c.split(';').next()).context("the server sent no login")?;
                    self.server().cookie = Some(cookie.into());
                    self.state.save()?;
                    self.ticket = self.page().await?.ticket;
                    return if self.ticket.is_some() { Ok(()) } else { bail!("the server did not accept the login") };
                }
                403 => eprintln!("The user or the password is wrong."),
                429 => bail!("too many wrong tries; wait 15 minutes, then try again"),
                s => bail!("the server answered {s}"),
            }
        }
        bail!("not logged in")
    }

    /// Asks the relay something, after logging in if it wants that.
    async fn ask(&mut self, role: &str, pair: Option<String>) -> Result<wire::msg::AuthResult> {
        loop {
            let mut c = net::connect_to_page(&self.url, &self.known, self.tcp).await?;
            let r = c.ask(&self.state.identity()?, role, Extra { pair: pair.clone(), login: self.ticket.clone(), ..Default::default() }).await?;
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

    async fn list(&mut self) -> Result<Vec<HostEntry>> {
        Ok(self.ask("list", None).await?.hosts)
    }

    /// Finds the machine that made a code.
    async fn find(&mut self, code: &str) -> Result<Machine> {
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
    fn known_as(&mut self, h: &HostEntry) -> Result<Machine> {
        let k = self.server().machines.get(&h.name).unwrap_or(&h.key);
        Ok(Machine { name: h.name.clone(), key: wire::unb64_32(k).context("bad key")?, secret: None })
    }

    async fn choose(&mut self) -> Result<Machine> {
        loop {
            let mut all = self.list().await?;
            if all.is_empty() {
                eprintln!("There is no machine for you on {} yet.\nRun `deskstream pair` on the one you want to see.", self.url);
                return self.find(&code(ask::line("Pairing code:")?)?).await;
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

fn code(typed: String) -> Result<String> {
    let c: String = typed.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_uppercase();
    if c.len() != 8 {
        bail!("a pairing code has 8 letters and digits");
    }
    Ok(c)
}

fn which_server(state: &State, given: Option<&String>) -> Result<String> {
    if let Some(g) = given {
        return Ok(g.clone());
    }
    let all: Vec<_> = state.servers.keys().collect();
    match all[..] {
        [] => ask::line("Address of your server, or a pairing link:"),
        [one] => Ok(one.clone()),
        _ => {
            for (i, u) in all.iter().enumerate() {
                eprintln!("{:3}  {u}", i + 1);
            }
            let a = ask::line("Which server?")?;
            Ok(a.parse::<usize>().ok().and_then(|n| all.get(n.wrapping_sub(1))).map_or(a, |u| u.to_string()))
        }
    }
}

fn main() {
    let r = parse(std::env::args().skip(1)).and_then(run);
    if let Err(e) = &r {
        eprintln!("{e:#}");
    }
    ask::give_back();
    // Not only a return, as a question in the terminal may still be waiting for an answer.
    std::process::exit(r.is_err() as i32);
}

fn run(a: Args) -> Result<()> {
    if a.flags.contains(&"--help") {
        println!("{HELP}");
        return Ok(());
    }
    if a.flags.contains(&"--version") {
        println!("deskstream-view {}", option_env!("DESKSTREAM_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
        return Ok(());
    }
    let number = |n: &str| a.values.get(n).map(|v| v.parse::<u32>().ok().filter(|v| *v > 0).with_context(|| format!("{n} needs a number"))).transpose();
    let (max_height, max_mbps) = (number("--height")?, number("--mbps")?);
    let look = Look { full: a.flags.contains(&"--full-screen"), picture: a.values.get("--picture").map(Into::into), stats: a.flags.contains(&"--statistics") };
    let tcp = a.flags.contains(&"--tcp");
    let mut state = State::load(a.values.get("--state").map(PathBuf::from).map_or_else(state::usual, Ok)?)?;
    let rt = tokio::runtime::Runtime::new()?;
    let words: Vec<&String> = a.words.iter().collect();
    let (command, rest) = match words.split_first() {
        Some((c, rest)) if ["list", "pair", "forget"].contains(&c.as_str()) => (c.as_str(), rest),
        _ => ("", &words[..]),
    };
    let most = match command {
        "" | "pair" => 2,
        _ => 1,
    };
    if rest.len() > most {
        bail!("too many words; see --help");
    }
    if command == "forget" {
        let url = net::parse(rest.first().context("which server? See --help")?)?.0;
        if state.servers.remove(&url).is_none() {
            bail!("{url} is not known here");
        }
        return state.save();
    }
    let (server, last) = match (command, rest) {
        ("pair", [c]) => (which_server(&state, None)?, Some(*c)),
        ("pair", []) => bail!("which code? See --help"),
        (_, r) => (which_server(&state, r.first().copied())?, r.get(1).copied()),
    };
    let link = parse_link(&server)?;
    let address = link.as_ref().map_or(server.as_str(), |l| &l.0);
    let mut app = rt.block_on(App::meet(state, address, tcp))?;
    if command == "list" {
        for h in rt.block_on(app.list())? {
            println!("{}{}", h.name, if h.online { "" } else { "  (offline)" });
        }
        return Ok(());
    }
    let machine = match (link, command, last) {
        (Some((_, m)), _, _) => m,
        (_, "pair", Some(c)) => rt.block_on(app.find(&code(c.clone())?))?,
        (_, _, Some(name)) => {
            // Without asking for the list if possible, as those who came with a link may have no login.
            let key = match app.server().machines.get(name).cloned() {
                Some(k) => k,
                None => rt.block_on(app.list())?.into_iter().find(|h| h.name == *name)
                    .with_context(|| format!("there is no machine {name} for you on {}; pair with it first", app.url))?.key,
            };
            Machine { name: name.clone(), key: wire::unb64_32(&key).context("bad key")?, secret: None }
        }
        _ => rt.block_on(app.choose())?,
    };
    let r = watch(&rt, app, machine, (max_height, max_mbps), &look);
    // Without waiting for an answer to a question in the terminal.
    rt.shutdown_background();
    r
}

fn watch(rt: &tokio::runtime::Runtime, mut app: App, m: Machine, most: (Option<u32>, Option<u32>), look: &Look) -> Result<()> {
    window::init();
    let (tx, rx) = mpsc::channel();
    let ui = Arc::new(link::Ui { tx, picture: Mutex::new(None), decoding: AtomicU32::new(0) });
    let (up, down) = tokio::sync::mpsc::unbounded_channel();
    let visit = link::Visit {
        server: app.url.clone(),
        known: app.known.clone(),
        over_tcp: app.tcp,
        id: app.state.identity()?,
        name: m.name.clone(),
        key: m.key,
        secret: m.secret,
        ticket: app.ticket.clone(),
        unlock: None,
        max_height: most.0,
        max_mbps: most.1,
        entered: Some(Box::new(move || {
            app.server().machines.insert(m.name, wire::b64(&m.key));
            if let Err(e) = app.state.save() {
                eprintln!("{e:#}");
            }
        })),
    };
    rt.spawn(link::stay(visit, down, up.clone(), ui.clone()));
    match window::run(rx, ui, up, look)? {
        Some(why) => bail!(why),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_options() {
        let a = parse(["x", "--mbps", "20", "desk", "--tcp"].into_iter().map(String::from)).unwrap();
        assert_eq!((&a.words[..], a.values["--mbps"].as_str(), &a.flags[..]), (&["x".to_string(), "desk".into()][..], "20", &["--tcp"][..]));
        assert!(parse(["--mbps".to_string()].into_iter()).is_err());
        assert!(parse(["--what".to_string()].into_iter()).is_err());
    }

    #[test]
    fn links_and_codes() {
        let (key, secret) = (wire::b64(&[1; 32]), wire::b64(&[2; 16]));
        let l = parse_link(&format!("https://h:8443/#pair=desk.{key}.{secret}")).unwrap().unwrap();
        assert_eq!(l, ("https://h:8443".into(), Machine { name: "desk".into(), key: [1; 32], secret: Some(vec![2; 16]) }));
        assert!(parse_link("https://h:8443").unwrap().is_none());
        for bad in ["", "desk", "desk.x.y", &format!("desk.{key}"), &format!("desk.{key}.{secret}.z")] {
            assert!(parse_link(&format!("https://h/#pair={bad}")).is_err(), "{bad}");
        }
        assert_eq!(code("ab2c-d3ef ".into()).unwrap(), "AB2CD3EF");
        assert!(code("abc".into()).is_err());
    }
}
