//! Who is watching, and what the program that shares waits for or ended with. It notes that for others
//! to show.

use crate::config::write_private;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Watcher {
    pub fingerprint: String,
    pub guest: bool,
    /// Not paired: let in for its login to the page of the server.
    pub by_login: bool,
    /// Seconds since 1970.
    pub since: u64,
    /// The page it came through.
    pub page: String,
}

/// Notes whether the desktop shows a dialog that somebody has to answer first.
pub fn ask(dir: &Path, on: bool) {
    let f = dir.join("asks");
    let _ = if on { write_private(&f, b"") } else { std::fs::remove_file(f).map_err(Into::into) };
}

/// Like those who watch, it only means something while this screen is shared.
pub fn asks(dir: &Path) -> bool {
    dir.join("asks").exists()
}

/// Notes why sharing ended, unless somebody here ended it.
pub fn ended(dir: &Path, why: Option<&str>) {
    let f = dir.join("ended");
    let _ = match why {
        Some(w) => write_private(&f, w.as_bytes()),
        None => std::fs::remove_file(f).map_err(Into::into),
    };
}

pub fn why_ended(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("ended")).ok()
}

pub fn save(dir: &Path, mut all: Vec<Watcher>) {
    all.sort_by(|a, b| (a.since, &a.fingerprint).cmp(&(b.since, &b.fingerprint)));
    if let Err(e) = serde_json::to_vec(&all).map_err(Into::into).and_then(|t| write_private(&dir.join("watching"), &t)) {
        eprintln!("cannot note who is watching: {e:#}");
    }
}

pub fn load(dir: &Path) -> Vec<Watcher> {
    std::fs::read(dir.join("watching")).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}
