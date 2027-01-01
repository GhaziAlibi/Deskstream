use crate::{allow::{Allowed, List}, config::Config, login::Login, store::Store};
use anyhow::{Context, Result, bail};
use bytes::{BufMut, Bytes, BytesMut};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{Notify, mpsc, oneshot},
    time::timeout,
};
use web_transport_quinn::Session;
use wire::{e2e, frame, msg::*, packet, probe, ws};

/// Unauthenticated connections allowed per address at once.
pub const MAX_PENDING: u32 = 32;
/// The same for a proxy, before it has said for whom it connects.
pub const MAX_PROXY: u32 = 1024;
/// How often the traffic of each viewer goes to the log.
const LOG: Duration = Duration::from_secs(5);
const AUTH_TIME: Duration = Duration::from_secs(10);
/// How long a browser that came in with a link, without logging in, can return to that machine
/// after it left.
const PASS_TIME: Duration = Duration::from_secs(12 * 3600);
/// Visits of one browser to one machine at the same time. A tab needs two when it shows files. The
/// machine takes 64 in all, which nobody should use up for the others.
const MAX_VISITS: usize = 16;

pub struct Relay {
    pub cfg: Config,
    pub login: Option<Arc<Login>>,
    /// Who may connect directly, when that is limited.
    pub allowed: Option<Arc<Allowed>>,
    store: Store,
    /// Machine and key of browsers that came in with a link instead of logging in, and until when
    /// that is good.
    passes: Mutex<HashMap<(String, String), Instant>>,
    hosts: Mutex<HashMap<String, Arc<Host>>>,
    pending: Mutex<HashMap<IpAddr, u32>>,
    /// Keys with a network test under way; one each.
    testing: Mutex<HashSet<String>>,
    /// Streams that machines on a WebSocket were asked for: by token, with the machine's key.
    asked: Mutex<HashMap<String, (String, oneshot::Sender<Side>)>>,
    next_viewer: AtomicU32,
}

/// A stream between the relay and a machine, for one viewer.
struct Side {
    r: Box<dyn AsyncRead + Unpin + Send>,
    w: Box<dyn AsyncWrite + Unpin + Send>,
    /// Dropped when it is over, for the connection that carries it.
    _over: Option<oneshot::Sender<()>>,
}

struct Host {
    name: String,
    key: String,
    link: Link,
    /// To the machine, for those on a WebSocket.
    tell: mpsc::Sender<HostTell>,
    viewers: RwLock<HashMap<u32, Arc<Viewer>>>,
    offers: Mutex<HashMap<String, Offer>>,
    /// Packets above `max_mbps_per_session`, since the last line in the log.
    refused: AtomicU32,
}

struct Offer {
    until: Instant,
    proof: Option<String>,
}

struct Viewer {
    key: String,
    active: AtomicBool,
    /// It gets everything but the picture.
    paused: AtomicBool,
    /// Bytes sent to it since the last line in the log.
    sent: AtomicU64,
    link: Link,
    close: Notify,
}

/// Where datagrams for a viewer or a machine go.
#[derive(Clone)]
pub enum Link {
    Quic(Session),
    Ws(ws::Out),
}

pub enum Dgrams {
    Quic(Session),
    Ws(mpsc::Receiver<Bytes>),
}

impl Link {
    fn send(&self, d: Bytes) {
        match self {
            Self::Quic(s) => drop(s.send_datagram(d)),
            Self::Ws(out) => out.datagram(d),
        }
    }
    fn close(&self, code: u32, why: &'static str) {
        match self {
            Self::Quic(s) => s.close(code, why.as_bytes()),
            Self::Ws(out) => out.close(why),
        }
    }
}

impl Link {
    /// How it does, for the log. Counts since the last call where it is a WebSocket.
    fn state(&self) -> String {
        match self {
            Self::Quic(s) => {
                let p = (**s).stats().path;
                format!("QUIC, {:.0} ms away, {} of {} packets lost so far", p.rtt.as_secs_f64() * 1000.0, p.lost_packets, p.sent_packets)
            }
            Self::Ws(out) => {
                let (dropped, waited) = out.traffic();
                format!("TCP, {dropped} packets dropped, one waited {:.0} ms", waited.as_secs_f64() * 1000.0)
            }
        }
    }
}

impl Dgrams {
    async fn recv(&mut self) -> Option<Bytes> {
        match self {
            Self::Quic(s) => s.read_datagram().await.ok(),
            Self::Ws(r) => r.recv().await,
        }
    }
}

/// The way somebody came in.
#[derive(Clone, Copy, PartialEq)]
pub enum Door {
    Quic,
    /// The WebSocket for browsers. A proxy may ask for a login there.
    Page,
    /// The WebSocket for computers, where no proxy does.
    Computers,
}

pub struct Peer<R, W> {
    pub r: R,
    pub w: W,
    pub link: Link,
    pub dgrams: Dgrams,
    pub door: Door,
}

/// Held while a connection has not proved who it is.
pub struct Guard(Arc<Relay>, IpAddr);

impl Drop for Guard {
    fn drop(&mut self) {
        let mut p = self.0.pending.lock().unwrap();
        if let Some(n) = p.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                p.remove(&self.1);
            }
        }
    }
}

impl Relay {
    pub fn new(cfg: Config, store: Store, allowed: Option<Arc<Allowed>>) -> Result<Arc<Self>> {
        let login = cfg.login.as_ref().map(|a| Login::new(a, &cfg.state_dir)).transpose()?;
        Ok(Arc::new(Self {
            cfg,
            login,
            allowed,
            store,
            passes: Default::default(),
            hosts: Default::default(),
            pending: Default::default(),
            testing: Default::default(),
            asked: Default::default(),
            next_viewer: AtomicU32::new(1),
        }))
    }

    pub fn admit(self: &Arc<Self>, ip: IpAddr, most: u32) -> Option<Guard> {
        let mut p = self.pending.lock().unwrap();
        let n = p.entry(ip).or_default();
        if *n >= most {
            return None;
        }
        *n += 1;
        Some(Guard(self.clone(), ip))
    }

    /// Applies `deskstream-server remove`, which edits the device list from another process.
    pub fn drop_removed(&self) {
        let Ok(devices) = self.store.all() else { return };
        for h in self.hosts.lock().unwrap().values() {
            if devices.get(&h.name).is_none_or(|d| d.key != h.key) {
                h.link.close(3, "this machine was removed from the relay");
            }
        }
    }
}

pub async fn webtransport(relay: Arc<Relay>, incoming: quinn::Incoming, guard: Guard) -> Result<()> {
    let (session, (w, r)) = timeout(AUTH_TIME, async {
        let session = web_transport_quinn::Request::accept(incoming.await?).await?.ok().await?;
        let stream = session.open_bi().await?;
        anyhow::Ok((session, stream))
    })
    .await??;
    let peer_ = Peer { r, w, link: Link::Quic(session.clone()), dgrams: Dgrams::Quic(session.clone()), door: Door::Quic };
    let res = peer(relay, peer_, guard).await;
    // Give the last message on the stream time to arrive before the connection goes away.
    let _ = timeout(Duration::from_secs(1), session.closed()).await;
    session.close(0, b"done");
    res
}

/// A task that ends with what it belongs to.
struct Stops(tokio::task::JoinHandle<()>);

impl Drop for Stops {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn refuse(text: impl Into<String>) -> AuthResult {
    AuthResult { error: Some(text.into()), ..Default::default() }
}

fn log_in_first(text: &str) -> AuthResult {
    AuthResult { login: true, ..refuse(text) }
}

/// Everything after the transport is up, the same for QUIC and WebSocket.
pub async fn peer<R, W>(relay: Arc<Relay>, mut p: Peer<R, W>, guard: Guard) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let nonce = wire::random::<32>();
    let domain = relay.cfg.domain.clone();
    frame::write_json(&mut p.w, &Challenge { nonce: wire::b64(&nonce), domain: domain.clone() }).await?;
    let a: Auth = timeout(AUTH_TIME, frame::read_json(&mut p.r)).await??;

    let key = wire::unb64_32(&a.key).context("bad key")?;
    let sig = wire::unb64(&a.sig).context("bad signature")?;
    // One spelling per key, because keys are compared as text from here on.
    let key_text = wire::b64(&key);
    if !e2e::verify(&key, e2e::RELAY_LABEL, &e2e::relay_challenge(&domain, &a.role, &nonce), &sig) {
        frame::write_json(&mut p.w, &refuse("signature check failed")).await?;
        bail!("bad signature");
    }

    // What a proxy checks, such as a login, must not depend on the way somebody takes.
    let past_the_proxy = p.door == Door::Computers || p.door == Door::Quic && relay.cfg.public_url.is_some();
    let browser = match a.role.as_str() {
        "viewer" | "way" | "find" | "list" | "code" => true,
        "test" => relay.store.host_named_by_key(&key_text).is_none(),
        _ => false,
    };
    // The page tells the way there only to those who logged in, and that is checked here again.
    let direct = p.door == Door::Quic && relay.cfg.direct_video.is_some();
    if past_the_proxy && browser && !direct {
        let url = relay.cfg.public_url.clone().unwrap_or("the page".into());
        frame::write_json(&mut p.w, &refuse(format!("Browsers connect through {url}."))).await?;
        p.w.shutdown().await?;
        return Ok(());
    }

    // Whoever is on one of the lists gets an answer. Which one it is matters from here on.
    let list = if browser { List::Watch } else { List::Stream };
    let ip = guard.1;
    // Who came with a link was told the way after the proxy had let them through, see "way".
    let guest = Some((a.host.clone().unwrap_or_default(), key_text.clone()))
        .filter(|g| p.door == Door::Quic && a.role == "viewer" && a.login.is_none() && relay.allowed.as_ref().is_some_and(|l| l.guest(g, ip)));
    let a_guest = a.role == "viewer" && a.login.is_none();
    let _barrier = match relay.allowed.clone().filter(|_| p.door == Door::Quic) {
        Some(a) if let Some(guest) = guest.clone() => {
            let (link, stay) = (p.link.clone(), a.stay(guest.clone()));
            Some(Stops(tokio::spawn(async move {
                let _stay = stay;
                while a.guest(&guest, ip) {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                // The machine says goodbye first, and why.
                tokio::time::sleep(Duration::from_secs(3)).await;
                link.close(3, "this guest may not watch any more");
            })))
        }
        // A guest whose time is up may still come through the proxy, and be let in anew.
        Some(a) if !a.has(list, ip) || a_guest => {
            let what = if browser { "watch" } else { "stream" };
            let url = relay.cfg.public_url.as_deref().unwrap_or("the page");
            let r = AuthResult { elsewhere: true, ..refuse(format!("The address {ip} may not {what} over a direct connection. Allow it on {url}")) };
            frame::write_json(&mut p.w, &r).await?;
            p.w.shutdown().await?;
            return Ok(());
        }
        // Taken off the list later, it has to go. Everything else ends by itself then.
        Some(a) => {
            let link = p.link.clone();
            Some(Stops(tokio::spawn(async move {
                while a.has(list, ip) {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                link.close(3, "this address is not allowed any more");
            })))
        }
        None => None,
    };

    // Otherwise everyone would be told that they are not enrolled or paired.
    if let Err(e) = relay.store.all() {
        wire::log!("{e:#}");
        frame::write_json(&mut p.w, &refuse("The server cannot read its list of computers. Its log says why.")).await?;
        p.w.shutdown().await?;
        return Ok(());
    }

    let logged_in = relay.login.as_ref().is_none_or(|l| a.login.as_deref().is_some_and(|t| l.accepts(t)));
    // Never without a login, see `config::load`.
    let login_opens = relay.cfg.login_opens && logged_in;
    // Machines have no login; "viewer" is also open to those who have a link, except past the proxy.
    let needs = past_the_proxy && browser && guest.is_none() || match a.role.as_str() {
        "find" | "list" | "code" => true,
        "test" => relay.store.host_named_by_key(&key_text).is_none(),
        _ => false,
    };
    if needs && !logged_in {
        frame::write_json(&mut p.w, &log_in_first("Log in first.")).await?;
        p.w.shutdown().await?;
        return Ok(());
    }

    match a.role.as_str() {
        "enroll" => {
            let r = match relay.store.redeem(a.code.as_deref().unwrap_or(""), &key_text) {
                Ok(name) => {
                    wire::log!("{name}: enrolled, key {}", e2e::fingerprint(&key));
                    AuthResult { ok: true, name: Some(name), url: relay.cfg.public_url.clone(), login_opens: relay.cfg.login_opens, ..Default::default() }
                }
                Err(e) => refuse(e.to_string()),
            };
            frame::write_json(&mut p.w, &r).await?;
            p.w.shutdown().await?;
        }
        "join" => {
            let r = match relay.store.join(a.host.as_deref().unwrap_or(""), &key_text, a.code.as_deref()) {
                Ok(name) => {
                    wire::log!("{name}: joined, key {}", e2e::fingerprint(&key));
                    AuthResult { ok: true, name: Some(name), url: relay.cfg.public_url.clone(), login_opens: relay.cfg.login_opens, ..Default::default() }
                }
                // The page has a code for whoever can log in there. Only older clients show the first text.
                Err(_) if relay.login.is_some() && a.code.is_none() => AuthResult {
                    url: relay.cfg.public_url.clone(),
                    ..log_in_first("a new machine needs a code from this server's page, which this version of deskstream does not ask for. Update it, then join again.")
                },
                Err(e) if relay.login.is_some() => AuthResult { url: relay.cfg.public_url.clone(), ..log_in_first(&e.to_string()) },
                Err(e) => refuse(e.to_string()),
            };
            frame::write_json(&mut p.w, &r).await?;
            p.w.shutdown().await?;
        }
        // For a machine that wants to join: who has the login may let it in.
        "code" => {
            let r = if relay.login.is_none() {
                refuse("This server has no login, so it gives out no codes here. On the server, run: deskstream-server allow. With Docker: docker exec deskstream deskstream-server allow")
            } else {
                match relay.store.new_join_code() {
                    Ok(code) => AuthResult { ok: true, code: Some(code), ..Default::default() },
                    Err(e) => refuse(e.to_string()),
                }
            };
            frame::write_json(&mut p.w, &r).await?;
            p.w.shutdown().await?;
        }
        "find" => {
            let id = a.pair.unwrap_or_default();
            let found = relay.hosts.lock().unwrap().values().find_map(|h| {
                let offers = h.offers.lock().unwrap();
                let o = offers.get(&id).filter(|o| o.until > Instant::now())?;
                Some((HostEntry { name: h.name.clone(), key: h.key.clone(), online: true }, o.proof.clone()?))
            });
            let r = match found {
                Some((h, proof)) => AuthResult { ok: true, hosts: vec![h], proof: Some(proof), ..Default::default() },
                None => refuse("This code is wrong, was already used or has expired, or the machine is not sharing."),
            };
            frame::write_json(&mut p.w, &r).await?;
            p.w.shutdown().await?;
        }
        "list" => {
            let online = relay.hosts.lock().unwrap().keys().cloned().collect::<Vec<_>>();
            let hosts = relay.store.all()?.into_iter()
                .filter(|(_, d)| d.viewers.contains(&key_text) || login_opens && d.login_opens)
                .map(|(name, d)| HostEntry { online: online.contains(&name), key: d.key, name })
                .collect();
            frame::write_json(&mut p.w, &AuthResult { ok: true, hosts, ..Default::default() }).await?;
            p.w.shutdown().await?;
        }
        "test" => {
            if !relay.store.knows(&key_text) && !login_opens {
                frame::write_json(&mut p.w, &refuse("Only enrolled machines and paired browsers can run a test.")).await?;
                p.w.shutdown().await?;
                return Ok(());
            }
            if !relay.testing.lock().unwrap().insert(key_text.clone()) {
                frame::write_json(&mut p.w, &refuse("A test is already running.")).await?;
                p.w.shutdown().await?;
                return Ok(());
            }
            drop(guard);
            // A whole test takes under 40 s. The limit keeps it from being used as a load generator.
            let r = timeout(Duration::from_secs(60), test(relay.cfg.max_mbps_per_session, p)).await;
            relay.testing.lock().unwrap().remove(&key_text);
            r??;
        }
        "host" | "stream" if p.door == Door::Page => bail!("machines connect at {}", ws::COMPUTERS),
        "stream" => {
            let token = a.code.unwrap_or_default();
            // Only by the machine that was asked, and once.
            let to = {
                let mut asked = relay.asked.lock().unwrap();
                let wanted = asked.get(&token).is_some_and(|(key, _)| *key == key_text);
                wanted.then(|| asked.remove(&token)).flatten()
            };
            let Some((_, to)) = to else {
                frame::write_json(&mut p.w, &refuse("nobody waits for this stream")).await?;
                p.w.shutdown().await?;
                return Ok(());
            };
            frame::write_json(&mut p.w, &AuthResult { ok: true, ..Default::default() }).await?;
            drop(guard);
            let (over, done) = oneshot::channel();
            if to.send(Side { r: Box::new(p.r), w: Box::new(p.w), _over: Some(over) }).is_ok() {
                let _ = done.await;
            }
        }
        "host" => {
            let Some(name) = relay.store.host_named_by_key(&key_text) else {
                frame::write_json(&mut p.w, &refuse("this machine is not enrolled")).await?;
                p.w.shutdown().await?;
                return Ok(());
            };
            drop(guard);
            let ok = AuthResult { ok: true, name: Some(name.clone()), url: relay.cfg.public_url.clone(), login_opens: relay.cfg.login_opens, pause: true, ..Default::default() };
            frame::write_json(&mut p.w, &ok).await?;
            host(relay, name, key_text, p).await?;
        }
        // For a browser that came with a link: past the proxy, it may only come from the address it has
        // now, and only while it watches. Where that leads is in config.json from then on.
        "way" => {
            let wanted = a.host.unwrap_or_default();
            let paired = a.pair.is_some_and(|id| {
                relay.hosts.lock().unwrap().get(&wanted).is_some_and(|h| h.offers.lock().unwrap().get(&id).is_some_and(|o| o.until > Instant::now()))
            });
            let guest = (wanted, key_text);
            let returns = || relay.store.may_view(&guest.0, &guest.1) && relay.passes.lock().unwrap().get(&guest).is_some_and(|until| *until > Instant::now());
            let r = match relay.allowed.as_ref().filter(|_| p.door == Door::Page && relay.cfg.direct_video.is_some()) {
                Some(allowed) if paired || returns() => {
                    allowed.expect(guest, ip);
                    AuthResult { ok: true, ..Default::default() }
                }
                _ => refuse("There is no direct way for this browser."),
            };
            frame::write_json(&mut p.w, &r).await?;
            p.w.shutdown().await?;
        }
        "viewer" => {
            let wanted = a.host.unwrap_or_default();
            let h = relay.hosts.lock().unwrap().get(&wanted).cloned();
            let by_login = login_opens && relay.store.login_opens(&wanted);
            let known = by_login || relay.store.may_view(&wanted, &key_text);
            let paired = a.pair.is_some_and(|id| {
                h.as_ref().is_some_and(|h| h.offers.lock().unwrap().get(&id).is_some_and(|o| o.until > Instant::now()))
            });
            let pass = (wanted.clone(), key_text.clone());
            if !logged_in {
                let mut passes = relay.passes.lock().unwrap();
                let now = Instant::now();
                passes.retain(|_, until| *until > now);
                if paired {
                    passes.insert(pass.clone(), now + PASS_TIME);
                }
            }
            if !logged_in && !paired && !(known && relay.passes.lock().unwrap().contains_key(&pass)) {
                frame::write_json(&mut p.w, &log_in_first("Log in, or ask for a new link if you came with one. Each works once, and not for long.")).await?;
                p.w.shutdown().await?;
                return Ok(());
            }
            // An unknown browser learns nothing about which machines exist.
            let offline = h.is_none() && (known || paired);
            let problem = match (&h, known || paired) {
                (_, false) => Some("This browser is not paired with that computer, or the pairing link has expired."),
                (None, true) => Some("That computer is offline."),
                (Some(h), true) if h.viewers.read().unwrap().values().filter(|v| v.key == key_text).count() >= MAX_VISITS => {
                    Some("This browser has that computer open too many times. Close some of its tabs.")
                }
                _ => None,
            };
            if let Some(text) = problem {
                frame::write_json(&mut p.w, &AuthResult { offline, unpaired: !(known || paired), ..refuse(text) }).await?;
                p.w.shutdown().await?;
                return Ok(());
            }
            frame::write_json(&mut p.w, &AuthResult { ok: true, ..Default::default() }).await?;
            drop(guard);
            let r = viewer(relay.clone(), h.unwrap(), key_text, by_login, p).await;
            // Counts from the end of the visit. Not there any more if the machine sent them away.
            if let Some(until) = relay.passes.lock().unwrap().get_mut(&pass) {
                *until = Instant::now() + PASS_TIME;
            }
            r?;
        }
        _ => bail!("unknown role"),
    }
    Ok(())
}

async fn test<R, W>(cap: u32, mut p: Peer<R, W>) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    frame::write_json(&mut p.w, &AuthResult { ok: true, max_mbps: Some(cap), ..Default::default() }).await?;
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u32;
    let meter = Mutex::new(probe::Meter::default());
    let listen = async {
        while let Some(d) = p.dgrams.recv().await {
            meter.lock().unwrap().packet(&d, now());
        }
    };
    let answer = async {
        loop {
            match frame::read_json::<probe::Ask>(&mut p.r).await? {
                probe::Ask::Up { step } => {
                    let got = meter.lock().unwrap().result(step);
                    frame::write_json(&mut p.w, &got).await?;
                }
                probe::Ask::Down { step, mbps, ms } => {
                    let (mbps, ms) = (mbps.min(cap), ms.min(2000));
                    let begin = Instant::now();
                    let mut sent = 0;
                    loop {
                        let t = begin.elapsed().as_secs_f64() * 1000.0;
                        for _ in sent..probe::due(mbps, t.min(ms as f64)) {
                            p.link.send(probe::packet(step, now()).into());
                            sent += 1;
                        }
                        if t >= ms as f64 {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    frame::write_json(&mut p.w, &probe::Sent { packets: sent }).await?;
                }
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    // Either ends when the other side has what it wanted and leaves.
    tokio::select! { _ = listen => {}, _ = answer => {} }
    Ok(())
}

/// Bytes a machine may send before the relay starts dropping.
struct Bucket {
    rate: f64,
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn new(mbps: u32) -> Self {
        let rate = mbps as f64 * 125_000.0;
        Self { rate, tokens: rate / 4.0, last: Instant::now() }
    }
    fn take(&mut self, n: usize) -> bool {
        let now = Instant::now();
        let gained = (now - self.last).as_secs_f64() * self.rate;
        self.last = now;
        // A quarter second of burst leaves room for keyframes.
        self.tokens = (self.tokens + gained).min(self.rate / 4.0);
        let ok = self.tokens >= n as f64;
        if ok {
            self.tokens -= n as f64;
        }
        ok
    }
}

impl Relay {
    /// A new stream to a machine.
    async fn open(&self, h: &Host) -> Result<Side> {
        if let Link::Quic(s) = &h.link {
            let (w, r) = timeout(AUTH_TIME, s.open_bi()).await??;
            return Ok(Side { r: Box::new(r), w: Box::new(w), _over: None });
        }
        let token = wire::b64(&wire::random::<16>());
        let (tx, rx) = oneshot::channel();
        self.asked.lock().unwrap().insert(token.clone(), (h.key.clone(), tx));
        let side = async {
            h.tell.send(HostTell::Open { token: token.clone() }).await?;
            anyhow::Ok(rx.await?)
        };
        let side = timeout(AUTH_TIME, side).await;
        self.asked.lock().unwrap().remove(&token);
        side?
    }
}

async fn host<R, W>(relay: Arc<Relay>, name: String, key: String, p: Peer<R, W>) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let Peer { mut r, mut w, link, mut dgrams, .. } = p;
    let (tell, mut told) = mpsc::channel(16);
    let h = Arc::new(Host {
        name: name.clone(),
        key,
        link,
        tell,
        viewers: Default::default(),
        offers: Default::default(),
        refused: AtomicU32::new(0),
    });
    if let Some(old) = relay.hosts.lock().unwrap().insert(name.clone(), h.clone()) {
        old.link.close(2, "the same machine connected again");
    }
    wire::log!("{name}: online");

    let media = async {
        let mut bucket = Bucket::new(relay.cfg.max_mbps_per_session);
        while let Some(d) = dgrams.recv().await {
            if !bucket.take(d.len()) {
                h.refused.fetch_add(1, Relaxed);
                continue;
            }
            let picture = d.first() == Some(&packet::VIDEO);
            for v in h.viewers.read().unwrap().values().filter(|v| v.active.load(Relaxed) && !(picture && v.paused.load(Relaxed))) {
                v.link.send(d.clone());
                v.sent.fetch_add(d.len() as u64, Relaxed);
            }
        }
    };
    // The machine decides who gets in, and it has done so already. Ending its connection because a
    // file here cannot be written would send away everyone who watches.
    let saved = |r: Result<()>| {
        if let Err(e) = r {
            wire::log!("{name}: {e:#}");
        }
    };
    let commands = async {
        loop {
            match frame::read_json::<HostCmd>(&mut r).await? {
                HostCmd::Offer { id, secs, proof } => {
                    let mut o = h.offers.lock().unwrap();
                    let now = Instant::now();
                    o.retain(|_, x| x.until > now);
                    if secs == 0 {
                        o.remove(&id);
                    } else if o.len() < 16 {
                        o.insert(id, Offer { until: now + Duration::from_secs(secs.min(3600)), proof });
                    }
                }
                HostCmd::Grant { key } => {
                    let key = wire::unb64_32(&key).context("bad key")?;
                    saved(relay.store.grant(&h.name, &wire::b64(&key), true));
                }
                HostCmd::Revoke { key } => {
                    let guest = (h.name.clone(), key.clone());
                    relay.passes.lock().unwrap().remove(&guest);
                    if let Some(a) = &relay.allowed {
                        a.forget(&guest);
                    }
                    saved(relay.store.grant(&h.name, &key, false));
                }
                HostCmd::Login { opens } => saved(relay.store.set_login_opens(&h.name, opens)),
                HostCmd::Active { viewer } => {
                    if let Some(v) = h.viewers.read().unwrap().get(&viewer) {
                        v.active.store(true, Relaxed);
                    }
                }
                HostCmd::Pause { viewer, on } => {
                    if let Some(v) = h.viewers.read().unwrap().get(&viewer) {
                        v.paused.store(on, Relaxed);
                    }
                }
                HostCmd::Drop { viewer } => {
                    if let Some(v) = h.viewers.read().unwrap().get(&viewer) {
                        v.close.notify_one();
                    }
                }
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let tells = async {
        while let Some(m) = told.recv().await {
            frame::write_json(&mut w, &m).await?;
        }
        anyhow::Ok(())
    };
    let res = tokio::select! { _ = media => Ok(()), r = commands => r, r = tells => r };

    {
        let mut hosts = relay.hosts.lock().unwrap();
        // A reconnect may already have replaced this entry.
        if hosts.get(&name).is_some_and(|x| Arc::ptr_eq(x, &h)) {
            hosts.remove(&name);
        }
    }
    for v in h.viewers.read().unwrap().values() {
        v.close.notify_one();
    }
    match &res {
        Ok(()) => wire::log!("{name}: offline"),
        Err(e) => wire::log!("{name}: offline ({e:#})"),
    }
    res
}

async fn viewer<R, W>(relay: Arc<Relay>, h: Arc<Host>, key: String, login: bool, mut p: Peer<R, W>) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let id = relay.next_viewer.fetch_add(1, Relaxed);
    let Side { r: mut hr, w: mut hw, _over } = relay.open(&h).await?;
    frame::write_json(&mut hw, &ViewerOpen { viewer: id, login }).await?;
    let v = Arc::new(Viewer { key, active: AtomicBool::new(false), paused: AtomicBool::new(false), sent: AtomicU64::new(0), link: p.link, close: Notify::new() });
    h.viewers.write().unwrap().insert(id, v.clone());
    wire::log!("{}: viewer {id} connected", h.name);

    let up = tokio::io::copy(&mut p.r, &mut hw);
    let down = tokio::io::copy(&mut hr, &mut p.w);
    let input = async {
        while let Some(d) = p.dgrams.recv().await {
            // Feedback and pointer moves are tiny.
            if d.len() <= 256 {
                let mut b = BytesMut::with_capacity(d.len() + 4);
                b.put_u32(id);
                b.put(d);
                h.link.send(b.freeze());
            }
        }
    };
    // Where a delay comes from can only be told with the numbers of every part of the way.
    let log = async {
        if !relay.cfg.timing_log {
            std::future::pending::<()>().await;
        }
        loop {
            tokio::time::sleep(LOG).await;
            let bytes = v.sent.swap(0, Relaxed);
            if bytes > 0 {
                let (mbps, over) = (bytes as f64 * 8e-6 / LOG.as_secs_f64(), h.refused.swap(0, Relaxed));
                wire::log!("{}: viewer {id} gets {mbps:.1} Mbps over {}; the computer is on {}; {over} packets over the limit", h.name, v.link.state(), h.link.state());
            }
        }
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
        _ = input => {}
        () = log => {}
        _ = v.close.notified() => {}
    }
    h.viewers.write().unwrap().remove(&id);
    let _ = hw.shutdown().await;
    let _ = p.w.shutdown().await;
    wire::log!("{}: viewer {id} left", h.name);
    Ok(())
}
