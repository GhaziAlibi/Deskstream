//! The viewer page, and WebSocket for networks that block UDP.

use crate::{
    login::{self, Outcome},
    relay::{self, Guard, Link, MAX_PENDING, MAX_PROXY, Peer, Relay},
    tls::Tls,
};
use anyhow::{Result, bail};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, handshake::derive_accept_key, protocol::{Role, WebSocketConfig}},
};

const FILES: &[(&str, &str, &str)] = &[
    ("/", "text/html; charset=utf-8", include_str!("../../../web/index.html")),
    ("/main.js", "text/javascript", include_str!("../../../web/main.js")),
    ("/worker.js", "text/javascript", include_str!("../../../web/worker.js")),
    ("/files.js", "text/javascript", include_str!("../../../web/files.js")),
    ("/record.js", "text/javascript", include_str!("../../../web/record.js")),
    ("/mic.js", "text/javascript", include_str!("../../../web/mic.js")),
    ("/voice.js", "text/javascript", include_str!("../../../web/voice.js")),
    ("/wire.js", "text/javascript", include_str!("../../../web/wire.js")),
    ("/sound.js", "text/javascript", include_str!("../../../web/sound.js")),
    ("/probe.js", "text/javascript", include_str!("../../../web/probe.js")),
    ("/keys.js", "text/javascript", include_str!("../../../web/keys.js")),
];
const HEADERS: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
Content-Security-Policy: default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'unsafe-inline'; \
img-src data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
Strict-Transport-Security: max-age=31536000\r\n";
/// For answers that depend on who asks.
const PRIVATE: &str = "Cache-Control: no-store\r\n";

pub async fn serve(relay: Arc<Relay>, listener: TcpListener, tls: Tls) -> Result<()> {
    let tls = Arc::new(tls);
    let proxied = relay.cfg.public_url.is_some();
    let mut warned = false;
    loop {
        let (tcp, addr) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                eprintln!("accept: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let ip = addr.ip().to_canonical();
        if proxied && !relay.cfg.trusts(ip) {
            // Once, as anybody can cause it.
            if !std::mem::replace(&mut warned, true) {
                eprintln!("refused a connection from {ip}, which is not in trusted_proxies");
            }
            continue;
        }
        let Some(guard) = relay.admit(ip, if proxied { MAX_PROXY } else { MAX_PENDING }) else { continue };
        let (relay, tls) = (relay.clone(), tls.clone());
        tokio::spawn(async move {
            let _ = tcp.set_nodelay(true);
            let _ = connection(relay, tls, tcp, ip, guard).await;
        });
    }
}

async fn connection(relay: Arc<Relay>, tls: Arc<Tls>, tcp: tokio::net::TcpStream, ip: IpAddr, guard: Guard) -> Result<()> {
    let limit = Duration::from_secs(10);
    let hello = timeout(limit, tokio_rustls::LazyConfigAcceptor::new(Default::default(), tcp)).await??;
    if let Some(acme) = &tls.acme
        && rustls_acme::is_tls_alpn_challenge(&hello.client_hello())
    {
        let mut s = timeout(limit, hello.into_stream(acme.clone())).await??;
        s.shutdown().await?;
        return Ok(());
    }
    let mut s = timeout(limit, hello.into_stream(tls.web.clone())).await??;
    let mut buf = Vec::new();
    for _ in 0..32 {
        let head = timeout(limit, read_head(&mut s, &mut buf)).await??;
        let mut words = head.lines().next().unwrap_or("").split(' ');
        let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let header = |name: &str| header(&head, name);
        let path = path.split('?').next().unwrap();
        if let (Some(login), "POST", "/login" | "/logout") = (&relay.login, method, path) {
            // Other sites cannot send this type without asking, and are not answered then.
            let json = header("content-type").is_some_and(|t| t.split(';').next().unwrap().trim().eq_ignore_ascii_case("application/json"));
            let length = header("content-length").and_then(|l| l.parse().ok()).filter(|l| *l <= 4096);
            let (true, Some(length)) = (json, length) else {
                respond(&mut s, "400 Bad Request", "text/plain", b"").await?;
                return Ok(());
            };
            let body = timeout(limit, read_body(&mut s, &mut buf, length)).await??;
            if path == "/logout" {
                reply(&mut s, "204 No Content", "text/plain", &[PRIVATE, &login::log_out()].concat(), b"").await?;
                continue;
            }
            let Ok(Credentials { user, password }) = serde_json::from_slice(&body) else {
                respond(&mut s, "400 Bad Request", "text/plain", b"").await?;
                return Ok(());
            };
            let proxy = relay.cfg.public_url.is_some();
            let from = client_ip(header(&relay.cfg.client_ip_header).filter(|_| proxy)).unwrap_or(ip);
            let (status, cookie) = match login.log_in(from, &user, password).await? {
                Outcome::In(cookie) => ("204 No Content", cookie),
                Outcome::Wrong => ("403 Forbidden", String::new()),
                Outcome::Wait => ("429 Too Many Requests", String::new()),
            };
            reply(&mut s, status, "text/plain", &[PRIVATE, &cookie].concat(), b"").await?;
            continue;
        }
        if method != "GET" {
            respond(&mut s, "405 Method Not Allowed", "text/plain", b"").await?;
            return Ok(());
        }
        if path == "/ws" {
            let Some(key) = header("sec-websocket-key") else {
                respond(&mut s, "400 Bad Request", "text/plain", b"").await?;
                return Ok(());
            };
            let guard = match &relay.cfg.public_url {
                None => guard,
                Some(url) => {
                    // Another site must not use the login this browser has at the proxy.
                    if !header("origin").is_some_and(|o| o.eq_ignore_ascii_case(url)) {
                        respond(&mut s, "403 Forbidden", "text/plain", b"wrong origin").await?;
                        return Ok(());
                    }
                    match client_ip(header(&relay.cfg.client_ip_header)) {
                        None => guard,
                        Some(ip) => match relay.admit(ip, MAX_PENDING) {
                            Some(g) => g,
                            None => {
                                respond(&mut s, "429 Too Many Requests", "text/plain", b"").await?;
                                return Ok(());
                            }
                        },
                    }
                }
            };
            let r = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                derive_accept_key(key.as_bytes())
            );
            s.write_all(r.as_bytes()).await?;
            s.flush().await?;
            return websocket(relay, s, buf, guard).await;
        }
        if path == "/config.json" {
            // HTTP proxies do not carry QUIC, so browsers need not try it.
            let tcp = relay.cfg.public_url.is_some();
            let hash = tls.cert_hash.read().unwrap().as_ref().filter(|_| !tcp).map(|h| wire::b64(h));
            let ticket = relay.login.as_ref().and_then(|l| l.ticket(header("cookie")));
            let locked = relay.login.is_some() && ticket.is_none();
            let body = serde_json::json!({ "certHash": hash, "tcp": tcp, "locked": locked, "ticket": ticket }).to_string();
            reply(&mut s, "200 OK", "application/json", PRIVATE, body.as_bytes()).await?;
        } else if let Some((_, ty, body)) = FILES.iter().find(|f| f.0 == path) {
            respond(&mut s, "200 OK", ty, body.as_bytes()).await?;
        } else {
            respond(&mut s, "404 Not Found", "text/plain", b"not found").await?;
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct Credentials {
    user: String,
    password: String,
}

/// The last one of this name: what comes before it may be from the browser, and made up.
fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).filter_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    }).last()
}

/// The address the proxy itself added, which is at the end.
fn client_ip(header: Option<&str>) -> Option<IpAddr> {
    header?.rsplit(',').next()?.trim().parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

async fn read_head(s: &mut (impl AsyncRead + Unpin), buf: &mut Vec<u8>) -> Result<String> {
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            buf.drain(..end + 4);
            return Ok(head);
        }
        if buf.len() > 16 << 10 {
            bail!("request head too large");
        }
        if s.read_buf(buf).await? == 0 {
            bail!("closed");
        }
    }
}

async fn read_body(s: &mut (impl AsyncRead + Unpin), buf: &mut Vec<u8>, length: usize) -> Result<Vec<u8>> {
    while buf.len() < length {
        if s.read_buf(buf).await? == 0 {
            bail!("closed");
        }
    }
    Ok(buf.drain(..length).collect())
}

async fn respond(s: &mut (impl AsyncWrite + Unpin), status: &str, ty: &str, body: &[u8]) -> Result<()> {
    reply(s, status, ty, "Cache-Control: no-cache\r\n", body).await
}

async fn reply(s: &mut (impl AsyncWrite + Unpin), status: &str, ty: &str, more: &str, body: &[u8]) -> Result<()> {
    // An answer without content must not give a length.
    let kind = if status.starts_with("204") { String::new() } else { format!("Content-Type: {ty}\r\nContent-Length: {}\r\n", body.len()) };
    let head = format!("HTTP/1.1 {status}\r\n{kind}{more}{HEADERS}\r\n");
    s.write_all(&[head.as_bytes(), body].concat()).await?;
    s.flush().await?;
    Ok(())
}

/// Carries both kinds of traffic over one WebSocket. The first byte of each message says which:
/// 0 = bytes of the reliable stream, 1 = a datagram.
async fn websocket<S>(relay: Arc<Relay>, s: S, leftover: Vec<u8>, guard: Guard) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let cfg = WebSocketConfig::default().max_message_size(Some(1 << 20)).write_buffer_size(0);
    let ws = WebSocketStream::from_partially_read(s, leftover, Role::Server, Some(cfg)).await;
    let (mut out, mut inp) = ws.split();
    let (near, far) = tokio::io::duplex(64 << 10);
    let (mut far_r, mut far_w) = tokio::io::split(far);
    // Small on purpose. When TCP falls behind, dropping frames beats showing old ones.
    let (media_tx, mut media_rx) = mpsc::channel::<Bytes>(400);
    let (dgram_tx, dgram_rx) = mpsc::channel::<Bytes>(256);

    let reader = tokio::spawn(async move {
        while let Some(Ok(m)) = inp.next().await {
            if let Message::Binary(b) = m {
                match b.first() {
                    Some(0) if far_w.write_all(&b[1..]).await.is_err() => break,
                    Some(1) => drop(dgram_tx.try_send(b.slice(1..))),
                    _ => {}
                }
            }
        }
        let _ = far_w.shutdown().await;
    });
    let writer = tokio::spawn(async move {
        let mut buf = vec![0u8; 16 << 10];
        loop {
            let ok = tokio::select! {
                biased;
                n = far_r.read(&mut buf[1..]) => match n {
                    Ok(n) if n > 0 => {
                        buf[0] = 0;
                        out.send(Message::binary(buf[..n + 1].to_vec())).await.is_ok()
                    }
                    _ => false,
                },
                Some(d) = media_rx.recv() => {
                    let m = [&[1u8], &d[..]].concat();
                    out.send(Message::binary(m)).await.is_ok()
                }
            };
            if !ok {
                break;
            }
        }
        let _ = timeout(Duration::from_secs(1), out.close()).await;
    });

    let (r, w) = tokio::io::split(near);
    let result = relay::peer(relay, Peer { r, w, link: Link::Ws(media_tx), dgrams: relay::Dgrams::Ws(dgram_rx) }, guard).await;
    let _ = timeout(Duration::from_secs(2), writer).await;
    reader.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_address_from_the_proxy_counts() {
        let head = "GET /ws HTTP/1.1\r\nX-Forwarded-For: 1.1.1.1\r\nx-forwarded-for: 2.2.2.2, 3.3.3.3";
        assert_eq!(client_ip(header(head, "X-Forwarded-For")), Some([3, 3, 3, 3].into()));
        assert_eq!(client_ip(Some("::ffff:4.4.4.4")), Some([4, 4, 4, 4].into()));
        for bad in [None, Some(""), Some("1.1.1.1, x")] {
            assert_eq!(client_ip(bad), None);
        }
    }
}
