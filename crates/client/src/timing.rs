//! Where time goes between the screen and the viewer, a line every two seconds while somebody
//! watches, where `timing_log` is on. `deskstream log` prints it. It holds numbers only: nothing that is seen, typed or copied.

use crate::config;
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Seek, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const EVERY: Duration = Duration::from_secs(2);
/// It starts over when it gets this large, after about a day.
const MOST: u64 = 16 << 20;

const HEAD: &str = "\
Numbers are average/worst in milliseconds, except where a unit follows.
  picture age   how old a new picture was when it was captured
  encode        colour conversion and encoding
  wait          until the sender takes the frame
  send          from encoded to the last packet handed to the network
  input         from arriving here to given to the system
  input queue   events that were waiting (a count)
  viewer queue  how late frames arrive there, above the best of the last 20 s
  behind        frames the encoder still holds (a count)";

#[derive(Default)]
struct Sum {
    n: u32,
    all: f64,
    worst: f64,
}

pub struct Timing {
    on: bool,
    file: Mutex<Option<File>>,
    sums: Mutex<BTreeMap<&'static str, Sum>>,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("timing.log")
}

impl Timing {
    /// Begins a new file, or does nothing at all when it is off.
    pub fn new(dir: &Path, on: bool) -> Self {
        let f = on.then(|| File::create(file(dir)).inspect_err(|e| eprintln!("no timing log: {e}")).ok()).flatten();
        let t = Self { on: f.is_some(), file: Mutex::new(f), sums: Default::default() };
        t.head();
        t
    }

    pub fn on(&self) -> bool {
        self.on
    }

    fn head(&self) {
        self.write(&format!("deskstream {} on {}\n{HEAD}\n", crate::VERSION, std::env::consts::OS));
    }

    fn write(&self, s: &str) {
        if let Some(f) = &mut *self.file.lock().unwrap() {
            let _ = f.write_all(s.as_bytes());
        }
    }

    pub fn add(&self, what: &'static str, value: f64) {
        if !self.on {
            return;
        }
        let mut s = self.sums.lock().unwrap();
        let s = s.entry(what).or_default();
        s.n += 1;
        s.all += value;
        s.worst = s.worst.max(value);
    }

    pub fn since(&self, what: &'static str, began: Instant) {
        self.add(what, began.elapsed().as_secs_f64() * 1000.0);
    }

    pub fn say(&self, line: &str) {
        if !self.on {
            return;
        }
        let full = self.file.lock().unwrap().as_mut().is_some_and(|f| {
            f.stream_position().is_ok_and(|n| n > MOST) && f.set_len(0).and_then(|()| f.rewind()).is_ok()
        });
        if full {
            self.head();
        }
        let s = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() % 86400;
        self.write(&format!("{:02}:{:02}:{:02} UTC  {line}\n", s / 3600, s / 60 % 60, s % 60));
    }

    /// Writes what was added since the last time, after `line`.
    pub fn sum_up(&self, line: &str) {
        let sums = std::mem::take(&mut *self.sums.lock().unwrap());
        let sums: Vec<_> = sums.iter().map(|(k, s)| format!("{k} {:.1}/{:.1}", s.all / s.n as f64, s.worst)).collect();
        self.say(&format!("{line} | {}", sums.join(", ")));
    }
}

/// The newest timing log, and where it is.
pub fn read(path: &Path) -> Result<(PathBuf, String)> {
    let mut all = vec![];
    if path.exists() {
        let cfg = config::load(path)?;
        all.push(file(&cfg.dir));
    }
    #[cfg(windows)]
    all.extend(crate::service::state().map(|d| file(&d)));
    let age = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    all.retain(|p| age(p).is_some());
    let last = all.into_iter().max_by_key(age).context("there is no timing log yet")?;
    let text = std::fs::read_to_string(&last).with_context(|| format!("cannot read {}", last.display()))?;
    Ok((last, text))
}

/// `deskstream log`
pub fn print(path: &Path) -> Result<()> {
    if path.exists() && !config::load(path)?.share.timing_log {
        eprintln!("The timing log is off. To turn it on: deskstream set timing_log=true");
    }
    let (from, text) = read(path)?;
    eprintln!("From {}", from.display());
    print!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_start_over_after_each_line() {
        let dir = std::env::temp_dir().join(format!("ds-timing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let t = Timing::new(&dir, false);
        t.add("encode", 2.0);
        t.sum_up("off");
        assert!(!t.on() && !file(&dir).exists());
        let t = Timing::new(&dir, true);
        t.add("encode", 2.0);
        t.add("encode", 4.0);
        t.sum_up("a");
        t.sum_up("b");
        let s = std::fs::read_to_string(file(&dir)).unwrap();
        assert!(s.contains("UTC  a | encode 3.0/4.0\n") && s.ends_with("UTC  b | \n"), "{s}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
