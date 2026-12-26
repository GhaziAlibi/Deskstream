//! A viewer's voice, played into a microphone that apps on this machine can use.

use anyhow::Result;
use opusic_sys as opus;
use std::{collections::VecDeque, sync::{Arc, Mutex}, time::{Duration, Instant}};

#[cfg(target_os = "linux")]
use crate::linux::MicDevice;
#[cfg(windows)]
use crate::windows::MicDevice;

const RATE: usize = 48000;
/// Least and most samples to keep in reserve against unevenness of the network.
const RESERVE: f32 = 480.0;
const MOST: f32 = 4800.0;
/// Samples over which sound fades in and out, so that it does not click.
const RAMP: f32 = 48.0;

/// Turns packets into sound, and hides those that got lost.
struct Decoder {
    st: *mut opus::OpusDecoder,
    next: Option<u32>,
    /// Samples in the last packet.
    frame: usize,
    out: Vec<f32>,
}

// The decoder state has no thread affinity.
unsafe impl Send for Decoder {}

impl Decoder {
    fn new() -> Option<Self> {
        let mut err = 0;
        let st = unsafe { opus::opus_decoder_create(RATE as i32, 1, &mut err) };
        (!st.is_null() && err == 0).then(|| Self { st, next: None, frame: 480, out: vec![0.0; RATE * 120 / 1000] })
    }

    /// `None` makes up what a lost packet may have sounded like.
    fn decode(&mut self, packet: Option<&[u8]>, emit: &mut impl FnMut(&[f32])) {
        let (data, len, room) = match packet {
            Some(p) => (p.as_ptr(), p.len(), self.out.len()),
            None => (std::ptr::null(), 0, self.frame),
        };
        let n = unsafe { opus::opus_decode_float(self.st, data, len as i32, self.out.as_mut_ptr(), room as i32, 0) };
        if n > 0 {
            if packet.is_some() {
                self.frame = n as usize;
            }
            emit(&self.out[..n as usize]);
        }
    }

    /// `before` is a copy of the previous packet, in case it did not arrive.
    fn packet(&mut self, seq: u32, before: Option<&[u8]>, now: &[u8], mut emit: impl FnMut(&[f32])) {
        let gap = self.next.map_or(0, |n| seq.wrapping_sub(n) as i32);
        if gap < 0 {
            return;
        }
        // After a long gap there is nothing to continue.
        if (1..=5).contains(&gap) {
            for _ in 1..gap {
                self.decode(None, &mut emit);
            }
            self.decode(before, &mut emit);
        }
        self.decode(Some(now), &mut emit);
        self.next = Some(seq.wrapping_add(1));
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { opus::opus_decoder_destroy(self.st) }
    }
}

/// Holds as little sound as the network allows, and evens out the difference between the clocks of
/// both machines by playing slightly faster or slower. The same idea as in web/sound.js.
pub(crate) struct Player {
    /// The first one has been played, and is kept to draw the curve between samples.
    buf: VecDeque<f32>,
    /// Where playback is, from the second sample in `buf`.
    pos: f32,
    speed: f32,
    reserve: f32,
    /// Lowest level lately, and in each of the last half seconds.
    low: f32,
    lows: VecDeque<f32>,
    count: usize,
    calm: usize,
    playing: bool,
    level: f32,
    last: f32,
    /// How much was asked for at a time, and when last.
    block: usize,
    asked: Option<Instant>,
}

impl Player {
    fn new() -> Self {
        Self {
            buf: VecDeque::new(), pos: 0.0, speed: 1.0, reserve: RESERVE, low: f32::MAX, lows: VecDeque::new(),
            count: 0, calm: 0, playing: false, level: 0.0, last: 0.0, block: 0, asked: None,
        }
    }

    fn held(&self) -> f32 {
        self.buf.len() as f32 - self.pos
    }

    fn forget_levels(&mut self) {
        self.low = f32::MAX;
        self.lows.clear();
        self.speed = 1.0;
        self.count = 0;
    }

    fn clear(&mut self) {
        self.buf.clear();
        self.pos = 0.0;
        self.playing = false;
        self.forget_levels();
    }

    fn push(&mut self, pcm: &[f32]) {
        self.buf.extend(pcm);
        // Far behind, or nobody is listening: keep only the newest.
        let want = self.reserve as usize + self.block;
        if self.buf.len() > want + self.block + RATE / 5 {
            self.buf.drain(..self.buf.len() - want);
            self.pos = 0.0;
            self.level = 0.0;
            self.forget_levels();
        }
    }

    pub fn fill(&mut self, out: &mut [f32]) {
        // Another app begins to listen. It gets nothing of what the one before was hearing.
        let usual = Duration::from_secs_f32(self.block.max(out.len()) as f32 / RATE as f32);
        self.block = out.len();
        if self.asked.replace(Instant::now()).is_some_and(|t| t.elapsed() > usual * 3 + Duration::from_millis(20)) {
            self.level = 0.0;
        }
        if !self.playing && self.held() >= self.reserve + out.len() as f32 {
            self.playing = true;
            self.forget_levels();
        }
        for o in out.iter_mut() {
            if self.playing && self.buf.len() < 4 {
                self.playing = false;
                self.reserve = (self.reserve + 240.0).min(MOST);
                self.calm = 0;
            }
            if self.playing {
                self.level = (self.level + 1.0 / RAMP).min(1.0);
                let (a, b, c, d, t) = (self.buf[0], self.buf[1], self.buf[2], self.buf[3], self.pos);
                self.last = b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)));
                self.pos += self.speed;
                while self.pos >= 1.0 {
                    self.pos -= 1.0;
                    self.buf.pop_front();
                }
            } else {
                self.level = (self.level - 1.0 / RAMP).max(0.0);
            }
            *o = self.last * self.level;
        }
        if self.playing {
            self.low = self.low.min(self.held());
            self.count += out.len();
            self.calm += out.len();
            if self.count >= RATE / 2 {
                self.adjust();
            }
        }
    }

    fn adjust(&mut self) {
        self.count = 0;
        self.lows.push_back(std::mem::replace(&mut self.low, f32::MAX));
        if self.lows.len() > 4 {
            self.lows.pop_front();
        }
        if self.calm > RATE * 30 && self.reserve > RESERVE {
            self.reserve -= 240.0;
            self.calm = 0;
        }
        let extra = self.lows.iter().copied().fold(f32::MAX, f32::min) - self.reserve;
        self.speed = if extra.abs() < 96.0 { 1.0 } else { 1.0 + (extra / RATE as f32).clamp(-0.005, 0.01) };
        // Levels seen before shrink along with the buffer.
        let change = (self.speed - 1.0) * RATE as f32 / 2.0;
        self.lows.iter_mut().for_each(|l| *l -= change);
    }
}

/// There for as long as this value is, silent unless somebody speaks.
pub struct Mic {
    decoder: Mutex<Option<Decoder>>,
    player: Arc<Mutex<Player>>,
    device: MicDevice,
}

impl Mic {
    /// `device` names the output to play into on Windows. Linux makes a microphone of its own.
    pub fn open(device: &str) -> Result<Self> {
        let player = Arc::new(Mutex::new(Player::new()));
        Ok(Self { decoder: Mutex::new(None), device: MicDevice::open(device, player.clone())?, player })
    }

    pub fn begin(&self) {
        *self.decoder.lock().unwrap() = Decoder::new();
        *self.player.lock().unwrap() = Player::new();
        self.device.set_active(true);
    }

    pub fn end(&self) {
        *self.decoder.lock().unwrap() = None;
        self.player.lock().unwrap().clear();
        self.device.set_active(false);
    }

    pub fn packet(&self, seq: u32, before: Option<&[u8]>, now: &[u8]) {
        if let Some(d) = &mut *self.decoder.lock().unwrap() {
            d.packet(seq, before, now, |pcm| self.player.lock().unwrap().push(pcm));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(from: usize, n: usize) -> Vec<f32> {
        (from..from + n).map(|i| ((i as f64 * 0.0576).sin() * 0.5) as f32).collect()
    }

    /// Largest step between samples, which a click would raise.
    fn step(pcm: &[f32]) -> f32 {
        pcm.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn lost_packets_are_not_heard() {
        let mut enc = crate::audio::Encoder::new(64_000).unwrap();
        let mut packets: Vec<Vec<u8>> = vec![];
        let pcm: Vec<f32> = tone(0, RATE).into_iter().flat_map(|x| [x, x]).collect();
        enc.push(&pcm, |p, _| packets.push(p.to_vec()));
        let play = |lost: &[usize]| {
            let (mut d, mut out) = (Decoder::new().unwrap(), vec![]);
            for (i, p) in packets.iter().enumerate().filter(|(i, _)| !lost.contains(i)) {
                d.packet(i as u32, i.checked_sub(1).map(|b| &packets[b][..]), p, |pcm| out.extend_from_slice(pcm));
            }
            out
        };
        let whole = play(&[]);
        assert_eq!(whole.len(), RATE);
        assert_eq!(play(&[50, 80, 120]), whole, "single losses are repaired from the copy");
        let hidden = play(&[50, 51, 52]);
        assert_eq!(hidden.len(), RATE);
        assert!(step(&hidden) < step(&whole) * 3.0, "{} {}", step(&hidden), step(&whole));

        // Old ones and repetitions are ignored, and damaged ones do no harm.
        let (mut d, mut n) = (Decoder::new().unwrap(), 0);
        for seq in [u32::MAX, 0, 0, u32::MAX, 1] {
            d.packet(seq, None, &packets[0], |p| n += p.len());
        }
        assert_eq!(n, 3 * 240);
        d.packet(2, Some(&[]), &[0xff; 200], |_| {});
        d.packet(3, None, &[], |_| {});
    }

    /// Runs `secs` with a sender whose clock is off by `drift`, and packets up to `jitter` ms late.
    /// Returns what came out, and the longest that sound waited in ms during the second half.
    fn run(secs: usize, drift: f64, jitter: f64, block: usize) -> (Vec<f32>, f32) {
        let (mut p, mut out, mut sent, mut most) = (Player::new(), vec![], 0, 0f32);
        let mut buf = vec![0.0; block];
        let late = |i: usize| (i as u32).wrapping_mul(2654435761) as f64 / u32::MAX as f64 * jitter * 48.0;
        while out.len() < secs * RATE {
            while (sent + 1) as f64 * 480.0 / (1.0 + drift) + late(sent) <= out.len() as f64 {
                p.push(&tone(sent * 480, 480));
                sent += 1;
            }
            p.fill(&mut buf);
            out.extend_from_slice(&buf);
            if out.len() > secs * RATE / 2 {
                most = most.max(p.held() / 48.0);
            }
        }
        (out, most)
    }

    #[test]
    fn plays_evenly_with_little_delay() {
        for (drift, jitter, block, limit) in [(0.0, 0.0, 480, 40.0), (0.0003, 0.0, 256, 40.0), (-0.0003, 5.0, 1024, 60.0), (0.0, 30.0, 480, 90.0)] {
            let (out, most) = run(60, drift, jitter, block);
            let rest = &out[out.len() / 2..];
            assert!(step(rest) < 0.032, "drift {drift}, jitter {jitter}: a step of {}", step(rest));
            assert!(rest.chunks(480).all(|c| c.iter().any(|x| x.abs() > 0.3)), "drift {drift}, jitter {jitter}: a hole");
            assert!(most < limit, "drift {drift}, jitter {jitter}: {most} ms");
        }
    }

    #[test]
    fn silent_when_nobody_speaks() {
        let mut p = Player::new();
        let mut buf = [1.0; 480];
        p.fill(&mut buf);
        assert_eq!(buf, [0.0; 480]);
        // Without a listener, sound does not pile up.
        for i in 0..1000 {
            p.push(&tone(i * 480, 480));
        }
        assert!(p.held() < 13_000.0, "{}", p.held());
        p.fill(&mut buf);
        assert!(p.level == 1.0);
        p.clear();
        p.asked = Some(Instant::now() - Duration::from_secs(1));
        p.fill(&mut buf);
        assert_eq!(buf, [0.0; 480]);
    }
}
