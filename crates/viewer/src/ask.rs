//! Questions for the person: in the window, or for scripts where this program was started. Without a
//! terminal there, answers are read line by line.

use anyhow::{Result, bail};
use std::{
    io::{IsTerminal, Write, stdin},
    sync::Arc,
};
use tokio::sync::oneshot::{self, Sender};

type Window = Arc<dyn Fn(Question) + Send + Sync>;

/// Who answers.
#[derive(Clone)]
pub enum Asks {
    Window(Window),
    Terminal,
    /// Nobody, as the person did not ask for what needs the answer.
    Nobody,
}

/// For the window. Dropping the sender means that the person does not want to answer.
pub enum Question {
    /// Whether this is the right server, as no authority vouches for its key.
    Trust { server: String, key: String, answer: Sender<()> },
    Login { server: String, wrong: bool, answer: Sender<(String, String)> },
    /// `left`: how many tries there are after one that was wrong.
    Pin { machine: String, left: Option<u32>, answer: Sender<String> },
}

impl Question {
    /// Nobody waits for the answer any more.
    pub fn gone(&self) -> bool {
        match self {
            Self::Trust { answer, .. } => answer.is_closed(),
            Self::Login { answer, .. } => answer.is_closed(),
            Self::Pin { answer, .. } => answer.is_closed(),
        }
    }
}

/// The person did not want to go on, and knows that.
#[derive(Debug)]
pub struct Stopped;

/// A login is needed, and nobody may be asked for it.
#[derive(Debug)]
pub struct LoginFirst;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("stopped")
    }
}
impl std::fmt::Display for LoginFirst {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("this server wants a login first")
    }
}
impl std::error::Error for Stopped {}
impl std::error::Error for LoginFirst {}

async fn window<T>(ask: &Window, q: impl FnOnce(Sender<T>) -> Question) -> Result<T> {
    let (tx, rx) = oneshot::channel();
    ask(q(tx));
    Ok(rx.await.map_err(|_| Stopped)?)
}

impl Asks {
    pub async fn trust(&self, server: &str, key: &str) -> Result<()> {
        match self {
            Self::Window(w) => window(w, |answer| Question::Trust { server: server.into(), key: key.into(), answer }).await,
            Self::Nobody => bail!("{server} is new here"),
            Self::Terminal if !stdin().is_terminal() => Ok(()),
            Self::Terminal => {
                eprintln!("{server} has a certificate of its own, with this key:\n  {key}");
                eprintln!("It should be the server_key that the server prints when it starts.");
                if !line("Go on, and trust it from now on? [y/N]")?.to_lowercase().starts_with('y') {
                    bail!(Stopped);
                }
                Ok(())
            }
        }
    }

    /// The user and the password. `why` says what they are for, or what was wrong with the last ones.
    pub async fn login(&self, server: &str, why: &str, wrong: bool) -> Result<(String, String)> {
        match self {
            Self::Window(w) => window(w, |answer| Question::Login { server: server.into(), wrong, answer }).await,
            Self::Nobody => bail!(LoginFirst),
            Self::Terminal => {
                eprintln!("{why}");
                Ok((line("User:")?, secret("Password:")?))
            }
        }
    }

    pub async fn pin(&self, machine: &str, left: Option<u32>) -> Result<String> {
        let pin = match self {
            Self::Window(w) => window(w, |answer| Question::Pin { machine: machine.into(), left, answer }).await?,
            Self::Nobody => String::new(),
            Self::Terminal => {
                if let Some(n) = left {
                    eprintln!("That was not the PIN. Tries left: {n}");
                }
                let text = format!("PIN of {machine}:");
                tokio::task::spawn_blocking(move || secret(&text)).await??
            }
        };
        if pin.is_empty() {
            bail!("a PIN is needed");
        }
        Ok(pin)
    }
}

fn read() -> Result<String> {
    let mut l = String::new();
    if stdin().read_line(&mut l)? == 0 {
        bail!("nobody is there to answer");
    }
    Ok(l.trim_end_matches(['\r', '\n']).to_string())
}

pub fn line(what: &str) -> Result<String> {
    eprint!("{what} ");
    std::io::stderr().flush()?;
    read().map(|l| l.trim().into())
}

/// How the terminal was before it stopped showing what is typed.
#[cfg(unix)]
static BEFORE: std::sync::OnceLock<libc::termios> = std::sync::OnceLock::new();

/// Before this program ends, as a question may still be open, which would leave the terminal blind.
pub fn give_back() {
    #[cfg(unix)]
    if let Some(t) = BEFORE.get() {
        // SAFETY: a plain system call with settings that came from the same terminal.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, t) };
    }
}

/// Does not show what is typed.
fn secret(what: &str) -> Result<String> {
    if !stdin().is_terminal() {
        eprintln!("{what}");
        return read();
    }
    #[cfg(unix)]
    {
        let mut t = std::mem::MaybeUninit::uninit();
        // SAFETY: filled in where the call succeeds, and only used then.
        if BEFORE.get().is_none() && unsafe { libc::tcgetattr(0, t.as_mut_ptr()) } == 0 {
            let _ = BEFORE.set(unsafe { t.assume_init() });
        }
    }
    Ok(rpassword::prompt_password(format!("{what} "))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn the_window_answers_or_not() {
        let asked: Arc<Mutex<Vec<Question>>> = Arc::default();
        let a = asked.clone();
        let asks = Asks::Window(Arc::new(move |q| a.lock().unwrap().push(q)));
        let (r, ()) = tokio::join!(asks.pin("desk", Some(3)), async {
            let Some(Question::Pin { machine, left: Some(3), answer }) = asked.lock().unwrap().pop() else { panic!("not asked") };
            assert_eq!(machine, "desk");
            answer.send("482915".into()).unwrap();
        });
        assert_eq!(r.unwrap(), "482915");
        let (r, ()) = tokio::join!(asks.login("https://h", "", false), async { asked.lock().unwrap().clear() });
        assert!(r.unwrap_err().is::<Stopped>());
        // Who asked went away.
        drop(tokio::time::timeout(std::time::Duration::from_millis(1), asks.trust("https://h", "key")).await);
        assert!(asked.lock().unwrap()[0].gone());
        assert!(Asks::Nobody.login("https://h", "", false).await.unwrap_err().is::<LoginFirst>());
    }
}
