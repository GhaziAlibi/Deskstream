//! Questions where this program was started. Without a terminal, answers are read line by line.

use anyhow::{Result, bail};
use std::io::{IsTerminal, Write, stdin};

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
pub fn secret(what: &str) -> Result<String> {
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
