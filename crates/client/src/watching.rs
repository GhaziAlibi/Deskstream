//! Who is watching, noted by the program that shares for others to show. Like the state of a server,
//! it only means something while this machine is shared.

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

pub fn save(dir: &Path, mut all: Vec<Watcher>) {
    all.sort_by(|a, b| (a.since, &a.fingerprint).cmp(&(b.since, &b.fingerprint)));
    if let Err(e) = serde_json::to_vec(&all).map_err(Into::into).and_then(|t| write_private(&dir.join("watching"), &t)) {
        eprintln!("cannot note who is watching: {e:#}");
    }
}

pub fn load(dir: &Path) -> Vec<Watcher> {
    std::fs::read(dir.join("watching")).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}
