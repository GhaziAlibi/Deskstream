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
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, watch},
};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest, http::HeaderValue};
use wire::{
    e2e::{self, Identity},
    frame,
    msg::{Auth, AuthResult, Challenge, HostTell},
    ws,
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
                                    Err(e) => eprintln!("viewer: {e:#}"),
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

pub async fn connect(server: &str, pin: Option<&str>, max_mbps: u32) -> Result<Conn> {
    let pin = match pin {
        Some(p) => Some(Pin::Known(wire::unb64_32(p).context("server_key is malformed")?.to_vec())),
        None => None,
    };
    open(server, pin, max_mbps).await
}

async fn open(server: &str, pin: Option<Pin>, max_mbps: u32) -> Result<Conn> {
    let pinned = pin.is_some();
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
        .with_context(|| format!("cannot resolve {host}"))?
        .collect();
    if addrs.is_empty() {
        bail!("{host} has no address");
    }
    let way = Arc::new(Way { url, host, bare, port, addrs, tls, max_mbps });
    let c = way.connect().await?;
    // Signing for another domain would let one relay log in to another in our name.
    if !pinned && !c.domain.eq_ignore_ascii_case(&way.host) {
        bail!("the relay at {} calls itself {}; fix `domain` in server.toml", way.host, c.domain);
    }
    Ok(c)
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
}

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
        let both = |q: anyhow::Error, t: anyhow::Error| if t.is::<Locked>() { t } else { anyhow::anyhow!("{q:#}. Over TCP: {t:#}") };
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
                Err(_) => anyhow::anyhow!("no answer from {addr}; is the server running, and is port {port} open for UDP in its firewall?"),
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
                Err(_) => anyhow::anyhow!("no answer from {addr}"),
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
        let mut ask = format!("wss://{}:{}{}", self.host, self.port, ws::COMPUTERS).into_client_request()?;
        // Cloudflare turns away what does not say what it is.
        ask.headers_mut().insert("user-agent", HeaderValue::from_static("deskstream"));
        let stream = match tokio_tungstenite::client_async_with_config(ask, tls, Some(ws::config())).await {
            Ok((s, _)) => s,
            Err(tungstenite::Error::Http(r)) => match r.status().as_u16() {
                300..=399 | 401 | 403 => return Err(Locked(self.host.clone()).into()),
                404 => bail!("the server does not know {}; it may be too old for this", ws::COMPUTERS),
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

impl Conn {
    pub async fn auth(&mut self, id: &Identity, role: &str, code: Option<&str>) -> Result<AuthResult> {
        let nonce = wire::unb64(&self.nonce).context("bad challenge")?;
        let sig = id.sign(e2e::RELAY_LABEL, &e2e::relay_challenge(&self.domain, role, &nonce));
        let a = Auth {
            role: role.into(),
            key: wire::b64(&id.public()),
            sig: wire::b64(&sig),
            host: (role == "join").then(|| crate::join::hostname()),
            pair: None,
            code: code.map(Into::into),
            login: None,
        };
        frame::write_json(&mut self.w, &a).await?;
        let r: AuthResult = tokio::time::timeout(Duration::from_secs(8), frame::read_json(&mut self.r)).await??;
        if !r.ok {
            bail!("the relay refused: {}", r.error.as_deref().unwrap_or("no reason given"));
        }
        Ok(r)
    }
}
