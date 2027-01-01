//! The viewer page, and WebSocket for networks that block UDP.

use crate::{
    allow::{Change, List},
    config::Net,
    login::{self, Outcome},
    relay::{self, Door, Guard, Link, MAX_PENDING, MAX_PROXY, Peer, Relay},
    tls::Tls,
};
use anyhow::{Result, bail};
use std::{io::Write as _, net::IpAddr, sync::{Arc, LazyLock}, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{handshake::derive_accept_key, protocol::Role},
};
use wire::ws;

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
/// What goes out instead of each of the files: compressed, and a name for this version of it.
static READY: LazyLock<Vec<(Vec<u8>, String)>> = LazyLock::new(|| {
    FILES.iter().map(|(_, _, body)| {
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let z = z.write_all(body.as_bytes()).and_then(|()| z.finish()).expect("memory takes everything");
        (z, format!("\"{}\"", &wire::b64(&crate::tls::sha256(body.as_bytes()))[..16]))
    }).collect()
});
/// `@` is where else the page may connect to.
const HEADERS: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
Content-Security-Policy: default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'unsafe-inline'; \
img-src data:; connect-src 'self'@; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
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
                wire::log!("accept: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let ip = addr.ip().to_canonical();
        if proxied && !relay.cfg.trusts(ip) {
            // Once, as anybody can cause it.
            if !std::mem::replace(&mut warned, true) {
                wire::log!("refused a connection from {ip}, which is not in trusted_proxies");
            }
            continue;
        }
        let Some(guard) = relay.admit(ip, if proxied { MAX_PROXY } else { MAX_PENDING }) else { continue };
        let (relay, tls) = (relay.clone(), tls.clone());
        tokio::spawn(async move {
            let _ = tcp.set_nodelay(true);
            // The system would queue megabytes for a viewer on a slow line, and show them seconds late.
            // What does not fit is dropped before it is sent instead, see `ws::Out::datagram`.
            #[cfg(target_os = "linux")]
            let _ = socket2::SockRef::from(&tcp).set_tcp_notsent_lowat(128 << 10);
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
        let from = || client_ip(header(&relay.cfg.client_ip_header).filter(|_| relay.cfg.public_url.is_some())).unwrap_or(ip);
        let expected = || relay.allowed.as_ref().is_some_and(|a| a.guest_at(from()));
        let allowed = relay.allowed.as_ref().filter(|_| path == "/allowed");
        if allowed.is_some() && relay.login.as_ref().is_none_or(|l| l.ticket(header("cookie")).is_none()) {
            respond(&mut s, "403 Forbidden", "text/plain", b"").await?;
            return Ok(());
        }
        if let (Some(login), "POST", "/login" | "/logout" | "/allowed") = (&relay.login, method, path) {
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
            if path == "/allowed" {
                let (Some(allowed), Ok(change)) = (allowed, serde_json::from_slice::<Change>(&body)) else {
                    respond(&mut s, "400 Bad Request", "text/plain", b"").await?;
                    return Ok(());
                };
                match allowed.change(change) {
                    Ok(()) => reply(&mut s, "204 No Content", "text/plain", PRIVATE, b"").await?,
                    Err(why) => reply(&mut s, "422 Unprocessable Content", "text/plain", PRIVATE, why.as_bytes()).await?,
                }
                continue;
            }
            let Ok(Credentials { user, password }) = serde_json::from_slice(&body) else {
                respond(&mut s, "400 Bad Request", "text/plain", b"").await?;
                return Ok(());
            };
            let (status, cookie) = match login.log_in(from(), &user, password).await? {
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
        if path == "/ws" || path == ws::COMPUTERS {
            let door = if path == "/ws" { Door::Page } else { Door::Computers };
            let Some(key) = header("sec-websocket-key") else {
                respond(&mut s, "400 Bad Request", "text/plain", b"").await?;
                return Ok(());
            };
            let good = match (door, &relay.cfg.public_url) {
                // Another site must not use the login this browser has at the proxy.
                (Door::Page, Some(url)) => header("origin").is_some_and(|o| o.eq_ignore_ascii_case(url)),
                (Door::Page, None) => true,
                // Browsers always send one. The proxy asks for no login here.
                _ => header("origin").is_none(),
            };
            if !good {
                respond(&mut s, "403 Forbidden", "text/plain", b"wrong origin").await?;
                return Ok(());
            }
            let guard = match &relay.cfg.public_url {
                None => guard,
                Some(_) => {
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
            return websocket(relay, s, buf, door, guard).await;
        }
        if path == "/config.json" {
            // HTTP proxies do not carry QUIC, so browsers need not try it.
            let tcp = relay.cfg.public_url.is_some();
            let hash = tls.cert_hash.read().unwrap().as_ref().filter(|_| !tcp).map(|h| wire::b64(h));
            let ticket = relay.login.as_ref().and_then(|l| l.ticket(header("cookie")));
            let locked = relay.login.is_some() && ticket.is_none();
            // Nobody else learns the address of a server that is behind a proxy. Guests do once their
            // link was good for "way".
            let direct = relay.cfg.direct_video.filter(|_| ticket.is_some() || expected()).map(|at| {
                serde_json::json!({ "origin": format!("https://{at}"), "certHash": tls.cert_hash.read().unwrap().as_ref().map(|h| wire::b64(h)) })
            });
            let body = serde_json::json!({ "direct": direct, "certHash": hash, "tcp": tcp, "locked": locked, "ticket": ticket, "way": relay.cfg.direct_video.is_some() && ticket.is_none(), "loginOpens": relay.cfg.login_opens, "allowed": relay.allowed.is_some() }).to_string();
            reply(&mut s, "200 OK", "application/json", PRIVATE, body.as_bytes()).await?;
        } else if let Some(allowed) = allowed {
            let ip = from();
            let show = |l| serde_json::json!({ "ips": allowed.list(l), "yours": (!allowed.has(l, ip)).then(|| Net::of(ip).to_string()) });
            // Without direct video, no browser connects there.
            let watch = relay.cfg.direct_video.map(|_| show(List::Watch));
            let body = serde_json::json!({ "you": Net::of(ip).to_string(), "stream": show(List::Stream), "watch": watch }).to_string();
            reply(&mut s, "200 OK", "application/json", PRIVATE, body.as_bytes()).await?;
        } else if let (Some(at), "/worker.js", true) = (relay.cfg.direct_video, path, relay.login.as_ref().is_some_and(|l| l.ticket(header("cookie")).is_some()) || expected()) {
            file(&mut s, path, &head, Some(format!(" https://{at}"))).await?;
        } else if FILES.iter().any(|f| f.0 == path) {
            file(&mut s, path, &head, None).await?;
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

/// One of `FILES`. With `connect`, it is only for who asked.
async fn file(s: &mut (impl AsyncWrite + Unpin), path: &str, head: &str, connect: Option<String>) -> Result<()> {
    let i = FILES.iter().position(|f| f.0 == path).unwrap();
    let ((_, ty, body), (small, tag)) = (FILES[i], &READY[i]);
    let (mut body, mut more) = (body.as_bytes(), "Vary: Accept-Encoding\r\n".to_string());
    if header(head, "accept-encoding").is_some_and(|e| e.split(',').any(|e| e.trim().eq_ignore_ascii_case("gzip"))) {
        body = small;
        more += "Content-Encoding: gzip\r\n";
    }
    if let Some(at) = connect {
        return answer(s, "200 OK", ty, &(more + PRIVATE), &at, body).await;
    }
    more += &format!("Cache-Control: no-cache\r\nETag: {tag}\r\n");
    // Proxies mark tags of what they compress again as weak.
    let has = header(head, "if-none-match").is_some_and(|t| t.split(',').any(|t| t.trim().trim_start_matches("W/") == tag));
    let (status, body) = if has { ("304 Not Modified", &[][..]) } else { ("200 OK", body) };
    answer(s, status, ty, &more, "", body).await
}

async fn respond(s: &mut (impl AsyncWrite + Unpin), status: &str, ty: &str, body: &[u8]) -> Result<()> {
    reply(s, status, ty, "Cache-Control: no-cache\r\n", body).await
}

async fn reply(s: &mut (impl AsyncWrite + Unpin), status: &str, ty: &str, more: &str, body: &[u8]) -> Result<()> {
    answer(s, status, ty, more, "", body).await
}

async fn answer(s: &mut (impl AsyncWrite + Unpin), status: &str, ty: &str, more: &str, connect: &str, body: &[u8]) -> Result<()> {
    // An answer without content must not give a length.
    let kind = if status.starts_with("204") || status.starts_with("304") { String::new() } else { format!("Content-Type: {ty}\r\nContent-Length: {}\r\n", body.len()) };
    let head = format!("HTTP/1.1 {status}\r\n{kind}{more}{}\r\n", HEADERS.replace('@', connect));
    s.write_all(&[head.as_bytes(), body].concat()).await?;
    s.flush().await?;
    Ok(())
}

async fn websocket<S>(relay: Arc<Relay>, s: S, leftover: Vec<u8>, door: Door, guard: Guard) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let e = ws::run(WebSocketStream::from_partially_read(s, leftover, Role::Server, Some(ws::config())).await);
    let result = relay::peer(relay, Peer { r: e.r, w: e.w, link: Link::Ws(e.out), dgrams: relay::Dgrams::Ws(e.datagrams), door }, guard).await;
    e.tasks.finish().await;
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
