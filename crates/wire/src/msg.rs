//! Messages between device and relay, and between viewer and host.

use crate::packet::Codec;
use serde::{Deserialize, Serialize};

/// First message on a new relay connection.
#[derive(Serialize, Deserialize)]
pub struct Challenge {
    pub nonce: String,
    pub domain: String,
}

#[derive(Serialize, Deserialize)]
pub struct Auth {
    /// "host", "stream", "viewer", "way", "find", "list", "test", "code", "join" or "enroll"
    pub role: String,
    pub key: String,
    pub sig: String,
    /// viewer: which machine to open. way: the same, for a browser that came with a link and asks to
    /// be let in past the proxy. join: name this machine would like.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair: Option<String>,
    /// enroll: the code. join: one from the page, if the server asks for it. stream: the token from `HostTell::Open`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// From a browser that has logged in to the relay's page, if that has a login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct AuthResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// For machines: where browsers find the page, if that is not where the machine connects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// For machines: browsers that log in to the page may open those that agree, without pairing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login_opens: bool,
    /// Highest rate the relay forwards, for "test".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<HostEntry>,
    /// For "find": `e2e::host_proof` from the machine in `hosts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
    /// For "code": what lets one new machine join.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Refused only because this browser has not logged in. For "join": the page gives a code to
    /// those who log in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login: bool,
    /// Refused only because that machine is not connected now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline: bool,
    /// Refused only because that machine does not know this browser, or its link is used up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpaired: bool,
    /// For machines: `HostCmd::Pause` is understood.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pause: bool,
    /// Refused only because this address may not do that past the proxy. It may through the proxy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elsewhere: bool,
}

#[derive(Serialize, Deserialize)]
pub struct HostEntry {
    pub name: String,
    pub key: String,
    pub online: bool,
}

/// Host to relay, after authentication.
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum HostCmd {
    /// Let an unknown key through once, so it can prove the pairing secret to the host.
    Offer {
        id: String,
        secs: u64,
        /// Lets a browser that has only the code find this machine and trust the answer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<String>,
    },
    /// Remember this viewer.
    Grant { key: String },
    Revoke { key: String },
    /// The viewer passed the host's own checks: start sending it media.
    Active { viewer: u32 },
    Drop { viewer: u32 },
    /// Whether this machine lets in browsers that have logged in to the relay's page. Only for
    /// relays that said `login_opens`.
    Login { opens: bool },
    /// The viewer does not look at the picture now: send it everything else. Only for relays that
    /// said `pause`.
    Pause { viewer: u32, on: bool },
}

/// Relay to host, after authentication, when it came over a WebSocket.
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum HostTell {
    /// Somebody wants to watch: connect once more, as "stream" with this token. That connection
    /// takes the place of the stream that the relay opens over QUIC.
    Open { token: String },
}

/// Relay to host: first message on the stream opened for each viewer.
#[derive(Serialize, Deserialize)]
pub struct ViewerOpen {
    pub viewer: u32,
    /// It has logged in to the relay's page, and that is meant to be enough.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ToViewer {
    /// To owners, before anything else: this machine wants its PIN, as `ToHost::Pin`. `left`: tries
    /// until this browser is shut out. `wrong`: the last one was not right.
    Pin { left: u32, wrong: bool },
    /// The PIN was right. `token` stands for it when this browser connects again soon.
    Unlocked { token: String },
    Info {
        name: String,
        input: bool,
        clipboard: bool,
        audio: bool,
        fps: u32,
        /// This viewer may share with guests: `Share`, `Invite` and `Kick` are understood.
        share: bool,
        /// This viewer is a guest, who only watches unless an owner gives them `input`.
        guest: bool,
        /// This viewer may open another connection and begin it with `ToHost::Files`.
        files: bool,
        /// This viewer may offer to record. Packets of sound then carry their time.
        record: bool,
        /// This viewer may speak: `ToHost::Mic` and `Voice` are understood.
        mic: bool,
        /// This viewer may have Ctrl+Alt+Del pressed, with `ToHost::Attention`.
        #[serde(default)]
        attention: bool,
        /// This viewer may send `ToHost::Stats`.
        #[serde(default)]
        log: bool,
        /// This viewer may send `ToHost::Pause`.
        #[serde(default)]
        pause: bool,
    },
    Key { epoch: u8, key: String },
    Clip { text: String },
    Pong { id: u32 },
    Error { text: String },
    /// To owners, whenever it changes. `yours`: it ends when this viewer leaves.
    /// `links` holds `e2e::pair_id` of the links nobody has used yet.
    /// `control`: `ToHost::Control` is understood, and there is a mouse and keyboard to give.
    Sharing {
        on: bool,
        yours: bool,
        guests: Vec<Guest>,
        links: Vec<String>,
        #[serde(default)]
        control: bool,
    },
    /// To a guest, when an owner gives them mouse and keyboard or takes them back.
    Control { on: bool },
    /// A new link for one guest.
    Invite { secret: String, secs: u64 },
    /// To owners. `current` counts from 0.
    Displays { list: Vec<Display>, current: usize },
    /// To owners. Whether somebody's microphone is on, and whether it is this viewer's.
    Mic { on: bool, yours: bool },
    /// Last message: this viewer's access has ended, and trying again is pointless. Unless `busy`:
    /// somebody uses the machine through another relay, and it is free again when they leave.
    Bye {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        busy: bool,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Display {
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Guest {
    pub fingerprint: String,
    /// Unix time in seconds.
    pub added: u64,
    pub watching: bool,
    /// They may use mouse and keyboard.
    #[serde(default)]
    pub control: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ToHost {
    Hello {
        codecs: Vec<Codec>,
        /// Codecs that came later. Apart from the others, because a machine that does not know one
        /// must skip it, and older ones refuse a list with a name they do not know.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        more: Vec<String>,
        /// From `ToViewer::Unlocked`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unlock: Option<String>,
    },
    Pin { pin: String },
    /// Limits chosen in the viewer. They can only lower what the machine's config allows.
    Quality { max_height: Option<u32>, max_mbps: Option<u32> },
    /// Frame `after` was lost; anything later is undecodable without a keyframe.
    Idr { after: u32 },
    Clip { text: String },
    Ping { id: u32 },
    /// Start or stop letting guests watch. Owners only, like the next two.
    Share { on: bool },
    Invite,
    Kick { guest: String },
    /// Give this guest mouse and keyboard, or take them back. Owners only.
    Control { guest: String, on: bool },
    /// Show another display from `Displays`, to everyone watching. Owners only.
    Display { id: usize },
    /// Begin or stop to speak. Takes over from another viewer. Owners only.
    Mic { on: bool },
    /// Stop sending the picture, or go on, for a page that nobody sees. Sound goes on.
    Pause { on: bool },
    /// Press Ctrl+Alt+Del, which Windows does not take from a keyboard that is not real. Owners only.
    Attention,
    /// How the viewer fares, for the log of the machine. Times are in milliseconds. Owners only.
    Stats {
        via: String,
        rtt: f64,
        queue: f64,
        /// Frames per second, the time to decode one, and how many wait for it.
        #[serde(default)]
        fps: f64,
        #[serde(default)]
        decode: f64,
        #[serde(default)]
        waiting: u32,
        lost: u32,
        repaired: u32,
    },
    /// Instead of `Hello`: this connection is for files. `FileAsk` and `FileTell` follow. Owners only.
    Files {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unlock: Option<String>,
    },
}

/// Browser to machine. `id` is chosen by the browser, one for each transfer. The bytes of a file
/// go as binary messages: 1, the id in 4 bytes, then up to 64 KiB of it.
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum FileAsk {
    List,
    Put { id: u32, name: String, size: u64 },
    Get { id: u32, name: String },
    /// So many bytes of a download have arrived.
    Got { id: u32, bytes: u64 },
    Cancel { id: u32 },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum FileTell {
    List { folder: String, list: Vec<FileEntry> },
    /// A download begins.
    Ready { id: u32, size: u64 },
    /// So many bytes of an upload have arrived.
    Got { id: u32, bytes: u64 },
    /// Complete, under this name.
    Done { id: u32, name: String },
    Failed { id: u32, text: String },
    /// Last message.
    Bye { text: String },
}

#[derive(Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    /// Unix time in seconds.
    pub modified: u64,
}

/// Sound from a viewer's microphone, in a datagram: 17, number u32, length of the previous packet
/// u8, a copy of that packet, this packet. Both are mono Opus. A length of 0 means no copy.
pub struct Voice<'a> {
    pub seq: u32,
    pub before: Option<&'a [u8]>,
    pub now: &'a [u8],
}

impl<'a> Voice<'a> {
    pub fn parse(b: &'a [u8]) -> Option<Self> {
        let ([17, seq @ .., n], rest) = b.split_first_chunk::<6>()? else { return None };
        let (before, now) = rest.split_at_checked(*n as usize)?;
        (!now.is_empty()).then(|| Self { seq: u32::from_be_bytes(*seq), before: (*n > 0).then_some(before), now })
    }
}

/// Input events, binary. Positions are 0..=65535 across the shared display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Move { x: u16, y: u16 },
    Relative { dx: i16, dy: i16 },
    Button { button: u8, down: bool, pos: Option<(u16, u16)> },
    /// 120 units per wheel notch, positive is down / right.
    Wheel { dx: i16, dy: i16 },
    /// Linux evdev key code. `repeat` marks a down event made by holding the key.
    Key { code: u16, down: bool, repeat: bool },
    ReleaseAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Feedback {
    pub frame: u32,
    pub expected: u16,
    pub received: u16,
    pub delay_ms: u16,
    pub kbps: u32,
}

impl Input {
    pub fn parse(b: &[u8]) -> Option<Self> {
        let u = |i: usize| Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]));
        Some(match *b.first()? {
            1 => Self::Move { x: u(1)?, y: u(3)? },
            2 => Self::Relative { dx: u(1)? as i16, dy: u(3)? as i16 },
            3 => Self::Button {
                button: *b.get(1)?,
                down: *b.get(2)? != 0,
                pos: if b.len() >= 7 { Some((u(3)?, u(5)?)) } else { None },
            },
            4 => Self::Wheel { dx: u(1)? as i16, dy: u(3)? as i16 },
            5 => Self::Key { code: u(1)?, down: *b.get(3)? != 0, repeat: b[3] == 2 },
            6 => Self::ReleaseAll,
            _ => return None,
        })
    }
}

impl Feedback {
    pub const TAG: u8 = 16;
    pub fn parse(b: &[u8]) -> Option<Self> {
        let b: &[u8; 15] = b.try_into().ok()?;
        (b[0] == Self::TAG).then(|| Self {
            frame: u32::from_be_bytes([b[1], b[2], b[3], b[4]]),
            expected: u16::from_be_bytes([b[5], b[6]]),
            received: u16::from_be_bytes([b[7], b[8]]),
            delay_ms: u16::from_be_bytes([b[9], b[10]]),
            kbps: u32::from_be_bytes([b[11], b[12], b[13], b[14]]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Voice;

    #[test]
    fn voice_is_read_with_care() {
        let v = Voice::parse(&[17, 0, 0, 1, 2, 2, 8, 9, 7]).unwrap();
        assert_eq!((v.seq, v.before, v.now), (258, Some(&[8, 9][..]), &[7][..]));
        assert!(Voice::parse(&[17, 0, 0, 0, 1, 0, 7]).unwrap().before.is_none());
        for bad in [&[][..], &[17, 0, 0, 0, 1], &[17, 0, 0, 0, 1, 0], &[17, 0, 0, 0, 1, 2, 8, 9], &[17, 0, 0, 0, 1, 9, 8], &[16, 0, 0, 0, 1, 0, 7]] {
            assert!(Voice::parse(bad).is_none(), "{bad:?}");
        }
    }
}
