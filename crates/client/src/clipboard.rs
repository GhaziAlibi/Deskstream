//! Text clipboard. arboard blocks, so it gets a thread of its own.

use std::{sync::mpsc, time::Duration};

pub const MAX: usize = 256 << 10;

pub struct Clipboard(mpsc::Sender<Msg>);

enum Msg {
    Set(String),
    Watch(bool),
}

impl Clipboard {
    /// `changed` runs for each new text copied on this machine while watching.
    pub fn start(changed: impl Fn(String) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut board = match arboard::Clipboard::new() {
                Ok(b) => b,
                Err(e) => return eprintln!("clipboard is not available: {e}"),
            };
            let (mut seen, mut watching) = (None, false);
            loop {
                match rx.recv_timeout(if watching { Duration::from_millis(400) } else { Duration::from_secs(3600) }) {
                    Ok(Msg::Set(t)) => {
                        if board.set_text(t.clone()).is_ok() {
                            seen = Some(t);
                        }
                    }
                    Ok(Msg::Watch(on)) => {
                        // What was copied before the viewer came is not for the viewer.
                        if on && !watching {
                            seen = board.get_text().ok();
                        }
                        watching = on;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) if watching => {
                        if let Ok(t) = board.get_text()
                            && seen.as_ref() != Some(&t)
                        {
                            seen = Some(t.clone());
                            if t.len() <= MAX {
                                changed(t);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Self(tx)
    }
    pub fn set(&self, text: String) {
        let _ = self.0.send(Msg::Set(text));
    }
    pub fn watch(&self, on: bool) {
        let _ = self.0.send(Msg::Watch(on));
    }
}
