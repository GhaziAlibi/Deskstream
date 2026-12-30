//! What the buttons do: each runs a `deskstream` command, one after another on a thread of its own, so
//! that the window never waits.

use crate::command::{deskstream, lines};
use anyhow::{Context, Result, bail};
use client::{join, say::{Offer, Said}, status::State};
use std::{io::Write, path::{Path, PathBuf}, process::{Child, Stdio}, sync::{Arc, Mutex, mpsc}};

#[derive(Clone, PartialEq)]
pub enum Job {
    Start,
    Stop,
    Join(String),
    /// With a code from `deskstream-server enroll`, and maybe the key of the server.
    Enroll { address: String, code: String, key: String },
    /// Settings of `[share]`, as they are written in the config.
    Save(Vec<(&'static str, String)>),
    Leave(String),
    LoginOpens(String, bool),
    #[cfg_attr(not(windows), allow(dead_code, reason = "goes with starting and stopping there"))]
    AtLogin(bool),
    SetPin(String),
    RemovePin,
    Unpair(String),
    Kick(String),
    /// On one server, or on all.
    Offer(Option<String>),
    Invite,
    Open(String),
    /// Another machine, and the server it is on.
    View(String, String),
    Password { user: String, password: String },
    /// What sharing had to say.
    Log,
    /// How long each step took.
    Timing,
}

impl Job {
    /// Whether what it does can be seen already. It takes a moment after the job until that is so.
    pub fn seen(&self, s: &State) -> bool {
        match self {
            Job::Start => s.shared,
            Job::Stop => !s.shared,
            Job::Leave(url) => !s.places.iter().any(|p| p.url == *url),
            Job::LoginOpens(url, yes) => s.places.iter().all(|p| p.url != *url || (p.login_opens == Some(true)) == *yes),
            Job::AtLogin(yes) => s.at_login.is_none_or(|on| on == *yes),
            Job::SetPin(_) => s.pin,
            Job::RemovePin => !s.pin,
            Job::Unpair(fp) | Job::Kick(fp) => !s.paired.iter().any(|v| v.fingerprint == *fp),
            _ => true,
        }
    }
}

/// What came of a job, where the status does not show it.
pub enum Done {
    Nothing,
    Joined(join::Joined),
    Offer(Offer, Pairing),
    Invite(String),
    Login(String),
    Log(String),
}

pub enum News {
    /// A server wants a code before this computer may join. Dropping the sender gives up.
    Code(join::Ask, mpsc::Sender<String>),
    Done(Result<Done>),
    /// What came of a pairing code.
    Paired { code: String, end: String },
}

/// The command that waits for a browser to use a code. It ends with this.
pub struct Pairing(Arc<Mutex<Child>>);

impl Drop for Pairing {
    fn drop(&mut self) {
        let _ = self.0.lock().unwrap().kill();
    }
}

type Tell = Arc<dyn Fn(News) + Send + Sync>;

/// Runs jobs until the sender is gone. `tell` must not wait.
pub fn spawn(path: PathBuf, tell: impl Fn(News) + Send + Sync + 'static) -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel();
    let tell: Tell = Arc::new(tell);
    std::thread::spawn(move || {
        for job in rx {
            tell(News::Done(run(&path, job, &tell)));
        }
    });
    tx
}

/// Runs a command to its end, and returns what it said last. `input` is what it reads, and `code`
/// answers when it asks for one.
fn call(path: &Path, args: &[&str], input: &str, code: &dyn Fn(join::Ask) -> Option<String>) -> Result<Option<Said>> {
    let mut c = deskstream(path, &[&["--json"], args].concat())?;
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().context("cannot start deskstream")?;
    let mut to = child.stdin.take();
    if !input.is_empty() && let Some(mut to) = to.take() {
        // It may have failed already, and says so itself.
        let _ = writeln!(to, "{input}");
    }
    let (mut last, mut end) = (None, None);
    for s in lines(child.stdout.take().context("no output")?) {
        match s {
            Said::Ask(a) => match (code(a), &mut to) {
                (Some(c), Some(to)) => {
                    let _ = writeln!(to, "{c}");
                }
                _ => to = None,
            },
            Said::Done => end = Some(Ok(())),
            Said::Error(e) => end = Some(Err(e)),
            s => last = Some(s),
        }
        // What it started may hold the output open for longer.
        if end.is_some() {
            break;
        }
    }
    drop(to);
    child.wait()?;
    match end {
        Some(Ok(())) => Ok(last),
        Some(Err(e)) => bail!(e),
        None => bail!("`deskstream {}` ended without an answer", args.first().unwrap_or(&"")),
    }
}

/// A command that asks nothing.
pub fn simply(path: &Path, args: &[&str]) -> Result<Option<Said>> {
    call(path, args, "", &|_| None)
}

fn run(path: &Path, job: Job, tell: &Tell) -> Result<Done> {
    let just = |args: &[&str]| simply(path, args).map(|_| Done::Nothing);
    let text = |args: &[&str], input: &str| match call(path, args, input, &|_| None)? {
        Some(Said::Text(t)) => Ok(t),
        _ => bail!("`deskstream {}` gave no answer", args[0]),
    };
    let on = |on: bool| if on { "on" } else { "off" };
    match job {
        Job::Start => just(&["share", "start"]),
        Job::Stop => just(&["share", "stop"]),
        Job::Join(address) => {
            let ask = |a| {
                let (tx, rx) = mpsc::channel();
                tell(News::Code(a, tx));
                rx.recv().ok()
            };
            match call(path, &["join", &address], "", &ask)? {
                Some(Said::Joined(j)) => Ok(Done::Joined(j)),
                _ => bail!("`deskstream join` gave no answer"),
            }
        }
        Job::Enroll { address, code, key } => {
            let mut args = vec!["enroll", &address, &code];
            if !key.is_empty() {
                args.extend(["--server-key", &key]);
            }
            let Some(Said::Joined(j)) = simply(path, &args)? else { bail!("`deskstream enroll` gave no answer") };
            simply(path, &["share", "start"]).with_context(|| format!("this computer joined {} as {}, but", j.page, j.name))?;
            Ok(Done::Joined(j))
        }
        Job::Save(values) => {
            let pairs: Vec<String> = values.iter().map(|(k, v)| format!("{k}={v}")).collect();
            let mut args = vec!["set"];
            args.extend(pairs.iter().map(String::as_str));
            just(&args)
        }
        Job::Leave(url) => just(&["leave", &url]),
        Job::LoginOpens(url, yes) => just(&["login-opens", on(yes), &url]),
        Job::AtLogin(yes) => just(&["share", "at-login", on(yes)]),
        Job::SetPin(new) => call(path, &["pin"], &new, &|_| None).map(|_| Done::Nothing),
        Job::RemovePin => just(&["pin", "--remove"]),
        Job::Unpair(fp) => just(&["unpair", &fp]),
        Job::Kick(fp) => just(&["kick", &fp]),
        Job::Offer(server) => offer(path, server.as_deref(), tell),
        Job::Invite => text(&["invite"], "").map(Done::Invite),
        Job::Open(url) => just(&["open", &url]),
        Job::View(name, url) => just(&["view", &name, &url]),
        Job::Password { user, password } => text(&["password", &user], &password).map(Done::Login),
        Job::Log => text(&["share", "log"], "").map(Done::Log),
        Job::Timing => text(&["log"], "").map(Done::Log),
    }
}

/// Returns with the code, while the command goes on waiting for a browser that uses it.
fn offer(path: &Path, server: Option<&str>, tell: &Tell) -> Result<Done> {
    let mut args = vec!["--json", "pair"];
    args.extend(server);
    let mut child = deskstream(path, &args)?.stdin(Stdio::null()).stdout(Stdio::piped()).spawn().context("cannot start deskstream")?;
    let mut said = lines(child.stdout.take().context("no output")?);
    let first = said.next();
    let child = Arc::new(Mutex::new(child));
    let offer = match first {
        Some(Said::Offer(o)) => o,
        other => {
            let _ = child.lock().unwrap().wait();
            match other {
                Some(Said::Error(e)) => bail!(e),
                _ => bail!("`deskstream pair` gave no answer"),
            }
        }
    };
    let pairing = Pairing(child.clone());
    let (tell, code) = (tell.clone(), offer.code.clone());
    std::thread::spawn(move || {
        for s in said {
            let end = match s {
                Said::Used(Some(fp)) => format!("Paired with {fp}."),
                Said::Used(None) => "The code was used.".into(),
                Said::Expired => "The code has expired.".into(),
                Said::Error(e) => e,
                _ => continue,
            };
            tell(News::Paired { code: code.clone(), end });
        }
        let _ = child.lock().unwrap().wait();
    });
    Ok(Done::Offer(offer, pairing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::tests::folder;
    use client::{config, status::look, trust::{Role, Trust}};

    #[test]
    fn jobs_change_the_files() {
        let dir = folder();
        let path = dir.join("client.toml");
        let text = config::add_server(&config::template("https://a.example", None), "https://b.example", None);
        std::fs::write(&path, text).unwrap();
        let (tx, news) = mpsc::channel();
        let tell: Tell = Arc::new(move |n| drop(tx.send(n)));
        let go = |job| run(&path, job, &tell);
        let fails = |job, why: &str| {
            let e = go(job).err().expect(why);
            assert!(format!("{e:#}").contains(why), "{e:#}");
        };

        go(Job::Save(vec![("clipboard", "true".into()), ("fps", "60".into()), ("microphone_device", r#""a \"b\" c""#.into())])).unwrap();
        let s = look(&path);
        assert!(s.share.clipboard && s.share.fps == 60 && s.share.microphone_device == r#"a "b" c"# && !s.shared);
        fails(Job::Save(vec![("fps", "0".into())]), "fps must be 1-480");
        go(Job::LoginOpens("https://b.example".into(), true)).unwrap();
        assert_eq!(look(&path).places[1].login_opens, Some(true));
        go(Job::Leave("https://a.example".into())).unwrap();
        assert_eq!(look(&path).places.len(), 1);
        fails(Job::Leave("https://a.example".into()), "is not in `deskstream list`");

        fails(Job::SetPin("123".into()), "a PIN has 6");
        go(Job::SetPin("123456".into())).unwrap();
        assert!(client::pin::matches(&client::pin::stored(&dir).unwrap(), "123456"));
        go(Job::RemovePin).unwrap();
        assert!(!look(&path).pin);

        fails(Job::Offer(None), "knows its name");
        let cfg = config::load(&path).unwrap();
        cfg.servers()[0].identity(true).unwrap();
        cfg.servers()[0].save("desk", None).unwrap();
        let Done::Offer(o, _waits) = go(Job::Offer(Some("https://b.example".into()))).unwrap() else { panic!() };
        assert!(o.at.len() == 1 && o.at[0].page == "https://b.example" && o.at[0].link.contains("#pair=desk."));
        let secret = wire::unb64(o.at[0].link.rsplit('.').next().unwrap()).unwrap();
        let t = Trust::new(&dir);
        t.add(&[3; 32], Role::Owner).unwrap();
        assert!(t.redeem(&secret));
        let fp = wire::e2e::fingerprint(&[3; 32]);
        let Ok(News::Paired { code, end }) = news.recv_timeout(std::time::Duration::from_secs(10)) else { panic!() };
        assert_eq!((code, end), (o.code, format!("Paired with {fp}.")));
        go(Job::Unpair(fp.clone())).unwrap();
        assert!(look(&path).paired.is_empty());
        fails(Job::Unpair(fp), "no paired browser");
        fails(Job::Invite, "sharing with guests is off");
        fails(Job::Timing, "no timing log yet");
        std::fs::write(dir.join("timing.log"), "12:00 UTC").unwrap();
        assert!(matches!(go(Job::Timing), Ok(Done::Log(t)) if t == "12:00 UTC"));
        let Done::Login(l) = go(Job::Password { user: "me".into(), password: "long enough".into() }).unwrap() else { panic!() };
        assert!(l.starts_with("[login]\nuser = \"me\"\npassword = \"pbkdf2-sha256:"), "{l}");
        assert!(matches!(go(Job::Stop), Ok(Done::Nothing)), "nothing to stop is fine");
        go(Job::Leave("https://b.example".into())).unwrap();
        assert!(!look(&path).joined);
        fails(Job::Start, "on no server yet");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
