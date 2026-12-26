//! Finds how much a link carries before packets queue or get lost. The machine tests its upload
//! and download against the relay; `web/worker.js` does the download half in the browser.
//!
//! Datagram: PROBE, step u8, 0 u16, sent_ms u32, padding to a full packet.

use crate::{fec::SHARD, packet::VIDEO_HEADER};
use serde::{Deserialize, Serialize};

pub const PROBE: u8 = 9;
pub const SIZE: usize = VIDEO_HEADER + SHARD;
/// Tried in this order until one does not fit.
pub const RATES: [u32; 11] = [5, 10, 20, 30, 40, 50, 60, 80, 100, 150, 200];
pub const STEP_MS: u32 = 1000;

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Ask {
    /// Send me this much for `ms`, then answer with `Sent`.
    Down { step: u8, mbps: u32, ms: u32 },
    /// What arrived of my packets for this step? Answered with `Got`.
    Up { step: u8 },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default)]
pub struct Got {
    pub packets: u32,
    /// Time packets spent queueing by the end of the step.
    pub queue_ms: f32,
}

#[derive(Serialize, Deserialize)]
pub struct Sent {
    pub packets: u32,
}

pub fn packet(step: u8, sent_ms: u32) -> Vec<u8> {
    let mut p = vec![0; SIZE];
    p[0] = PROBE;
    p[1] = step;
    p[4..8].copy_from_slice(&sent_ms.to_be_bytes());
    p
}

/// Packets due after `ms` milliseconds at a rate.
pub fn due(mbps: u32, ms: f64) -> u32 {
    (mbps as f64 * 1000.0 * ms / (SIZE as f64 * 8.0)) as u32
}

/// Receiving end.
#[derive(Default)]
pub struct Meter {
    /// Smallest clock difference seen, which stands for an empty queue.
    base: Option<i64>,
    step: u8,
    late: Vec<i64>,
}

impl Meter {
    pub fn packet(&mut self, d: &[u8], now_ms: u32) {
        if d.len() < 8 || d[0] != PROBE {
            return;
        }
        if d[1] != self.step {
            self.step = d[1];
            self.late.clear();
        }
        let off = now_ms as i64 - u32::from_be_bytes([d[4], d[5], d[6], d[7]]) as i64;
        self.base = Some(self.base.map_or(off, |b| b.min(off)));
        self.late.push(off);
    }

    pub fn result(&self, step: u8) -> Got {
        if step != self.step || self.late.is_empty() {
            return Got::default();
        }
        // The last quarter tells whether a queue was building up.
        let tail = &self.late[self.late.len() * 3 / 4..];
        let mean = tail.iter().sum::<i64>() as f32 / tail.len() as f32;
        Got { packets: self.late.len() as u32, queue_ms: mean - self.base.unwrap_or(0) as f32 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Link {
    /// Highest rate that fits, 0 when not even the lowest did.
    pub mbps: u32,
    pub loss_pct: f32,
    /// The test ended because there was nothing higher to try.
    pub at_limit: bool,
}

/// Chooses which rates to try and draws the conclusion.
pub struct Search {
    cap: u32,
    best: u32,
    /// Lowest rate known not to fit.
    over: Option<u32>,
    /// Loss that is there even at low rates, as on many wireless links. FEC covers it.
    floor: Option<f32>,
    loss: f32,
}

impl Search {
    pub fn new(cap: u32) -> Self {
        Self { cap, best: 0, over: None, floor: None, loss: 0.0 }
    }

    pub fn next(&self) -> Option<u32> {
        match self.over {
            None => RATES.iter().copied().map(|r| r.min(self.cap)).find(|r| *r > self.best),
            // Narrow it down to within a tenth.
            Some(o) if self.best > 0 && o - self.best > (o / 10).max(1) => Some((o + self.best) / 2),
            Some(_) => None,
        }
    }

    pub fn add(&mut self, mbps: u32, sent: u32, got: Got) {
        let loss = 100.0 * (1.0 - got.packets as f32 / sent.max(1) as f32).clamp(0.0, 1.0);
        let floor = *self.floor.get_or_insert(loss.min(10.0));
        if loss <= floor + 3.0 && got.queue_ms < 25.0 {
            self.best = mbps;
            self.loss = loss;
        } else {
            self.over = Some(mbps);
        }
    }

    pub fn link(&self) -> Link {
        Link { mbps: self.best, loss_pct: self.loss, at_limit: self.over.is_none() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(capacity: f32, random_loss: f32) -> (Link, u32) {
        let (mut s, mut steps) = (Search::new(150), 0);
        while let Some(r) = s.next() {
            steps += 1;
            let sent = due(r, 1000.0);
            let fits = (capacity / r as f32).min(1.0);
            // A quarter second of queue, then loss.
            let queue_ms = if fits < 1.0 { ((1.0 / fits - 1.0) * 900.0).min(250.0) } else { 1.0 };
            let packets = (sent as f32 * (1.0 - random_loss) * (fits + 0.25).min(1.0)) as u32;
            s.add(r, sent, Got { packets, queue_ms });
        }
        (s.link(), steps)
    }

    #[test]
    fn finds_the_capacity() {
        for c in [7.0, 18.0, 45.0, 72.0, 120.0] {
            for loss in [0.0, 0.02] {
                let (l, steps) = find(c, loss);
                assert!(l.mbps as f32 <= c * 1.03 && l.mbps as f32 >= c * 0.85, "{c}: {l:?}");
                assert!(!l.at_limit && steps <= 14, "{steps} steps");
            }
        }
        let (l, _) = find(1000.0, 0.0);
        assert!(l.mbps == 150 && l.at_limit);
        assert_eq!(find(2.0, 0.0).0.mbps, 0);
    }
}
