//! Opus, in 5 ms packets.

use opusic_sys as opus;

pub const FRAME: usize = 240;

pub struct Encoder {
    st: *mut opus::OpusEncoder,
    pending: Vec<f32>,
    out: Vec<u8>,
}

// The encoder state has no thread affinity.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(bitrate: i32) -> Option<Self> {
        let mut err = 0;
        let st = unsafe { opus::opus_encoder_create(48000, 2, opus::OPUS_APPLICATION_RESTRICTED_LOWDELAY, &mut err) };
        if st.is_null() || err != 0 {
            return None;
        }
        unsafe { opus::opus_encoder_ctl(st, opus::OPUS_SET_BITRATE_REQUEST, bitrate) };
        Some(Self { st, pending: Vec::with_capacity(FRAME * 8), out: vec![0; 1000] })
    }

    /// Takes interleaved stereo at 48 kHz in any amount and calls `emit` for each full packet, with
    /// how many samples ago it began, counted from the end of `pcm`.
    pub fn push(&mut self, pcm: &[f32], mut emit: impl FnMut(&[u8], usize)) {
        self.pending.extend_from_slice(pcm);
        while self.pending.len() >= FRAME * 2 {
            let n = unsafe {
                opus::opus_encode_float(self.st, self.pending.as_ptr(), FRAME as i32, self.out.as_mut_ptr(), self.out.len() as i32)
            };
            if n > 0 {
                emit(&self.out[..n as usize], self.pending.len() / 2);
            }
            self.pending.drain(..FRAME * 2);
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { opus::opus_encoder_destroy(self.st) }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn packets_have_fixed_length() {
        let mut e = super::Encoder::new(128_000).unwrap();
        let pcm: Vec<f32> = (0..48000 * 2).map(|i| ((i / 2) as f32 * 0.0576).sin() * 0.5).collect();
        let (mut n, mut bytes) = (0, 0);
        for c in pcm.chunks(700) {
            e.push(c, |p, ago| {
                assert!((super::FRAME..super::FRAME * 3).contains(&ago));
                n += 1;
                bytes += p.len();
            });
        }
        assert_eq!(n, 200);
        assert!((8_000..32_000).contains(&bytes), "{bytes} bytes for one second");
    }
}
