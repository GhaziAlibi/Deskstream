//! Registered machines and one-time codes, kept as small files in the state directory so that
//! `enroll` and `remove` work while the relay is running.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const CODE_LIFE: Duration = Duration::from_secs(600);
/// Stands for the name in a code for `join`, where the machine brings its own. No machine can be called this.
const ANY: &str = "*";

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Device {
    pub key: String,
    /// Keys allowed to open this machine. The machine itself decides and checks again.
    #[serde(default)]
    pub viewers: Vec<String>,
    /// It lets in browsers that have logged in to the page. The machine itself checks this too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login_opens: bool,
}

type Devices = BTreeMap<String, Device>;

pub struct Store {
    dir: PathBuf,
    lock: Mutex<()>,
}

pub fn valid_name(n: &str) -> bool {
    (1..=32).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn code_file(dir: &Path, code: &str) -> PathBuf {
    let clean: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let h = ring::digest::digest(&ring::digest::SHA256, clean.to_ascii_uppercase().as_bytes());
    dir.join("codes").join(wire::b64(h.as_ref()))
}

/// Replaces a file, or leaves it as it was, also when the disk is full or the power goes.
pub fn write_private(path: &Path, data: impl AsRef<[u8]>) -> Result<()> {
    // A name of its own, as a command may write at the same time as the relay.
    let tmp = path.with_extension(format!("{}.tmp", u64::from_le_bytes(wire::random())));
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&tmp)?;
        f.write_all(data.as_ref())?;
        f.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, chown};
            // Commands are often run as root while the relay runs as its own user.
            if let Some(m) = path.parent().and_then(|p| std::fs::metadata(p).ok()) {
                let _ = chown(&tmp, Some(m.uid()), Some(m.gid()));
            }
        }
        std::fs::rename(&tmp, path)
    };
    write().inspect_err(|_| drop(std::fs::remove_file(&tmp))).with_context(|| format!("cannot write {}", path.display()))
}

impl Store {
    pub fn new(dir: &Path) -> Result<Self> {
        let codes = dir.join("codes");
        std::fs::create_dir_all(&codes).with_context(|| format!("cannot create {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            if let Ok(m) = std::fs::metadata(dir) {
                let _ = chown(&codes, Some(m.uid()), Some(m.gid()));
            }
        }
        Ok(Self { dir: dir.into(), lock: Mutex::new(()) })
    }

    pub fn all(&self) -> Result<Devices> {
        match std::fs::read_to_string(self.dir.join("devices.json")) {
            Ok(t) => serde_json::from_str(&t).with_context(|| {
                let file = self.dir.join("devices.json");
                format!("{} is damaged. Put back a copy of it, or delete it and let every computer join again", file.display())
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Devices::new()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", self.dir.join("devices.json").display())),
        }
    }

    fn edit<T>(&self, f: impl FnOnce(&mut Devices) -> T) -> Result<T> {
        let _g = self.lock.lock().unwrap();
        // And against commands, which are programs of their own. Let go when it is closed.
        #[cfg(unix)]
        let _dir = {
            let d = std::fs::File::open(&self.dir)?;
            d.lock()?;
            d
        };
        let mut d = self.all()?;
        let r = f(&mut d);
        write_private(&self.dir.join("devices.json"), serde_json::to_string_pretty(&d)?)?;
        Ok(r)
    }

    pub fn remove(&self, name: &str) -> Result<bool> {
        self.edit(|d| d.remove(name).is_some())
    }

    pub fn new_code(&self, name: &str) -> Result<String> {
        if !valid_name(name) {
            bail!("names use a-z, 0-9 and '-', up to 32 characters");
        }
        self.write_code(name)
    }

    /// A code with which one machine may `join`, whatever its name.
    pub fn new_join_code(&self) -> Result<String> {
        self.forget_old_codes();
        self.write_code(ANY)
    }

    /// Every visit to the page for it makes a code, and most are never used.
    fn forget_old_codes(&self) {
        for f in std::fs::read_dir(self.dir.join("codes")).into_iter().flatten().flatten() {
            let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > CODE_LIFE));
            if old {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    fn write_code(&self, name: &str) -> Result<String> {
        // 12 symbols from 32 = 60 bits
        const A: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let raw: String = wire::random::<12>().iter().map(|b| A[(b & 31) as usize] as char).collect();
        let until = (SystemTime::now() + CODE_LIFE).duration_since(UNIX_EPOCH)?.as_secs();
        write_private(&code_file(&self.dir, &raw), format!("{until} {name}"))?;
        Ok([&raw[..4], &raw[4..8], &raw[8..]].join("-"))
    }

    /// Uses up a code and returns the name it was made for.
    fn take_code(&self, code: &str) -> Result<String> {
        let path = code_file(&self.dir, code);
        // Renaming first means two simultaneous attempts cannot both win.
        let used = path.with_extension("used");
        std::fs::rename(&path, &used).ok().context("this code is wrong or was already used")?;
        let text = std::fs::read_to_string(&used)?;
        let _ = std::fs::remove_file(&used);
        let (until, name) = text.split_once(' ').context("corrupt code file")?;
        if SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() > until.parse()? {
            bail!("this code has expired");
        }
        Ok(name.into())
    }

    /// Uses up a code and registers `key` under the name it was made for.
    pub fn redeem(&self, code: &str, key: &str) -> Result<String> {
        let name = self.take_code(code)?;
        if name == ANY {
            bail!("this code is for `deskstream join`");
        }
        self.edit(|d| {
            // A new key means a reinstalled machine: old pairings no longer apply.
            d.insert(name.clone(), Device { key: key.into(), ..Default::default() });
        })?;
        Ok(name)
    }

    /// Lets new machines join without a code for a while.
    pub fn open_joining(&self) -> Result<()> {
        let until = (SystemTime::now() + CODE_LIFE).duration_since(UNIX_EPOCH)?.as_secs();
        write_private(&self.dir.join("join-until"), until.to_string())
    }

    fn joining_open(&self) -> bool {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(u64::MAX, |d| d.as_secs());
        std::fs::read_to_string(self.dir.join("join-until")).ok().and_then(|t| t.trim().parse::<u64>().ok()).is_some_and(|t| now < t)
    }

    /// Registers a machine under the name it asks for, or a similar one if that is taken. A machine
    /// that is already known keeps its name and may come back at any time. Others need a code from
    /// `new_join_code`, except for a while after `open_joining`.
    pub fn join(&self, wanted: &str, key: &str, code: Option<&str>) -> Result<String> {
        if let Some(name) = self.host_named_by_key(key) {
            return Ok(name);
        }
        if !self.joining_open() {
            let Some(code) = code else {
                bail!("the server is not accepting new computers right now. On the server, run: deskstream-server allow. With Docker: docker exec deskstream deskstream-server allow");
            };
            if self.take_code(code)? != ANY {
                bail!("this code is for `deskstream enroll`");
            }
        }
        let base = if valid_name(wanted) { &wanted[..wanted.len().min(28)] } else { "pc" };
        self.edit(|d| {
            let name = (1..).map(|n| if n == 1 { base.to_string() } else { format!("{base}-{n}") }).find(|n| !d.contains_key(n)).unwrap();
            d.insert(name.clone(), Device { key: key.into(), ..Default::default() });
            name
        })
    }

    pub fn host_named_by_key(&self, key: &str) -> Option<String> {
        self.all().ok()?.into_iter().find(|(_, d)| d.key == key).map(|(n, _)| n)
    }

    /// Whether this key belongs to an enrolled machine or a paired browser.
    pub fn knows(&self, key: &str) -> bool {
        self.all().is_ok_and(|d| d.values().any(|d| d.key == key || d.viewers.iter().any(|k| k == key)))
    }

    pub fn may_view(&self, host: &str, key: &str) -> bool {
        self.all().is_ok_and(|d| d.get(host).is_some_and(|d| d.viewers.iter().any(|k| k == key)))
    }

    pub fn login_opens(&self, host: &str) -> bool {
        self.all().is_ok_and(|d| d.get(host).is_some_and(|d| d.login_opens))
    }

    pub fn set_login_opens(&self, host: &str, on: bool) -> Result<()> {
        if self.login_opens(host) == on {
            return Ok(());
        }
        self.edit(|d| {
            if let Some(d) = d.get_mut(host) {
                d.login_opens = on;
            }
        })
    }

    pub fn grant(&self, host: &str, key: &str, allowed: bool) -> Result<()> {
        self.edit(|d| {
            if let Some(d) = d.get_mut(host) {
                d.viewers.retain(|k| k != key);
                if allowed {
                    d.viewers.push(key.into());
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_work_once_and_expire() {
        let dir = std::env::temp_dir().join(format!("ds-store-{}", wire::b64(&wire::random::<6>())));
        let s = Store::new(&dir).unwrap();
        assert!(s.new_code("Bad Name").is_err() && s.new_code("../x").is_err());
        let code = s.new_code("desk").unwrap();
        assert!(s.redeem("AAAA-AAAA-AAAA", "k").is_err());
        assert_eq!(s.redeem(&code.to_lowercase(), "k1").unwrap(), "desk");
        assert!(s.redeem(&code, "k2").is_err());
        let old = s.new_code("desk").unwrap();
        std::fs::write(code_file(&dir, &old), "1 desk").unwrap();
        assert!(s.redeem(&old, "k3").is_err());
        assert_eq!(s.host_named_by_key("k1").as_deref(), Some("desk"));
        assert!(s.join("laptop", "j1", None).is_err());
        s.open_joining().unwrap();
        assert_eq!(s.join("laptop", "j1", None).unwrap(), "laptop");
        assert_eq!(s.join("laptop", "j2", None).unwrap(), "laptop-2");
        assert_eq!(s.join("../Bad", "j3", None).unwrap(), "pc");
        std::fs::write(dir.join("join-until"), "1").unwrap();
        assert!(s.join("late", "j4", None).is_err());
        assert_eq!(s.join("whatever", "j2", None).unwrap(), "laptop-2");
        let code = s.new_join_code().unwrap();
        assert!(s.join("late", "j4", Some("AAAA-AAAA-AAAA")).is_err());
        assert_eq!(s.join("late", "j4", Some(&code)).unwrap(), "late");
        assert!(s.join("later", "j5", Some(&code)).is_err(), "it works once");
        // Neither kind of code does the work of the other.
        assert!(s.redeem(&s.new_join_code().unwrap(), "j5").is_err());
        assert!(s.join("later", "j5", Some(&s.new_code("desk").unwrap())).is_err());
        assert_eq!(s.host_named_by_key("j5"), None);
        s.grant("desk", "v", true).unwrap();
        assert!(s.may_view("desk", "v") && !s.may_view("desk", "w") && !s.may_view("other", "v"));
        s.grant("desk", "v", false).unwrap();
        assert!(!s.may_view("desk", "v"));
        assert!(!s.login_opens("desk") && !s.login_opens("nobody"));
        s.set_login_opens("desk", true).unwrap();
        assert!(s.login_opens("desk") && !s.login_opens("laptop"));
        let again = s.new_code("desk").unwrap();
        s.redeem(&again, "k9").unwrap();
        assert!(!s.login_opens("desk"), "another machine under the same name has not agreed");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_change_is_lost_between_programs() {
        let dir = std::env::temp_dir().join(format!("ds-store-{}", wire::b64(&wire::random::<6>())));
        // Two stores on one directory, as the relay and a command have.
        let (a, b) = (Store::new(&dir).unwrap(), Store::new(&dir).unwrap());
        a.open_joining().unwrap();
        std::thread::scope(|t| {
            for (s, who) in [(&a, "a"), (&b, "b")] {
                t.spawn(move || (0..40).for_each(|i| drop(s.join(&format!("{who}{i}"), &format!("{who}{i}"), None).unwrap())));
            }
        });
        assert_eq!(a.all().unwrap().len(), 80);
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().ends_with(".tmp")));
        std::fs::write(dir.join("devices.json"), "").unwrap();
        assert!(format!("{:#}", a.all().err().unwrap()).contains("devices.json is damaged"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
