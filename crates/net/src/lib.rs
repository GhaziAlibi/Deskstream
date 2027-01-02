//! Connections to a relay, for the machines that share and for the native viewer.

use anyhow::{Context, Result, bail};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use std::{
    collections::BTreeSet,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use bytes::Bytes;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, watch},
};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest, http::HeaderValue};
use wire::{
    e2e::{self, Identity},
    frame,
    msg::{Auth, AuthResult, Challenge, HostTell},
    DEFAULT_PORT, ws,
};

pub type SendStream = Box<dyn AsyncWrite + Unpin + Send>;
pub type RecvStream = Box<dyn AsyncRead + Unpin + Send>;

/// How long QUIC, which is faster, may take before TCP is tried as well.
const GRACE: Duration = Duration::from_millis(2500);

/// Relays that were reached over TCP the last time. There it is not held back again.
static OVER_TCP: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// A connection to a relay: over QUIC, or over a WebSocket where that does not get through, as with
/// an HTTP proxy such as Cloudflare.
#[derive(Clone)]
pub enum Session {
    Quic(web_transport_quinn::Session),
    Ws(Arc<Ws>),
}

pub struct Ws {
    out: ws::Out,
    datagrams: tokio::sync::Mutex<mpsc::Receiver<Bytes>>,
    ended: watch::Receiver<Option<String>>,
    /// For further connections, one for each viewer.
    way: Arc<Way>,
}

impl Session {
    pub fn send_datagram(&self, d: Bytes) {
        match self {
            Self::Quic(s) => drop(s.send_datagram(d)),
            Self::Ws(s) => s.out.datagram(d),
        }
    }
    /// `None` when the connection has ended.
    pub async fn read_datagram(&self) -> Option<Bytes> {
        match self {
            Self::Quic(s) => s.read_datagram().await.ok(),
            Self::Ws(s) => s.datagrams.lock().await.recv().await,
        }
    }
    pub fn max_datagram_size(&self) -> usize {
        match self {
            Self::Quic(s) => s.max_datagram_size(),
            Self::Ws(_) => usize::MAX,
        }
    }
    /// As QUIC measured it. `None` over TCP.
    pub fn rtt(&self) -> Option<Duration> {
        match self {
            Self::Quic(s) => Some(s.rtt()),
            Self::Ws(_) => None,
        }
    }
    /// Over TCP, since the last call: datagrams dropped, and the longest that one waited to be sent.
    pub fn traffic(&self) -> Option<(u32, Duration)> {
        match self {
            Self::Quic(_) => None,
            Self::Ws(s) => Some(s.out.traffic()),
        }
    }
    pub fn close(&self, why: &'static str) {
        match self {
            Self::Quic(s) => s.close(0, why.as_bytes()),
            Self::Ws(s) => s.out.close(why),
        }
    }
    /// Waits for the end, and says why it came.
    pub async fn closed(&self) -> anyhow::Error {
        match self {
            Self::Quic(s) => s.closed().await.into(),
            Self::Ws(s) => {
                let why = s.ended.clone().wait_for(Option::is_some).await.ok().and_then(|w| w.clone());
                anyhow::anyhow!(why.unwrap_or("connection closed".into()))
            }
        }
    }

    /// The streams the relay opens to a machine that is online, one for each viewer. `r` is where
    /// the relay asks for them over a WebSocket.
    pub fn incoming(&self, mut r: RecvStream, id: Arc<Identity>) -> mpsc::Receiver<(SendStream, RecvStream)> {
        let (tx, rx) = mpsc::channel(8);
        let (session, gone) = (self.clone(), tx.clone());
        tokio::spawn(async move {
            let work = async {
                match &session {
                    Self::Quic(s) => {
                        while let Ok((w, r)) = s.accept_bi().await {
                            let _ = tx.send((Box::new(w) as SendStream, Box::new(r) as RecvStream)).await;
                        }
                    }
                    Self::Ws(s) => {
                        while let Ok(HostTell::Open { token }) = frame::read_json(&mut r).await {
                            let (way, id, tx) = (s.way.clone(), id.clone(), tx.clone());
                            tokio::spawn(async move {
                                let open = async {
                                    let mut c = way.tcp().await?;
                                    c.auth(&id, "stream", Some(&token)).await?;
                                    anyhow::Ok((c.w, c.r))
                                };
                                match open.await {
                                    Ok(s) => drop(tx.send(s).await),
                                    Err(e) => wire::log!("viewer: {e:#}"),
                                }
                            });
                        }
                    }
                }
            };
            tokio::select! { _ = work => {}, _ = gone.closed() => {} }
        });
        rx
    }
}

pub struct Conn {
    pub session: Session,
    pub w: SendStream,
    pub r: RecvStream,
    domain: String,
    nonce: String,
    // Dropping the endpoint would not close the connection, but keeping it makes ownership clear.
    _endpoint: Option<quinn::Endpoint>,
}

/// Accepts exactly one public key, for relays with a self-signed certificate.
#[derive(Debug)]
struct Pinned(Pin, Arc<CryptoProvider>);

#[derive(Debug)]
enum Pin {
    Known(Vec<u8>),
    /// First contact: accept and remember.
    Learn(Arc<Mutex<Option<String>>>),
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime)
        -> Result<ServerCertVerified, rustls::Error> {
        let spki = rustls::server::ParsedCertificate::try_from(cert)?.subject_public_key_info();
        let hash = ring::digest::digest(&ring::digest::SHA256, &spki);
        match &self.0 {
            Pin::Known(k) if hash.as_ref() == k => {}
            Pin::Known(_) => return Err(rustls::Error::General("the relay's key does not match server_key".into())),
            Pin::Learn(slot) => *slot.lock().unwrap() = Some(wire::b64(hash.as_ref())),
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct)
        -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not used".into()))
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct)
        -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.1.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}

/// Connects to a self-signed relay for the first time, and returns its key to remember.
pub async fn connect_first(server: &str) -> Result<(Conn, String)> {
    let slot = Arc::new(Mutex::new(None));
    let c = open(server, Some(Pin::Learn(slot.clone())), 10).await?;
    let key = slot.lock().unwrap().take().context("the server showed no certificate")?;
    Ok((c, key))
}

/// "1.2.3.4", "1.2.3.4:9000", "name.example.com" or a full https address, to a full address.
/// The flag says whether to expect a self-signed certificate.
pub fn parse(address: &str) -> Result<(String, bool)> {
    let given = if address.contains("://") { address.to_string() } else { format!("https://{address}") };
    let u: url::Url = given.parse().with_context(|| format!("{address} is not an address"))?;
    if u.scheme() != "https" {
        bail!("the address must start with https:// or be just an IP or a name");
    }
    let host = u.host_str().context("the address has no host")?;
    // No host is called that, and the window puts the address in a command line on Windows.
    if !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b)) {
        bail!("{address} is not an address");
    }
    // A public name can have a real certificate, so a bad one there is a warning sign.
    let own = !matches!(u.host(), Some(url::Host::Domain(d)) if d.contains('.') && !d.ends_with(".local") && !d.ends_with(".lan"));
    let port = u.port().unwrap_or(if own && !address.contains("://") { DEFAULT_PORT } else { 443 });
    Ok((if port == 443 { format!("https://{host}") } else { format!("https://{host}:{port}") }, own))
}

pub async fn connect(server: &str, pin: Option<&str>, max_mbps: u32) -> Result<Conn> {
    let pin = match pin {
        Some(p) => Some(Pin::Known(wire::unb64_32(p).context("server_key is malformed")?.to_vec())),
        None => None,
    };
    open(server, pin, max_mbps).await
}

/// How a server is known.
#[derive(Clone)]
pub enum Known {
    /// By a certificate from an authority.
    Public,
    /// By this key.
    Key(String),
    /// Not at all: whatever key it shows is accepted, and to be remembered.
    New(Arc<Mutex<Option<String>>>),
}

impl Known {
    fn pin(&self) -> Result<Option<Pin>> {
        Ok(match self {
            Self::Public => None,
            Self::Key(k) => Some(Pin::Known(wire::unb64_32(k).context("the server's key is malformed")?.to_vec())),
            Self::New(slot) => Some(Pin::Learn(slot.clone())),
        })
    }
}

/// Connects the way browsers do, which is what the relay wants from those who watch.
pub async fn connect_to_page(server: &str, known: &Known, over_tcp: bool) -> Result<Conn> {
    let pin = known.pin()?;
    let pinned = pin.is_some();
    let mut way = way(server, pin, 10).await?;
    way.page = true;
    let way = Arc::new(way);
    checked(if over_tcp { way.tcp().await? } else { way.connect().await? }, &way, pinned)
}

/// What the page's server answered.
pub struct Answer {
    pub status: u16,
    head: String,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
    }
}

/// One request to the page's server.
pub async fn request(server: &str, known: &Known, path: &str, cookie: Option<&str>, json: Option<String>) -> Result<Answer> {
    let way = way(server, known.pin()?, 10).await?;
    let work = async {
        let mut tls = way.tls.clone();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let tcp = tokio::net::TcpStream::connect(way.addrs.as_slice()).await?;
        let name = ServerName::try_from(way.bare.clone())?;
        let mut s = tokio_rustls::TlsConnector::from(Arc::new(tls)).connect(name, tcp).await?;
        let mut q = format!("{} {path} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: deskstream\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
            if json.is_some() { "POST" } else { "GET" }, way.host, way.port);
        if let Some(c) = cookie {
            q += &format!("Cookie: {c}\r\n");
        }
        if let Some(j) = &json {
            q += &format!("Content-Type: application/json\r\nContent-Length: {}\r\n", j.len());
        }
        q += "\r\n";
        q += json.as_deref().unwrap_or("");
        s.write_all(q.as_bytes()).await?;
        s.flush().await?;
        let mut got = vec![];
        loop {
            if let Some(a) = answer(&got, false)? {
                return Ok(a);
            }
            if got.len() > 1 << 20 {
                bail!("the server's answer is too long");
            }
            match s.read_buf(&mut got).await {
                Ok(n) if n > 0 => {}
                // Not every server says goodbye properly.
                _ => return answer(&got, true)?.context("the server's answer is incomplete"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), work).await.map_err(|_| anyhow::anyhow!("no answer from {}", way.host))?
}

/// Reads an answer, if all of it is there. `ended`: no more will come.
fn answer(got: &[u8], ended: bool) -> Result<Option<Answer>> {
    let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else { return Ok(None) };
    let head = String::from_utf8_lossy(&got[..end]).into_owned();
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).context("the server's answer is not HTTP")?;
    let mut a = Answer { status, head, body: vec![] };
    let mut rest = &got[end + 4..];
    if a.header("transfer-encoding").is_some_and(|t| t.eq_ignore_ascii_case("chunked")) {
        loop {
            let Some(at) = rest.windows(2).position(|w| w == b"\r\n") else { return Ok(None) };
            let size = std::str::from_utf8(&rest[..at])?.split(';').next().unwrap().trim();
            let n = usize::from_str_radix(size, 16).context("bad chunk")?;
            if n == 0 {
                return Ok(Some(a));
            }
            let Some(part) = n.checked_add(at + 4).and_then(|_| rest.get(at + 2..at + 2 + n)) else { return Ok(None) };
            a.body.extend(part);
            let Some(next) = rest.get(at + 4 + n..) else { return Ok(None) };
            rest = next;
        }
    }
    a.body = match a.header("content-length").and_then(|l| l.parse::<usize>().ok()) {
        _ if status == 204 => vec![],
        Some(n) if rest.len() >= n => rest[..n].to_vec(),
        None if ended => rest.to_vec(),
        _ => return Ok(None),
    };
    Ok(Some(a))
}

async fn open(server: &str, pin: Option<Pin>, max_mbps: u32) -> Result<Conn> {
    let pinned = pin.is_some();
    let way = Arc::new(way(server, pin, max_mbps).await?);
    checked(way.connect().await?, &way, pinned)
}

/// Signing for another domain would let one relay log in to another in our name. One with a pinned key
/// may call itself anything, as it is the only one that knows the key we sign with there.
fn checked(c: Conn, way: &Way, pinned: bool) -> Result<Conn> {
    if !pinned && !c.domain.eq_ignore_ascii_case(&way.host) {
        bail!("the server at {} calls itself {}; change `domain` in its server.toml", way.host, c.domain);
    }
    Ok(c)
}

async fn way(server: &str, pin: Option<Pin>, max_mbps: u32) -> Result<Way> {
    let url: url::Url = server.parse().context("server must look like https://stream.example.com")?;
    if url.scheme() != "https" {
        bail!("server must start with https://");
    }
    let host = url.host_str().context("server has no host name")?.to_string();
    let port = url.port().unwrap_or(443);

    #[allow(deprecated)] // for lacking post-quantum key exchange
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let tls = if let Some(p) = pin {
        tls.dangerous().with_custom_certificate_verifier(Arc::new(Pinned(p, provider))).with_no_client_auth()
    } else {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        tls.with_root_certificates(roots).with_no_client_auth()
    };
    let bare = host.trim_matches(['[', ']']).to_string();
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((bare.as_str(), port))
        .await
        .map_err(|e| anyhow::Error::from(e).context(NoAnswer(format!("cannot find {host}. Check the address, and that this computer is online"))))?
        .collect();
    if addrs.is_empty() {
        bail!("{host} has no address");
    }
    Ok(Way { url, host, bare, port, addrs, tls, max_mbps, page: false })
}

/// How to reach a relay.
struct Way {
    url: url::Url,
    host: String,
    /// Without the brackets of an IPv6 address.
    bare: String,
    port: u16,
    addrs: Vec<SocketAddr>,
    tls: rustls::ClientConfig,
    max_mbps: u32,
    /// Whether to connect where the page does.
    page: bool,
}

/// Nobody answers there. The details come as its cause, and help only those who look for them.
#[derive(Debug)]
pub struct NoAnswer(String);

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoAnswer {}

/// An error as people should read it.
pub fn plain(e: &anyhow::Error) -> String {
    if e.is::<NoAnswer>() { e.to_string() } else { format!("{e:#}") }
}

/// Whether nothing came back at all, rather than an answer that did not do.
fn silent(e: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    e.chain().any(|c| {
        c.is::<Late>() || matches!(c.downcast_ref(), Some(quinn::ConnectionError::TimedOut))
            || c.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), ConnectionRefused | TimedOut | HostUnreachable | NetworkUnreachable | NetworkDown | AddrNotAvailable))
    })
}

#[derive(Debug)]
struct Late(String);

impl std::fmt::Display for Late {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "no answer from {}", self.0)
    }
}

impl std::error::Error for Late {}

/// The proxy in front of the relay wants a login, which no other way would change.
#[derive(Debug)]
struct Locked(String);

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} asks for a login at {}; the proxy in front of the server has to let computers past it there. \
            With Cloudflare Access, that is a Bypass policy for this path", self.0, ws::COMPUTERS)
    }
}

impl std::error::Error for Locked {}

impl Way {
    async fn connect(self: &Arc<Self>) -> Result<Conn> {
        let c = self.race().await?;
        let mut known = OVER_TCP.lock().unwrap();
        match &c.session {
            Session::Quic(_) => known.remove(self.url.as_str()),
            Session::Ws(_) => known.insert(self.url.to_string()),
        };
        Ok(c)
    }

    /// The first that gets through.
    async fn race(self: &Arc<Self>) -> Result<Conn> {
        let grace = if OVER_TCP.lock().unwrap().contains(self.url.as_str()) { Duration::ZERO } else { GRACE };
        let (quic, tcp) = (self.quic(), self.tcp());
        tokio::pin!(quic, tcp);
        let both = |q: anyhow::Error, t: anyhow::Error| {
            let (nobody, e) = (silent(&q) && silent(&t), anyhow::anyhow!("{q:#}. Over TCP: {t:#}"));
            match () {
                _ if t.is::<Locked>() => t,
                _ if nobody => e.context(NoAnswer(format!(
                    "no answer from {}. Check the address, that the server runs, and that port {} is open there for TCP and UDP", self.host, self.port))),
                _ => e,
            }
        };
        let failed = tokio::select! {
            r = &mut quic => match r {
                Ok(c) => return Ok(c),
                Err(e) => Some(e),
            },
            _ = tokio::time::sleep(grace) => None,
        };
        if let Some(q) = failed {
            return tcp.await.map_err(|t| both(q, t));
        }
        tokio::select! {
            r = &mut quic => match r {
                Ok(c) => Ok(c),
                Err(q) => tcp.await.map_err(|t| both(q, t)),
            },
            r = &mut tcp => match r {
                Ok(c) => Ok(c),
                Err(t) => quic.await.map_err(|q| both(q, t)),
            },
        }
    }

    async fn quic(&self) -> Result<Conn> {
        let mut tls = self.tls.clone();
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let mut cfg = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
        cfg.transport_config(Arc::new(wire::cc::transport(self.max_mbps * 2)));
        let (host, port) = (&self.host, self.port);
        let mut last = None;
        for &addr in &self.addrs {
            let local: SocketAddr = if addr.is_ipv6() { "[::]:0".parse()? } else { "0.0.0.0:0".parse()? };
            let attempt = async {
                let endpoint = quinn::Endpoint::client(local)?;
                let conn = endpoint.connect_with(cfg.clone(), addr, &self.bare)?.await?;
                let session = web_transport_quinn::Session::connect(conn, self.url.clone()).await?;
                let (w, mut r) = session.accept_bi().await?;
                let c: Challenge = frame::read_json(&mut r).await?;
                anyhow::Ok(Conn { session: Session::Quic(session), w: Box::new(w), r: Box::new(r), domain: c.domain, nonce: c.nonce, _endpoint: Some(endpoint) })
            };
            last = Some(match tokio::time::timeout(Duration::from_secs(8), attempt).await {
                Ok(Ok(c)) => return Ok(c),
                Ok(Err(e)) => e.context(format!("cannot connect to {host}:{port} ({addr})")),
                Err(_) => Late(addr.to_string()).into(),
            });
        }
        Err(last.context("no address")?)
    }

    async fn tcp(self: &Arc<Self>) -> Result<Conn> {
        let mut last = None;
        for &addr in &self.addrs {
            last = Some(match tokio::time::timeout(Duration::from_secs(8), self.websocket(addr)).await {
                Ok(Ok(c)) => return Ok(c),
                Ok(Err(e)) => e,
                Err(_) => Late(addr.to_string()).into(),
            });
        }
        Err(last.context("no address")?)
    }

    async fn websocket(self: &Arc<Self>, addr: SocketAddr) -> Result<Conn> {
        let tcp = tokio::net::TcpStream::connect(addr).await?;
        tcp.set_nodelay(true)?;
        keep_queue_short(&tcp);
        let mut tls = self.tls.clone();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let name = ServerName::try_from(self.bare.clone())?;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(tls)).connect(name, tcp).await?;
        let path = if self.page { ws::PAGE } else { ws::COMPUTERS };
        let mut ask = format!("wss://{}:{}{path}", self.host, self.port).into_client_request()?;
        if self.page {
            // Only a page may come this way, and it says which one it is.
            ask.headers_mut().insert("origin", HeaderValue::from_str(&self.url.origin().ascii_serialization())?);
        }
        // Cloudflare turns away what does not say what it is.
        ask.headers_mut().insert("user-agent", HeaderValue::from_static("deskstream"));
        let stream = match tokio_tungstenite::client_async_with_config(ask, tls, Some(ws::config())).await {
            Ok((s, _)) => s,
            Err(tungstenite::Error::Http(r)) => match r.status().as_u16() {
                300..=399 | 401 | 403 if self.page => bail!("the proxy in front of {} asks for a login of its own, which only works in a browser", self.host),
                300..=399 | 401 | 403 => return Err(Locked(self.host.clone()).into()),
                404 => bail!("the server does not know {path}; it may be too old for this"),
                n => bail!("the server answered with error {n}"),
            },
            Err(e) => return Err(e.into()),
        };
        let mut e = ws::run(stream);
        let c: Challenge = frame::read_json(&mut e.r).await?;
        let session = Ws { out: e.out, datagrams: e.datagrams.into(), ended: e.ended, way: self.clone() };
        Ok(Conn { session: Session::Ws(Arc::new(session)), w: Box::new(e.w), r: Box::new(e.r), domain: c.domain, nonce: c.nonce, _endpoint: None })
    }
}

/// The system would queue megabytes when the network slows down, and show them seconds late. What
/// does not fit is dropped before it is sent instead, see `ws::Out::datagram`.
fn keep_queue_short(_s: &tokio::net::TcpStream) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let bytes: libc::c_int = 128 << 10;
        // SAFETY: the socket is open, and the option takes one int.
        unsafe {
            libc::setsockopt(_s.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_NOTSENT_LOWAT, (&raw const bytes).cast(), size_of_val(&bytes) as _);
        }
    }
}

/// What goes along with some roles, see `Auth`.
#[derive(Default)]
pub struct Extra {
    pub host: Option<String>,
    pub pair: Option<String>,
    pub code: Option<String>,
    pub login: Option<String>,
}

impl Conn {
    pub async fn auth(&mut self, id: &Identity, role: &str, code: Option<&str>) -> Result<AuthResult> {
        let r = self.ask(id, role, Extra { code: code.map(Into::into), ..Default::default() }).await?;
        if !r.ok {
            bail!("the server refused: {}", r.error.as_deref().unwrap_or("no reason given"));
        }
        Ok(r)
    }

    /// Like `auth`, but returns a refusal as well.
    pub async fn ask(&mut self, id: &Identity, role: &str, extra: Extra) -> Result<AuthResult> {
        let nonce = wire::unb64(&self.nonce).context("bad challenge")?;
        let sig = id.sign(e2e::RELAY_LABEL, &e2e::relay_challenge(&self.domain, role, &nonce));
        let a = Auth {
            role: role.into(),
            key: wire::b64(&id.public()),
            sig: wire::b64(&sig),
            host: extra.host,
            pair: extra.pair,
            code: extra.code,
            login: extra.login,
        };
        frame::write_json(&mut self.w, &a).await?;
        Ok(tokio::time::timeout(Duration::from_secs(8), frame::read_json(&mut self.r)).await??)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        let ok = |t: &str, ended| answer(t.as_bytes(), ended).unwrap();
        let a = ok("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nset-cookie: a=b; Path=/\r\n\r\nhi and more", false).unwrap();
        assert_eq!((a.status, a.header("Set-Cookie"), &a.body[..]), (200, Some("a=b; Path=/"), &b"hi"[..]));
        let chunks = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n";
        assert_eq!(ok(chunks, false).unwrap().body, b"abcde");
        for n in 0..chunks.len() - 4 {
            assert!(ok(&chunks[..n], false).is_none(), "{n}");
        }
        assert!(ok("HTTP/1.1 204 No Content\r\n\r\n", false).unwrap().body.is_empty());
        assert!(ok("HTTP/1.1 200 OK\r\n\r\nall", false).is_none());
        assert_eq!(ok("HTTP/1.1 200 OK\r\n\r\nall", true).unwrap().body, b"all");
        assert!(answer(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n", false).unwrap().is_none());
    }

    #[test]
    fn addresses() {
        for (a, url, own) in [
            ("51.2.3.4", "https://51.2.3.4:8443", true),
            ("51.2.3.4:9000", "https://51.2.3.4:9000", true),
            ("https://51.2.3.4:8443", "https://51.2.3.4:8443", true),
            ("myserver", "https://myserver:8443", true),
            ("stream.example.com", "https://stream.example.com", false),
            ("[2001:db8::1]", "https://[2001:db8::1]:8443", true),
        ] {
            assert_eq!(parse(a).unwrap(), (url.to_string(), own), "{a}");
        }
        assert!(parse("http://x").is_err());
        for bad in ["a.example&calc", "a.example\"&calc", "a.example;x", "$(x)", "`x`", "a'b"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(parse("my_pc").unwrap().0, "https://my_pc:8443");
    }
}
