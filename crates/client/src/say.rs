//! What `deskstream --json` prints, a line for each thing, for programs such as the window.

use crate::{join::{Ask, Joined}, status::State};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    /// A server wants a code. The next line of the input is the answer.
    Ask(Ask),
    Joined(Joined),
    /// A code for one more browser. `Used` or `Expired` follows.
    Offer(Offer),
    /// The fingerprint of the browser that used the code, if there is one.
    Used(Option<String>),
    Expired,
    Text(String),
    Status(Box<State>),
    /// It went well. This or `Error` is always the last line.
    Done,
    /// Why the command failed.
    Error(String),
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Offer {
    pub code: String,
    /// For how long it works, in seconds.
    pub seconds: u64,
    pub at: Vec<At>,
}

/// A page to type the code into, and the link that needs no typing.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct At {
    pub page: String,
    pub link: String,
}

pub fn say(s: &Said) -> Result<()> {
    let mut line = serde_json::to_vec(s)?;
    line.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&line).and_then(|()| out.flush()).context("nobody reads what this prints")
}

/// `None`: the line is something else.
pub fn heard(line: &str) -> Option<Said> {
    serde_json::from_str(line).ok()
}
