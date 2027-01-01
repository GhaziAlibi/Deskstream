//! `deskstream status`: how things are, read from the files that the program that shares and the
//! commands keep.

use crate::{config::{self, Share}, pin, say::{Said, say}, trust::{self, Role, Trust}, watching::{self, Watcher}};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::mpsc, time::Duration};

/// A server this computer is on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Place {
    pub url: String,
    pub page: String,
    pub name: Option<String>,
    /// `None`: not connected yet. Only means something while this screen is shared.
    pub state: Option<Result<(), String>>,
    pub login_opens: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Paired {
    pub fingerprint: String,
    pub added: u64,
    pub guest: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct State {
    /// Whether there is a config, which comes from joining a server.
    pub joined: bool,
    /// Why the config cannot be used.
    pub problem: Option<String>,
    pub shared: bool,
    /// It waits until somebody answers a dialog of the desktop.
    pub asks: bool,
    /// Why sharing ended by itself.
    pub ended: Option<String>,
    pub share: Share,
    pub places: Vec<Place>,
    pub watching: Vec<Watcher>,
    pub paired: Vec<Paired>,
    pub pin: bool,
    /// Too many wrong PINs from browsers that only logged in.
    pub locked_out: bool,
    /// Whether an owner shares with guests now.
    pub guests: bool,
    pub login_screen: bool,
    /// Windows: whether there is a service, whether it runs, and whether games hear those who open it.
    pub service: bool,
    pub service_runs: bool,
    pub games: bool,
}

pub const ANSWER: &str = "The desktop of this computer asks whether its screen may be shared. Answer its dialog, and select every display you want to see.";

/// How often `follow` looks.
const EVERY: Duration = Duration::from_millis(700);

/// Says how things are whenever that changes, until the input ends. A line there: look again at once.
pub fn follow(path: &Path) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for _ in std::io::stdin().lines().map_while(Result::ok) {
            let _ = tx.send(());
        }
    });
    let mut last = None;
    loop {
        let now = look(path);
        if last.as_ref() != Some(&now) {
            say(&Said::Status(Box::new(now.clone())))?;
            last = Some(now);
        }
        if rx.recv_timeout(EVERY) == Err(mpsc::RecvTimeoutError::Disconnected) {
            return Ok(());
        }
    }
}

/// The same in words.
pub fn print(s: &State) {
    println!("{}", s.words());
    if s.service {
        println!("Service: {}", if s.service_runs { "shares this computer too, as a machine of its own" } else { "stopped" });
    }
    if let Some(p) = &s.problem {
        println!("Problem: {p}");
    }
    if s.asks {
        println!("{ANSWER}");
    }
    if let Some(w) = &s.ended {
        println!("Sharing ended: {w}");
    }
    for p in &s.places {
        let how = match &p.state {
            _ if !s.shared => "not sharing".into(),
            Some(Ok(())) => "online".into(),
            Some(Err(e)) => format!("not online: {e}"),
            None => "connecting".into(),
        };
        let login = if p.login_opens == Some(true) { ", logging in there is enough" } else { "" };
        println!("  {}\t{}\t{how}{login}", p.page, p.name.as_deref().unwrap_or("not connected yet"));
    }
    for w in &s.watching {
        let what = if w.guest { "guest" } else if w.by_login { "logged in" } else { "paired" };
        println!("Watching: {}\t{what}, since {}, through {}", w.fingerprint, trust::ago(w.since), w.page);
    }
    if !s.joined {
        return;
    }
    let guests = s.paired.iter().filter(|v| v.guest).count();
    println!("Paired browsers: {}. Guests: {guests}. PIN: {}.", s.paired.len() - guests, if s.pin { "set" } else { "none" });
    if s.locked_out {
        println!("There were too many wrong PINs from browsers that only logged in. To let them try again: deskstream pin");
    }
}

pub fn look(path: &Path) -> State {
    let mut s = State { joined: path.exists(), ..State::default() };
    #[cfg(target_os = "linux")]
    {
        s.login_screen = crate::login_screen::is_on();
    }
    #[cfg(windows)]
    {
        let runs = crate::service::runs();
        (s.service, s.service_runs) = (runs.is_some(), runs == Some(true));
        s.games = crate::driver::is_on();
    }
    if !s.joined {
        return s;
    }
    let cfg = match config::load(path) {
        Ok(c) => c,
        Err(e) => {
            s.problem = Some(format!("{e:#}"));
            return s;
        }
    };
    match config::shared(&cfg.dir) {
        Ok(on) => s.shared = on,
        Err(e) => s.problem = Some(format!("{e:#}")),
    }
    s.places = cfg.servers().into_iter()
        .map(|p| Place { page: p.page(), name: p.name(), state: p.state().filter(|_| s.shared), login_opens: p.login_opens, url: p.url })
        .collect();
    if s.shared {
        s.watching = watching::load(&cfg.dir);
        s.asks = watching::asks(&cfg.dir);
    } else {
        s.ended = watching::why_ended(&cfg.dir);
    }
    let t = Trust::new(&cfg.dir);
    s.paired = t.all().iter()
        .map(|v| Paired { fingerprint: wire::e2e::fingerprint(&v.key()), added: v.added, guest: v.role == Role::Guest })
        .collect();
    s.pin = pin::stored(&cfg.dir).is_some();
    s.locked_out = s.pin && t.login_tries_left() == 0;
    s.guests = s.shared && t.sharing();
    s.share = cfg.share;
    s
}

impl State {
    /// What this computer is called, where it has been connected.
    pub fn name(&self) -> Option<&str> {
        self.places.iter().find_map(|p| p.name.as_deref())
    }

    pub fn online(&self) -> bool {
        self.places.iter().any(|p| p.state == Some(Ok(())))
    }

    /// Whether this computer can be opened: its screen, or all of it through the service.
    pub fn open(&self) -> bool {
        self.shared || self.service_runs
    }

    /// In a few words, for the window and the icon.
    pub fn words(&self) -> String {
        match self.watching.len() {
            _ if self.service_runs && !self.shared => "Shared by the service".into(),
            _ if !self.joined => "Not on a server yet".into(),
            _ if !self.shared => "Not shared".into(),
            _ if self.asks => "Waiting for permission".into(),
            0 if self.online() => "Shared, nobody is watching".into(),
            0 if self.places.iter().any(|p| matches!(p.state, Some(Err(_)))) => "Shared, but not online".into(),
            0 => "Connecting".into(),
            1 => "1 person is watching".into(),
            n => format!("{n} people are watching"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ds-ui-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn follows_the_files() {
        let dir = folder();
        let path = dir.join("client.toml");
        assert_eq!((look(&path).joined, look(&path).words().as_str()), (false, "Not on a server yet"));
        std::fs::write(&path, "nonsense").unwrap();
        assert!(look(&path).problem.is_some());
        std::fs::write(&path, config::template("https://a.example", None)).unwrap();
        let s = look(&path);
        assert!(s.joined && s.problem.is_none() && !s.shared && !s.pin && s.words() == "Not shared");

        let server = config::load(&path).unwrap().servers().remove(0);
        server.save("desk", None).unwrap();
        server.set_state(None);
        watching::save(&dir, vec![Watcher { fingerprint: "x".into(), guest: false, by_login: false, since: 1, page: "p".into() }]);
        let s = look(&path);
        assert!(s.watching.is_empty() && s.places[0].state.is_none(), "left over from before");
        let held = config::lock(&dir).unwrap();
        let s = look(&path);
        assert_eq!((s.name(), s.online(), s.words().as_str()), (Some("desk"), true, "1 person is watching"));
        watching::save(&dir, vec![]);
        assert_eq!(look(&path).words(), "Shared, nobody is watching");
        server.set_state(Some("no route"));
        assert_eq!(look(&path).words(), "Shared, but not online");
        server.forget_state();
        assert_eq!(look(&path).words(), "Connecting");
        server.set_state(None);
        watching::ask(&dir, true);
        watching::ended(&dir, Some("no screen"));
        let s = look(&path);
        assert!(s.asks && s.ended.is_none() && s.words() == "Waiting for permission");
        drop(held);
        let s = look(&path);
        assert!(!s.asks && s.ended.as_deref() == Some("no screen") && s.words() == "Not shared");
        watching::ask(&dir, false);
        watching::ended(&dir, None);
        assert!(!watching::asks(&dir) && look(&path).ended.is_none());

        pin::set(&dir, "123456").unwrap();
        Trust::new(&dir).add(&[1; 32], Role::Guest).unwrap();
        let s = look(&path);
        assert!(s.pin && !s.locked_out && s.paired.len() == 1 && s.paired[0].guest);

        let s = State { service: true, service_runs: true, ..s };
        assert_eq!((s.shared, s.open(), s.words().as_str()), (false, true, "Shared by the service"));
        let s = State { service_runs: false, ..s };
        assert_eq!((s.open(), s.words().as_str()), (false, "Not shared"));

        // Nothing is lost on the way to the window.
        for s in [s, State { problem: Some("x".into()), ..State::default() }] {
            let line = serde_json::to_string(&Said::Status(Box::new(s.clone()))).unwrap();
            let Some(Said::Status(back)) = crate::say::heard(&line) else { panic!("{line}") };
            assert_eq!(*back, s);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
