//! Datagram layout. The relay sees headers; payloads are ciphertext.
//!
//! video: type flags epoch parity | frame u32 | len u32 | idx u16 | 0 u16 | ts u32 | shard
//! audio: type 0 epoch 0 | seq u32 | ciphertext
//! input: type | counter u32 | ciphertext          (viewer to host)
//! All integers are big endian.

pub const VIDEO: u8 = 1;
pub const AUDIO: u8 = 2;
pub const INPUT: u8 = 3;

pub const VIDEO_HEADER: usize = 20;
pub const FLAG_KEY: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoHeader {
    pub key: bool,
    pub epoch: u8,
    pub parity: u8,
    pub frame: u32,
    pub len: u32,
    pub idx: u16,
    /// Sender clock in milliseconds, for one-way delay trends.
    pub ts: u32,
}

impl VideoHeader {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend([VIDEO, self.key as u8 * FLAG_KEY, self.epoch, self.parity]);
        out.extend(self.frame.to_be_bytes());
        out.extend(self.len.to_be_bytes());
        out.extend(self.idx.to_be_bytes());
        out.extend([0, 0]);
        out.extend(self.ts.to_be_bytes());
    }

    pub fn read(b: &[u8]) -> Option<Self> {
        let b: &[u8; VIDEO_HEADER] = b.get(..VIDEO_HEADER)?.try_into().ok()?;
        (b[0] == VIDEO).then(|| Self {
            key: b[1] & FLAG_KEY != 0,
            epoch: b[2],
            parity: b[3],
            frame: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
            len: u32::from_be_bytes([b[8], b[9], b[10], b[11]]),
            idx: u16::from_be_bytes([b[12], b[13]]),
            ts: u32::from_be_bytes([b[16], b[17], b[18], b[19]]),
        })
    }

    /// Bytes authenticated along with the frame.
    pub fn aad(&self) -> [u8; 11] {
        let mut a = [0; 11];
        a[..3].copy_from_slice(&[VIDEO, self.key as u8 * FLAG_KEY, self.epoch]);
        a[3..7].copy_from_slice(&self.frame.to_be_bytes());
        a[7..].copy_from_slice(&self.len.to_be_bytes());
        a
    }
}

/// Prefix of every decrypted video frame.
pub const FRAME_PREFIX: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum Codec {
    H264 = 1,
    Hevc = 2,
    Av1 = 3,
}

impl Codec {
    /// By its name in configs and messages.
    pub fn named(name: &str) -> Option<Self> {
        [("h264", Self::H264), ("hevc", Self::Hevc), ("av1", Self::Av1)].into_iter().find(|c| c.0 == name).map(|c| c.1)
    }
}

pub fn frame_prefix(codec: Codec, w: u16, h: u16) -> [u8; FRAME_PREFIX] {
    let (w, h) = (w.to_be_bytes(), h.to_be_bytes());
    [codec as u8, w[0], w[1], h[0], h[1]]
}
