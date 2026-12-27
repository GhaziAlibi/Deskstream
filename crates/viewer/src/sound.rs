//! Plays sound behind the shortest buffer the network allows, see web/sound.js.

use anyhow::{Result, bail};
use opusic_sys as opus;
use sdl3_sys::everything::*;
use std::collections::VecDeque;

const RATE: i32 = 48000;
/// Two channels of 32 bits.
const FRAME: usize = 8;

/// Decides how much sound to keep in reserve, in milliseconds.
struct Level {
    reserve: f64,
    low: f64,
    /// Lowest level in each of the last half seconds.
    lows: VecDeque<f64>,
    /// Milliseconds of sound since the last of those.
    count: f64,
    calm: u32,
}

enum Act {
    /// Play a little faster or slower.
    Speed(f32),
    /// It ran dry: put this much silence first, so that it does not happen again at once.
    Silence(f64),
    /// Far too much is waiting: throw it away.
    Clear,
    Nothing,
}

impl Level {
    fn new() -> Self {
        Self { reserve: 10.0, low: f64::INFINITY, lows: VecDeque::new(), count: 0.0, calm: 0 }
    }

    /// `held`: how much waits to be played when the next `length` arrives.
    fn next(&mut self, held: f64, length: f64) -> Act {
        if held <= 0.0 {
            self.reserve = (self.reserve + 2.5).min(40.0);
            self.lows.clear();
            self.low = f64::INFINITY;
            self.calm = 0;
            return Act::Silence(self.reserve);
        }
        if held > 120.0 + self.reserve {
            self.lows.clear();
            self.low = f64::INFINITY;
            return Act::Clear;
        }
        self.low = self.low.min(held);
        self.count += length;
        if self.count < 500.0 {
            return Act::Nothing;
        }
        self.count = 0.0;
        self.lows.push_back(self.low);
        self.low = f64::INFINITY;
        if self.lows.len() > 6 {
            self.lows.pop_front();
        }
        self.calm += 1;
        // A minute without trouble: try with less.
        if self.calm.is_multiple_of(120) && self.reserve > 10.0 {
            self.reserve -= 2.5;
        }
        let extra = self.lows.iter().copied().fold(f64::INFINITY, f64::min) - self.reserve;
        Act::Speed(if self.lows.len() < 2 || extra.abs() < 2.0 { 1.0 } else { 1.0 + (extra / 1000.0).clamp(-0.005, 0.01) as f32 })
    }
}

pub struct Sound {
    st: *mut opus::OpusDecoder,
    stream: *mut SDL_AudioStream,
    level: Level,
    out: Vec<f32>,
    /// Samples in the last packet, for each channel.
    length: usize,
}

// SAFETY: SDL locks its streams, and the decoder has no thread affinity.
unsafe impl Send for Sound {}

impl Sound {
    pub fn open() -> Result<Self> {
        // SAFETY: SDL copies what it is given, and errors are checked.
        unsafe {
            SDL_SetHint(SDL_HINT_AUDIO_DEVICE_STREAM_NAME, c"Deskstream".as_ptr());
            let spec = SDL_AudioSpec { format: SDL_AUDIO_F32LE, channels: 2, freq: RATE };
            let stream = SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &spec, None, std::ptr::null_mut());
            if stream.is_null() {
                bail!("no sound: {}", crate::window::error());
            }
            SDL_ResumeAudioStreamDevice(stream);
            let mut err = 0;
            let st = opus::opus_decoder_create(RATE, 2, &mut err);
            if st.is_null() || err != 0 {
                SDL_DestroyAudioStream(stream);
                bail!("no sound: Opus error {err}");
            }
            Ok(Self { st, stream, level: Level::new(), out: vec![0.0; RATE as usize * 120 / 1000 * 2], length: 480 })
        }
    }

    pub fn play(&mut self, packet: &[u8], missing: u32) {
        // Opus makes up what a lost packet may have sounded like. After many there is nothing to continue.
        for _ in 0..if missing > 5 { 0 } else { missing } {
            self.decode(None);
        }
        self.decode(Some(packet));
    }

    fn decode(&mut self, packet: Option<&[u8]>) {
        let (data, len, room) = match packet {
            Some(p) => (p.as_ptr(), p.len(), self.out.len() / 2),
            None => (std::ptr::null(), 0, self.length),
        };
        // SAFETY: the buffer has room for as many samples as is said.
        let n = unsafe { opus::opus_decode_float(self.st, data, len as i32, self.out.as_mut_ptr(), room as i32, 0) };
        if n <= 0 {
            return;
        }
        let n = n as usize;
        self.length = n;
        let ms = |bytes: usize| bytes as f64 / FRAME as f64 / 48.0;
        // SAFETY: the stream is open, and the data is copied.
        unsafe {
            match self.level.next(ms(SDL_GetAudioStreamQueued(self.stream).max(0) as usize), n as f64 / 48.0) {
                Act::Speed(s) => drop(SDL_SetAudioStreamFrequencyRatio(self.stream, s)),
                Act::Clear => drop(SDL_ClearAudioStream(self.stream)),
                Act::Silence(t) => {
                    let none = vec![0u8; (t * 48.0) as usize * FRAME];
                    SDL_PutAudioStreamData(self.stream, none.as_ptr().cast(), none.len() as i32);
                }
                Act::Nothing => {}
            }
            SDL_PutAudioStreamData(self.stream, self.out.as_ptr().cast(), (n * FRAME) as i32);
        }
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        // SAFETY: both were made by `open`, and end here.
        unsafe {
            opus::opus_decoder_destroy(self.st);
            SDL_DestroyAudioStream(self.stream);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays packets of 10 ms against a clock that is off by `drift`, and returns the levels seen.
    fn run(seconds: usize, drift: f64, late: impl Fn(usize) -> f64) -> (Vec<f64>, usize) {
        let (mut l, mut held, mut speed, mut dry, mut seen) = (Level::new(), 0.0f64, 1.0f64, 0, vec![]);
        let mut before = 0.0;
        for i in 0..seconds * 100 {
            held = (held - (10.0 + late(i) - before) * (1.0 + drift) * speed).max(0.0);
            before = late(i);
            match l.next(held, 10.0) {
                Act::Speed(s) => speed = s as f64,
                Act::Silence(t) => {
                    dry += 1;
                    held += t;
                }
                Act::Clear => held = 0.0,
                Act::Nothing => {}
            }
            held += 10.0;
            seen.push(held);
        }
        (seen, dry)
    }

    #[test]
    fn the_buffer_stays_short() {
        for drift in [-0.001, 0.0, 0.001] {
            let (seen, dry) = run(60, drift, |_| 0.0);
            let end = seen[seen.len() - 100..].iter().copied().fold(0.0, f64::max);
            assert!(dry <= 2 && (10.0..35.0).contains(&end), "drift {drift}: ran dry {dry} times, held {end} ms");
        }
        // A burst after a pause is worked off again.
        let (seen, _) = run(60, 0.0, |i| if (1000..1005).contains(&i) { 60.0 } else { 0.0 });
        assert!(seen[seen.len() - 1] < 60.0, "{}", seen[seen.len() - 1]);
    }

    #[test]
    fn uneven_packets_cost_a_larger_reserve() {
        let (_, dry) = run(60, 0.0, |i| if i % 7 == 0 { 18.0 } else { 0.0 });
        assert!(dry < 10, "ran dry {dry} times");
    }
}
