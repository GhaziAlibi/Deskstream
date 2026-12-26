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
    #[serde(default = "key_file")]
    pub key_file: PathBuf,
    #[serde(default)]
    pub share: Share,
    /// Where the config file lives; everything else is kept beside it.
    #[serde(skip)]
    pub dir: PathBuf,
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
        .with_context(|| format!("cannot read {}; run `deskstream enroll` first", path.display()))?;
    let mut c: Config = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    c.dir = std::path::absolute(path)?.parent().context("bad config path")?.into();
    let s = &c.share;
    if !(1..=480).contains(&s.fps) || s.max_mbps == 0 || s.codecs.is_empty() || !(0.1..=1.0).contains(&s.min_scale) {
        bail!("{}: fps must be 1-480, max_mbps above 0, min_scale 0.1-1, codecs not empty", path.display());
    }
    s.max_height().with_context(|| format!("in {}", path.display()))?;
    Ok(c)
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
    pub fn identity(&self) -> Result<Identity> {
        identity(&self.dir.join(&self.key_file), false)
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

/// Notes where browsers find the page, as the relay said when this machine connected.
pub fn save_page(dir: &Path, url: Option<&str>) -> Result<()> {
    let file = dir.join("page");
    match url.filter(|u| is_page(u)) {
        Some(u) => write_private(&file, u.as_bytes()),
        None if file.exists() => Ok(std::fs::remove_file(&file)?),
        None => Ok(()),
    }
}

/// It ends up in links that people open, so it must be a plain address.
fn is_page(u: &str) -> bool {
    u.parse::<url::Url>().is_ok_and(|p| p.scheme() == "https" && p.origin().ascii_serialization() == u)
}

impl Config {
    /// Where browsers find the page. The same as `server` unless the relay is behind a proxy.
    pub fn page(&self) -> String {
        std::fs::read_to_string(self.dir.join("page")).ok().filter(|u| is_page(u))
            .unwrap_or_else(|| self.server.trim_end_matches('/').into())
    }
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

pub fn identity(path: &Path, create: bool) -> Result<Identity> {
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
    let pin = pin.map(|p| format!("server_key = {p:?}\n")).unwrap_or_default();
    format!(
        r#"server = {url:?}
{pin}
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
