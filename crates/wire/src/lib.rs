//! Everything both ends must agree on: packet layout, FEC, end-to-end encryption, messages.
//! `web/wire.js` implements the same formats for the browser; `tests/vectors.mjs` checks that
//! the two agree.

pub mod cc;
pub mod e2e;
pub mod fec;
pub mod frame;
pub mod login;
pub mod msg;
pub mod packet;
pub mod probe;
pub mod ws;

/// Used when no port is given with a self-signed relay. Needs no special rights to open.
pub const DEFAULT_PORT: u16 = 8443;

/// base64url without padding, the only text encoding used on the wire.
pub fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for b in s.trim_end_matches('=').bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn unb64_32(s: &str) -> Option<[u8; 32]> {
    unb64(s)?.try_into().ok()
}

pub fn random<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut out = [0; N];
    ring::rand::SystemRandom::new()
        .fill(&mut out)
        .expect("system random source failed");
    out
}

/// Writes a line to the log. Unlike `eprintln!`, it goes on when nobody reads the log any more.
#[macro_export]
macro_rules! log {
    ($($part:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($part)*);
    }};
}

#[cfg(test)]
mod tests {
    #[test]
    fn b64_roundtrip() {
        for n in 0..40u8 {
            let d: Vec<u8> = (0..n).map(|i| i.wrapping_mul(73)).collect();
            assert_eq!(super::unb64(&super::b64(&d)).unwrap(), d);
        }
        assert_eq!(super::b64(b"hello"), "aGVsbG8");
        assert!(super::unb64("a b").is_none());
    }
}
