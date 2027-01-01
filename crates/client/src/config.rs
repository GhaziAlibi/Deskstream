use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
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
            // Left before, when it was the only one. `create` moves that back.
            None => Some(Self::further(dir, url, None)).filter(|s| s.key_file.exists()).unwrap_or_else(|| Self::first(dir, url, None, &key_file())),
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
                    keep_private(&to, &data)?;
                    std::fs::remove_file(&from)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("cannot read {}", from.display())),
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Share {
    pub enabled: bool,
    /// Without being asked: when the icon beside the clock starts and, with systemd, after a login.
    pub on_start: bool,
    pub allow_input: bool,
    /// Windows, with the service: give it through devices of our own, which games hear. Off, as an online
    /// game may ban for it.
    pub input_devices: bool,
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
    /// Whether to log how long each step takes, see `timing`.
    pub timing_log: bool,
}

impl Default for Share {
    fn default() -> Self {
        Self {
            enabled: false,
            on_start: false,
            allow_input: false,
            input_devices: false,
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
            timing_log: false,
        }
    }
}

impl Share {
    /// Whether sharing starts without being asked for.
    pub fn starts(&self) -> bool {
        self.enabled && self.on_start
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
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => anyhow::anyhow!("this computer is on no server yet. Run: deskstream join SERVER"),
            _ => anyhow::Error::from(e).context(format!("cannot read {}", path.display())),
        })?;
    let mut c: Config = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    c.dir = std::path::absolute(path)?.parent().context("bad config path")?.into();
    check(&c, path)?;
    Ok(c)
}

/// Replaces the config in one step, so that nobody finds half of it. A link to it stays one.
pub fn write(path: &Path, text: &str) -> Result<()> {
    let path = &path.canonicalize().unwrap_or_else(|_| path.into());
    check(&toml::from_str(text).with_context(|| format!("cannot edit {}", path.display()))?, path)?;
    let tmp = beside(path);
    let put = || {
        std::fs::write(&tmp, text)?;
        if let Ok(m) = std::fs::metadata(path) {
            std::fs::set_permissions(&tmp, m.permissions())?;
        }
        std::fs::File::options().write(true).open(&tmp)?.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    put().inspect_err(|_| drop(std::fs::remove_file(&tmp))).with_context(|| format!("cannot write {}", path.display()))
}

/// A name that nobody else uses, for what is about to replace this file.
fn beside(path: &Path) -> PathBuf {
    path.with_extension(format!("{:08x}.tmp", u32::from_ne_bytes(wire::random())))
}

/// What the types do not say about a config.
fn check(c: &Config, path: &Path) -> Result<()> {
    let s = &c.share;
    if !(1..=480).contains(&s.fps) || s.max_mbps == 0 || s.codecs.is_empty() || !(0.1..=1.0).contains(&s.min_scale) {
        bail!("{}: fps must be 1-480, max_mbps above 0, min_scale 0.1-1, codecs not empty", path.display());
    }
    s.max_height().with_context(|| format!("in {}", path.display()))?;
    let all = c.servers();
    if let Some((_, s)) = all.iter().enumerate().find(|(i, s)| all[..*i].iter().any(|o| o.is(&s.url))) {
        bail!("{}: {} is there twice", path.display(), s.url);
    }
    Ok(())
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

/// Whether a program holds that, so whether this screen is shared. Asking never gets in the way of
/// another command that asks the same.
pub fn shared(dir: &Path) -> Result<bool> {
    let path = lock_file(dir);
    let f = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    match f.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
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
    write(path, &new)
}

/// Where the config stays while this machine is on no relay, for the settings in it.
fn left_file(path: &Path) -> PathBuf {
    path.with_file_name("left.toml")
}

/// Writes the config of a machine that was on no relay, with the settings it had when it left the
/// last one. The flag says whether there were any.
pub fn create(path: &Path, place: &Server, url: &str, key: Option<&str>) -> Result<(Server, bool)> {
    let left = left_file(path);
    let kept = std::fs::read_to_string(&left).is_ok_and(|text| std::fs::write(path, text).is_ok() && rewrite(path, 0, url, key, None).is_ok());
    if !kept {
        write(path, &template(url, key))?;
    }
    let first = load(path)?.servers().remove(0);
    if place.key_file != first.key_file {
        place.move_to(&first)?;
    }
    if kept {
        std::fs::remove_file(left)?;
    }
    Ok((first, kept))
}

/// Takes one relay out of the config. When it was the first, the next one moves up. When it was the
/// only one, there is no config any more, see `create`. Sharing has to end before that: `start::leave`.
pub fn remove_server(path: &Path, url: &str) -> Result<Server> {
    let cfg = load(path)?;
    let gone = cfg.find(url).with_context(|| format!("{url} is not in {}; see `deskstream list`", path.display()))?;
    let url = &gone.url;
    let all = cfg.servers();
    if all.len() == 1 {
        gone.forget_state();
        gone.move_to(&Server::further(&cfg.dir, url, None))?;
        std::fs::rename(path, left_file(path)).with_context(|| format!("cannot move {}", path.display()))?;
        return Ok(gone);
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
    write(path, &new)?;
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
    let header = |l: &String| l.split('#').next().unwrap().split_whitespace().collect::<String>() == "[share]";
    let start = lines.iter().position(header).unwrap_or_else(|| {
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

/// Runs `$what` for every setting of `[share]`.
macro_rules! settings {
    ($what:ident) => {
        $what!(enabled on_start allow_input input_devices clipboard files microphone microphone_device audio display resolution fps max_mbps min_scale codecs encoder gpu zero_copy timing_log)
    };
}

/// A setting as it is written in the config.
trait Written {
    fn written(&self) -> String;
}

impl Written for bool {
    fn written(&self) -> String {
        self.to_string()
    }
}

impl Written for u32 {
    fn written(&self) -> String {
        self.to_string()
    }
}

impl Written for f32 {
    fn written(&self) -> String {
        format!("{self:?}")
    }
}

impl Written for String {
    fn written(&self) -> String {
        toml::Value::from(self.as_str()).to_string()
    }
}

impl Written for Vec<Codec> {
    fn written(&self) -> String {
        let all: Vec<String> = self.iter().map(|c| format!("{:?}", format!("{c:?}").to_lowercase())).collect();
        format!("[{}]", all.join(", "))
    }
}

impl Share {
    /// Every setting, as it is written in the config.
    pub fn all(&self) -> Vec<(&'static str, String)> {
        macro_rules! each {
            ($($f:ident)*) => { vec![$((stringify!($f), self.$f.written())),*] };
        }
        settings!(each)
    }

    /// Reads `KEY=VALUE` as people type it, where texts and lists need no quotes.
    pub fn typed(&self, pair: &str) -> Result<(&'static str, String)> {
        let (key, value) = pair.split_once('=').with_context(|| format!("write it as KEY=VALUE, not {pair}"))?;
        let (key, value, all) = (key.trim(), value.trim(), self.all());
        let Some((key, now)) = all.iter().find(|s| s.0 == key) else {
            let keys: Vec<_> = all.iter().map(|s| s.0).collect();
            bail!("there is no setting {key}; there are {}", keys.join(", "));
        };
        let quoted = |v: &str| if v.starts_with(['"', '\'']) { v.to_string() } else { v.to_string().written() };
        let value = match now.as_bytes()[0] {
            b'"' => quoted(value),
            b'[' if !value.starts_with('[') => format!("[{}]", value.split(',').map(|v| quoted(v.trim())).collect::<Vec<_>>().join(", ")),
            b't' | b'f' if !matches!(value, "true" | "false") => bail!("{key} is true or false, not {value}"),
            b'0'..=b'9' if value.parse::<f32>().is_err() => bail!("{key} is a number, not {value}"),
            _ => value.into(),
        };
        if let Err(e) = toml::from_str::<Share>(&format!("{key} = {value}")) {
            bail!("{key} cannot be {value}: {}", e.message());
        }
        Ok((key, value))
    }

    /// What to write to turn `self` into `new`.
    pub fn changes(&self, new: &Share) -> Vec<(&'static str, String)> {
        let mut out = vec![];
        macro_rules! each {
            ($($f:ident)*) => { $(if self.$f != new.$f { out.push((stringify!($f), new.$f.written())); })* };
        }
        settings!(each);
        out
    }

    /// `self` was read from the file, and is `now` something else there. Brings that into `edited`,
    /// except where somebody is editing.
    pub fn follow(&self, now: &Share, edited: &mut Share) {
        macro_rules! each {
            ($($f:ident)*) => { $(if self.$f == edited.$f { edited.$f = now.$f.clone(); })* };
        }
        settings!(each);
    }
}

/// Writes settings of `[share]` to the config, and nothing if anything else would change with them or
/// the result were not a config.
pub fn save_share(path: &Path, values: &[(&str, String)]) -> Result<()> {
    write(path, &edit_share(path, values)?)
}

/// The text that `save_share` writes.
pub fn edit_share(path: &Path, values: &[(&str, String)]) -> Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let new = set_share(&text, values);
    let by_hand = || {
        let l: Vec<String> = values.iter().map(|(k, v)| format!("{k} = {v}")).collect();
        format!("cannot edit {}; write this under [share] there by hand:\n\n{}", path.display(), l.join("\n"))
    };
    let mut want: toml::Table = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    let share = want.entry("share").or_insert_with(|| toml::Table::new().into()).as_table_mut().with_context(by_hand)?;
    let own: toml::Table = toml::from_str(&values.iter().map(|(k, v)| format!("{k} = {v}\n")).collect::<String>())?;
    share.extend(own);
    // The file may be written in a way this does not understand.
    if toml::from_str::<toml::Table>(&new).ok().as_ref() != Some(&want) {
        bail!(by_hand());
    }
    check(&toml::from_str(&new).with_context(by_hand)?, path)?;
    Ok(new)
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
            #[cfg(windows)]
            devices: s.input_devices && crate::driver::ready(),
            #[cfg(not(windows))]
            devices: false,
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

/// For what says how things are now.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    put(path, data, false)
}

/// For what must not be lost when the power fails, such as keys.
pub fn keep_private(path: &Path, data: &[u8]) -> Result<()> {
    put(path, data, true)
}

fn put(path: &Path, data: &[u8], keep: bool) -> Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let tmp = beside(path);
    let put = || {
        let mut f = o.open(&tmp)?;
        f.write_all(data)?;
        if keep {
            f.sync_all()?;
        }
        drop(f);
        std::fs::rename(&tmp, path)
    };
    put().inspect_err(|_| drop(std::fs::remove_file(&tmp))).with_context(|| format!("cannot write {}", path.display()))
}

fn identity(path: &Path, create: bool) -> Result<Identity> {
    let seed = match std::fs::read_to_string(path) {
        Ok(t) => wire::unb64_32(t.trim()).with_context(|| format!("{} is corrupt", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
            let seed = wire::random::<32>();
            keep_private(path, wire::b64(&seed).as_bytes())?;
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
on_start = false        # share after every login, and whenever Deskstream starts
allow_input = false     # let viewers use the mouse and keyboard
input_devices = false   # Windows service: as a real keyboard and mouse, for games. Online ones may ban you for it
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
timing_log = false      # how long each step takes, to find a delay: deskstream log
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

        // The last one: no config, but the settings and the key come back.
        remove_server(&path, a).unwrap();
        assert!(!path.exists() && !dir.join("device.key").exists());
        let other = Server::place(&dir, None, "https://d.example");
        assert!(other.identity(true).unwrap().public() != keys[a], "no other relay gets that key");
        std::fs::remove_file(dir.join("device.key")).unwrap();
        let place = Server::place(&dir, None, a);
        assert_eq!(place.identity(true).unwrap().public(), keys[a]);
        let (first, kept) = create(&path, &place, a, Some("ka")).unwrap();
        assert!(kept && first.is(a) && urls() == [a] && same(a) && !left_file(&path).exists());
        let cfg = load(&path).unwrap();
        assert_eq!((cfg.server_key.as_deref(), cfg.share.fps, cfg.share.gpu.as_str()), (Some("ka"), 90, "x"));
        assert!(std::fs::read_to_string(&path).unwrap().contains("# mine"));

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
        assert!(!shared(&dir).unwrap() && !lock_file(&dir).exists());
        let first = lock(&dir).unwrap();
        assert!(first.is_some() && lock(&dir).unwrap().is_none() && shared(&dir).unwrap());
        drop(first);
        assert!(!shared(&dir).unwrap());
        assert!(lock(&dir).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_are_saved_and_nothing_else_changes() {
        let dir = folder();
        let path = dir.join("client.toml");
        let text = add_server(&template("https://a.example", Some("k")).replace("fps = 120", "fps = 90   # mine"), "https://b.example", None);
        std::fs::write(&path, &text).unwrap();
        let old = load(&path).unwrap().share;
        assert!(old.changes(&old).is_empty());
        let new = Share {
            enabled: true,
            clipboard: true,
            fps: 75,
            min_scale: 0.7,
            codecs: vec![Codec::Av1, Codec::H264],
            microphone_device: r#"a "b" \c"#.into(),
            gpu: "/dev/dri/renderD129".into(),
            ..old.clone()
        };
        save_share(&path, &old.changes(&new)).unwrap();
        let cfg = load(&path).unwrap();
        assert!(cfg.share == new && cfg.servers().len() == 2 && cfg.server_key.as_deref() == Some("k"));
        let now = std::fs::read_to_string(&path).unwrap();
        assert!(now.contains("fps = 75  # mine") && now.contains("# copy text between this machine and viewers"));
        assert_eq!(now.lines().count(), text.lines().count() + 1, "gpu was not there");
        save_share(&path, &new.changes(&old)).unwrap();
        assert!(load(&path).unwrap().share == old);

        // Every setting can be written.
        let all = Share::default().changes(&Share {
            enabled: true, on_start: true, allow_input: true, input_devices: true, clipboard: true, files: true, microphone: true, microphone_device: "x".into(), audio: false,
            display: "1".into(), resolution: "720p".into(), fps: 30, max_mbps: 5, min_scale: 1.0, codecs: vec![Codec::H264],
            encoder: "vaapi".into(), gpu: "x".into(), zero_copy: true, timing_log: true,
        });
        assert_eq!(all.len(), 19);
        save_share(&path, &all).unwrap();
        assert_eq!(load(&path).unwrap().share.min_scale, 1.0);

        // As people type them.
        for (typed, want) in [("fps=60", "60"), (" display = 1 ", "\"1\""), ("resolution=1440p", "\"1440p\""), ("gpu=\"x\"", "\"x\""), ("gpu=", "\"\""),
            ("codecs=av1, h264", "[\"av1\", \"h264\"]"), ("codecs=[\"h264\"]", "[\"h264\"]"), ("files=true", "true")] {
            let (key, value) = Share::default().typed(typed).unwrap();
            assert!(typed.trim().starts_with(key) && value == want, "{typed}: {value}");
            save_share(&path, &[(key, value)]).unwrap();
        }
        assert!(Share::default().typed("speed=1").is_err() && Share::default().typed("fps").is_err());

        // Not written the way this expects, or not allowed: left alone.
        let fps = |n: &str| [("fps", n.to_string())];
        for (text, values) in [
            ("server = \"https://a.example\"\nshare = { fps = 60 }\n", fps("50").to_vec()),
            ("server = \"https://a.example\"\n[share]\ncodecs = [\n  \"h264\",\n]\n", vec![("codecs", "[\"hevc\"]".to_string())]),
            ("server = \"https://a.example\"\n[share]\nfps = 60\n", fps("0").to_vec()),
            ("server = \"https://a.example\"\n[share]\nfps = 60\n", vec![("resolution", "\"big\"".to_string())]),
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(save_share(&path, &values).is_err(), "{text}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_change_of_the_file_leaves_what_is_being_edited() {
        let read = Share::default();
        let mut edited = Share { fps: 60, ..read.clone() };
        let now = Share { fps: 30, clipboard: true, ..read.clone() };
        read.follow(&now, &mut edited);
        assert!(edited == Share { fps: 60, clipboard: true, ..Share::default() });
        assert_eq!(now.changes(&edited), [("fps", "60".to_string())]);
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

    #[test]
    fn sections_with_a_comment_are_found() {
        let dir = std::env::temp_dir().join(format!("ds-note-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("client.toml");
        std::fs::write(&path, template("https://a.example", None).replace("[share]", "[ share ]   # mine")).unwrap();
        save_share(&path, &[("enabled", "true".into())]).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(load(&path).unwrap().share.enabled && text.contains("[ share ]   # mine") && !text.contains("[share]"));
        // What would not be a config any more is not written.
        assert!(write(&path, "server = 1").is_err() && write(&path, &text.replace("fps = 120", "fps = 0")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        // A link stays one, and nothing is left behind.
        #[cfg(unix)]
        {
            let link = dir.join("link.toml");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
            save_share(&link, &[("fps", "60".into())]).unwrap();
            assert!(link.is_symlink() && load(&path).unwrap().share.fps == 60);
            assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o777, 0o640);
        }
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| f.path().extension().unwrap() == "toml"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_is_typed_wrong_is_explained() {
        let why = |p: &str| Share::default().typed(p).unwrap_err().to_string();
        assert_eq!(why("fps=abc"), "fps is a number, not abc");
        assert_eq!(why("clipboard=yes"), "clipboard is true or false, not yes");
        assert!(why("codecs=vp9").starts_with("codecs cannot be [\"vp9\"]: unknown variant"), "{}", why("codecs=vp9"));
        assert!(why("fps=1.5").starts_with("fps cannot be 1.5"));
        assert_eq!(Share::default().typed("min_scale=1").unwrap().1, "1");
    }
}
