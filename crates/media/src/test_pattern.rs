//! Moving picture for tests, with the frame number drawn as a row of 32 black or white squares, and
//! a flash with a beep every second.

use std::{
    sync::{Arc, LazyLock, atomic::{AtomicBool, Ordering::Relaxed}},
    thread::JoinHandle,
    time::{Duration, Instant},
};

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Whether the flash and the beep are on, `ms` after `START`.
fn beat(ms: u128) -> bool {
    ms % 1000 < 100
}

/// Sound that goes with the picture.
pub struct Beeps(Arc<AtomicBool>, Option<JoinHandle<()>>);

impl Beeps {
    pub fn start(mut sink: impl FnMut(&[f32]) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::spawn(move || {
            const N: u64 = 480;
            let mut at = START.elapsed().as_millis() as u64 * 48;
            while !s.load(Relaxed) {
                let pcm: Vec<f32> = (at..at + N).flat_map(|i| [if beat(i as u128 / 48) { (i as f32 % 48.0 * 0.1309).sin() * 0.5 } else { 0.0 }; 2]).collect();
                at += N;
                // Sound can be had only once it has been played.
                std::thread::sleep((*START + Duration::from_micros(at * 1000 / 48)).saturating_duration_since(Instant::now()));
                sink(&pcm);
            }
        });
        Self(stop, Some(thread))
    }
}

impl Drop for Beeps {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
        let _ = self.1.take().map(JoinHandle::join);
    }
}

pub struct Pattern {
    pub w: usize,
    pub h: usize,
    pub buf: Vec<u8>,
    n: u32,
    next: Instant,
    every: Duration,
}

pub const CELL: usize = 16;

impl Pattern {
    /// `spec` is "test", "test:1280x720", or "test:1280x720,640x360" for several displays.
    pub fn all(spec: &str, fps: u32) -> Option<Vec<Self>> {
        let sizes = spec.strip_prefix("test")?.trim_start_matches(':');
        sizes.split(',').map(|s| Self::new(&if s.is_empty() { "test".into() } else { format!("test:{s}") }, fps)).collect()
    }

    fn new(spec: &str, fps: u32) -> Option<Self> {
        let size = spec.strip_prefix("test")?;
        let (w, h) = match size.strip_prefix(':') {
            Some(s) => {
                let (w, h) = s.split_once('x')?;
                (w.parse().ok()?, h.parse().ok()?)
            }
            None => (1280, 720),
        };
        (w >= 32 * CELL && h >= 128).then(|| {
            let mut buf = vec![0; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    let t = ((x / 40 + y / 40) % 2) as u8 * 24;
                    buf[i..i + 4].copy_from_slice(&[90 + t, 60 + t, 40 + (x * 60 / w) as u8, 255]);
                }
            }
            Self { w, h, buf, n: 0, next: Instant::now(), every: Duration::from_secs(1) / fps }
        })
    }

    pub fn wait(&mut self, timeout: Duration) -> bool {
        let now = Instant::now();
        if self.next > now + timeout {
            std::thread::sleep(timeout);
            return false;
        }
        std::thread::sleep(self.next.saturating_duration_since(now));
        // Skip missed frames instead of catching up.
        self.next = (self.next + self.every).max(Instant::now() - self.every);
        self.n += 1;
        self.draw();
        true
    }

    fn draw(&mut self) {
        let (w, h) = (self.w, self.h);
        for bit in 0..32 {
            let v = if self.n >> bit & 1 == 1 { 235 } else { 16 };
            for y in 0..CELL {
                let i = (y * w + bit * CELL) * 4;
                self.buf[i..i + CELL * 4].fill(v);
            }
        }
        let flash = if beat(START.elapsed().as_millis()) { 235 } else { 16 };
        for y in h - CELL * 2..h {
            self.buf[y * w * 4..(y * w + CELL * 4) * 4].fill(flash);
        }
        // A band of moving noise keeps the encoder busy.
        let band = h / 8;
        let mut s = self.n.wrapping_mul(2654435761) | 1;
        for y in h / 2..h / 2 + band {
            let row = &mut self.buf[y * w * 4..(y + 1) * w * 4];
            for px in row.chunks_exact_mut(8) {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                px.fill((s >> 24) as u8);
            }
        }
    }
}
