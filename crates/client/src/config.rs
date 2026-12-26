use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use wire::{e2e::Identity, packet::Codec};

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: String,
    /// Public key hash of a relay with a self-signed certificate.
    pub server_key: Option<String>,
    login_opens: Option<bool>,
    #[serde(default = "key_file")]
    pub key_file: PathBuf,
    /// More relays to be reached through, at the same time.
    #[serde(default)]
    also: Vec<Also>,
    #[serde(default)]
    pub share: Share,
    /// Where the config file lives; everything else is kept beside it.
    #[serde(skip)]
    pub dir: PathBuf,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Also {
    server: String,
    server_key: Option<String>,
    login_opens: Option<bool>,
}

/// One relay, and what this machine keeps for it.
#[derive(Clone)]
pub struct Server {
    pub url: String,
    pub key: Option<String>,
    /// Whether browsers that have logged in to its page may open this machine without pairing.
    /// `None`: it was not decided yet.
    pub login_opens: Option<bool>,
    dir: PathBuf,
    key_file: PathBuf,
}

/// How a relay is written in the config.
fn lines(url: &str, key: Option<&str>, login_opens: Option<bool>) -> Vec<String> {
    let mut l = vec![format!("server = {url:?}")];
    l.extend(key.map(|k| format!("server_key = {k:?}")));
    l.extend(login_opens.map(|on| format!("login_opens = {on}")));
    l
}

/// The same relay may be written with or without a slash at the end.
fn plain(url: &str) -> String {
    url.trim_end_matches('/').to_ascii_lowercase()
}

impl Server {
    fn first(dir: &Path, url: &str, key: Option<String>, key_file: &Path) -> Self {
        Self { url: url.into(), key, login_opens: None, dir: dir.into(), key_file: dir.join(key_file) }
    }

    /// Any further one has its own folder, and there its own key: with the same key everywhere, one
    /// relay could log in to another in this machine's name.
    fn further(dir: &Path, url: &str, key: Option<String>) -> Self {
        let name: String = plain(url).trim_start_matches("https://").chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') { c } else { '_' }).collect();
        Self::first(&dir.join("servers").join(name), url, key, &key_file())
    }

    /// Where to keep things for a relay that may not be in the config yet. One that is there under
    /// another address, and has this one for its page, is the same: see `readdress`.
    pub fn place(dir: &Path, cfg: Option<&Config>, url: &str) -> Self {
        match cfg {
            None => Self::first(dir, url, None, &key_file()),
            Some(c) => c.find(url).unwrap_or_else(|| Self::further(dir, url, None)),
        }
    }

    pub fn is(&self, url: &str) -> bool {
        plain(&self.url) == plain(url)
    }

    pub fn identity(&self, create: bool) -> Result<Identity> {
        if create {
            std::fs::create_dir_all(&self.dir)?;
        }
        identity(&self.key_file, create)
    }

    /// What this machine is called there, once it was connected.
    pub fn name(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("name")).ok().map(|n| n.trim().into())
    }

    /// Notes what the relay said when this machine connected: its name, and where browsers find the page.
    pub fn save(&self, name: &str, page: Option<&str>) -> Result<()> {
        write_private(&self.dir.join("name"), name.as_bytes())?;
        let file = self.dir.join("page");
        match page.filter(|u| is_page(u)) {
            Some(u) => write_private(&file, u.as_bytes()),
            None if file.exists() => Ok(std::fs::remove_file(&file)?),
            None => Ok(()),
        }
    }

    /// Notes for other commands whether this machine is online there, or why not.
    pub fn set_state(&self, problem: Option<&str>) {
        let _ = write_private(&self.dir.join("state"), problem.unwrap_or("online").as_bytes());
    }

    pub fn forget_state(&self) {
        let _ = std::fs::remove_file(self.dir.join("state"));
    }

    /// `None`: it has not connected yet. Only means something while this machine is shared.
    pub fn state(&self) -> Option<Result<(), String>> {
        let s = std::fs::read_to_string(self.dir.join("state")).ok()?;
        Some(if s == "online" { Ok(()) } else { Err(s) })
    }

    /// Whether people know it by a name, and not only by an IP address.
    pub fn named(&self) -> bool {
        let page = self.page();
        !self.is(&page) || page.parse::<url::Url>().is_ok_and(|u| matches!(u.host(), Some(url::Host::Domain(_))))
    }

    /// Where browsers find the page, which is also what people are shown. The same as `url` unless
    /// this machine goes past the proxy that the relay is behind.
    pub fn page(&self) -> String {
        std::fs::read_to_string(self.dir.join("page")).ok().filter(|u| is_page(u))
            .unwrap_or_else(|| self.url.trim_end_matches('/').into())
    }

    /// Moves what is kept for this relay to where `to` keeps it.
    fn move_to(&self, to: &Server) -> Result<()> {
        std::fs::create_dir_all(&to.dir)?;
        for (from, to) in [(self.key_file.clone(), to.key_file.clone()), (self.dir.join("name"), to.dir.join("name")), (self.dir.join("page"), to.dir.join("page"))] {
            match std::fs::read(&from) {
                Ok(data) => {
                    write_private(&to, &data)?;
                    std::fs::remove_file(&from)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("cannot read {}", from.display())),
            }
        }
        Ok(())
    }
}

#[derive(Deserialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Share {
    pub enabled: bool,
    pub allow_input: bool,
    pub clipboard: bool,
    pub files: bool,
    pub microphone: bool,
    /// Windows: part of the name of the output to play into.
    pub microphone_device: String,
    pub audio: bool,
    pub display: String,
    /// "native" or a height such as "1440p". Never enlarges.
    pub resolution: String,
    pub fps: u32,
    pub max_mbps: u32,
    pub min_scale: f32,
    pub codecs: Vec<Codec>,
    pub encoder: String,
    pub gpu: String,
    pub zero_copy: bool,
}

impl Default for Share {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_input: false,
            clipboard: false,
            files: false,
            microphone: false,
            microphone_device: "CABLE Input".into(),
            audio: true,
            display: "primary".into(),
            resolution: "native".into(),
            fps: 120,
            max_mbps: 40,
            min_scale: 0.5,
            codecs: vec![Codec::Hevc, Codec::H264],
            encoder: "auto".into(),
            gpu: String::new(),
            zero_copy: false,
        }
    }
}

fn key_file() -> PathBuf {
    "device.key".into()
}

pub fn default_path() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))
    };
    base.unwrap_or_else(|| ".".into()).join("deskstream").join("client.toml")
}

pub fn load(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read {}; run `deskstream join SERVER` first", path.display()))?;
    let mut c: Config = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    c.dir = std::path::absolute(path)?.parent().context("bad config path")?.into();
    let s = &c.share;
    if !(1..=480).contains(&s.fps) || s.max_mbps == 0 || s.codecs.is_empty() || !(0.1..=1.0).contains(&s.min_scale) {
        bail!("{}: fps must be 1-480, max_mbps above 0, min_scale 0.1-1, codecs not empty", path.display());
    }
    s.max_height().with_context(|| format!("in {}", path.display()))?;
    let all = c.servers();
    if let Some((_, s)) = all.iter().enumerate().find(|(i, s)| all[..*i].iter().any(|o| o.is(&s.url))) {
        bail!("{}: {} is there twice", path.display(), s.url);
    }
    Ok(c)
}

pub fn lock_file(dir: &Path) -> PathBuf {
    dir.join("running.lock")
}

/// Held by the program that shares. Two would each let somebody in, so there is only one.
/// `None`: another one runs.
pub fn lock(dir: &Path) -> Result<Option<std::fs::File>> {
    let path = lock_file(dir);
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path)
        .with_context(|| format!("cannot write {}", path.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e).with_context(|| format!("cannot lock {}", path.display())),
    }
}

/// Adds a relay at the end, and leaves everything else as it was.
pub fn add_server(text: &str, url: &str, key: Option<&str>) -> String {
    format!("{}\n\n[[also]]\n{}\n", text.trim_end(), lines(url, key, None).join("\n"))
}

/// Decides whether browsers that have logged in to this relay's page may open this machine.
pub fn set_login_opens(path: &Path, server: &Server, on: bool) -> Result<()> {
    let at = load(path)?.servers().iter().position(|s| s.is(&server.url)).with_context(|| format!("{} is not in {}", server.url, path.display()))?;
    rewrite(path, at, &server.url, server.key.as_deref(), Some(on))
}

/// Changes the address of a relay, and keeps the key and name this machine has there, so that the
/// browsers paired with it still are.
pub fn readdress(path: &Path, old: &Server, url: &str, key: Option<&str>) -> Result<()> {
    let cfg = load(path)?;
    let at = cfg.servers().iter().position(|s| s.is(&old.url)).with_context(|| format!("{} is not in {}", old.url, path.display()))?;
    rewrite(path, at, url, key, old.login_opens)?;
    if at > 0 {
        old.move_to(&Server::further(&cfg.dir, url, None))?;
    }
    Ok(())
}

/// What the config says about relay number `at`, and nothing else in it.
fn rewrite(path: &Path, at: usize, url: &str, key: Option<&str>, login_opens: Option<bool>) -> Result<()> {
    let cfg = load(path)?;
    let text = std::fs::read_to_string(path)?;
    let (mut block, mut keep) = (0, vec![]);
    let mut inside = at == 0;
    for l in text.lines() {
        if l.trim_start().starts_with('[') {
            let also = l.split('#').next().unwrap().split_whitespace().collect::<String>() == "[[also]]";
            block += also as usize;
            inside = also && block == at;
        }
        match l.split('=').next().map(str::trim) {
            Some("server") if inside => keep.extend(lines(url, key, login_opens)),
            Some("server_key" | "login_opens") if inside => {}
            _ => keep.push(l.to_string()),
        }
    }
    let new = keep.join("\n") + "\n";
    // The file may be written in a way this does not understand.
    let list = |c: Config| c.servers().iter().map(|s| (plain(&s.url), s.key.clone(), s.login_opens)).collect::<Vec<_>>();
    let mut want = list(cfg);
    let old = std::mem::replace(&mut want[at], (plain(url), key.map(Into::into), login_opens)).0;
    if toml::from_str::<Config>(&new).map(list).unwrap_or_default() != want {
        bail!("cannot edit {}; write this there by hand for {old}:\n\n{}", path.display(), lines(url, key, login_opens).join("\n"));
    }
    std::fs::write(path, new)?;
    Ok(())
}

/// Takes one relay out of the config. When it was the first, the next one moves up.
pub fn remove_server(path: &Path, url: &str) -> Result<Server> {
    let cfg = load(path)?;
    let gone = cfg.find(url).with_context(|| format!("{url} is not in {}; see `deskstream list`", path.display()))?;
    let url = &gone.url;
    let all = cfg.servers();
    if all.len() == 1 {
        bail!("{} is the only server here; join another one first", gone.page());
    }
    let first = all[0].is(url);
    // The block to delete: that of the relay itself, or of the one that moves up.
    let block = if first { &all[1] } else { &gone };
    let text = std::fs::read_to_string(path)?;
    let all_lines: Vec<&str> = text.lines().collect();
    let header = |l: &str| l.trim_start().starts_with('[');
    let mut keep: Vec<String> = vec![];
    let mut i = 0;
    while i < all_lines.len() {
        let end = (i + 1..all_lines.len()).find(|&j| header(all_lines[j])).unwrap_or(all_lines.len());
        let part = &all_lines[i..end];
        #[derive(Deserialize)]
        struct Block {
            also: Vec<Also>,
        }
        let this = part[0].trim_start().starts_with("[[") && toml::from_str::<Block>(&part.join("\n")).is_ok_and(|b| b.also.iter().any(|a| block.is(&a.server)));
        if i == 0 && first && !header(part[0]) {
            for l in part {
                match l.split('=').next().map(str::trim) {
                    Some("server") => keep.extend(lines(&block.url, block.key.as_deref(), block.login_opens)),
                    Some("server_key" | "login_opens") => {}
                    _ => keep.push(l.to_string()),
                }
            }
        } else if !this {
            keep.extend(part.iter().map(|l| l.to_string()));
        }
        i = end;
    }
    let new = keep.join("\n").trim_end().to_string() + "\n";
    // The file may be written in a way this does not understand.
    let list = |s: &Server| (plain(&s.url), s.key.clone(), s.login_opens);
    let left: Vec<_> = toml::from_str::<Config>(&new).map(|c| c.servers()).unwrap_or_default().iter().map(list).collect();
    let want: Vec<_> = all.iter().filter(|s| !s.is(url)).map(list).collect();
    if left != want {
        bail!("cannot edit {}; take {} out by hand", path.display(), gone.url);
    }
    if first {
        // Kept, so that joining again later needs no new permission.
        gone.move_to(&Server::further(&cfg.dir, &gone.url, None))?;
        block.move_to(&all[0])?;
    }
    std::fs::write(path, new)?;
    Ok(gone)
}

impl Share {
    pub fn max_height(&self) -> Result<Option<u32>> {
        if self.resolution == "native" {
            return Ok(None);
        }
        // "1440p", "1440" and "2560x1440" all mean the same.
        let h = self.resolution.rsplit('x').next().unwrap().trim_end_matches('p').parse().ok();
        match h {
            Some(h @ 144..=8640) => Ok(Some(h)),
            _ => bail!("resolution must be \"native\" or a height like \"1440p\", not {:?}", self.resolution),
        }
    }
}

/// Sets keys in the `[share]` section and leaves everything else, comments included, as it was.
pub fn set_share(text: &str, values: &[(&str, String)]) -> String {
    let mut lines: Vec<String> = text.lines().map(Into::into).collect();
    let start = lines.iter().position(|l| l.trim() == "[share]").unwrap_or_else(|| {
        lines.extend(["".into(), "[share]".into()]);
        lines.len() - 1
    });
    for (key, value) in values {
        let end = (start + 1..lines.len()).find(|&i| lines[i].trim_start().starts_with('[')).unwrap_or(lines.len());
        let at = (start + 1..end).find(|&i| lines[i].split('=').next().is_some_and(|k| k.trim() == *key) && lines[i].contains('='));
        match at {
            Some(i) => {
                let note = lines[i].split_once(" #").map(|(_, c)| format!("  #{c}")).unwrap_or_default();
                lines[i] = format!("{key} = {value}{note}");
            }
            None => lines.insert(start + 1, format!("{key} = {value}")),
        }
    }
    lines.join("\n") + "\n"
}

impl Config {
    /// All relays, the first one first.
    pub fn servers(&self) -> Vec<Server> {
        let first = Server { login_opens: self.login_opens, ..Server::first(&self.dir, &self.server, self.server_key.clone(), &self.key_file) };
        let more = self.also.iter().map(|a| Server { login_opens: a.login_opens, ..Server::further(&self.dir, &a.server, a.server_key.clone()) });
        std::iter::once(first).chain(more).collect()
    }
    /// By the address this machine uses, or else by that of the page.
    pub fn find(&self, url: &str) -> Option<Server> {
        let all = self.servers();
        all.iter().find(|s| s.is(url)).or_else(|| all.iter().find(|s| plain(&s.page()) == plain(url))).cloned()
    }
    pub fn media(&self) -> media::Options {
        let s = &self.share;
        media::Options {
            display: s.display.clone(),
            fps: s.fps,
            input: s.allow_input,
            encoder: s.encoder.clone(),
            gpu: s.gpu.clone(),
            zero_copy: s.zero_copy,
            state_dir: self.dir.clone(),
        }
    }
}

/// It ends up in links that people open, so it must be a plain address.
fn is_page(u: &str) -> bool {
    u.parse::<url::Url>().is_ok_and(|p| p.scheme() == "https" && p.origin().ascii_serialization() == u)
}

pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let tmp = path.with_extension("tmp");
    o.open(&tmp).with_context(|| format!("cannot write {}", tmp.display()))?.write_all(data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn identity(path: &Path, create: bool) -> Result<Identity> {
    let seed = match std::fs::read_to_string(path) {
        Ok(t) => wire::unb64_32(t.trim()).with_context(|| format!("{} is corrupt", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
            let seed = wire::random::<32>();
            write_private(path, wire::b64(&seed).as_bytes())?;
            seed
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    Ok(Identity::from_seed(&seed))
}

pub fn template(url: &str, pin: Option<&str>) -> String {
    let server = lines(url, pin, None).join("\n");
    format!(
        r#"{server}

[share]
enabled = false         # nothing is shared until this is true
allow_input = false     # let viewers use the mouse and keyboard
clipboard = false       # copy text between this machine and viewers
files = false           # send files to and get them from Downloads/Deskstream
microphone = false      # let a viewer speak into a microphone on this machine
microphone_device = "CABLE Input"  # Windows: the output of a virtual cable
audio = true
display = "primary"     # or 0, 1, ... in quotes: the one to begin with. Viewers can switch
resolution = "native"   # or a limit such as "1440p", "1080p"
fps = 120
max_mbps = 40
min_scale = 0.5         # lower the resolution this far before the frame rate suffers
codecs = ["hevc", "h264"]
encoder = "auto"        # Linux: nvenc, vaapi, vulkan or software
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_a_plain_address() {
        for (u, ok) in [("https://a.example", true), ("https://a.example:8443", true), ("http://a.example", false), ("https://a.example/", false),
            ("https://a.example/#x", false), ("https://u@a.example", false), ("https://a.example\nx", false), ("", false)] {
            assert_eq!(is_page(u), ok, "{u:?}");
        }
    }

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ds-config-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn servers_come_and_go() {
        let dir = folder();
        let path = dir.join("client.toml");
        let (a, b, c) = ("https://a.example", "https://1.2.3.4:8443", "https://c.example");
        let mut text = template(a, None).replace("fps = 120", "fps = 90   # mine");
        text = add_server(&text, b, Some("kb"));
        text = add_server(&text, c, None);
        text = set_share(&text, &[("enabled", "true".into()), ("gpu", "\"x\"".into())]);
        std::fs::write(&path, &text).unwrap();
        let urls = || load(&path).unwrap().servers().iter().map(|s| s.url.clone()).collect::<Vec<_>>();
        assert_eq!(urls(), [a, b, c]);
        let mut keys = std::collections::HashMap::new();
        for s in load(&path).unwrap().servers() {
            keys.insert(s.url.clone(), s.identity(true).unwrap().public());
            s.save(&format!("at-{}", s.url.len()), None).unwrap();
        }
        assert!(keys[a] != keys[b] && keys[b] != keys[c], "each relay has a key of its own");
        let same = |url: &str| load(&path).unwrap().find(url).unwrap().identity(false).unwrap().public() == keys[url];

        assert!(remove_server(&path, "https://d.example").is_err());
        remove_server(&path, &format!("{a}/")).unwrap();
        assert_eq!(urls(), [b, c]);
        let cfg = load(&path).unwrap();
        assert_eq!((cfg.server_key.as_deref(), cfg.share.fps, cfg.share.enabled), (Some("kb"), 90, true));
        assert_eq!(cfg.servers()[0].name().unwrap(), format!("at-{}", b.len()));
        assert!(same(b) && same(c) && std::fs::read_to_string(&path).unwrap().contains("# mine"));

        // Back again, with the key it had.
        let place = Server::place(&dir, Some(&cfg), a);
        assert_eq!(place.identity(true).unwrap().public(), keys[a]);
        std::fs::write(&path, add_server(&std::fs::read_to_string(&path).unwrap(), a, None)).unwrap();
        assert!(urls() == [b, c, a] && same(a));
        remove_server(&path, c).unwrap();
        remove_server(&path, b).unwrap();
        assert!(urls() == [a] && same(a) && load(&path).unwrap().server_key.is_none());
        assert!(remove_server(&path, a).is_err(), "the last one stays");

        std::fs::write(&path, add_server(&template(a, None), &format!("{a}/"), None)).unwrap();
        assert!(load(&path).is_err(), "the same one twice");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_server_moves_to_its_public_address() {
        let dir = folder();
        let path = dir.join("client.toml");
        let (a, b, page) = ("https://10.0.0.1:8443", "https://1.2.3.4:8443", "https://b.example");
        for (first, second) in [(a, b), (b, a)] {
            let text = template(first, Some("k1")).replace("fps = 120", "fps = 90   # mine");
            std::fs::write(&path, add_server(&text, second, Some("k2"))).unwrap();
            let cfg = load(&path).unwrap();
            let old = cfg.find(b).unwrap();
            let key = old.identity(true).unwrap().public();
            assert!(!old.named() && cfg.find(page).is_none());
            old.save("pc", Some(page)).unwrap();
            assert!(old.named() && old.page() == page && cfg.find("https://B.example/").unwrap().is(b));
            assert!(!cfg.find(a).unwrap().named());

            readdress(&path, &old, page, None).unwrap();
            let cfg = load(&path).unwrap();
            let new = cfg.find(page).unwrap();
            assert!(new.is(page) && new.key.is_none() && new.named() && cfg.servers().len() == 2);
            assert_eq!((new.identity(false).unwrap().public(), new.name().as_deref()), (key, Some("pc")));
            assert!(cfg.find(a).unwrap().key.is_some() && cfg.find(b).is_none());
            assert!(cfg.share.fps == 90 && std::fs::read_to_string(&path).unwrap().contains("# mine"));
            let _ = std::fs::remove_dir_all(dir.join("servers"));
            let _ = std::fs::remove_file(dir.join("page"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_login_opens_only_where_that_was_decided() {
        let dir = folder();
        let path = dir.join("client.toml");
        let (a, b, page) = ("https://a.example", "https://1.2.3.4:8443", "https://b.example");
        let text = template(a, None).replace("fps = 120", "fps = 90   # mine");
        std::fs::write(&path, add_server(&text, b, Some("kb"))).unwrap();
        let said = || load(&path).unwrap().servers().iter().map(|s| s.login_opens).collect::<Vec<_>>();
        let at = |url| load(&path).unwrap().find(url).unwrap();
        assert_eq!(said(), [None, None]);
        set_login_opens(&path, &at(b), true).unwrap();
        assert_eq!((said(), at(b).key.as_deref()), (vec![None, Some(true)], Some("kb")));
        set_login_opens(&path, &at(a), false).unwrap();
        set_login_opens(&path, &at(a), false).unwrap();
        assert_eq!(said(), [Some(false), Some(true)]);
        at(b).identity(true).unwrap();
        readdress(&path, &at(b), page, None).unwrap();
        assert_eq!((said(), at(page).key), (vec![Some(false), Some(true)], None));
        // The one that moves up brings its own answer along.
        at(a).identity(true).unwrap();
        remove_server(&path, a).unwrap();
        assert_eq!((said(), at(page).url.as_str(), load(&path).unwrap().share.fps), (vec![Some(true)], page, 90));
        assert!(std::fs::read_to_string(&path).unwrap().contains("# mine"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_one_shares() {
        let dir = folder();
        let first = lock(&dir).unwrap();
        assert!(first.is_some() && lock(&dir).unwrap().is_none());
        drop(first);
        assert!(lock(&dir).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_template_loads_and_can_be_edited() {
        let t = template("https://a.example", None);
        let new = set_share(&t, &[("fps", "60".into()), ("resolution", "\"1080p\"".into()), ("gpu", "\"x\"".into())]);
        let c: Config = toml::from_str(&new).unwrap();
        assert_eq!((c.share.fps, c.share.max_height().unwrap(), c.share.gpu.as_str()), (60, Some(1080), "x"));
        assert!(!c.share.enabled && new.contains("nothing is shared until this is true") && new.contains("or a limit such as"));
        assert_eq!(new.lines().count(), t.lines().count() + 1);
        let c: Config = toml::from_str(&set_share("server = \"x\"", &[("fps", "90".into())])).unwrap();
        assert_eq!(c.share.fps, 90);
        for (r, ok) in [("native", true), ("2560x1440", true), ("720", true), ("big", false), ("9p", false)] {
            assert_eq!(Share { resolution: r.into(), ..Default::default() }.max_height().is_ok(), ok, "{r}");
        }
    }
}
