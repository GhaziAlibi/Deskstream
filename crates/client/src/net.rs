use anyhow::{Context, Result, bail};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use web_transport_quinn::{RecvStream, SendStream, Session};
use wire::{
    e2e::{self, Identity},
    frame,
    msg::{Auth, AuthResult, Challenge},
};

pub struct Conn {
    pub session: Session,
    pub w: SendStream,
    pub r: RecvStream,
    domain: String,
    nonce: String,
    // Dropping the endpoint would not close the connection, but keeping it makes ownership clear.
    _endpoint: quinn::Endpoint,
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
    let mut tls = if let Some(p) = pin {
        tls.dangerous().with_custom_certificate_verifier(Arc::new(Pinned(p, provider))).with_no_client_auth()
    } else {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        tls.with_root_certificates(roots).with_no_client_auth()
    };
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let mut cfg = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    cfg.transport_config(Arc::new(wire::cc::transport(max_mbps * 2)));

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.trim_matches(['[', ']']), port))
        .await
        .with_context(|| format!("cannot resolve {host}"))?
        .collect();
    let mut last = anyhow::anyhow!("{host} has no address");
    for addr in addrs {
        let local: SocketAddr = if addr.is_ipv6() { "[::]:0".parse()? } else { "0.0.0.0:0".parse()? };
        let attempt = async {
            let endpoint = quinn::Endpoint::client(local)?;
            let conn = endpoint.connect_with(cfg.clone(), addr, host.trim_matches(['[', ']']))?.await?;
            let session = Session::connect(conn, url.clone()).await?;
            let (w, mut r) = session.accept_bi().await?;
            let c: Challenge = frame::read_json(&mut r).await?;
            anyhow::Ok(Conn { session, w, r, domain: c.domain, nonce: c.nonce, _endpoint: endpoint })
        };
        match tokio::time::timeout(Duration::from_secs(8), attempt).await {
            Ok(Ok(c)) => {
                // Signing for another domain would let one relay log in to another in our name.
                if !pinned && !c.domain.eq_ignore_ascii_case(&host) {
                    bail!("the relay at {host} calls itself {}; fix `domain` in server.toml", c.domain);
                }
                return Ok(c);
            }
            Ok(Err(e)) => last = e.context(format!("cannot connect to {host}:{port} ({addr})")),
            Err(_) => last = anyhow::anyhow!("no answer from {addr}; is the server running, and is port {port} open for UDP in its firewall?"),
        }
    }
    Err(last)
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
