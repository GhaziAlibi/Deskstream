//! How things are, as `deskstream status --follow` says it.

use crate::command::{deskstream, lines};
use client::{say::Said, status::State};
use anyhow::{Context, Result};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{ChildStdin, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

pub struct Watch {
    seen: Arc<Mutex<State>>,
    /// The command ends when this closes. `None`: it is not running.
    input: Arc<Mutex<Input>>,
}

#[derive(Default)]
struct Input {
    to: Option<ChildStdin>,
    over: bool,
}

impl Watch {
    /// Returns once it knows how things are. `changed` is called when that is no longer so.
    pub fn new(path: PathBuf, changed: impl Fn() + Send + 'static) -> Self {
        let w = Self { seen: Default::default(), input: Default::default() };
        let (seen, input) = (w.seen.clone(), w.input.clone());
        let (first, known) = mpsc::channel();
        std::thread::spawn(move || {
            let set = |s: State| {
                *seen.lock().unwrap() = s;
                let _ = first.send(());
                changed();
            };
            loop {
                if let Err(e) = follow(&path, &input, &set) {
                    set(State { problem: Some(format!("{e:#}")), ..State::default() });
                }
                if input.lock().unwrap().over {
                    return;
                }
                // It ended by itself, which it should not.
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        let _ = known.recv_timeout(Duration::from_secs(5));
        w
    }

    pub fn now(&self) -> State {
        self.seen.lock().unwrap().clone()
    }

    /// Something was just done, so there is no need to wait.
    pub fn look(&self) {
        if let Some(i) = &mut self.input.lock().unwrap().to {
            let _ = i.write_all(b"\n");
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        *self.input.lock().unwrap() = Input { to: None, over: true };
    }
}

fn follow(path: &Path, input: &Mutex<Input>, set: &impl Fn(State)) -> Result<()> {
    let mut child = deskstream(path, &["--json", "status", "--follow"])?.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().context("cannot start deskstream")?;
    {
        let mut i = input.lock().unwrap();
        i.to = child.stdin.take().filter(|_| !i.over);
    }
    for s in lines(child.stdout.take().context("no output")?) {
        if let Said::Status(s) = s {
            set(*s);
        }
    }
    child.wait()?;
    Ok(())
}
