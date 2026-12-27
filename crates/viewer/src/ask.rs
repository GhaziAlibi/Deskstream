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

/// Does not show what is typed.
pub fn secret(what: &str) -> Result<String> {
    if !stdin().is_terminal() {
        eprintln!("{what}");
        return read();
    }
    Ok(rpassword::prompt_password(format!("{what} "))?)
}
