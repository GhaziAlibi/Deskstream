//! Prints frames, with losses, for tests/vectors.mjs to rebuild in JavaScript.
use wire::{b64, e2e, fec, packet::*};

fn main() {
    let key = e2e::Key::new(&[7; 32]);
    let mut seed = 5u32;
    let mut rnd = move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 8
    };
    println!("[");
    let cases = [(1usize, 10u8, 1usize), (1100, 20, 2), (41_000, 20, 8), (41_000, 0, 0), (230_123, 25, 40), (900, 60, 1)];
    for (n, (len, parity, losses)) in cases.into_iter().enumerate() {
        let plain: Vec<u8> = (0..len).map(|_| rnd() as u8).collect();
        let mut h = VideoHeader { key: n % 2 == 0, epoch: 200 + n as u8, parity, frame: 70_000 + n as u32, len: (len + 16) as u32, idx: 0, ts: 9 };
        let mut body = plain.clone();
        key.seal(VIDEO, h.frame as u64, &h.aad(), &mut body, 0);
        let l = fec::Layout::new(body.len(), parity);
        let mut par = vec![];
        fec::encode(&l, &body, &mut par);
        // consecutive losses, the worst realistic case
        let from = rnd() as usize % (l.total() - losses).max(1);
        let pkts: Vec<String> = (0..l.total()).filter(|i| !(from..from + losses).contains(i)).map(|i| {
            h.idx = i as u16;
            let mut p = vec![];
            h.write(&mut p);
            p.extend(if i < l.data { &body[i * fec::SHARD..][..l.shard_len(i)] } else { &par[(i - l.data) * fec::SHARD..][..fec::SHARD] });
            format!("\"{}\"", b64(&p))
        }).collect();
        println!("{{\"plain\":\"{}\",\"packets\":[{}]}}{}", b64(&plain), pkts.join(","), if n + 1 < cases.len() { "," } else { "" });
    }
    println!("]");
}
