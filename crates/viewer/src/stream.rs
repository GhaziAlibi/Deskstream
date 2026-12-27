//! Turns packets into frames and sound in the right order, and asks for what is missing. The same
//! as in web/worker.js. Knows neither the network nor the clock, so it can be tested.

use std::collections::{BTreeMap, VecDeque};
use wire::{
    e2e::Key,
    fec::{self, Layout, SHARD},
    packet::{self, AUDIO, Codec, FRAME_PREFIX, VIDEO, VIDEO_HEADER, VideoHeader},
};

/// Milliseconds since some moment.
pub type Ms = f64;

/// One frame, ready for a decoder.
#[derive(Debug, PartialEq)]
pub struct Encoded {
    pub key: bool,
    pub codec: Codec,
    pub w: u16,
    pub h: u16,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum Out {
    Frame(Encoded),
    /// Ask the machine for a keyframe, see `ToHost::Idr`.
    Ask { after: u32 },
    /// An Opus packet, and how many before it got lost.
    Sound { opus: Vec<u8>, missing: u32 },
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Counts {
    pub lost: u32,
    pub repaired: u32,
    pub mbps: f64,
    pub delay: f64,
}

/// Collects the shards of one frame.
struct Assembly {
    h: VideoHeader,
    l: Layout,
    buf: Vec<u8>,
    have: Vec<bool>,
    /// Shards each block still needs.
    need: Vec<usize>,
    /// Blocks that need some.
    open: usize,
    data_got: usize,
    /// When it was complete.
    at: Option<Ms>,
}

impl Assembly {
    fn new(h: VideoHeader) -> Self {
        let l = Layout::new(h.len as usize, h.parity);
        Self {
            h,
            l,
            buf: vec![0; l.total() * SHARD],
            have: vec![false; l.total()],
            need: (0..l.blocks).map(|b| l.block_data(b)).collect(),
            open: l.blocks,
            data_got: 0,
            at: None,
        }
    }

    /// Whether this shard completes the frame.
    fn add(&mut self, idx: usize, shard: &[u8]) -> bool {
        if self.at.is_some() || idx >= self.l.total() || self.have[idx] || shard.len() != self.l.shard_len(idx) {
            return false;
        }
        self.have[idx] = true;
        self.buf[idx * SHARD..idx * SHARD + shard.len()].copy_from_slice(shard);
        self.data_got += (idx < self.l.data) as usize;
        let need = &mut self.need[self.l.locate(idx).0];
        if *need == 0 {
            return false;
        }
        *need -= 1;
        self.open -= (*need == 0) as usize;
        self.open == 0
    }
}

struct Window {
    at: Ms,
    expected: usize,
    got: usize,
    bytes: usize,
    delay: (f64, u32),
}

pub struct Receiver {
    keys: Vec<(u8, Key)>,
    /// Frames of which something has arrived, complete or not.
    parts: BTreeMap<u32, Assembly>,
    /// The next frame to decode.
    next: u32,
    newest: u32,
    /// Packets sent and seen, by frame.
    tally: BTreeMap<u32, (usize, usize)>,
    /// The last frame that was counted.
    closed: Option<u32>,
    usual: usize,
    need_key: bool,
    asked: Option<Ms>,
    stuck: Option<Ms>,
    window: Window,
    /// The shortest trip in each of the last seconds, as time and offset.
    base: VecDeque<(Ms, f64)>,
    sounds: BTreeMap<u32, Vec<u8>>,
    next_sound: Option<u32>,
    /// When to stop waiting for a packet of sound.
    late: Option<Ms>,
    pub counts: Counts,
}

impl Receiver {
    pub fn new(now: Ms) -> Self {
        Self {
            keys: vec![],
            parts: BTreeMap::new(),
            next: 0,
            newest: 0,
            tally: BTreeMap::new(),
            closed: None,
            usual: 0,
            need_key: true,
            asked: None,
            stuck: None,
            window: Window { at: now, expected: 0, got: 0, bytes: 0, delay: (0.0, 0) },
            base: VecDeque::new(),
            sounds: BTreeMap::new(),
            next_sound: None,
            late: None,
            counts: Counts::default(),
        }
    }

    fn key(&self, epoch: u8) -> Option<&Key> {
        self.keys.iter().find(|k| k.0 == epoch).map(|k| &k.1)
    }

    /// The previous key stays, for packets still on their way.
    pub fn add_key(&mut self, epoch: u8, key: Key, now: Ms, out: &mut Vec<Out>) {
        self.keys.retain(|k| k.0 == epoch.wrapping_sub(1));
        self.keys.push((epoch, key));
        self.pump(now, out);
    }

    pub fn datagram(&mut self, d: &[u8], now: Ms, out: &mut Vec<Out>) {
        match d.first() {
            Some(&VIDEO) => self.shard(d, now, out),
            Some(&AUDIO) => self.sound(d, now, out),
            _ => {}
        }
    }

    fn shard(&mut self, d: &[u8], now: Ms, out: &mut Vec<Out>) {
        let Some(h) = VideoHeader::read(d) else { return };
        let shard = &d[VIDEO_HEADER..];
        if shard.is_empty() || h.len as usize > fec::MAX_FRAME || h.len == 0 {
            return;
        }
        self.window.bytes += d.len();
        let closed = *self.closed.get_or_insert(h.frame.saturating_sub(1));
        self.newest = self.newest.max(h.frame);
        // Arrivals are counted apart from decoding: a frame is usable before its last packet is in,
        // and what comes after that was not lost.
        if h.frame > closed {
            self.tally.entry(h.frame).or_insert_with(|| (Layout::new(h.len as usize, h.parity).total(), 0)).1 += 1;
        }
        if h.frame < self.next {
            return;
        }
        if !self.parts.contains_key(&h.frame) {
            self.parts.insert(h.frame, Assembly::new(h));
            // The first packet of a frame shows how long the queue on the way is.
            if !h.key {
                let d = self.queue_delay(now, h.ts);
                self.window.delay.0 += d;
                self.window.delay.1 += 1;
            }
        }
        let a = self.parts.get_mut(&h.frame).unwrap();
        if (a.h.len, a.h.parity, a.h.epoch) != (h.len, h.parity, h.epoch) {
            return;
        }
        if a.add(h.idx as usize, shard) {
            a.at = Some(now);
            self.pump(now, out);
        }
    }

    /// Time above the fastest trip in the last 20 s, which also cancels clock differences.
    fn queue_delay(&mut self, now: Ms, ts: u32) -> f64 {
        let off = now - ts as f64;
        match self.base.back_mut() {
            Some(b) if now - b.0 <= 1000.0 => b.1 = b.1.min(off),
            _ => self.base.push_back((now, off)),
        }
        while self.base.front().is_some_and(|b| now - b.0 > 20000.0) {
            self.base.pop_front();
        }
        off - self.base.iter().map(|b| b.1).fold(f64::INFINITY, f64::min)
    }

    /// Hands out complete frames strictly in order.
    fn pump(&mut self, now: Ms, out: &mut Vec<Out>) {
        loop {
            let ready = self.parts.get(&self.next).is_some_and(|a| a.at.is_some());
            if self.need_key || !ready {
                // A complete keyframe further on makes everything before it unnecessary.
                let key = self.parts.range(self.next..).rev().find(|(_, a)| a.h.key && a.at.is_some() && self.key(a.h.epoch).is_some());
                let Some((&f, _)) = key else { return };
                self.next = f;
                self.need_key = false;
            }
            if self.key(self.parts[&self.next].h.epoch).is_none() {
                return self.lost(now, out);
            }
            let mut a = self.parts.remove(&self.next).unwrap();
            self.counts.repaired += (a.data_got < a.l.data) as u32;
            self.next += 1;
            self.stuck = None;
            self.parts = self.parts.split_off(&self.next);
            let plain = fec::decode(&a.l, &mut a.buf, &a.have)
                .then(|| self.key(a.h.epoch)?.open(VIDEO, a.h.frame as u64, &a.h.aad(), &mut a.buf[..a.h.len as usize]).ok())
                .flatten()
                .and_then(|p| frame(a.h.key, p));
            match plain {
                Some(f) => out.push(Out::Frame(f)),
                None => self.lost(now, out),
            }
        }
    }

    /// Runs often: gives up on a frame once later ones have arrived and it still has not.
    pub fn check(&mut self, now: Ms, out: &mut Vec<Out>) {
        if !self.need_key {
            let later: Vec<Ms> = self.parts.range(self.next + 1..).filter_map(|(_, a)| a.at).collect();
            if !later.is_empty() {
                let since = *self.stuck.get_or_insert(later.iter().copied().fold(f64::INFINITY, f64::min));
                if later.len() >= 4 || now - since > 30.0 {
                    self.lost(now, out);
                }
            }
        }
        if self.need_key && self.newest > 0 && self.asked.is_none_or(|t| now - t > 250.0) {
            // Still none: it was lost as well, or sent before the relay let this viewer have any. The
            // newest frame may be one, and still arriving.
            let after = if self.asked.is_some() { self.next.max(self.newest - 1) } else { self.next };
            self.asked = Some(now);
            out.push(Out::Ask { after });
        }
        // Late packets of a finished frame would otherwise keep a stale entry alive.
        if self.parts.len() > 60 {
            self.parts = self.parts.split_off(&self.newest.saturating_sub(40));
        }
        if self.late.is_some_and(|t| now >= t) {
            self.next_sounds(true, now, out);
        }
    }

    /// The decoder has lost track, or a frame is missing: only a keyframe helps.
    pub fn lost(&mut self, now: Ms, out: &mut Vec<Out>) {
        if self.need_key {
            return;
        }
        self.need_key = true;
        self.counts.lost += 1;
        self.stuck = None;
        self.asked = None;
        self.parts = self.parts.split_off(&(self.next + 1));
        self.check(now, out);
        self.pump(now, out);
    }

    /// What the machine needs to know to choose its bitrate, see `Feedback`.
    pub fn report(&mut self, now: Ms) -> Option<Vec<u8>> {
        let w = &mut self.window;
        if let Some(closed) = &mut self.closed {
            // The last few frames may still have packets on the way.
            while *closed + 4 < self.newest {
                *closed += 1;
                let t = self.tally.remove(closed);
                if let Some(t) = t {
                    self.usual = t.0;
                }
                // Without a tally not a single packet arrived.
                w.expected += t.map_or(self.usual, |t| t.0);
                w.got += t.map_or(0, |t| t.1);
            }
        }
        let cap = |x: f64| x.round().clamp(0.0, 65535.0) as u16;
        let delay = if w.delay.1 > 0 { w.delay.0 / w.delay.1 as f64 } else { 0.0 };
        let kbps = (w.bytes * 8) as f64 / (now - w.at).max(1.0);
        let mut b = vec![wire::msg::Feedback::TAG];
        b.extend(self.newest.to_be_bytes());
        b.extend(cap(w.expected as f64).to_be_bytes());
        b.extend(cap(w.got as f64).to_be_bytes());
        b.extend(cap(delay).to_be_bytes());
        b.extend((kbps.round() as u32).to_be_bytes());
        self.counts.delay += (delay - self.counts.delay) / 8.0;
        self.counts.mbps += (kbps / 1000.0 - self.counts.mbps) / 8.0;
        *w = Window { at: now, expected: 0, got: 0, bytes: 0, delay: (0.0, 0) };
        (self.newest > 0).then_some(b)
    }

    fn sound(&mut self, d: &[u8], now: Ms, out: &mut Vec<Out>) {
        if d.len() <= 8 {
            return;
        }
        let seq = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
        // Every packet is sent twice.
        if self.next_sound.is_some_and(|n| seq < n) || self.sounds.contains_key(&seq) {
            return;
        }
        let Some(key) = self.key(d[2]) else { return };
        let mut opus = d[8..].to_vec();
        let Ok(n) = key.open(AUDIO, seq as u64, &d[..8], &mut opus).map(|p| p.len()) else { return };
        opus.truncate(n);
        self.next_sound.get_or_insert(seq);
        self.sounds.insert(seq, opus);
        self.next_sounds(false, now, out);
    }

    /// In order. The second copy comes right after the following packet, so there is no point in
    /// waiting longer.
    fn next_sounds(&mut self, late: bool, now: Ms, out: &mut Vec<Out>) {
        self.late = None;
        while let (Some((&first, _)), Some((&last, _))) = (self.sounds.first_key_value(), self.sounds.last_key_value()) {
            let next = self.next_sound.unwrap_or(first);
            if first != next && !late && last < next + 2 {
                self.late = Some(now + 8.0);
                return;
            }
            let (_, opus) = self.sounds.pop_first().unwrap();
            self.next_sound = Some(first + 1);
            out.push(Out::Sound { opus, missing: first - next });
        }
    }
}

fn frame(key: bool, plain: &[u8]) -> Option<Encoded> {
    let p = plain.get(..FRAME_PREFIX)?;
    let codec = [Codec::H264, Codec::Hevc, Codec::Av1].into_iter().find(|c| *c as u8 == p[0])?;
    let (w, h) = (u16::from_be_bytes([p[1], p[2]]), u16::from_be_bytes([p[3], p[4]]));
    (w > 0 && h > 0).then(|| Encoded { key, codec, w, h, data: plain[packet::FRAME_PREFIX..].to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [7; 32];

    /// The packets of a frame, as `share` makes them.
    fn packets(n: u32, key: bool, size: usize) -> Vec<Vec<u8>> {
        let mut plain = packet::frame_prefix(Codec::Hevc, 1920, 1080).to_vec();
        plain.extend((0..size).map(|i| (i as u32 * 7 + n) as u8));
        let mut h = VideoHeader { key, epoch: 1, parity: 20, frame: n, len: (plain.len() + wire::e2e::TAG) as u32, idx: 0, ts: n * 8 };
        Key::new(&SECRET).seal(VIDEO, n as u64, &h.aad(), &mut plain, 0);
        let l = Layout::new(plain.len(), h.parity);
        let mut parity = vec![];
        fec::encode(&l, &plain, &mut parity);
        (0..l.total())
            .map(|i| {
                h.idx = i as u16;
                let mut p = vec![];
                h.write(&mut p);
                p.extend(if i < l.data { &plain[i * SHARD..i * SHARD + l.shard_len(i)] } else { &parity[(i - l.data) * SHARD..(i - l.data + 1) * SHARD] });
                p
            })
            .collect()
    }

    fn receiver() -> (Receiver, Vec<Out>) {
        let (mut r, mut out) = (Receiver::new(0.0), vec![]);
        r.add_key(1, Key::new(&SECRET), 0.0, &mut out);
        (r, out)
    }

    fn sizes(out: &[Out]) -> Vec<(bool, usize)> {
        out.iter().filter_map(|o| if let Out::Frame(f) = o { Some((f.key, f.data.len())) } else { None }).collect()
    }

    #[test]
    fn frames_come_in_order_and_are_repaired() {
        let (mut r, mut out) = receiver();
        let (a, b, c) = (packets(1, true, 9000), packets(2, false, 5000), packets(3, false, 100));
        // Frame 3 is there first, frame 1 backwards, and frame 2 without its first packet.
        for d in c.iter().chain(a.iter().rev()).chain(&b[1..]) {
            r.datagram(d, 10.0, &mut out);
        }
        assert_eq!(sizes(&out), [(true, 9000), (false, 5000), (false, 100)]);
        // Backwards, the spare packets come before the last of the data.
        assert_eq!((r.counts.repaired, r.counts.lost), (2, 0));
        let Out::Frame(f) = &out[1] else { panic!() };
        assert_eq!((f.codec, f.w, f.h, f.data[10]), (Codec::Hevc, 1920, 1080, 72));
    }

    #[test]
    fn a_lost_frame_is_given_up_and_a_keyframe_asked_for() {
        let (mut r, mut out) = receiver();
        for n in [1, 2, 4] {
            for d in packets(n, n == 1, 3000) {
                r.datagram(&d, n as f64 * 8.0, &mut out);
            }
        }
        r.check(40.0, &mut out);
        assert_eq!(sizes(&out).len(), 2, "too early to give up");
        r.check(70.0, &mut out);
        assert_eq!(out.pop(), Some(Out::Ask { after: 3 }));
        r.check(100.0, &mut out);
        assert_eq!(out.len(), 2, "asked only once at a time");
        for d in packets(6, true, 2000) {
            r.datagram(&d, 110.0, &mut out);
        }
        assert_eq!(sizes(&out)[2..], [(true, 2000)]);
        assert_eq!(r.counts.lost, 1);
    }

    #[test]
    fn reports_say_what_arrived() {
        let (mut r, mut out) = receiver();
        for n in 1..=10 {
            for d in packets(n, n == 1, 3000).iter().skip((n == 3) as usize) {
                r.datagram(d, n as f64 * 8.0, &mut out);
            }
        }
        let f = wire::msg::Feedback::parse(&r.report(100.0).unwrap()).unwrap();
        let each = packets(2, false, 3000).len() as u16;
        assert_eq!((f.frame, f.expected, f.received, f.delay_ms), (10, 6 * each, 6 * each - 1, 0));
    }

    #[test]
    fn sound_comes_once_and_in_order() {
        let (mut r, mut out) = receiver();
        let packet = |seq: u32| {
            let mut p = [&[AUDIO, 0, 1, 0][..], &seq.to_be_bytes()].concat();
            let aad = p.clone();
            p.extend([seq as u8; 20]);
            Key::new(&SECRET).seal(AUDIO, seq as u64, &aad, &mut p, 8);
            p
        };
        for seq in [5, 5, 7, 6, 6, 9] {
            r.datagram(&packet(seq), 0.0, &mut out);
        }
        let got = |out: &[Out]| out.iter().map(|o| if let Out::Sound { opus, missing } = o { (opus[0], *missing) } else { panic!() }).collect::<Vec<_>>();
        assert_eq!(got(&out), [(5, 0), (6, 0), (7, 0)]);
        r.check(9.0, &mut out);
        assert_eq!(got(&out)[3..], [(9, 1)]);
    }

    #[test]
    fn nonsense_is_ignored() {
        let (mut r, mut out) = receiver();
        let good = packets(1, true, 3000);
        for d in [&[][..], &[1], &[2, 0], &good[0][..20], &good[0][..500], &[1; 300], &[2; 300], &[9; 30]] {
            r.datagram(d, 0.0, &mut out);
        }
        assert!(sizes(&out).is_empty());
        let mut bad = good.clone();
        bad[0][100] ^= 1;
        for d in &bad {
            r.datagram(d, 0.0, &mut out);
        }
        assert!(sizes(&out).is_empty(), "a changed packet must not get through");
    }
}
