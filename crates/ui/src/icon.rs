//! The icon, drawn here so that it can show how things are. The same shape as in `web/index.html` and
//! `deploy/deskstream.svg`.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Look {
    Off,
    On,
    Watched,
}

/// `size` times `size` pixels: red, green, blue and alpha, not multiplied.
pub fn draw(size: u32, look: Look) -> Vec<u8> {
    const PARTS: u32 = 4;
    let screen = if look == Look::Off { [0x7a, 0x86, 0x89] } else { [0x0d, 0x6a, 0x5c] };
    // In the units of the drawing, which is 24 wide.
    let at = |x: f32, y: f32| -> Option<[u8; 3]> {
        if look == Look::Watched {
            let d = (x - 18.5).hypot(y - 5.5);
            if d < 4.5 {
                return Some([0xe5, 0x60, 0x4a]);
            }
            if d < 6.0 {
                return None;
            }
        }
        let (dx, dy) = ((x - 12.0).abs() - 7.0, (y - 12.0).abs() - 5.0);
        if dx.max(0.0).hypot(dy.max(0.0)) > 4.0 {
            return None;
        }
        let play = x >= 10.0 && (y - 12.0).abs() <= 3.5 * (1.0 - (x - 10.0) / 5.5);
        Some(if play { [0xff; 3] } else { screen })
    };
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let step = 24.0 / (size * PARTS) as f32;
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut n) = ([0u32; 3], 0);
            for i in 0..PARTS * PARTS {
                let (px, py) = ((x * PARTS + i % PARTS) as f32 + 0.5, (y * PARTS + i / PARTS) as f32 + 0.5);
                if let Some(c) = at(px * step, py * step) {
                    n += 1;
                    (0..3).for_each(|i| sum[i] += c[i] as u32);
                }
            }
            out.extend(sum.map(|s| (s / n.max(1)) as u8));
            out.push((n * 255 / (PARTS * PARTS)) as u8);
        }
    }
    out
}

impl Look {
    pub fn of(s: &client::status::State) -> Self {
        match s.open() {
            false => Look::Off,
            true if s.watching.is_empty() => Look::On,
            true => Look::Watched,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_looks_differ() {
        let all = [Look::Off, Look::On, Look::Watched].map(|l| draw(24, l));
        assert!(all[0] != all[1] && all[1] != all[2] && all.iter().all(|i| i.len() == 24 * 24 * 4));
        let px = |i: &[u8], x: usize, y: usize| <[u8; 4]>::try_from(&i[(y * 24 + x) * 4..][..4]).unwrap();
        assert_eq!((px(&all[1], 0, 0)[3], px(&all[1], 4, 12), px(&all[1], 11, 12)), (0, [0x0d, 0x6a, 0x5c, 255], [255; 4]));
        assert_eq!(px(&all[2], 18, 5), [0xe5, 0x60, 0x4a, 255]);
    }
}
