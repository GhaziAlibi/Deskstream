//! Measures the relay alone: plays a machine and a viewer, and times packets from one to the other.
//!   relay_load URL ENROLL_CODE MBPS SECONDS
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use rustls::{DigitallySignedStruct, Error, SignatureScheme, client::danger::*, pki_types::*};
use std::{sync::Arc, time::{Duration, Instant}};
use web_transport_quinn::{RecvStream, SendStream, Session};
use wire::{b64, e2e::{self, Identity}, frame, msg::*};

/// Accepts any certificate: this tool only ever talks to a relay under test.
#[derive(Debug)]
struct Anyone;
impl ServerCertVerifier for Anyone {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256, SignatureScheme::ED25519, SignatureScheme::RSA_PSS_SHA256]
    }
}

#[allow(deprecated)]
async fn login(url: &str, id: &Identity, role: &str, host: Option<&str>, code: Option<&str>) -> Result<(Session, SendStream, RecvStream, AuthResult)> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous().with_custom_certificate_verifier(Arc::new(Anyone)).with_no_client_auth();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let mut cfg = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    cfg.transport_config(Arc::new(wire::cc::transport(400)));
    let url: url::Url = url.parse()?;
    let conn = quinn::Endpoint::client("0.0.0.0:0".parse()?)?.connect_with(cfg, url.socket_addrs(|| Some(443))?[0], url.host_str().unwrap())?.await?;
    let s = Session::connect(conn, url).await?;
    let (mut w, mut r) = s.accept_bi().await?;
    let ch: Challenge = frame::read_json(&mut r).await?;
    let sig = id.sign(e2e::RELAY_LABEL, &e2e::relay_challenge(&ch.domain, role, &wire::unb64(&ch.nonce).unwrap()));
    let a = Auth { role: role.into(), key: b64(&id.public()), sig: b64(&sig), host: host.map(Into::into), pair: None, code: code.map(Into::into), login: None };
    frame::write_json(&mut w, &a).await?;
    let res: AuthResult = frame::read_json(&mut r).await?;
    ensure!(res.ok, "{role}: {:?}", res.error);
    Ok((s, w, r, res))
}

#[tokio::main]
async fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (url, mbps, secs) = (&a[0], a[2].parse::<f64>()?, a[3].parse::<f64>()?);
    let (host, viewer) = (Identity::from_seed(&wire::random()), Identity::from_seed(&wire::random()));
    let name = login(url, &host, "enroll", None, Some(&a[1])).await?.3.name.context("no name")?;
    let (hs, mut hw, _hr, _) = login(url, &host, "host", None, None).await?;
    frame::write_json(&mut hw, &HostCmd::Grant { key: b64(&viewer.public()) }).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (vs, _vw, _vr, _) = login(url, &viewer, "viewer", Some(&name), None).await?;
    let (_w, mut r) = hs.accept_bi().await?;
    let open: ViewerOpen = frame::read_json(&mut r).await?;
    frame::write_json(&mut hw, &HostCmd::Active { viewer: open.viewer }).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let start = Instant::now();
    let recv = tokio::spawn(async move {
        let mut late = vec![];
        while let Ok(Ok(d)) = tokio::time::timeout(Duration::from_secs(1), vs.read_datagram()).await {
            let sent = u64::from_be_bytes(d[..8].try_into().unwrap());
            late.push(start.elapsed().as_nanos() as u64 - sent);
        }
        late
    });
    // Eight packets at a time, as the real sender does.
    let gap = Duration::from_secs_f64(8.0 * 1120.0 * 8.0 / (mbps * 1e6));
    let sent = tokio::task::spawn_blocking(move || {
        let (mut n, mut next) = (0u64, Instant::now());
        while start.elapsed().as_secs_f64() < secs {
            for _ in 0..8 {
                let mut p = vec![0u8; 1120];
                p[..8].copy_from_slice(&(start.elapsed().as_nanos() as u64).to_be_bytes());
                let _ = hs.send_datagram(Bytes::from(p));
                n += 1;
            }
            next += gap;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        n
    }).await?;
    let mut late = recv.await?;
    late.sort();
    let at = |p: f64| late[((late.len() - 1) as f64 * p) as usize] as f64 / 1e6;
    println!("{sent} packets at {mbps} Mbps, {} lost; machine to viewer: median {:.2} ms, 99% {:.2} ms, worst {:.2} ms", sent - late.len() as u64, at(0.5), at(0.99), at(1.0));
    Ok(())
}
