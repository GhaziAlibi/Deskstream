//! Tells an encoder that pauses from one that hangs. When a game fills the graphics card, the encoder
//! waits its turn, and nothing is heard of it for a moment.

use std::time::{Duration, Instant};

/// Silence for this long is a hang.
const HANG: Duration = Duration::from_secs(2);
/// When an encoder fails again this soon, opening it again did not help.
const SOON: Duration = Duration::from_secs(30);

/// Since when nothing was heard.
#[derive(Default)]
pub(crate) struct Silence(Option<Instant>);

impl Silence {
    /// Takes in whether something was heard, and returns whether the encoder hangs.
    pub fn hangs(&mut self, heard: bool, now: Instant) -> bool {
        if heard {
            self.0 = None;
            return false;
        }
        now - *self.0.get_or_insert(now) >= HANG
    }
}

/// When an encoder failed last.
#[derive(Default)]
pub(crate) struct Failures(Option<Instant>);

impl Failures {
    /// Takes in that an encoder failed, and returns whether to leave its codec alone, as opening it
    /// again did not help.
    pub fn enough(&mut self, now: Instant) -> bool {
        let enough = self.0.is_some_and(|t| now - t < SOON);
        self.0 = (!enough).then_some(now);
        enough
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_silence_is_a_hang() {
        let (mut s, t) = (Silence::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        assert!(!s.hangs(false, at(0)) && !s.hangs(false, at(1900)));
        // Heard again in between: it starts over.
        assert!(!s.hangs(true, at(1950)));
        assert!(!s.hangs(false, at(2100)) && !s.hangs(false, at(4000)));
        assert!(s.hangs(false, at(4100)));
    }

    #[test]
    fn a_codec_is_left_alone_when_opening_it_again_does_not_help() {
        let (mut f, t) = (Failures::default(), Instant::now());
        let at = |s| t + Duration::from_secs(s);
        assert!(!f.enough(at(0)), "the first one is opened again");
        assert!(f.enough(at(2)));
        assert!(!f.enough(at(4)), "the next codec has its own chance");
        // It worked for a while in between, each time.
        assert!(!f.enough(at(600)) && !f.enough(at(1200)));
        assert!(f.enough(at(1205)));
    }
}
