//! Systematic Reed-Solomon erasure code over GF(256), built from a Cauchy matrix.
//!
//! A frame of `len` bytes becomes `data` shards of `SHARD` bytes. Frames above 100 shards are
//! split into interleaved blocks, so a burst of consecutive losses is spread across blocks.

use std::sync::LazyLock;

pub const SHARD: usize = 1100;
const MAX_BLOCK: usize = 100;
/// Upper bound on a frame. Protects the receiver from a corrupt length.
pub const MAX_FRAME: usize = 8 << 20;

static MUL: LazyLock<Box<[[u8; 256]; 256]>> = LazyLock::new(|| {
    let mut exp = [0u8; 512];
    let mut log = [0usize; 256];
    let mut x = 1u16;
    for i in 0..255 {
        exp[i] = x as u8;
        exp[i + 255] = x as u8;
        log[x as usize] = i;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= 0x11d;
        }
    }
    let mut t = Box::new([[0u8; 256]; 256]);
    for a in 1..256 {
        for b in 1..256 {
            t[a][b] = exp[log[a] + log[b]];
        }
    }
    t
});

fn inv(a: u8) -> u8 {
    MUL[a as usize].iter().position(|&v| v == 1).unwrap() as u8
}

/// Matrix entry for parity row `j`, data column `c`. The two index ranges never overlap.
fn cauchy(j: usize, c: usize) -> u8 {
    inv((128 + j) as u8 ^ c as u8)
}

/// Shard counts, derived only from values carried in every packet header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub len: usize,
    pub data: usize,
    pub blocks: usize,
    pub parity_per_block: usize,
}

impl Layout {
    pub fn new(len: usize, parity_pct: u8) -> Self {
        let data = len.div_ceil(SHARD).max(1);
        let blocks = data.div_ceil(MAX_BLOCK);
        let widest = data.div_ceil(blocks);
        let pct = parity_pct.min(100) as usize;
        let floor = match pct {
            0 => 0,
            1..20 => 1,
            _ => 2,
        };
        let parity_per_block = (widest * pct).div_ceil(100).max(floor);
        Self { len, data, blocks, parity_per_block }
    }

    pub fn total(&self) -> usize {
        self.data + self.blocks * self.parity_per_block
    }

    /// (block, position in block); positions past the block's data count are parity rows.
    pub fn locate(&self, idx: usize) -> (usize, usize) {
        if idx < self.data {
            (idx % self.blocks, idx / self.blocks)
        } else {
            let p = idx - self.data;
            (p % self.blocks, self.block_data(p % self.blocks) + p / self.blocks)
        }
    }

    pub fn block_data(&self, b: usize) -> usize {
        (self.data - b).div_ceil(self.blocks)
    }

    /// Bytes of data shard `i` that are actually sent (the last one is short).
    pub fn shard_len(&self, i: usize) -> usize {
        if i < self.data { SHARD.min(self.len - i * SHARD) } else { SHARD }
    }
}

fn mul_add(dst: &mut [u8], src: &[u8], k: u8) {
    let t = &MUL[k as usize];
    for (d, s) in dst.iter_mut().zip(src) {
        *d ^= t[*s as usize];
    }
}

/// Appends all parity shards to `out`, in shard index order.
pub fn encode(l: &Layout, frame: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    out.resize(start + l.blocks * l.parity_per_block * SHARD, 0);
    let out = &mut out[start..];
    for i in 0..l.data {
        let (b, c) = (i % l.blocks, i / l.blocks);
        let src = &frame[i * SHARD..i * SHARD + l.shard_len(i)];
        for j in 0..l.parity_per_block {
            let p = (j * l.blocks + b) * SHARD;
            mul_add(&mut out[p..p + SHARD], src, cauchy(j, c));
        }
    }
}

/// Rebuilds missing data shards in place. `buf` holds `total()` shards of `SHARD` bytes in index
/// order and `have` says which arrived. Returns false when too much is missing.
pub fn decode(l: &Layout, buf: &mut [u8], have: &[bool]) -> bool {
    for b in 0..l.blocks {
        let cols = l.block_data(b);
        let missing: Vec<usize> = (0..cols).filter(|c| !have[c * l.blocks + b]).collect();
        let n = missing.len();
        if n == 0 {
            continue;
        }
        let rows: Vec<usize> = (0..l.parity_per_block)
            .filter(|j| have[l.data + j * l.blocks + b])
            .take(n)
            .collect();
        if rows.len() < n {
            return false;
        }
        // rhs = parity - contribution of the data we do have
        let mut rhs: Vec<Vec<u8>> = rows
            .iter()
            .map(|&j| {
                let p = (l.data + j * l.blocks + b) * SHARD;
                let mut r = buf[p..p + SHARD].to_vec();
                for c in (0..cols).filter(|c| have[c * l.blocks + b]) {
                    let d = (c * l.blocks + b) * SHARD;
                    mul_add(&mut r, &buf[d..d + SHARD], cauchy(j, c));
                }
                r
            })
            .collect();
        let mut m: Vec<Vec<u8>> = rows
            .iter()
            .map(|&j| missing.iter().map(|&c| cauchy(j, c)).collect())
            .collect();
        // Gauss-Jordan. Every square submatrix of a Cauchy matrix is invertible, so in exact
        // arithmetic a pivot is never zero and no row swaps are needed.
        for i in 0..n {
            let k = inv(m[i][i]);
            for v in m[i].iter_mut().chain(rhs[i].iter_mut()) {
                *v = MUL[k as usize][*v as usize];
            }
            for r in 0..n {
                if r != i && m[r][i] != 0 {
                    let k = m[r][i];
                    let (pm, pr) = (m[i].clone(), rhs[i].clone());
                    mul_add(&mut m[r], &pm, k);
                    mul_add(&mut rhs[r], &pr, k);
                }
            }
        }
        for (r, &c) in rhs.iter().zip(&missing) {
            let d = (c * l.blocks + b) * SHARD;
            buf[d..d + SHARD].copy_from_slice(r);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(s: &mut u32) -> u32 {
        *s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        *s >> 8
    }

    #[test]
    fn recovers_up_to_parity_and_never_more() {
        let mut s = 1;
        for (len, pct) in [(1, 20), (1100, 10), (5000, 20), (42_000, 20), (110_001, 25), (400_000, 50), (300_000, 100)] {
            let l = Layout::new(len, pct);
            let frame: Vec<u8> = (0..len).map(|_| lcg(&mut s) as u8).collect();
            let mut par = Vec::new();
            encode(&l, &frame, &mut par);
            let mut full = frame.clone();
            full.resize(l.data * SHARD, 0);
            full.extend(&par);
            assert_eq!(full.len(), l.total() * SHARD);
            for extra in 0..2 {
                for _ in 0..5 {
                    let mut have = vec![true; l.total()];
                    let mut buf = full.clone();
                    // exactly `parity + extra` losses in block 0, data and parity alike
                    let block: Vec<usize> = (0..l.total()).filter(|&i| l.locate(i).0 == 0).collect();
                    let want = (l.parity_per_block + extra).min(block.len());
                    let mut lost = 0;
                    while lost < want {
                        let i = block[lcg(&mut s) as usize % block.len()];
                        if have[i] {
                            have[i] = false;
                            buf[i * SHARD..(i + 1) * SHARD].fill(0xAA);
                            lost += 1;
                        }
                    }
                    let data_lost = (0..l.data).any(|i| !have[i]);
                    let ok = decode(&l, &mut buf, &have);
                    if extra == 0 || !data_lost {
                        assert!(ok && buf[..len] == frame[..], "len {len} pct {pct}");
                    } else {
                        assert!(!ok);
                    }
                }
            }
        }
    }

    #[test]
    fn block_never_exceeds_field() {
        for len in (1..3_000_000).step_by(9_973) {
            for pct in [0, 5, 20, 100, 255] {
                let l = Layout::new(len, pct);
                assert!(l.block_data(0) <= 100 && l.parity_per_block <= 100);
                assert_eq!((0..l.blocks).map(|b| l.block_data(b)).sum::<usize>(), l.data);
            }
        }
    }
}
