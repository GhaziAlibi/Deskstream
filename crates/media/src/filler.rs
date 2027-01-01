//! Encoders that keep a constant rate pad the frames of a still screen with filler, up to all of
//! the rate. Players skip it, so it need not travel.

use crate::{Codec, av1};

/// The frame without the filler at its end.
pub(crate) fn trim(codec: Codec, mut d: &[u8]) -> &[u8] {
    if codec == Codec::Av1 {
        return &d[..av1::units(d).filter(|u| u.kind != av1::PADDING).last().map_or(d.len(), |u| u.end)];
    }
    // The last unit begins after the last start code, which cannot occur inside of one.
    while let Some(at) = d.windows(3).rposition(|w| w == [0, 0, 1]) {
        let filler = d.get(at + 3).is_some_and(|b| if codec == Codec::H264 { b & 31 == 12 } else { b >> 1 & 63 == 38 });
        if !filler {
            break;
        }
        d = &d[..at];
        // The start code can have a zero more.
        while let [rest @ .., 0] = d {
            d = rest;
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_filler_at_the_end_goes() {
        let (h264, hevc) = (&[0, 0, 0, 1, 0x65, 1, 2, 0, 0, 3, 1, 0x80][..], &[0, 0, 0, 1, 0x26, 1, 9, 0x80][..]);
        let pad = |head: &[u8]| [&[0, 0, 0, 1], head, &[0xff; 50], &[0x80]].concat();
        let (a, b) = (pad(&[12]), pad(&[0x4c, 1]));
        for (codec, frame, pad) in [(Codec::H264, h264, &a), (Codec::Hevc, hevc, &b)] {
            assert_eq!(trim(codec, frame), frame);
            assert_eq!(trim(codec, &[frame, pad].concat()), frame);
            assert_eq!(trim(codec, &[frame, pad, pad].concat()), frame);
            // In front of a picture it is not ours to judge.
            let between = [&pad[..], frame].concat();
            assert_eq!(trim(codec, &between), between);
        }
        assert!(trim(Codec::H264, &[]).is_empty());
        // 12 is something else in HEVC.
        assert_eq!(trim(Codec::Hevc, &a).len(), a.len());
    }

    #[test]
    fn padding_goes_from_av1_too() {
        let frame = [0x12, 0, 0x32, 3, 7, 7, 7];
        assert_eq!(trim(Codec::Av1, &frame), frame);
        assert_eq!(trim(Codec::Av1, &[&frame[..], &[0x7a, 4, 0, 0, 0, 0x80]].concat()), frame);
        // One without a length goes to the end.
        let open = [0x12, 0, 0x30, 7, 7];
        assert_eq!(trim(Codec::Av1, &open), open);
    }
}
