#![allow(deprecated)] // rustls marks its ring provider deprecated for lacking post-quantum key exchange
use crate::config::Config;
use anyhow::{Context, Result};
use futures_util::StreamExt;
use rustls::{
    ServerConfig,
    crypto::ring::{default_provider, sign::any_supported_type},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, pem::PemObject},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use std::{
    sync::{Arc, RwLock},
    time::{Duration, SystemTime},
};

pub struct Tls {
    pub quic: Arc<ServerConfig>,
    pub web: Arc<ServerConfig>,
    /// Answers Let's Encrypt's validation connections.
    pub acme: Option<Arc<ServerConfig>>,
    /// SHA-256 of the current self-signed certificate, for the browser.
    pub cert_hash: Arc<RwLock<Option<Vec<u8>>>>,
    /// SHA-256 of its public key, for clients. Survives certificate renewal.
    pub pin: Option<String>,
}

#[derive(Debug)]
struct Swappable(RwLock<Arc<CertifiedKey>>);

impl ResolvesServerCert for Swappable {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.read().unwrap().clone())
    }
}

fn from_files(c: &Config) -> Result<Arc<CertifiedKey>> {
    let (cert, key) = (c.cert.as_ref().unwrap(), c.key.as_ref().unwrap());
    let chain = CertificateDer::pem_file_iter(cert)
        .and_then(|i| i.collect::<Result<Vec<_>, _>>())
        .with_context(|| format!("cannot read {}", cert.display()))?;
    let key = PrivateKeyDer::from_pem_file(key).with_context(|| format!("cannot read {}", key.display()))?;
    let ck = CertifiedKey::new(chain, any_supported_type(&key)?);
    ck.keys_match().context("cert and key do not belong together")?;
    Ok(Arc::new(ck))
}

pub fn sha256(d: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, d).as_ref().to_vec()
}

/// Browsers accept a pinned certificate only if it is P-256 and valid for at most 14 days.
fn self_signed(c: &Config, key: &rcgen::KeyPair) -> Result<(Arc<CertifiedKey>, Vec<u8>)> {
    let mut p = rcgen::CertificateParams::new(vec![c.domain.clone()])?;
    let now = SystemTime::now();
    p.not_before = (now - Duration::from_secs(3600)).into();
    p.not_after = (now + Duration::from_secs(13 * 86400)).into();
    let cert = p.self_signed(key)?.der().clone();
    let hash = sha256(&cert);
    let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    Ok((Arc::new(CertifiedKey::new(vec![cert], any_supported_type(&der)?)), hash))
}

/// Whether a certificate made then should be replaced, well before it ends. Also when the clock was
/// ahead back then, as such a one is not valid yet.
fn is_old(made: SystemTime, now: SystemTime) -> bool {
    now.duration_since(made).map_or(true, |age| age >= Duration::from_secs(10 * 86400))
}

pub async fn setup(c: &Config) -> Result<Tls> {
    let provider = Arc::new(default_provider());
    let cert_hash = Arc::new(RwLock::new(None));
    let (mut acme, mut pin) = (None, None);

    let resolver: Arc<dyn ResolvesServerCert> = if let Some(email) = &c.acme_email {
        let mut roots = rustls::RootCertStore { roots: webpki_roots().to_vec() };
        if let Some(p) = &c.acme_root {
            roots.add(CertificateDer::from_pem_file(p).context("cannot read acme_root")?)?;
        }
        let client = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut a = rustls_acme::AcmeConfig::new_with_client_config([&c.domain], Arc::new(client))
            .contact_push(format!("mailto:{email}"))
            .cache(rustls_acme::caches::DirCache::new(c.state_dir.join("acme")))
            .directory_lets_encrypt(true);
        if let Some(d) = &c.acme_directory {
            a = a.directory(d);
        }
        let mut state = a.state();
        let resolver = state.resolver();
        acme = Some(state.challenge_rustls_config());
        tokio::spawn(async move {
            while let Some(ev) = state.next().await {
                match ev {
                    Ok(ok) => wire::log!("certificate: {ok:?}"),
                    Err(e) => wire::log!("certificate error: {e}"),
                }
            }
        });
        resolver
    } else if c.cert.is_some() {
        let r = Arc::new(Swappable(RwLock::new(from_files(c)?)));
        let (r2, c) = (r.clone(), c.clone());
        tokio::spawn(async move {
            let stamp = |c: &Config| std::fs::metadata(c.cert.as_ref().unwrap()).and_then(|m| m.modified()).ok();
            let mut seen = stamp(&c);
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                let now = stamp(&c);
                if now == seen {
                    continue;
                }
                match from_files(&c) {
                    Ok(k) => {
                        *r2.0.write().unwrap() = k;
                        seen = now;
                        wire::log!("certificate reloaded");
                    }
                    Err(e) => wire::log!("certificate not reloaded: {e:#}"),
                }
            }
        });
        r
    } else {
        let path = c.state_dir.join("self-signed.key");
        let key = match std::fs::read(&path) {
            // Empty after a first start on a full disk.
            Ok(der) if !der.is_empty() => rcgen::KeyPair::try_from(der).with_context(|| {
                format!("{} is damaged. Put back a copy of it, or delete it: then the server makes a new key, and every computer has to join again", path.display())
            })?,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).with_context(|| format!("cannot read {}", path.display())),
            _ => {
                let k = rcgen::KeyPair::generate()?;
                crate::store::write_private(&path, k.serialize_der())?;
                k
            }
        };
        let (ck, hash) = self_signed(c, &key)?;
        let parsed = rustls::server::ParsedCertificate::try_from(&ck.cert[0])?;
        let p = wire::b64(&sha256(&parsed.subject_public_key_info()));
        crate::store::write_private(&c.state_dir.join("server-key"), &p)?; // for the `enroll` command to print
        pin = Some(p);
        *cert_hash.write().unwrap() = Some(hash);
        let r = Arc::new(Swappable(RwLock::new(ck)));
        let (r2, c, h) = (r.clone(), c.clone(), cert_hash.clone());
        tokio::spawn(async move {
            let mut made = SystemTime::now();
            loop {
                // One long sleep would not count the time in which the computer itself sleeps.
                tokio::time::sleep(Duration::from_secs(60)).await;
                let now = SystemTime::now();
                if is_old(made, now) && let Ok((ck, hash)) = self_signed(&c, &key) {
                    made = now;
                    *r2.0.write().unwrap() = ck;
                    *h.write().unwrap() = Some(hash);
                }
            }
        });
        r
    };

    let make = |versions: &[&'static rustls::SupportedProtocolVersion], alpn: &[u8]| -> Result<Arc<ServerConfig>> {
        let mut s = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(versions)?
            .with_no_client_auth()
            .with_cert_resolver(resolver.clone());
        s.alpn_protocols = vec![alpn.to_vec()];
        Ok(Arc::new(s))
    };
    Ok(Tls {
        quic: make(&[&rustls::version::TLS13], b"h3")?,
        web: make(rustls::DEFAULT_VERSIONS, b"http/1.1")?,
        acme,
        cert_hash,
        pin,
    })
}

fn webpki_roots() -> &'static [rustls::pki_types::TrustAnchor<'static>] {
    webpki_roots::TLS_SERVER_ROOTS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificates_are_renewed_by_the_clock() {
        let made = SystemTime::now();
        let after = |days: u64| made + Duration::from_secs(days * 86400);
        assert!(!is_old(made, made) && !is_old(made, after(9)));
        assert!(is_old(made, after(10)) && is_old(made, after(15)));
        assert!(is_old(after(1), made), "the clock was set back");
    }
}
