//! Browsers this machine lets in, and pairing codes waiting to be used. Files, so that the
//! `pair` and `unpair` commands reach a running `share`.

use crate::{config::{keep_private, write_private}, pin::TRIES};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

pub const OFFER_SECS: u64 = 300;

/// What a browser may do. Guests only watch, and only while an owner shares with them.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Also every browser paired before there were guests.
    #[default]
    Owner,
    Guest,
}

pub struct Offer {
    pub secret: Vec<u8>,
    /// Seconds it still works.
    pub left: u64,
    pub role: Role,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Viewer {
    key: String,
    pub added: u64,
    #[serde(default)]
    pub role: Role,
    /// PINs tried since the last right one.
    #[serde(default)]
    tries: u32,
}

impl Viewer {
    pub fn key(&self) -> [u8; 32] {
        wire::unb64_32(&self.key).unwrap_or_default()
    }
}

pub struct Trust {
    dir: PathBuf,
}

static LOCK: Mutex<()> = Mutex::new(());

/// Lets go by itself.
struct Held(#[allow(dead_code)] MutexGuard<'static, ()>, #[allow(dead_code)] Option<std::fs::File>);

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn ago(t: u64) -> String {
    match now().saturating_sub(t) {
        s if s < 120 => "just now".into(),
        s if s < 7200 => format!("{} minutes ago", s / 60),
        s if s < 172_800 => format!("{} hours ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}

impl Trust {
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.into() }
    }

    /// Nobody else changes the files meanwhile, in this program or another. Some disks cannot do
    /// that, and then it goes without.
    fn lock(&self) -> Held {
        let here = LOCK.lock().unwrap();
        let f = std::fs::File::options().write(true).create(true).truncate(false).open(self.dir.join("viewers.lock")).ok();
        Held(here, f.filter(|f| f.lock().is_ok()))
    }

    fn file(&self) -> PathBuf {
        self.dir.join("viewers.json")
    }

    /// An unreadable file means nobody is trusted.
    pub fn all(&self) -> Vec<Viewer> {
        self.read().unwrap_or_default()
    }

    /// For what writes the list again: what cannot be read must not be written over.
    pub fn read(&self) -> Result<Vec<Viewer>> {
        let f = self.file();
        match std::fs::read(&f) {
            Ok(t) => serde_json::from_slice(&t).with_context(|| format!("{} is damaged. Put back a copy of it, or delete it and pair every browser again", f.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", f.display())),
        }
    }

    pub fn role(&self, key: &[u8; 32]) -> Option<Role> {
        self.all().iter().find(|v| wire::unb64_32(&v.key).as_ref() == Some(key)).map(|v| v.role)
    }

    pub fn guests(&self) -> Vec<Viewer> {
        self.all().into_iter().filter(|v| v.role == Role::Guest).collect()
    }

    pub fn add(&self, key: &[u8; 32], role: Role) -> Result<()> {
        let _g = self.lock();
        let mut all = self.read()?;
        all.retain(|v| v.key() != *key);
        all.push(Viewer { key: wire::b64(key), added: now(), role, tries: 0 });
        keep_private(&self.file(), &serde_json::to_vec_pretty(&all)?)
    }

    pub fn remove(&self, fingerprint: &str) -> Result<bool> {
        let _g = self.lock();
        let mut all = self.read()?;
        let n = all.len();
        all.retain(|v| wire::e2e::fingerprint(&v.key()) != fingerprint);
        keep_private(&self.file(), &serde_json::to_vec_pretty(&all)?)?;
        Ok(all.len() < n)
    }

    fn edit_tries(&self, key: &[u8; 32], f: impl FnOnce(u32) -> u32) -> Result<Option<u32>> {
        let _g = self.lock();
        let mut all = self.read()?;
        let Some(v) = all.iter_mut().find(|v| v.key() == *key) else { return Ok(None) };
        let before = v.tries;
        v.tries = f(before);
        if v.tries != before {
            keep_private(&self.file(), &serde_json::to_vec_pretty(&all)?)?;
        }
        Ok(Some(before))
    }

    /// PINs this browser may still try.
    pub fn tries_left(&self, key: &[u8; 32]) -> Result<u32> {
        Ok(self.edit_tries(key, |n| n)?.map_or(0, |n| TRIES.saturating_sub(n)))
    }

    /// Counts a try before it is checked, so that many at once gain nothing. `false`: none was left.
    pub fn take_try(&self, key: &[u8; 32]) -> Result<bool> {
        Ok(self.edit_tries(key, |n| n.saturating_add(1).min(TRIES))?.is_some_and(|n| n < TRIES))
    }

    pub fn reset_tries(&self, key: &[u8; 32]) -> Result<()> {
        self.edit_tries(key, |_| 0).map(drop)
    }

    fn login_tries(&self) -> PathBuf {
        self.dir.join("login-tries")
    }

    /// PINs that browsers may still try that are not paired and only logged in to the relay's page.
    /// Counted for all together: whoever has the login, or the relay, can make up new browsers. An
    /// unreadable file means none.
    pub fn login_tries_left(&self) -> u32 {
        match std::fs::read_to_string(self.login_tries()) {
            Ok(t) => TRIES.saturating_sub(t.trim().parse().unwrap_or(TRIES)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => TRIES,
            Err(_) => 0,
        }
    }

    /// Like `take_try`.
    pub fn take_login_try(&self) -> Result<bool> {
        let _g = self.lock();
        let left = self.login_tries_left();
        if left > 0 {
            write_private(&self.login_tries(), (TRIES - left + 1).to_string().as_bytes())?;
        }
        Ok(left > 0)
    }

    pub fn reset_login_tries(&self) -> Result<()> {
        let _g = self.lock();
        match std::fs::remove_file(self.login_tries()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Takes back one guest's access. `None` when no guest has this fingerprint.
    pub fn remove_guest(&self, fingerprint: &str) -> Result<Option<[u8; 32]>> {
        let key = self.guests().iter().map(Viewer::key).find(|k| wire::e2e::fingerprint(k) == fingerprint);
        if key.is_some() {
            self.remove(fingerprint)?;
        }
        Ok(key)
    }

    /// Takes back the access of all guests and their unused links. Returns their keys and the
    /// public names of the links.
    pub fn end_guests(&self) -> Result<(Vec<[u8; 32]>, Vec<String>)> {
        let mut links = vec![];
        for o in self.offers().into_iter().filter(|o| o.role == Role::Guest) {
            self.redeem(&o.secret);
            links.push(wire::e2e::pair_id(&o.secret));
        }
        let _g = self.lock();
        let (guests, owners): (Vec<_>, Vec<_>) = self.read()?.into_iter().partition(|v| v.role == Role::Guest);
        if !guests.is_empty() {
            keep_private(&self.file(), &serde_json::to_vec_pretty(&owners)?)?;
        }
        Ok((guests.iter().map(Viewer::key).collect(), links))
    }

    /// Whether an owner is sharing with guests, for commands in another process.
    pub fn sharing(&self) -> bool {
        self.dir.join("sharing").exists()
    }

    /// The relay through which that is.
    pub fn sharing_at(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("sharing")).ok()
    }

    pub fn set_sharing(&self, at: Option<&str>) {
        let f = self.dir.join("sharing");
        let r = if let Some(url) = at { write_private(&f, url.as_bytes()) } else { std::fs::remove_file(&f).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e.into()) }) };
        if let Err(e) = r {
            eprintln!("cannot update {}: {e:#}", f.display());
        }
    }

    /// Makes the secret for a link that lets one guest in.
    pub fn invite(&self) -> Result<[u8; 16]> {
        let secret = wire::random();
        self.save_offer(&secret, " guest")?;
        Ok(secret)
    }

    /// Makes a code to type, and the secret behind it for a link.
    pub fn offer(&self) -> Result<(String, [u8; 16])> {
        let code = wire::e2e::new_code();
        let secret = wire::e2e::code_secret(&code);
        self.save_offer(&secret, "")?;
        Ok((code, secret))
    }

    fn save_offer(&self, secret: &[u8], suffix: &str) -> Result<()> {
        let dir = self.dir.join("pairing");
        std::fs::create_dir_all(&dir)?;
        write_private(&dir.join(wire::e2e::pair_id(secret)), format!("{} {}{suffix}", now() + OFFER_SECS, wire::b64(secret)).as_bytes())
    }

    pub fn offered(&self, secret: &[u8]) -> bool {
        self.dir.join("pairing").join(wire::e2e::pair_id(secret)).exists()
    }

    /// Links that still work. Removes the rest.
    pub fn offers(&self) -> Vec<Offer> {
        let Ok(d) = std::fs::read_dir(self.dir.join("pairing")) else { return vec![] };
        d.flatten()
            .filter(|f| f.path().extension().is_none())
            .filter_map(|f| {
                let t = std::fs::read_to_string(f.path()).ok()?;
                let (until, secret) = t.split_once(' ')?;
                let left = until.parse::<u64>().ok()?.saturating_sub(now());
                if left == 0 {
                    let _ = std::fs::remove_file(f.path());
                    return None;
                }
                let (secret, role) = match secret.split_once(' ') {
                    None => (secret, Role::Owner),
                    Some((s, "guest")) => (s, Role::Guest),
                    Some(_) => return None,
                };
                Some(Offer { secret: wire::unb64(secret)?, left, role })
            })
            .collect()
    }

    /// Uses up a link. Only the caller that gets `true` may act on it.
    pub fn redeem(&self, secret: &[u8]) -> bool {
        std::fs::remove_file(self.dir.join("pairing").join(wire::e2e::pair_id(secret))).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_work_once() {
        let dir = std::env::temp_dir().join(format!("ds-trust-{}", wire::b64(&wire::random::<6>())));
        let t = Trust::new(&dir);
        let (code, s) = t.offer().unwrap();
        assert_eq!(wire::e2e::code_secret(&code), s);
        assert_eq!(t.offers().len(), 1);
        assert!(t.offered(&s) && t.redeem(&s) && !t.redeem(&s) && !t.offered(&s));
        let (_, s) = t.offer().unwrap();
        std::fs::write(dir.join("pairing").join(wire::e2e::pair_id(&s)), format!("1 {}", wire::b64(&s))).unwrap();
        assert!(t.offers().is_empty() && !t.offered(&s));
        t.add(&[5; 32], Role::Owner).unwrap();
        t.add(&[5; 32], Role::Owner).unwrap();
        assert!(t.all().len() == 1 && t.role(&[5; 32]) == Some(Role::Owner) && t.role(&[6; 32]).is_none());
        assert!(t.remove(&wire::e2e::fingerprint(&[5; 32])).unwrap() && t.role(&[5; 32]).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_list_that_cannot_be_read_is_kept() {
        let dir = std::env::temp_dir().join(format!("ds-kept-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let t = Trust::new(&dir);
        t.add(&[1; 32], Role::Owner).unwrap();
        let half = &std::fs::read(t.file()).unwrap()[..20];
        std::fs::write(t.file(), half).unwrap();
        assert!(t.all().is_empty() && t.role(&[1; 32]).is_none(), "nobody is trusted");
        assert!(t.add(&[2; 32], Role::Owner).is_err() && t.remove("x").is_err() && t.take_try(&[1; 32]).is_err() && t.end_guests().is_err());
        assert_eq!(std::fs::read(t.file()).unwrap(), half);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// As `deskstream unpair` several times at once. Here each has files of its own, as programs do.
    #[test]
    fn several_programs_lose_nothing() {
        let dir = std::env::temp_dir().join(format!("ds-many-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let t = Trust::new(&dir);
        for n in 0..40 {
            t.add(&[n; 32], Role::Owner).unwrap();
        }
        // The lock within this program would hide what the one on the file is for.
        let alone = |n: u8| {
            let f = std::fs::File::options().write(true).open(dir.join("viewers.lock")).unwrap();
            f.lock().unwrap();
            let mut all = t.all();
            all.retain(|v| v.key() != [n; 32]);
            keep_private(&t.file(), &serde_json::to_vec(&all).unwrap()).unwrap();
        };
        std::thread::scope(|s| {
            for from in [0, 10, 20] {
                s.spawn(move || (from..from + 10).for_each(alone));
            }
            s.spawn(|| (30..40).for_each(|n| assert!(t.remove(&wire::e2e::fingerprint(&[n; 32])).unwrap())));
        });
        assert!(t.all().is_empty(), "{} are left", t.all().len());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tries_run_out() {
        let dir = std::env::temp_dir().join(format!("ds-tries-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let t = Trust::new(&dir);
        assert!(!t.take_try(&[1; 32]).unwrap(), "not paired");
        t.add(&[1; 32], Role::Owner).unwrap();
        assert!(t.take_try(&[1; 32]).unwrap());
        assert_eq!(Trust::new(&dir).tries_left(&[1; 32]).unwrap(), TRIES - 1, "kept over a restart");
        t.reset_tries(&[1; 32]).unwrap();
        assert_eq!((0..TRIES + 5).filter(|_| t.take_try(&[1; 32]).unwrap()).count() as u32, TRIES);
        assert_eq!(t.tries_left(&[1; 32]).unwrap(), 0);
        t.add(&[1; 32], Role::Owner).unwrap();
        assert_eq!(t.tries_left(&[1; 32]).unwrap(), TRIES, "pairing again starts over");

        assert_eq!((0..TRIES + 5).filter(|_| t.take_login_try().unwrap()).count() as u32, TRIES);
        assert!(Trust::new(&dir).login_tries_left() == 0 && t.tries_left(&[1; 32]).unwrap() == TRIES);
        t.reset_login_tries().unwrap();
        t.reset_login_tries().unwrap();
        assert_eq!(t.login_tries_left(), TRIES);
        std::fs::write(dir.join("login-tries"), "x").unwrap();
        assert_eq!(t.login_tries_left(), 0, "corrupt");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn guests_go_and_owners_stay() {
        let dir = std::env::temp_dir().join(format!("ds-guests-{}", wire::b64(&wire::random::<6>())));
        let t = Trust::new(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Written before there were roles.
        std::fs::write(dir.join("viewers.json"), format!(r#"[{{"key":"{}","added":1}}]"#, wire::b64(&[1; 32]))).unwrap();
        assert_eq!(t.role(&[1; 32]), Some(Role::Owner));
        t.add(&[2; 32], Role::Guest).unwrap();
        t.add(&[3; 32], Role::Guest).unwrap();
        let fp = |n| wire::e2e::fingerprint(&[n; 32]);
        assert_eq!(t.remove_guest(&fp(1)).unwrap(), None);
        assert_eq!(t.remove_guest(&fp(2)).unwrap(), Some([2; 32]));
        assert_eq!(t.role(&[2; 32]), None);

        let (_, owner_link) = t.offer().unwrap();
        let link = t.invite().unwrap();
        assert!(t.offers().iter().all(|o| (o.role == Role::Guest) == (o.secret == link)));
        let (keys, links) = t.end_guests().unwrap();
        assert_eq!((keys, links), (vec![[3; 32]], vec![wire::e2e::pair_id(&link)]));
        assert!(t.guests().is_empty() && t.role(&[1; 32]) == Some(Role::Owner));
        assert!(!t.redeem(&link) && t.offered(&owner_link));

        t.set_sharing(Some("https://a.example"));
        assert!(t.sharing() && t.sharing_at().as_deref() == Some("https://a.example"));
        t.set_sharing(None);
        t.set_sharing(None);
        assert!(!t.sharing());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
