//! The login of the page: one user and password, from the config file. A browser that has logged in
//! holds a signed token, so nothing about it is stored here.

use anyhow::{Context, Result};
use ring::hmac;
use std::{
    collections::HashMap,
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;
use wire::login::{Account, Hash};

const COOKIE: &str = "__Host-deskstream";
/// How long a browser stays logged in.
const LIFE: u64 = 30 * 86400;
/// Wrong passwords from one address before it has to wait, and for how long.
const TRIES: u32 = 10;
const WAIT: Duration = Duration::from_secs(15 * 60);

pub enum Outcome {
    /// Holds the `Set-Cookie` header.
    In(String),
    Wrong,
    Wait,
}

pub struct Login {
    user: String,
    hash: Hash,
    key: hmac::Key,
    tries: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    /// Checking a password keeps a processor busy, so strangers get only so much of that.
    busy: Semaphore,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(u64::MAX, |d| d.as_secs())
}

/// One IPv6 customer has at least a /64 to pick addresses from.
fn counted(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(a) => IpAddr::V6((a.to_bits() >> 64 << 64).into()),
        v4 => v4,
    }
}

impl Login {
    pub fn new(a: &Account, dir: &Path) -> Result<Arc<Self>> {
        // Not only the password, as others on this server may be able to read the config file.
        let path = dir.join("login-key");
        let secret = match std::fs::read_to_string(&path) {
            Ok(t) => wire::unb64_32(t.trim()).with_context(|| format!("{} is corrupt; delete it", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let new = wire::random::<32>();
                crate::store::write_private(&path, &wire::b64(&new))?;
                new
            }
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        // Changing the user or the password logs every browser out.
        let account = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &secret), format!("{}\0{}", a.user, a.password).as_bytes());
        Ok(Arc::new(Self {
            user: a.user.clone(),
            hash: Hash::parse(&a.password).context("bad password in [login]")?,
            key: hmac::Key::new(hmac::HMAC_SHA256, account.as_ref()),
            tries: Default::default(),
            busy: Semaphore::new(2),
        }))
    }

    fn token(&self, kind: &str, until: u64) -> String {
        let mac = hmac::sign(&self.key, format!("{kind}\0{until}").as_bytes());
        format!("{until}.{}", wire::b64(mac.as_ref()))
    }

    /// Until when this token is good.
    fn read(&self, kind: &str, token: &str) -> Option<u64> {
        let (until, mac) = token.split_once('.')?;
        let until: u64 = until.parse().ok()?;
        hmac::verify(&self.key, format!("{kind}\0{until}").as_bytes(), &wire::unb64(mac)?).ok()?;
        (now() < until).then_some(until)
    }

    /// Counts a try in advance, so that many at once cannot get past the limit.
    fn may_try(&self, ip: IpAddr) -> bool {
        let mut t = self.tries.lock().unwrap();
        t.retain(|_, (_, since)| since.elapsed() < WAIT);
        let (n, _) = t.entry(counted(ip)).or_insert((0, Instant::now()));
        *n += 1;
        *n <= TRIES
    }

    pub async fn log_in(self: &Arc<Self>, ip: IpAddr, user: &str, password: String) -> Result<Outcome> {
        if !self.may_try(ip) {
            return Ok(Outcome::Wait);
        }
        let _permit = self.busy.acquire().await?;
        let hash = self.hash.clone();
        // Also with a wrong user, so that the time taken does not tell which of the two was wrong.
        let right = tokio::task::spawn_blocking(move || hash.matches(&password)).await?;
        if !right || user != self.user {
            eprintln!("wrong login from {ip}");
            return Ok(Outcome::Wrong);
        }
        self.tries.lock().unwrap().remove(&counted(ip));
        Ok(Outcome::In(cookie(&self.token("cookie", now() + LIFE), LIFE)))
    }

    /// For the page of a browser that is logged in: what it shows on its connections, as WebTransport
    /// carries no cookies. It ends together with the cookie.
    pub fn ticket(&self, cookies: Option<&str>) -> Option<String> {
        let token = cookies?.split(';').filter_map(|c| c.trim().split_once('=')).find(|(k, _)| *k == COOKIE)?.1;
        Some(self.token("ticket", self.read("cookie", token)?))
    }

    pub fn accepts(&self, ticket: &str) -> bool {
        self.read("ticket", ticket).is_some()
    }
}

fn cookie(value: &str, secs: u64) -> String {
    format!("Set-Cookie: {COOKIE}={value}; Path=/; Max-Age={secs}; Secure; HttpOnly; SameSite=Strict\r\n")
}

pub fn log_out() -> String {
    cookie("", 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_right_login_gets_in() {
        let dir = std::env::temp_dir().join(format!("ds-login-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let a = Account::new("me", "correct horse").unwrap();
        let l = Login::new(&a, &dir).unwrap();
        let ip: IpAddr = "2001:db8::1".parse().unwrap();
        for (u, p) in [("me", "wrong horse"), ("you", "correct horse"), ("", "")] {
            assert!(matches!(l.log_in(ip, u, p.into()).await.unwrap(), Outcome::Wrong), "{u}");
        }
        let Outcome::In(set) = l.log_in(ip, "me", "correct horse".into()).await.unwrap() else { panic!("refused") };
        assert!(l.tries.lock().unwrap().is_empty());
        let sent = format!("a=b; {}", set.strip_prefix("Set-Cookie: ").unwrap().split(';').next().unwrap());
        let ticket = l.ticket(Some(&sent)).unwrap();
        assert!(l.accepts(&ticket));

        // Neither stands for the other, and none can be made longer.
        assert!(l.ticket(Some(&format!("{COOKIE}={ticket}"))).is_none() && !l.accepts(sent.split_once("deskstream=").unwrap().1));
        let (until, mac) = ticket.split_once('.').unwrap();
        assert!(!l.accepts(&format!("{}.{mac}", until.parse::<u64>().unwrap() + 1)));
        assert!(!l.accepts(&l.token("ticket", now() - 1)));
        for bad in ["", ".", "x.y", "99999999999.", "99999999999.AAAA"] {
            assert!(!l.accepts(bad), "{bad:?}");
        }
        assert!(l.ticket(None).is_none() && l.ticket(Some("a=b")).is_none());

        // A restart keeps browsers logged in; a new password, or the same one saved again, does not.
        assert!(Login::new(&a, &dir).unwrap().accepts(&ticket));
        assert!(!Login::new(&Account::new("me", "correct horse").unwrap(), &dir).unwrap().accepts(&ticket));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn guessing_has_to_wait() {
        let dir = std::env::temp_dir().join(format!("ds-login-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let l = Login::new(&Account::new("me", "correct horse").unwrap(), &dir).unwrap();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for i in 0..TRIES {
            assert!(l.may_try(ip(&format!("2001:db8::{i:x}"))));
        }
        assert!(!l.may_try(ip("2001:db8::ffff")), "the same network");
        assert!(l.may_try(ip("2001:db8:0:1::1")) && l.may_try(ip("192.0.2.1")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
