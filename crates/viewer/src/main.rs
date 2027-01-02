//! `deskstream-view`: opens a shared machine in a window of its own, without a browser.

mod ask;
#[cfg_attr(windows, path = "decode_windows.rs")]
mod decode;
mod keys;
mod link;
mod paint;
mod relay;
mod sound;
mod start;
mod state;
mod stream;
mod view;
mod window;

use anyhow::{Context, Result, bail};
use ask::Asks;
use link::{Most, Visit};
use relay::Relay;
use start::Act;
use state::State;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

const HELP: &str = "\
deskstream-view: see and use a shared machine

  deskstream-view                     open the window with your machines
  deskstream-view SERVER [MACHINE]    the same for a server at this address, or open one of its machines
  deskstream-view LINK                open the machine that made this pairing link
  deskstream-view list [SERVER]       print the machines
  deskstream-view pair [SERVER] CODE  open the machine that made this pairing code
  deskstream-view forget SERVER       forget a server, its login and its machines

  --full-screen      show machines in full screen
  --height N         at most this many lines, for a slow connection
  --mbps N           at most this many megabits a second
  --tcp              do not try QUIC
  --picture FILE     without a window to use: save one picture of the screen as PNG, and leave
  --statistics       with --picture: print how well it went
  --state FILE       where to remember things

While watching, the controls are at the top edge of the window. Or press Ctrl+Alt and
  F  full screen        G  capture the mouse, for games     D  next display
  S  statistics         Q  leave                            End  Ctrl+Alt+Del on the machine";

/// What the options say.
pub struct Opt {
    pub full: bool,
    pub tcp: bool,
    pub most: Most,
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
    let opt = Opt {
        full: a.flags.contains(&"--full-screen"),
        tcp: a.flags.contains(&"--tcp"),
        most: Most { height: number("--height")?, mbps: number("--mbps")? },
        picture: a.values.get("--picture").map(Into::into),
        stats: a.flags.contains(&"--statistics"),
    };
    let state = State::load(a.values.get("--state").map(PathBuf::from).map_or_else(state::usual, Ok)?)?;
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
        let mut state = state;
        if state.servers.remove(&url).is_none() {
            bail!("{url} is not known here");
        }
        return state.save();
    }
    if command == "pair" && rest.is_empty() {
        bail!("which code? See --help");
    }
    let rt = tokio::runtime::Runtime::new()?;
    let r = match &opt.picture {
        None if command != "list" => {
            let first = first(&state, command, rest)?;
            #[cfg(windows)]
            leave_console();
            window::run(&rt, Arc::new(Mutex::new(state)), &opt, first)
        }
        file => script(&rt, state, &opt, command, rest, file.as_ref()),
    };
    // Without waiting for an answer to a question in the terminal.
    rt.shutdown_background();
    r
}

/// What the window does first.
fn first(state: &State, command: &str, rest: &[&String]) -> Result<Option<Act>> {
    let add = |address: &str, code: &str| Some(Act::Add { address: address.into(), code: code.into() });
    Ok(match (command, rest) {
        ("pair", [code]) => {
            relay::code(code)?;
            // With several, the person says which one.
            let mut all = state.servers.keys();
            add(all.next().filter(|_| all.next().is_none()).map_or("", |u| u), code)
        }
        ("pair", [server, code, ..]) => {
            relay::code(code)?;
            add(server, code)
        }
        (_, []) => None,
        (_, [server]) => {
            relay::parse_link(server)?;
            add(server, "")
        }
        (_, [server, name, ..]) => Some(Act::Open { url: net::parse(server)?.0, name: name.to_string() }),
    })
}

/// What needs no window to use. Questions are in the terminal.
fn script(rt: &tokio::runtime::Runtime, state: State, opt: &Opt, command: &str, rest: &[&String], picture: Option<&PathBuf>) -> Result<()> {
    let (server, last) = match (command, rest) {
        ("pair", [c]) => (which_server(&state, None)?, Some(*c)),
        (_, r) => (which_server(&state, r.first().copied())?, r.get(1).copied()),
    };
    let link = relay::parse_link(&server)?;
    let address = link.as_ref().map_or(server.as_str(), |l| &l.0);
    let mut relay = rt.block_on(Relay::meet(Arc::new(Mutex::new(state)), address, opt.tcp, Asks::Terminal))?;
    let Some(file) = picture.filter(|_| command != "list") else {
        for h in rt.block_on(relay.list())? {
            println!("{}{}", h.name, if h.online { "" } else { "  (offline)" });
        }
        return Ok(());
    };
    let machine = match (link, command, last) {
        (Some((_, m)), _, _) => m,
        (_, "pair", Some(c)) => rt.block_on(relay.find(&relay::code(c)?))?,
        (_, _, Some(name)) => rt.block_on(relay.named(name))?,
        _ => rt.block_on(relay.choose())?,
    };
    window::picture(rt, opt, file, Visit::new(relay, machine, opt.most))
}

/// Started from a menu, this program needs no console. Windows 11 makes none, see `build.rs`; older ones
/// have made one that nobody else uses.
#[cfg(windows)]
fn leave_console() {
    use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
    // SAFETY: plain calls with room for two numbers.
    unsafe {
        if GetConsoleProcessList(&mut [0; 2]) == 1 {
            let _ = FreeConsole();
        }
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
    fn what_the_window_does_first() {
        let mut s = State::load(std::env::temp_dir().join("deskstream-view-none")).unwrap();
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let first = |s: &State, command: &str, w: &[&str]| first(s, command, &words(w).iter().collect::<Vec<_>>());
        let add = |address: &str, code: &str| Some(Act::Add { address: address.into(), code: code.into() });
        assert_eq!(first(&s, "", &[]).unwrap(), None);
        assert_eq!(first(&s, "", &["h"]).unwrap(), add("h", ""));
        assert_eq!(first(&s, "", &["192.0.2.1", "desk"]).unwrap(), Some(Act::Open { url: "https://192.0.2.1:8443".into(), name: "desk".into() }));
        assert_eq!(first(&s, "pair", &["h", "AB2C-D3EF"]).unwrap(), add("h", "AB2C-D3EF"));
        assert!(first(&s, "pair", &["h", "AB"]).is_err() && first(&s, "", &["https://h/#pair=x"]).is_err());
        assert_eq!(first(&s, "pair", &["AB2C-D3EF"]).unwrap(), add("", "AB2C-D3EF"));
        s.servers.insert("https://a".into(), Default::default());
        assert_eq!(first(&s, "pair", &["AB2C-D3EF"]).unwrap(), add("https://a", "AB2C-D3EF"));
        s.servers.insert("https://b".into(), Default::default());
        assert_eq!(first(&s, "pair", &["AB2C-D3EF"]).unwrap(), add("", "AB2C-D3EF"));
    }
}
