//! What this viewer remembers: servers and its own key for each, logins and the keys of machines.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use wire::e2e::Identity;

#[derive(Serialize, Deserialize, Clone)]
pub struct Server {
    /// This viewer's own key there. With the same one elsewhere, this server could pass on what another
    /// one wants signed, and log in there as this viewer.
    #[serde(default)]
    seed: String,
    /// The key it had the first time, if its certificate is its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// From logging in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie: Option<String>,
    /// Keys of the machines that were opened there, by name.
    #[serde(default)]
    pub machines: BTreeMap<String, String>,
}

impl Default for Server {
    fn default() -> Self {
        Self { seed: wire::b64(&wire::random::<32>()), key: None, cookie: None, machines: BTreeMap::new() }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    /// From when one key was for all servers.
    #[serde(default, skip_serializing)]
    seed: Option<String>,
    #[serde(default)]
    pub servers: BTreeMap<String, Server>,
    #[serde(skip)]
    path: PathBuf,
}

impl State {
    pub fn load(path: PathBuf) -> Result<Self> {
        let mut s: Self = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{} is damaged; delete it to start over", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        s.path = path;
        s.part_keys();
        Ok(s)
    }

    /// Gives every server a key of its own. The old one stays where nobody can misuse it: with the only
    /// server, and with those that an authority vouches for, as they are asked for their name.
    fn part_keys(&mut self) {
        let Some(old) = self.seed.take() else { return };
        let alone = self.servers.len() == 1;
        for (url, s) in &mut self.servers {
            s.seed = if alone || s.key.is_none() {
                old.clone()
            } else {
                eprintln!("This viewer now has another key at {url}, for safety. Pair with the machines there again.");
                Server::default().seed
            };
        }
    }

    pub fn save(&self) -> Result<()> {
        write_private(&self.path, &serde_json::to_vec_pretty(self)?).with_context(|| format!("cannot write {}", self.path.display()))
    }

    /// Changes what is remembered. Another window may have done so since the file was read.
    pub fn change(&mut self, what: impl FnOnce(&mut BTreeMap<String, Server>)) -> Result<()> {
        if let Ok(now) = Self::load(self.path.clone()) {
            self.servers = now.servers;
        }
        what(&mut self.servers);
        if std::fs::read(&self.path).is_ok_and(|b| serde_json::to_vec_pretty(self).is_ok_and(|now| now == b)) {
            return Ok(());
        }
        self.save()
    }

    pub fn identity(&self, url: &str) -> Result<Identity> {
        let seed = self.servers.get(url).and_then(|s| wire::unb64_32(&s.seed));
        Ok(Identity::from_seed(&seed.context("the key in the state file is damaged")?))
    }
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().context("no folder")?)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let tmp = path.with_extension("tmp");
    o.open(&tmp)?.write_all(data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The file, unless one is given.
pub fn usual() -> Result<PathBuf> {
    let var = |n: &str| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) { var("APPDATA") } else { var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config"))) };
    Ok(base.context("no home folder")?.join("deskstream/viewer.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_saved_comes_back() {
        let dir = std::env::temp_dir().join(format!("deskstream-view-{}", std::process::id()));
        let path = dir.join("a/viewer.json");
        let mut s = State::load(path.clone()).unwrap();
        s.servers.entry("https://x".into()).or_default().machines.insert("desk".into(), "k".into());
        s.save().unwrap();
        let t = State::load(path.clone()).unwrap();
        assert_eq!(t.identity("https://x").unwrap().public(), s.identity("https://x").unwrap().public());
        s.servers.entry("https://y".into()).or_default();
        assert_ne!(s.identity("https://x").unwrap().public(), s.identity("https://y").unwrap().public());
        assert!(s.identity("https://z").is_err());
        assert_eq!(t.servers["https://x"].machines["desk"], "k");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_windows_remember_together() {
        let dir = std::env::temp_dir().join(format!("deskstream-view-{}", wire::b64(&wire::random::<9>())));
        let path = dir.join("viewer.json");
        let (mut a, mut b) = (State::load(path.clone()).unwrap(), State::load(path.clone()).unwrap());
        a.change(|s| drop(s.entry("https://a".into()).or_default())).unwrap();
        b.change(|s| drop(s.entry("https://b".into()).or_default())).unwrap();
        let key = |s: &State, url: &str| s.identity(url).unwrap().public();
        assert_eq!(key(&a, "https://a"), key(&b, "https://a"));
        b.change(|s| drop(s.remove("https://a"))).unwrap();
        a.change(|_| {}).unwrap();
        assert_eq!(a.servers.keys().collect::<Vec<_>>(), ["https://b"]);
        // Nothing new is not written.
        let written = || std::fs::metadata(&path).unwrap().modified().unwrap();
        let before = written();
        std::thread::sleep(std::time::Duration::from_millis(20));
        a.change(|s| drop(s.entry("https://b".into()).or_default())).unwrap();
        assert_eq!(written(), before);
        // New keys must be written before anybody learns them.
        std::fs::write(&path, format!("{{\"seed\":\"{}\",\"servers\":{{\"https://x\":{{\"key\":\"k\"}},\"https://y\":{{\"key\":\"k\"}}}}}}", wire::b64(&[7; 32]))).unwrap();
        let mut c = State::load(path.clone()).unwrap();
        c.change(|_| {}).unwrap();
        assert_eq!(key(&c, "https://x"), key(&State::load(path.clone()).unwrap(), "https://x"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_key_for_all_becomes_one_for_each() {
        let old = wire::b64(&[7; 32]);
        let read = |servers: &str| {
            let mut s: State = serde_json::from_str(&format!("{{\"seed\":\"{old}\",\"servers\":{{{servers}}}}}")).unwrap();
            s.part_keys();
            assert!(!serde_json::to_string(&s).unwrap().starts_with("{\"seed\""));
            s
        };
        let own = "\"https://10.0.0.1:8443\":{\"key\":\"k\",\"machines\":{}}";
        let public = "\"https://a.example\":{\"machines\":{}}";
        assert_eq!(read(own).servers["https://10.0.0.1:8443"].seed, old, "nobody else knows it");
        let both = read(&format!("{own},{public}"));
        assert_eq!(both.servers["https://a.example"].seed, old);
        assert!(both.servers["https://10.0.0.1:8443"].seed != old && both.identity("https://10.0.0.1:8443").is_ok());
    }
}
