//! The user and password of the relay's page, as they are in its config file. The client makes the
//! hash, so that nobody needs the relay's program for it; the relay checks it.

use anyhow::{Result, bail};
use ring::pbkdf2;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

pub const LENGTH: std::ops::RangeInclusive<usize> = 8..=256;
const KIND: &str = "pbkdf2-sha256";
const ROUNDS: u32 = 600_000;

/// `[login]` in the config file.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub user: String,
    /// As printed by `deskstream password`. The separators have no meaning in a shell, in TOML or to
    /// Docker Compose, which would replace a `$`.
    pub password: String,
}

#[derive(Clone)]
pub struct Hash {
    rounds: NonZeroU32,
    salt: Vec<u8>,
    hash: Vec<u8>,
}

impl Hash {
    pub fn parse(s: &str) -> Option<Self> {
        let [kind, rounds, salt, hash] = s.split(':').collect::<Vec<_>>().try_into().ok()?;
        let rounds = rounds.parse().ok().filter(|r| (100_000..=10_000_000).contains(r))?;
        let salt = crate::unb64(salt).filter(|s| s.len() >= 16)?;
        let hash = crate::unb64(hash).filter(|h| h.len() == 32)?;
        (kind == KIND).then_some(Self { rounds: NonZeroU32::new(rounds)?, salt, hash })
    }
    /// Takes a moment, on purpose.
    pub fn matches(&self, password: &str) -> bool {
        pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, self.rounds, &self.salt, password.as_bytes(), &self.hash).is_ok()
    }
}

impl Account {
    pub fn new(user: &str, password: &str) -> Result<Self> {
        if user.is_empty() {
            bail!("the user name is empty");
        }
        if !LENGTH.contains(&password.chars().count()) {
            bail!("a password has {} to {} characters", LENGTH.start(), LENGTH.end());
        }
        let salt = crate::random::<16>();
        let mut hash = [0; 32];
        pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, NonZeroU32::new(ROUNDS).unwrap(), &salt, password.as_bytes(), &mut hash);
        Ok(Self { user: user.into(), password: format!("{KIND}:{ROUNDS}:{}:{}", crate::b64(&salt), crate::b64(&hash)) })
    }

    /// Both empty is no login, which is what Docker Compose makes of settings left out.
    pub fn is_off(&self) -> bool {
        self.user.is_empty() && self.password.is_empty()
    }

    pub fn check(&self) -> Result<()> {
        if self.user.is_empty() {
            bail!("the user in [login] is empty");
        }
        if Hash::parse(&self.password).is_none() {
            bail!("the password in [login] must be the line that `deskstream password {}` prints on your computer, not the password itself", self.user);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_hash_is_kept() {
        assert!(Account::new("me", "1234567").is_err() && Account::new("", "12345678").is_err());
        let a = Account::new("me", "correct horse").unwrap();
        a.check().unwrap();
        assert!(!a.password.contains("horse") && !a.password.contains('$'));
        let h = Hash::parse(&a.password).unwrap();
        assert!(h.matches("correct horse") && !h.matches("wrong horse") && !h.matches(""));
        assert_ne!(Account::new("me", "correct horse").unwrap().password, a.password, "salted");
    }

    #[test]
    fn a_password_in_the_open_is_refused() {
        let check = |p: &str| Account { user: "me".into(), password: p.into() }.check();
        for bad in ["", "hunter22", "pbkdf2-sha256:600000:AAAA:AAAA", "pbkdf2-sha256:1:x:y"] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }
}
