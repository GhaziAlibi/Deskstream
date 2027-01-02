use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{net::{IpAddr, SocketAddr}, path::PathBuf};
use wire::login::Account;

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Name clients use to reach the relay. Found automatically for a self-signed one.
    #[serde(default)]
    pub domain: String,
    /// Default: port 443 on IPv6 and IPv4. Browsers try a name's IPv6 address for QUIC and do not
    /// fall back, so a relay that has one must answer on it.
    #[serde(default = "listen")]
    pub listen: String,
    /// Get certificates from Let's Encrypt.
    pub acme_email: Option<String>,
    /// ACME directory, for testing or another CA.
    pub acme_directory: Option<String>,
    /// Extra root certificate for that directory.
    pub acme_root: Option<PathBuf>,
    /// Or use certificate files. They are reread when they change.
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    /// Or generate one, for a LAN or a first test.
    #[serde(default)]
    pub self_signed: bool,
    /// Address of the page when browsers come through an HTTP proxy, such as Cloudflare. Then they
    /// can get in only through that proxy, so that its login cannot be bypassed. Computers come
    /// through it as well, at `wire::ws::COMPUTERS`, or connect to `listen` directly over QUIC.
    pub public_url: Option<String>,
    /// Where that proxy connects from: addresses, or networks such as "172.18.0.0/16".
    #[serde(default = "trusted_proxies")]
    pub trusted_proxies: Vec<Net>,
    /// Computers can connect to `listen` directly only from addresses that somebody who logged in
    /// has put on a list on the page. Without this, any address gets an answer there.
    #[serde(default)]
    pub only_allowed_ips: bool,
    /// Where browsers reach `listen` past the proxy, such as "203.0.113.5:8443". Those that have
    /// logged in then get the picture over QUIC from there, if their address is on that list.
    pub direct_video: Option<SocketAddr>,
    /// Header in which it passes on the browser's address. The last address in it counts.
    #[serde(default = "client_ip_header")]
    pub client_ip_header: String,
    #[serde(default = "state_dir")]
    pub state_dir: PathBuf,
    /// Logs the traffic of every viewer, to find where a delay comes from.
    #[serde(default)]
    pub timing_log: bool,
    #[serde(default = "max_mbps")]
    pub max_mbps_per_session: u32,
    /// Asked of browsers before anything else. Without it, the page has no login.
    pub login: Option<Account>,
    /// Whoever has logged in may open every computer that agrees to it, without pairing.
    #[serde(default)]
    pub login_opens: bool,
}

fn listen() -> String {
    "[::]:443".into()
}
fn state_dir() -> PathBuf {
    DEFAULT_STATE.into()
}
fn max_mbps() -> u32 {
    80
}
fn trusted_proxies() -> Vec<Net> {
    ["127.0.0.1", "::1"].map(|a| Net::try_from(a.to_string()).unwrap()).into()
}
fn client_ip_header() -> String {
    "x-forwarded-for".into()
}

/// An address or a network.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(try_from = "String")]
pub struct Net(IpAddr, u32);

fn bits(ip: IpAddr) -> (u128, u32) {
    match ip {
        IpAddr::V4(a) => (a.to_bits().into(), 32),
        IpAddr::V6(a) => (a.to_bits(), 128),
    }
}

impl TryFrom<String> for Net {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        let bad = || format!("{s:?} is neither an address nor a network like \"172.18.0.0/16\"");
        let (ip, len) = s.split_once('/').map_or((s.as_str(), None), |(a, l)| (a, Some(l)));
        let ip: IpAddr = ip.parse().map_err(|_| bad())?;
        let most = bits(ip).1;
        let len = len.map_or(Ok(most), |l| l.parse().map_err(|_| bad()))?;
        if len > most { Err(bad()) } else { Ok(Self(first(ip, len), len)) }
    }
}

/// The first address of the network of this size that `ip` is in.
fn first(ip: IpAddr, len: u32) -> IpAddr {
    match ip {
        IpAddr::V4(a) => IpAddr::V4((a.to_bits() & u32::MAX.checked_shl(32 - len).unwrap_or(0)).into()),
        IpAddr::V6(a) => IpAddr::V6((a.to_bits() & u128::MAX.checked_shl(128 - len).unwrap_or(0)).into()),
    }
}

impl std::fmt::Display for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.1 == bits(self.0).1 { write!(f, "{}", self.0) } else { write!(f, "{}/{}", self.0, self.1) }
    }
}

impl Net {
    /// What stands for one customer: an address, or the /64 that IPv6 addresses are picked from.
    pub fn of(ip: IpAddr) -> Self {
        let len = if ip.is_ipv6() { 64 } else { 32 };
        Self(first(ip, len), len)
    }
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ((a, size), (b, other)) = (bits(self.0), bits(ip));
        size == other && (a ^ b).checked_shr(size - self.1).unwrap_or(0) == 0
    }
}

/// The host in an address like "https://stream.example.com", which must have nothing after it.
fn public_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let (host, port) = rest.split_once(':').map_or((rest, None), |(h, p)| (h, Some(p)));
    let ok = !host.is_empty() && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
    (ok && port.is_none_or(|p| p.parse::<u16>().is_ok())).then_some(host)
}

/// The address this machine uses towards the internet. Connecting a UDP socket sends nothing.
pub fn own_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("1.1.1.1:53").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

impl Config {
    pub fn port(&self) -> u16 {
        self.listen.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(443)
    }
    /// What to bind: `listen`, or all of IPv4 where that says all of IPv6 and there is none.
    pub fn address(&self) -> Result<std::net::SocketAddr> {
        let mut a: std::net::SocketAddr = self.listen.parse().context("listen must look like [::]:443 or 0.0.0.0:443")?;
        if a.ip() == std::net::Ipv6Addr::UNSPECIFIED && std::net::UdpSocket::bind("[::1]:0").is_err() {
            a.set_ip(std::net::Ipv4Addr::UNSPECIFIED.into());
        }
        Ok(a)
    }
    /// Where computers reach the relay. Behind a proxy, `domain` leads to the proxy instead.
    pub fn host(&self) -> String {
        if self.public_url.is_none() {
            return self.domain.clone();
        }
        let listen = self.listen.parse::<std::net::SocketAddr>().ok().filter(|a| !a.ip().is_unspecified());
        listen.map(|a| if a.is_ipv6() { format!("[{}]", a.ip()) } else { a.ip().to_string() })
            .or_else(own_ip).unwrap_or_else(|| "127.0.0.1".into())
    }
    pub fn url(&self) -> String {
        match self.port() {
            443 => format!("https://{}", self.host()),
            p => format!("https://{}:{p}", self.host()),
        }
    }
    pub fn trusts(&self, ip: IpAddr) -> bool {
        self.trusted_proxies.iter().any(|n| n.contains(ip))
    }
}

pub const DEFAULT_PATH: &str = "/etc/deskstream/server.toml";
/// What the service makes by itself, see `StateDirectory` in its unit.
pub const DEFAULT_STATE: &str = "/var/lib/deskstream";

/// What a server without a config file uses.
pub fn default_text() -> String {
    format!("self_signed = true\nlisten = \"[::]:{}\"\n", wire::DEFAULT_PORT)
}

pub fn load(path: &str) -> Result<Config> {
    let text = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && path == DEFAULT_PATH => default_text(),
        r => r.with_context(|| format!("cannot read {path}"))?,
    };
    parse(&text, path)
}

fn parse(text: &str, path: &str) -> Result<Config> {
    let mut c: Config = toml::from_str(text).with_context(|| format!("in {path}"))?;
    c.login = c.login.filter(|l| !l.is_off());
    if let Some(l) = &c.login {
        l.check().with_context(|| format!("in {path}"))?;
    }
    if c.login_opens && c.login.is_none() {
        bail!("{path}: login_opens = true lets everybody in who has logged in, so it needs a [login]");
    }
    if c.only_allowed_ips && (c.login.is_none() || c.public_url.is_none()) {
        bail!("{path}: only_allowed_ips = true is for a relay behind a proxy, with public_url and a [login]");
    }
    if let Some(a) = c.direct_video {
        if !c.only_allowed_ips || !c.self_signed {
            bail!("{path}: direct_video is for a relay behind a proxy, with only_allowed_ips = true and self_signed = true");
        }
        if a.ip().is_unspecified() || a.port() == 0 {
            bail!("{path}: direct_video must be the address and port that browsers connect to, such as \"203.0.113.5:8443\"");
        }
    }
    if let Some(url) = &mut c.public_url {
        *url = url.trim_end_matches('/').to_ascii_lowercase();
        let Some(host) = public_host(url) else {
            bail!("{path}: public_url must look like \"https://stream.example.com\"");
        };
        if c.domain.is_empty() {
            c.domain = host.into();
        } else if !c.domain.eq_ignore_ascii_case(host) {
            bail!("{path}: domain and public_url name different hosts; leave domain out");
        }
        if c.acme_email.is_some() {
            bail!("{path}: acme_email does not work behind a proxy; use self_signed = true, as the proxy has the certificate browsers see");
        }
    }
    if c.domain.is_empty() {
        if !c.self_signed {
            bail!("{path}: domain is missing");
        }
        c.domain = own_ip().unwrap_or_else(|| "127.0.0.1".into());
    }
    let files = c.cert.is_some() && c.key.is_some();
    if [c.acme_email.is_some(), files, c.self_signed].iter().filter(|x| **x).count() != 1 {
        bail!("{path}: set exactly one of acme_email, cert + key, or self_signed = true");
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks() {
        let net = |s: &str| Net::try_from(s.to_string());
        let has = |n: &str, ip: &str| net(n).unwrap().contains(ip.parse().unwrap());
        assert!(has("127.0.0.1", "127.0.0.1") && !has("127.0.0.1", "127.0.0.2"));
        assert!(has("172.18.0.0/16", "172.18.9.9") && !has("172.18.0.0/16", "172.19.0.1"));
        assert!(has("fd00::/8", "fd12::1") && !has("fd00::/8", "fe80::1"));
        assert!(has("0.0.0.0/0", "9.9.9.9") && !has("0.0.0.0/0", "::1") && has("::/0", "::1"));
        let shown = |s: &str| net(s).unwrap().to_string();
        assert_eq!([shown("1.2.3.4"), shown("1.2.3.4/24"), shown("1.2.3.4/0"), shown("fd12::1/8")], ["1.2.3.4", "1.2.3.0/24", "0.0.0.0/0", "fd00::/8"]);
        assert_eq!([Net::of([1, 2, 3, 4].into()).to_string(), Net::of("fd12:0:0:5:6::1".parse().unwrap()).to_string()], ["1.2.3.4", "fd12:0:0:5::/64"]);
        for bad in ["", "x", "1.2.3.4/33", "1.2.3.4/", "1.2.3.4/-1", "::1/129"] {
            assert!(net(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn behind_a_proxy() {
        let load = |t: &str| parse(t, "x");
        let c = load("public_url = \"https://Stream.Example.com/\"\nself_signed = true\nlisten = \"10.0.0.5:8443\"").unwrap();
        assert_eq!((c.domain.as_str(), c.public_url.as_deref()), ("stream.example.com", Some("https://stream.example.com")));
        assert_eq!(c.url(), "https://10.0.0.5:8443");
        assert!(c.trusts("127.0.0.1".parse().unwrap()) && !c.trusts("10.0.0.5".parse().unwrap()));
        for bad in ["http://a.example", "https://", "https://a.example/x", "https://a.example#x", "https://a b", "https://u@a.example", "https://a.example:x"] {
            assert!(load(&format!("public_url = {bad:?}\nself_signed = true")).is_err(), "{bad}");
        }
        assert!(load("public_url = \"https://a.example\"\ndomain = \"b.example\"\nself_signed = true").is_err());
        assert!(load("public_url = \"https://a.example\"\nacme_email = \"x@a.example\"").is_err());
        assert_eq!(load("domain = \"a.example\"\nself_signed = true").unwrap().url(), "https://a.example");
    }

    #[test]
    fn direct_video() {
        let good = toml::to_string(&Account::new("me", "correct horse").unwrap()).unwrap();
        let load = |t: &str| parse(&format!("public_url = \"https://a.example\"\nself_signed = true\n{t}\n[login]\n{good}"), "x").map(|c| c.direct_video);
        let on = "only_allowed_ips = true\ndirect_video = ";
        assert_eq!(load("only_allowed_ips = true").unwrap(), None);
        assert_eq!(load(&format!("{on}\"203.0.113.5:8443\"")).unwrap().unwrap().to_string(), "203.0.113.5:8443");
        assert_eq!(load(&format!("{on}\"[2001:db8::5]:8443\"")).unwrap().unwrap().to_string(), "[2001:db8::5]:8443");
        for bad in ["\"203.0.113.5\"", "\"0.0.0.0:8443\"", "\"203.0.113.5:0\"", "\"a.example:8443\"", "true"] {
            assert!(load(&format!("{on}{bad}")).is_err(), "{bad}");
        }
        assert!(load("direct_video = \"203.0.113.5:8443\"").is_err(), "open to every address");
    }

    #[test]
    fn login() {
        let load = |t: &str| parse(&format!("self_signed = true\n{t}"), "x").map(|c| c.login);
        let good = toml::to_string(&Account::new("me", "correct horse").unwrap()).unwrap();
        assert_eq!(load(&format!("[login]\n{good}")).unwrap().unwrap().user, "me");
        assert!(load("").unwrap().is_none());
        assert!(load(&format!("login_opens = true\n[login]\n{good}")).unwrap().is_some());
        for bad in ["", "[login]\nuser = \"\"\npassword = \"\""] {
            assert!(load(&format!("login_opens = true\n{bad}")).is_err(), "{bad}");
        }
        assert!(load("[login]\nuser = \"\"\npassword = \"\"").unwrap().is_none());
        for bad in ["", "user = \"me\"", "user = \"me\"\npassword = \"\"", "user = \"\"\npassword = \"x\"", "user = \"me\"\npassword = \"correct horse\""] {
            assert!(load(&format!("[login]\n{bad}")).is_err(), "{bad}");
        }
    }
}
