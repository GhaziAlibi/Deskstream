//! Decides bitrate, FEC strength and resolution from what viewers report. Frame rate is never
//! an input or an output: under pressure the picture gets softer, then smaller.

use std::{collections::VecDeque, time::{Duration, Instant}};
use wire::msg::Feedback;

const MIN: f64 = 1.0e6;

pub struct Rate {
    max: f64,
    /// Bits per second including FEC.
    pub target: f64,
    pub parity: f64,
    loss: f64,
    last: Instant,
    last_cut: Instant,
    /// Until the first sign of congestion, climb quickly.
    probing: bool,
    /// What the connection carried in the last queue. Nearly up to there, climb quickly too.
    known: f64,
    /// The rate that went through before that queue.
    before: f64,
    /// Since when more than `known` goes through without a queue.
    past: Option<Instant>,
    /// The queue that the last cut answered, until it is gone.
    queue: Option<Queue>,
    /// The last reports about frames that arrived, oldest first.
    recent: VecDeque<Report>,
    /// Since when frames have been very late, without a break.
    late: Option<Instant>,
}

struct Queue {
    /// Its length in milliseconds at the last cut.
    delay: f64,
    /// What arrives while it drains, which is all that the connection carries.
    carried: f64,
}

struct Report {
    delay: f64,
    loss: f64,
    received: f64,
}

/// How many reports it takes to tell a queue that stays from a short stall.
const REPORTS: usize = 3;

impl Rate {
    pub fn new(max_bps: f64, now: Instant) -> Self {
        Self { max: max_bps, target: max_bps.min(12.0e6), parity: 20.0, loss: 0.0, last: now, last_cut: now, probing: true, known: 0.0, before: 0.0, past: None, queue: None, recent: VecDeque::new(), late: None }
    }

    /// Nothing arrives for a while, or begins to again. What was measured before says nothing then.
    pub fn pause(&mut self) {
        self.recent.clear();
        self.late = None;
        self.queue = None;
    }

    /// `delay_ms` is how long frames queue on the way, above the best time seen recently.
    pub fn feedback(&mut self, f: Feedback, now: Instant) {
        let dt = (now - self.last).as_secs_f64().clamp(0.0, 0.5);
        self.last = now;
        if f.expected == 0 {
            return;
        }
        let loss = 100.0 * (1.0 - f.received as f64 / f.expected as f64).clamp(0.0, 1.0);
        // React to loss within a report or two, forget it over several seconds.
        let k = if loss > self.loss { 0.5 } else { (dt * 0.3).min(1.0) };
        self.loss += (loss - self.loss) * k;
        self.parity = (10.0 + self.loss * 6.0).clamp(10.0, 60.0);

        if self.recent.len() == REPORTS {
            self.recent.pop_front();
        }
        let (delay, arrived) = (f.delay_ms as f64, f.kbps as f64 * 1000.0);
        self.recent.push_back(Report { delay, loss, received: arrived });
        self.late = if f.delay_ms > 60 { self.late.or(Some(now)) } else { None };

        // One report may cover the gap before a burst, so none counts alone.
        let two = || self.recent.iter().rev().take(2);
        let received = two().map(|r| r.received).fold(0.0, f64::max);
        if let Some(q) = &mut self.queue {
            q.carried += (arrived - q.carried) * 0.25;
        }
        // One that drains well needs no further cut, however long it still is.
        let drains = self.queue.as_ref().is_some_and(|q| delay < q.delay * 0.7);
        let stuck = !drains && self.late.is_some_and(|t| now - t > Duration::from_millis(500));
        if self.congested(received) || stuck {
            // One cut per interval, so its effect is seen before the next.
            if now - self.last_cut > Duration::from_millis(300) {
                if self.queue.is_none() {
                    self.before = self.target;
                }
                self.known = self.target.min(received.max(MIN));
                self.queue = Some(Queue { delay, carried: self.known });
                self.target = (self.known * if stuck { 0.6 } else { 0.85 }).max(MIN);
                self.last_cut = now;
                self.past = None;
                self.probing = false;
            }
        } else if let Some(q) = self.queue.take_if(|_| delay < 15.0) {
            // It was sent less than the connection carries only to drain the queue.
            self.known = q.carried.clamp(self.known, self.before);
            self.target = self.target.max(self.known * 0.85);
        } else if f.delay_ms < 15 && now - self.last_cut > Duration::from_millis(700) {
            // A still screen sends little, which says nothing about how much would fit.
            if received > self.target * 0.4 {
                // Back to nearly what got through in the queue, then carefully past it, unless far more
                // went through before. Once that has gone well for a while, climb quickly again.
                let over = self.target / self.known;
                if over < 1.05 {
                    self.past = None;
                }
                let per_sec = match over {
                    _ if self.probing => 0.6,
                    x if x < 0.9 => 0.6,
                    x if x < 1.05 && self.before < self.known * 1.5 => 0.02,
                    _ if now - *self.past.get_or_insert(now) > Duration::from_secs(2) => 0.3,
                    _ => 0.08,
                };
                self.target = (self.target * (1.0 + per_sec * dt)).min(self.max);
            }
        }
    }

    /// Wi-Fi and TCP stall for a moment now and then, at any bitrate, and then catch up. Sending
    /// less does not prevent that, so only a queue that stays or grows counts, and lasting loss.
    fn congested(&self, received: f64) -> bool {
        let r = &self.recent;
        let queue = |n: usize| r.len() >= n && r.iter().rev().take(n).all(|r| r.delay > 30.0) && r[r.len() - 1].delay >= r[r.len() - n].delay * 0.95;
        // Less arrives than is sent: no need to wait for more reports.
        let behind = queue(2) && received < self.target * 0.8;
        behind || queue(REPORTS) || (r.len() == REPORTS && r.iter().all(|r| r.loss > 12.0))
    }
}

/// Bits per second left for the encoder.
pub fn encoder_share(target: f64, parity: f64) -> u32 {
    (target / (1.0 + parity / 100.0) * 0.97) as u32
}

/// Resolution scale for a bitrate, with a gap between stepping down and up so it cannot flap.
pub fn scale(current: f32, min: f32, bps: u32, size: (u32, u32), fps: u32) -> f32 {
    const STEPS: [f32; 3] = [1.0, 0.75, 0.5];
    let bpp = |s: f32| bps as f64 / (size.0 as f64 * size.1 as f64 * (s * s) as f64 * fps as f64);
    let i = STEPS.iter().position(|s| *s <= current + 0.01).unwrap_or(STEPS.len() - 1);
    if bpp(STEPS[i]) < 0.02 && i + 1 < STEPS.len() && STEPS[i + 1] >= min {
        STEPS[i + 1]
    } else if i > 0 && bpp(STEPS[i - 1]) > 0.035 {
        STEPS[i - 1]
    } else {
        STEPS[i]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link with a fixed capacity and a queue, fed at the controller's target.
    fn simulate(capacity: impl Fn(f64) -> f64, loss: f64, secs: f64) -> (Rate, f64) {
        watch(capacity, loss, secs, |_, _, _| {})
    }

    /// The same, and tells `see` the time, the target and the delay after every report.
    fn watch(capacity: impl Fn(f64) -> f64, loss: f64, secs: f64, mut see: impl FnMut(f64, f64, f64)) -> (Rate, f64) {
        let start = Instant::now();
        let mut r = Rate::new(60e6, start);
        let (mut queue, mut worst_late) = (0.0f64, 0.0f64);
        let mut t = 0.0;
        while t < secs {
            t += 0.05;
            let cap = capacity(t);
            let sent = r.target * 0.05;
            let out = (queue + sent).min(cap * 0.05);
            queue += sent - out;
            let delay = queue / cap * 1000.0;
            if t > secs * 0.6 {
                worst_late = worst_late.max(delay);
            }
            let f = Feedback { frame: 0, expected: 1000, received: (1000.0 * (1.0 - loss)) as u16, delay_ms: delay as u16, kbps: (out / 0.05 / 1000.0) as u32 };
            r.feedback(f, start + Duration::from_secs_f64(t));
            see(t, r.target, delay);
        }
        (r, worst_late)
    }

    /// A connection that is slow for a while, and then as it was.
    #[test]
    fn comes_back_soon_after_a_slow_spell() {
        for (slow, secs, lowest, soon) in [(4e6, 0.6, 2e6, 10.0), (8e6, 10.0, 3e6, 18.0), (3e6, 10.0, 1e6, 18.0)] {
            let (mut low, mut back) = (f64::MAX, None);
            watch(|t| if (20.0..20.0 + secs).contains(&t) { slow } else { 45e6 }, 0.0, 60.0, |t, target, _| {
                if t > 20.0 {
                    low = low.min(target);
                }
                if t > 20.0 + secs && back.is_none() && target > 35e6 {
                    back = Some(t - 20.0 - secs);
                }
            });
            // One queue costs the rate once, not again and again while it drains.
            assert!(low >= lowest, "down to {low} at {slow}");
            assert!(back.is_some_and(|s| s < soon), "back after {back:?} s from {slow}");
        }
    }

    #[test]
    fn settles_near_capacity_without_standing_queue() {
        let (r, worst) = simulate(|_| 25e6, 0.0, 60.0);
        assert!((17e6..29e6).contains(&r.target), "target {}", r.target);
        assert!(worst < 80.0, "queue {worst} ms");
    }

    #[test]
    fn uses_the_whole_allowance_on_a_fast_link() {
        assert_eq!(simulate(|_| 1e9, 0.0, 30.0).0.target, 60e6);
    }

    #[test]
    fn follows_a_sudden_drop() {
        let (r, worst) = simulate(|t| if t < 15.0 { 40e6 } else { 8e6 }, 0.0, 60.0);
        assert!(r.target < 10e6, "target {}", r.target);
        assert!(worst < 120.0, "queue {worst} ms");
    }

    /// Reports of a link that carries everything, with these delays now and then.
    fn hiccups(delays: &[u16], every: usize) -> f64 {
        let start = Instant::now();
        let mut r = Rate::new(40e6, start);
        for i in 0..2400 {
            let delay_ms = delays.get(i % every).copied().unwrap_or(2);
            let f = Feedback { frame: 0, expected: 1000, received: 1000, delay_ms, kbps: (r.target / 1000.0) as u32 };
            r.feedback(f, start + Duration::from_millis(50 * i as u64));
        }
        r.target
    }

    #[test]
    fn short_stalls_do_not_cost_quality() {
        assert_eq!(hiccups(&[80], 40), 40e6);
        assert_eq!(hiccups(&[150, 60], 40), 40e6);
        // A queue that stays is not a stall.
        assert!(hiccups(&[80; 20], 40) < 20e6);
    }

    #[test]
    fn random_loss_raises_fec_and_not_much_else() {
        let (r, _) = simulate(|_| 1e9, 0.02, 30.0);
        assert!((20.0..25.0).contains(&r.parity), "parity {}", r.parity);
        assert_eq!(r.target, 60e6);
    }

    #[test]
    fn resolution_steps_do_not_flap() {
        let size = (1920, 1080);
        assert_eq!(scale(1.0, 0.5, 40_000_000, size, 120), 1.0);
        assert_eq!(scale(1.0, 0.5, 4_000_000, size, 120), 0.75);
        assert_eq!(scale(1.0, 1.0, 4_000_000, size, 120), 1.0);
        for bps in (500_000..40_000_000).step_by(100_000) {
            for s in [1.0, 0.75, 0.5] {
                let a = scale(s, 0.5, bps, size, 120);
                let b = scale(a, 0.5, bps, size, 120);
                assert!(scale(b, 0.5, bps, size, 120) == b, "flaps at {bps}");
            }
        }
    }
}
