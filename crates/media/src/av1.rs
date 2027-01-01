//! The little of AV1's format that has to be known here.
#![allow(dead_code, reason = "each system needs its own part")]

const SEQUENCE_HEADER: u8 = 1;
pub(crate) const PADDING: u8 = 15;

/// One unit (OBU) of a frame, and where the next one begins.
pub(crate) struct Unit {
    pub kind: u8,
    pub end: usize,
}

pub(crate) fn units(d: &[u8]) -> impl Iterator<Item = Unit> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let head = *d.get(at)?;
        at += 1 + (head >> 2 & 1) as usize;
        let mut len = 0usize;
        if head & 2 == 0 {
            // Without a length it is the last one.
            len = d.len();
        } else {
            for i in 0..8 {
                let b = d.get(at).copied().unwrap_or(0);
                at += 1;
                len |= ((b & 127) as usize) << (7 * i);
                if b & 128 == 0 {
                    break;
                }
            }
        }
        at = at.saturating_add(len).min(d.len());
        Some(Unit { kind: head >> 3 & 15, end: at })
    })
}

/// Whether a frame includes a sequence header, without which no decoder can start.
pub(crate) fn has_sequence_header(d: &[u8]) -> bool {
    units(d).any(|u| u.kind == SEQUENCE_HEADER)
}

/// The sequence header from what an encoder gives as its description: the unit itself, or the
/// record that MP4 files have, in which it follows four bytes.
pub(crate) fn sequence_header(blob: &[u8]) -> &[u8] {
    match blob {
        [0x81, _, _, _, rest @ ..] => rest,
        _ => blob,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_sequence_header() {
        // A delimiter, a sequence header of 3 bytes, a frame of 200.
        let mut key = vec![0x12, 0, 0x0a, 3, 1, 2, 3, 0x32, 0xc8, 1];
        key.extend([0x0a; 200]);
        assert!(has_sequence_header(&key));
        // The same without it. What is inside the frame must not count.
        let mut delta = vec![0x12, 0, 0x32, 0xc8, 1];
        delta.extend([0x0a; 200]);
        assert!(!has_sequence_header(&delta));
        assert!(!has_sequence_header(&[]) && !has_sequence_header(&[0x32, 0xff]));
        assert_eq!(sequence_header(&[0x81, 0, 12, 0, 0x0a, 1, 7]), [0x0a, 1, 7]);
        assert_eq!(sequence_header(&[0x0a, 1, 7]), [0x0a, 1, 7]);
    }
}
