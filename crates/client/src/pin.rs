//! A PIN that owners enter in the browser on every visit, so that a paired browser alone does not
//! open this machine. This machine checks it, inside the encrypted connection.

use crate::config::write_private;
use anyhow::{Context, Result, bail};
use ring::pbkdf2;
use std::{
    io::{IsTerminal, stdin},
    num::NonZeroU32,
    path::{Path, PathBuf},
};

const LENGTH: std::ops::RangeInclusive<usize> = 6..=64;
/// Wrong tries in a row before a browser is no longer paired. This is what keeps a short PIN safe.
pub const TRIES: u32 = 10;
/// Slows down guessing for somebody who has a copy of the file.
const ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();

fn file(dir: &Path) -> PathBuf {
    dir.join("pin")
}

/// What is stored of the PIN, if there is one. A file that cannot be read is a PIN nobody knows.
pub fn stored(dir: &Path) -> Option<String> {
    match std::fs::read_to_string(file(dir)) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(String::new()),
    }
}

/// Takes a moment, on purpose.
pub fn matches(stored: &str, pin: &str) -> bool {
    let parts = || -> Option<(Vec<u8>, Vec<u8>)> {
        let (salt, hash) = stored.split_once(' ')?;
        Some((wire::unb64(salt)?, wire::unb64(hash).filter(|h| h.len() == 32)?))
    };
    parts().is_some_and(|(salt, hash)| pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, &salt, pin.as_bytes(), &hash).is_ok())
}

pub fn set(dir: &Path, pin: &str) -> Result<()> {
    if !LENGTH.contains(&pin.chars().count()) {
        bail!("a PIN has {} to {} digits, letters or other characters", LENGTH.start(), LENGTH.end());
    }
    let salt = wire::random::<16>();
    let mut hash = [0; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, &salt, pin.as_bytes(), &mut hash);
    write_private(&file(dir), format!("{} {}", wire::b64(&salt), wire::b64(&hash)).as_bytes())?;
    crate::trust::Trust::new(dir).reset_login_tries()
}

/// Not shown while typing, as somebody may be watching this very screen.
pub fn prompt(what: &str) -> Result<String> {
    if stdin().is_terminal() {
        let typed = rpassword::prompt_password(format!("{what}: "))?;
        if rpassword::prompt_password("Again: ")? != typed {
            bail!("the two are different; nothing was changed");
        }
        return Ok(typed);
    }
    let mut line = String::new();
    stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).into())
}

pub fn ask(dir: &Path) -> Result<()> {
    set(dir, &prompt("New PIN, at least 6 characters")?)?;
    println!("Saved. Browsers must enter it on their next visit. Guests are not asked.");
    Ok(())
}

pub fn remove(dir: &Path) -> Result<()> {
    if stored(dir).is_none() {
        bail!("no PIN is set");
    }
    std::fs::remove_file(file(dir)).context("cannot remove the PIN")?;
    println!("Removed. Browsers get in without one again.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_pin_matches() {
        let dir = std::env::temp_dir().join(format!("ds-pin-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(stored(&dir).is_none());
        assert!(set(&dir, "12345").is_err() && set(&dir, &"1".repeat(65)).is_err() && stored(&dir).is_none());
        set(&dir, "123456").unwrap();
        let s = stored(&dir).unwrap();
        assert!(matches(&s, "123456") && !matches(&s, "123457") && !matches(&s, "") && !s.contains("123456"));
        set(&dir, "123456").unwrap();
        assert_ne!(stored(&dir).unwrap(), s, "salted");
        for bad in ["", " ", "AAAA", "AAAA "] {
            assert!(!matches(bad, "") && !matches(bad, "123456"), "{bad:?}");
        }
        std::fs::remove_file(dir.join("pin")).unwrap();
        std::fs::create_dir(dir.join("pin")).unwrap();
        assert!(stored(&dir).is_some(), "unreadable means locked");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
