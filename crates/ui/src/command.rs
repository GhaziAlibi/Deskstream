//! Runs a `deskstream` command that has more to say than yes or no, and shows what it says.

use crate::jobs;
use anyhow::{Context, Result};
use client::{join, say::{self, Said}};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, Weak},
};

/// A command that goes on for longer. `None`: not started yet, or over.
pub type Going = Arc<Mutex<Option<Child>>>;

static GOING: Mutex<Vec<Weak<Mutex<Option<Child>>>>> = Mutex::new(vec![]);

/// Has `end_all` end this one too.
pub fn going(child: Option<Child>) -> Going {
    let c = Arc::new(Mutex::new(child));
    let mut all = GOING.lock().unwrap();
    all.retain(|c| c.strong_count() > 0);
    all.push(Arc::downgrade(&c));
    c
}

/// Before this program ends at once, as they would outlive it.
pub fn end_all() {
    for c in GOING.lock().unwrap().iter().filter_map(Weak::upgrade) {
        if let Some(c) = &mut *c.lock().unwrap() {
            let _ = c.kill();
        }
    }
}

#[derive(Default)]
struct Output {
    text: String,
    /// How much of the text came before the last answer.
    answered: usize,
    /// How it ended.
    end: Option<bool>,
    cancelled: bool,
}

pub struct Running {
    pub title: &'static str,
    out: Arc<Mutex<Output>>,
    child: Going,
    stdin: Option<ChildStdin>,
}

#[derive(Debug, PartialEq)]
pub enum Question {
    Pin,
    Code,
}

/// What the text ends with a question for.
fn question(text: &str) -> Option<Question> {
    #[cfg(target_os = "linux")]
    if text.trim_end().ends_with(client::login_screen::NEEDS_PIN) {
        return Some(Question::Pin);
    }
    text.ends_with(join::CODE).then_some(Question::Code)
}

impl Running {
    pub fn text(&self) -> String {
        self.out.lock().unwrap().text.clone()
    }

    /// `None` while it runs, and then whether it went well.
    pub fn end(&self) -> Option<bool> {
        self.out.lock().unwrap().end
    }

    pub fn asks(&self) -> Option<Question> {
        let o = self.out.lock().unwrap();
        if o.end.is_some() || self.stdin.is_none() { None } else { question(&o.text[o.answered..]) }
    }

    pub fn answer(&mut self, line: &str) {
        // First, as the next question may come at once, and would count as answered too.
        let mut o = self.out.lock().unwrap();
        if !o.text.ends_with('\n') {
            o.text.push('\n');
        }
        o.answered = o.text.len();
        drop(o);
        if let Some(i) = &mut self.stdin {
            let _ = writeln!(i, "{line}");
        }
    }

    /// Without an answer to wait for, it ends by itself where it cannot be ended from here, as root.
    pub fn cancel(&mut self) {
        self.stdin = None;
        self.out.lock().unwrap().cancelled = true;
        if let Some(c) = &mut *self.child.lock().unwrap() {
            let _ = c.kill();
        }
    }
}

/// `deskstream` with these arguments, without a console window of its own.
pub fn deskstream(path: &Path, args: &[&str]) -> Result<Command> {
    let path = std::path::absolute(path)?;
    #[cfg(test)]
    return Ok(tests::stand_in(&path, args));
    #[cfg(not(test))]
    {
        let mut c = Command::new(client::command()?);
        c.arg("--config").arg(path).args(args);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
        Ok(c)
    }
}

/// What a command with `--json` says, until it ends.
pub fn lines(from: ChildStdout) -> impl Iterator<Item = Said> {
    BufReader::new(from).lines().map_while(Result::ok).filter_map(|l| say::heard(&l))
}

/// The same as root, which the desktop asks a password for. It keeps a config of its own.
#[cfg(target_os = "linux")]
pub fn as_root(args: &[&str]) -> Result<Command> {
    let mut c = Command::new("pkexec");
    c.arg(client::command()?).args(args);
    Ok(c)
}

/// `resume`: the command pauses sharing, which has to go on also when it is cancelled.
pub fn run(title: &'static str, mut command: Command, resume: Option<PathBuf>, changed: impl Fn() + Send + 'static) -> Running {
    let out = Arc::new(Mutex::new(Output::default()));
    let child = going(None);
    let (stdin, mut theirs) = match std::io::pipe() {
        Ok((r, w)) => (Some(w), Some(r)),
        Err(_) => (None, None),
    };
    // A pipe that is there from the start takes answers before the command runs.
    let stdin = stdin.map(|w| {
        #[cfg(unix)]
        return ChildStdin::from(std::os::fd::OwnedFd::from(w));
        #[cfg(windows)]
        return ChildStdin::from(std::os::windows::io::OwnedHandle::from(w));
    });
    let (o, c) = (out.clone(), child.clone());
    std::thread::spawn(move || {
        let say = |t: &str| {
            o.lock().unwrap().text.push_str(t);
            changed();
        };
        let mut go = || -> Result<bool> {
            let (mut from, to) = std::io::pipe()?;
            command.stdin(theirs.take().map_or_else(Stdio::null, Stdio::from)).stdout(to.try_clone()?).stderr(to);
            let name = command.get_program().to_string_lossy().into_owned();
            *c.lock().unwrap() = Some(command.spawn().with_context(|| format!("cannot start {name}"))?);
            // Its ends of the pipes are ours too until this is gone.
            command = Command::new("");
            let (mut buf, mut rest) = ([0; 4096], vec![]);
            loop {
                let n = from.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                rest.extend_from_slice(&buf[..n]);
                // A letter may arrive in two parts.
                let whole = match std::str::from_utf8(&rest) {
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    _ => rest.len(),
                };
                say(&String::from_utf8_lossy(&rest.drain(..whole).collect::<Vec<_>>()));
            }
            let mut child = c.lock().unwrap().take().context("it is gone")?;
            Ok(child.wait()?.success())
        };
        let mut done = go();
        // Or when it ended before it came to that.
        let paused = |o: &Output| o.cancelled || !matches!(done, Ok(true)) && !o.text.contains("Sharing again.");
        if let Some(path) = resume.filter(|_| paused(&o.lock().unwrap())) {
            say("\nSharing again.\n");
            done = jobs::simply(&path, &["share", "start"]).map(|_| false);
        }
        if let Err(e) = &done {
            say(&format!("{e:#}\n"));
        }
        o.lock().unwrap().end = Some(done.unwrap_or(false));
        changed();
    });
    Running { title, out, child, stdin }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ds-ui-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const ARGS: &str = "DESKSTREAM_TEST_ARGS";

    /// The command itself may not be built when tests run, but this program contains it.
    pub fn stand_in(path: &Path, args: &[&str]) -> Command {
        let all = [&["--config", path.to_str().unwrap()], args].concat();
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["command::tests::is_the_command", "--exact", "--nocapture"]).env(ARGS, all.join("\x1f"));
        c
    }

    #[test]
    fn is_the_command() {
        if let Ok(args) = std::env::var(ARGS) {
            // The harness has begun a line.
            println!();
            let ok = client::cli::main(args.split('\x1f').map(Into::into).collect()) == std::process::ExitCode::SUCCESS;
            std::process::exit(!ok as i32);
        }
    }

    #[test]
    fn questions() {
        assert_eq!(question("Log in\n\nCode: "), Some(Question::Code));
        assert_eq!(question("Code: \nJoined"), None);
        #[cfg(target_os = "linux")]
        assert_eq!(question(&format!("{}\n", client::login_screen::NEEDS_PIN)), Some(Question::Pin));
    }

    #[cfg(unix)]
    #[test]
    fn a_command_is_asked_and_answered() {
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !f() {
                assert!(std::time::Instant::now() < end, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            run("test", c, None, || {})
        };
        let mut r = sh("echo hé; printf 'Code: '; read a; echo \"got $a\" >&2; printf 'Code: '; read b; exit 3");
        until("the first question", &|| r.asks() == Some(Question::Code));
        r.answer("one");
        assert!(r.asks().is_none() || r.text().contains("got one"));
        until("the second question", &|| r.asks() == Some(Question::Code));
        r.answer("two");
        until("the end", &|| r.end().is_some());
        assert_eq!((r.text().as_str(), r.end(), r.asks()), ("hé\nCode: \ngot one\nCode: \n", Some(false), None));

        // However fast the next question comes, it is not taken for the one just answered.
        let mut r = sh("printf 'Code: '; while read a; do printf 'Code: '; done");
        for i in 0..300 {
            until(&format!("question {i}"), &|| r.asks() == Some(Question::Code));
            r.answer("again");
        }
        r.cancel();

        let mut r = sh("exec sleep 60");
        until("its start", &|| r.child.lock().unwrap().is_some());
        r.cancel();
        until("the end", &|| r.end() == Some(false));

        let r = run("test", Command::new("/nothing/here"), None, || {});
        until("the end", &|| r.end() == Some(false));
        assert!(r.text().contains("cannot start"));
    }
}
