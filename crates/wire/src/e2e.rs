//! End-to-end encryption between viewer and host. The relay carries this but holds no keys.
//!
//! viewer -> host  { eph, id }
//! host -> viewer  { eph, id, sig }          sig = Ed25519 over "ds/host/v1" || T
//! viewer -> host  { sig, mac? }             sig = Ed25519 over "ds/viewer/v1" || T
//!                                           mac = HMAC(pairing secret, "ds/pair/v1" || T)
//! T    = SHA-256("ds/transcript/v1" || eph_v || eph_h || id_v || id_h)
//! keys = HKDF-SHA256(X25519(eph_v, eph_h), salt = T, info = label)
//!
//! Each side signs a transcript holding both fresh keys and both identities, so the relay can
//! neither substitute its own key nor replay an old handshake.

use anyhow::{Result, anyhow, bail};
use ring::{
    aead, agreement, digest, hkdf, hmac, pbkdf2,
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};

pub struct Identity(Ed25519KeyPair);

impl Identity {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self(Ed25519KeyPair::from_seed_unchecked(seed).expect("32-byte seed"))
    }
    pub fn public(&self) -> [u8; 32] {
        self.0.public_key().as_ref().try_into().unwrap()
    }
    pub fn sign(&self, label: &str, msg: &[u8]) -> Vec<u8> {
        self.0.sign(&[label.as_bytes(), msg].concat()).as_ref().to_vec()
    }
}

pub fn verify(key: &[u8; 32], label: &str, msg: &[u8], sig: &[u8]) -> bool {
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(&[label.as_bytes(), msg].concat(), sig)
        .is_ok()
}

/// What a device signs to prove itself to the relay. Binding the domain stops one relay from
/// passing a challenge on to another.
pub fn relay_challenge(domain: &str, role: &str, nonce: &[u8]) -> Vec<u8> {
    [domain.as_bytes(), b"\0", role.as_bytes(), b"\0", nonce].concat()
}
pub const RELAY_LABEL: &str = "ds/relay/v1";

/// Short form of a key for people to compare.
pub fn fingerprint(key: &[u8; 32]) -> String {
    let d = digest::digest(&digest::SHA256, key);
    let hex: String = d.as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect();
    [&hex[..4], &hex[4..8], &hex[8..12], &hex[12..]].join("-")
}

/// Public name of a pairing secret, safe to show the relay.
pub fn pair_id(secret: &[u8]) -> String {
    let d = digest::digest(&digest::SHA256, &[b"ds/pair-id/v1", secret].concat());
    crate::b64(&d.as_ref()[..16])
}

const CODE_LEN: usize = 8;
/// Makes each guess at a code expensive. Must match web/wire.js.
const CODE_ROUNDS: std::num::NonZeroU32 = std::num::NonZeroU32::new(600_000).unwrap();

/// A pairing code short enough to type, without letters and digits that look alike.
pub fn new_code() -> String {
    const A: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let raw: String = crate::random::<CODE_LEN>().iter().map(|b| A[(b & 31) as usize] as char).collect();
    format!("{}-{}", &raw[..4], &raw[4..])
}

/// The pairing secret behind a code. A code has only 40 bits and the relay sees `pair_id`, so the
/// slow derivation is what keeps the relay from finding the code before it expires.
pub fn code_secret(code: &str) -> [u8; 16] {
    let clean: String = code.chars().filter(char::is_ascii_alphanumeric).collect();
    let mut out = [0; 16];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, CODE_ROUNDS, b"ds/code/v1", clean.to_ascii_uppercase().as_bytes(), &mut out);
    out
}

/// Shows a browser that has only a code that this name and key come from the machine that made
/// it, and not from the relay that passes them on.
pub fn host_proof(secret: &[u8], name: &str, key: &[u8; 32]) -> String {
    let msg = [b"ds/pair-host/v1".as_slice(), key, name.as_bytes()].concat();
    crate::b64(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), &msg).as_ref())
}

#[derive(Serialize, Deserialize)]
pub struct Hello {
    pub eph: String,
    pub id: String,
}
#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub eph: String,
    pub id: String,
    pub sig: String,
}
#[derive(Serialize, Deserialize)]
pub struct Finish {
    pub sig: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
}

fn transcript(ev: &[u8; 32], eh: &[u8; 32], iv: &[u8; 32], ih: &[u8; 32]) -> [u8; 32] {
    let all = [b"ds/transcript/v1".as_slice(), ev, eh, iv, ih].concat();
    digest::digest(&digest::SHA256, &all).as_ref().try_into().unwrap()
}

/// AES-256-GCM with a 32-bit prefix and 64-bit counter as nonce. Callers never reuse a counter.
pub struct Key(aead::LessSafeKey);

impl Key {
    pub fn new(k: &[u8; 32]) -> Self {
        Self(aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, k).unwrap()))
    }
    fn nonce(kind: u8, n: u64) -> aead::Nonce {
        let mut b = [0; 12];
        b[0] = kind;
        b[4..].copy_from_slice(&n.to_be_bytes());
        aead::Nonce::assume_unique_for_key(b)
    }
    /// Encrypts `buf[from..]` in place and appends the tag.
    pub fn seal(&self, kind: u8, n: u64, aad: &[u8], buf: &mut Vec<u8>, from: usize) {
        let tag = self
            .0
            .seal_in_place_separate_tag(Self::nonce(kind, n), aead::Aad::from(aad), &mut buf[from..])
            .expect("frame size is bounded");
        buf.extend(tag.as_ref());
    }
    pub fn open<'a>(&self, kind: u8, n: u64, aad: &[u8], buf: &'a mut [u8]) -> Result<&'a mut [u8]> {
        self.0
            .open_in_place(Self::nonce(kind, n), aead::Aad::from(aad), buf)
            .map_err(|_| anyhow!("decryption failed"))
    }
}
pub const TAG: usize = 16;

pub struct SessionKeys {
    pub v2h: Key,
    pub h2v: Key,
    pub v2h_dgram: Key,
}

struct L32;
impl hkdf::KeyType for L32 {
    fn len(&self) -> usize {
        32
    }
}

fn derive(shared: &[u8], t: &[u8; 32]) -> SessionKeys {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, t).extract(shared);
    let key = |label: &str| {
        let mut k = [0; 32];
        prk.expand(&[label.as_bytes()], L32).unwrap().fill(&mut k).unwrap();
        Key::new(&k)
    };
    SessionKeys { v2h: key("ds/v2h"), h2v: key("ds/h2v"), v2h_dgram: key("ds/v2h-dgram") }
}

fn ephemeral() -> (agreement::EphemeralPrivateKey, [u8; 32]) {
    let sk = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &SystemRandom::new()).unwrap();
    let pk = sk.compute_public_key().unwrap().as_ref().try_into().unwrap();
    (sk, pk)
}

fn agree(sk: agreement::EphemeralPrivateKey, peer: &[u8; 32], t: &[u8; 32]) -> Result<SessionKeys> {
    agreement::agree_ephemeral(sk, &agreement::UnparsedPublicKey::new(&agreement::X25519, peer), |s| derive(s, t))
        .map_err(|_| anyhow!("bad ephemeral key"))
}

fn k32(s: &str) -> Result<[u8; 32]> {
    crate::unb64_32(s).ok_or_else(|| anyhow!("bad key encoding"))
}

/// Host side, waiting for the viewer's proof.
pub struct HostPending {
    keys: SessionKeys,
    t: [u8; 32],
    pub viewer: [u8; 32],
}

pub fn host_reply(id: &Identity, h: &Hello) -> Result<(HostPending, Reply)> {
    let (ev, iv) = (k32(&h.eph)?, k32(&h.id)?);
    let (sk, eh) = ephemeral();
    let t = transcript(&ev, &eh, &iv, &id.public());
    let sig = id.sign("ds/host/v1", &t);
    let reply = Reply { eph: crate::b64(&eh), id: crate::b64(&id.public()), sig: crate::b64(&sig) };
    Ok((HostPending { keys: agree(sk, &ev, &t)?, t, viewer: iv }, reply))
}

impl HostPending {
    /// `trusted` says whether the viewer's key is already known. Otherwise one of `secrets` must
    /// verify; the index of the one that did is returned so it can be used up.
    pub fn finish(self, f: &Finish, trusted: bool, secrets: &[Vec<u8>]) -> Result<(SessionKeys, Option<usize>)> {
        let sig = crate::unb64(&f.sig).unwrap_or_default();
        if !verify(&self.viewer, "ds/viewer/v1", &self.t, &sig) {
            bail!("viewer signature is invalid");
        }
        if trusted {
            return Ok((self.keys, None));
        }
        let mac = f.mac.as_deref().and_then(crate::unb64).unwrap_or_default();
        let msg = [b"ds/pair/v1".as_slice(), &self.t].concat();
        for (i, s) in secrets.iter().enumerate() {
            if hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, s), &msg, &mac).is_ok() {
                return Ok((self.keys, Some(i)));
            }
        }
        bail!("viewer {} is not trusted by this machine", fingerprint(&self.viewer))
    }
}

/// Viewer side. The browser does this in JavaScript; the Rust version serves tests and tools.
pub struct ViewerPending {
    sk: agreement::EphemeralPrivateKey,
    eph: [u8; 32],
}

pub fn viewer_hello(id: &Identity) -> (ViewerPending, Hello) {
    let (sk, eph) = ephemeral();
    (ViewerPending { sk, eph }, Hello { eph: crate::b64(&eph), id: crate::b64(&id.public()) })
}

impl ViewerPending {
    pub fn finish(self, id: &Identity, host: &[u8; 32], r: &Reply, secret: Option<&[u8]>) -> Result<(SessionKeys, Finish)> {
        if &k32(&r.id)? != host {
            bail!("this machine has a new identity; pair with it again");
        }
        let eh = k32(&r.eph)?;
        let t = transcript(&self.eph, &eh, &id.public(), host);
        if !verify(host, "ds/host/v1", &t, &crate::unb64(&r.sig).unwrap_or_default()) {
            bail!("host signature is invalid");
        }
        let mac = secret.map(|s| {
            let msg = [b"ds/pair/v1".as_slice(), &t].concat();
            crate::b64(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, s), &msg).as_ref())
        });
        let sig = crate::b64(&id.sign("ds/viewer/v1", &t));
        Ok((agree(self.sk, &eh, &t)?, Finish { sig, mac }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (Identity, Identity) {
        (Identity::from_seed(&[1; 32]), Identity::from_seed(&[2; 32]))
    }

    #[test]
    fn trusted_viewer_gets_matching_keys() {
        let (h, v) = ids();
        let (vp, hello) = viewer_hello(&v);
        let (hp, reply) = host_reply(&h, &hello).unwrap();
        let (vk, fin) = vp.finish(&v, &h.public(), &reply, None).unwrap();
        let (hk, used) = hp.finish(&fin, true, &[]).unwrap();
        assert_eq!(used, None);
        let mut buf = b"xxhello".to_vec();
        vk.v2h.seal(0, 7, b"aad", &mut buf, 2);
        assert_eq!(hk.v2h.open(0, 7, b"aad", &mut buf[2..].to_vec()).unwrap(), b"hello");
        assert!(hk.v2h.open(0, 8, b"aad", &mut buf[2..].to_vec()).is_err());
        assert!(hk.v2h.open(0, 7, b"bad", &mut buf[2..].to_vec()).is_err());
        assert!(hk.h2v.open(0, 7, b"aad", &mut buf[2..].to_vec()).is_err());
    }

    #[test]
    fn unknown_viewer_needs_the_pairing_secret() {
        let (h, v) = ids();
        let good = vec![b"other".to_vec(), b"secret".to_vec()];
        for (secret, ok) in [(None, false), (Some(b"wrong!".as_slice()), false), (Some(b"secret"), true)] {
            let (vp, hello) = viewer_hello(&v);
            let (hp, reply) = host_reply(&h, &hello).unwrap();
            let (_, fin) = vp.finish(&v, &h.public(), &reply, secret).unwrap();
            let r = hp.finish(&fin, false, &good);
            assert_eq!(r.is_ok(), ok);
            if ok {
                assert_eq!(r.unwrap().1, Some(1));
            }
        }
    }

    #[test]
    fn codes() {
        let c = new_code();
        assert!(c.len() == 9 && c != new_code());
        assert_eq!(code_secret("ABCD-2345"), code_secret("abcd 2345"));
        assert_ne!(code_secret("ABCD-2345"), code_secret("ABCD-2346"));
        let p = host_proof(b"s", "desk", &[1; 32]);
        assert!(p != host_proof(b"s", "desk", &[2; 32]) && p != host_proof(b"s", "desl", &[1; 32]) && p != host_proof(b"t", "desk", &[1; 32]));
    }

    #[test]
    fn relay_cannot_stand_in_the_middle() {
        let (h, v) = ids();
        let evil = Identity::from_seed(&[9; 32]);
        // the relay answers with its own identity
        let (vp, hello) = viewer_hello(&v);
        let (_, reply) = host_reply(&evil, &hello).unwrap();
        assert!(vp.finish(&v, &h.public(), &reply, None).is_err());
        // the relay claims the host's identity but cannot sign for it
        let (vp, hello) = viewer_hello(&v);
        let (_, mut reply) = host_reply(&evil, &hello).unwrap();
        reply.id = crate::b64(&h.public());
        assert!(vp.finish(&v, &h.public(), &reply, None).is_err());
        // the relay swaps the viewer's ephemeral key for its own
        let (vp, hello) = viewer_hello(&v);
        let (_, evil_hello) = viewer_hello(&evil);
        let (_, reply) = host_reply(&h, &Hello { eph: evil_hello.eph, id: hello.id }).unwrap();
        assert!(vp.finish(&v, &h.public(), &reply, None).is_err());
        // the relay claims a trusted viewer's identity but cannot sign for it
        let (vp, _) = viewer_hello(&evil);
        let hello = Hello { eph: crate::b64(&vp.eph), id: crate::b64(&v.public()) };
        let (hp, _) = host_reply(&h, &hello).unwrap();
        assert_eq!(hp.viewer, v.public());
        let sig = crate::b64(&evil.sign("ds/viewer/v1", &hp.t));
        assert!(hp.finish(&Finish { sig, mac: None }, true, &[]).is_err());
    }
}
