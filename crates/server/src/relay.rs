use crate::{config::Config, login::Login, store::Store};
use anyhow::{Context, Result, bail};
use bytes::{BufMut, Bytes, BytesMut};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{Notify, mpsc},
    time::timeout,
};
use web_transport_quinn::Session;
use wire::{e2e, frame, msg::*, probe};

/// Unauthenticated connections allowed per address at once.
pub const MAX_PENDING: u32 = 32;
/// The same for a proxy, before it has said for whom it connects.
pub const MAX_PROXY: u32 = 1024;
const AUTH_TIME: Duration = Duration::from_secs(10);
/// How long a browser that came in with a link, without logging in, can return to that machine
/// after it left.
const PASS_TIME: Duration = Duration::from_secs(12 * 3600);

pub struct Relay {
    pub cfg: Config,
    pub login: Option<Arc<Login>>,
    store: Store,
    /// Machine and key of browsers that came in with a link instead of logging in, and until when
    /// that is good.
    passes: Mutex<HashMap<(String, String), Instant>>,
    hosts: Mutex<HashMap<String, Arc<Host>>>,
    pending: Mutex<HashMap<IpAddr, u32>>,
    /// Keys with a network test under way; one each.
    testing: Mutex<HashSet<String>>,
    next_viewer: AtomicU32,
}

struct Host {
    name: String,
    key: String,
    session: Session,
    viewers: RwLock<HashMap<u32, Arc<Viewer>>>,
    offers: Mutex<HashMap<String, Offer>>,
}

struct Offer {
    until: Instant,
    proof: Option<String>,
}

struct Viewer {
    active: AtomicBool,
    link: Link,
    close: Notify,
}

/// Where datagrams for a viewer go.
pub enum Link {
    Quic(Session),
    Ws(mpsc::Sender<Bytes>),
}

pub enum Dgrams {
    Quic(Session),
    Ws(mpsc::Receiver<Bytes>),
}

impl Link {
    fn send(&self, d: Bytes) {
        match self {
            Self::Quic(s) => drop(s.send_datagram(d)),
            Self::Ws(tx) => drop(tx.try_send(d)),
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

pub struct Peer<R, W> {
    pub r: R,
    pub w: W,
    pub link: Link,
    pub dgrams: Dgrams,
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
    pub fn new(cfg: Config, store: Store) -> Result<Arc<Self>> {
        let login = cfg.login.as_ref().map(|a| Login::new(a, &cfg.state_dir)).transpose()?;
        Ok(Arc::new(Self {
            cfg,
            login,
            store,
            passes: Default::default(),
            hosts: Default::default(),
            pending: Default::default(),
            testing: Default::default(),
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
                h.session.close(3, b"this machine was removed from the relay");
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
    let peer_ = Peer { r, w, link: Link::Quic(session.clone()), dgrams: Dgrams::Quic(session.clone()) };
    let res = peer(relay, peer_, guard).await;
    // Give the last message on the stream time to arrive before the connection goes away.
    let _ = timeout(Duration::from_secs(1), session.closed()).await;
    session.close(0, b"done");
    res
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
    if let Some(url) = &relay.cfg.public_url
        && matches!(p.link, Link::Quic(_))
        && matches!(a.role.as_str(), "viewer" | "find" | "list")
    {
        frame::write_json(&mut p.w, &refuse(format!("Browsers connect through {url}."))).await?;
        p.w.shutdown().await?;
        return Ok(());
    }

    let logged_in = relay.login.as_ref().is_none_or(|l| a.login.as_deref().is_some_and(|t| l.accepts(t)));
    // Machines have no login; "viewer" is also open to those who have a link.
    let needs = match a.role.as_str() {
        "find" | "list" => true,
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
                    eprintln!("{name}: enrolled, key {}", e2e::fingerprint(&key));
                    AuthResult { ok: true, name: Some(name), url: relay.cfg.public_url.clone(), ..Default::default() }
                }
                Err(e) => refuse(e.to_string()),
            };
            frame::write_json(&mut p.w, &r).await?;
            p.w.shutdown().await?;
        }
        "join" => {
            let r = match relay.store.join(a.host.as_deref().unwrap_or(""), &key_text) {
                Ok(name) => {
                    eprintln!("{name}: joined, key {}", e2e::fingerprint(&key));
                    AuthResult { ok: true, name: Some(name), url: relay.cfg.public_url.clone(), ..Default::default() }
                }
                Err(e) => refuse(e.to_string()),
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
                .filter(|(_, d)| d.viewers.contains(&key_text))
                .map(|(name, d)| HostEntry { online: online.contains(&name), key: d.key, name })
                .collect();
            frame::write_json(&mut p.w, &AuthResult { ok: true, hosts, ..Default::default() }).await?;
            p.w.shutdown().await?;
        }
        "test" => {
            if !relay.store.knows(&key_text) {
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
        "host" => {
            let Link::Quic(session) = p.link else { bail!("hosts connect over QUIC") };
            let Some(name) = relay.store.host_named_by_key(&key_text) else {
                frame::write_json(&mut p.w, &refuse("this machine is not enrolled")).await?;
                p.w.shutdown().await?;
                return Ok(());
            };
            drop(guard);
            let ok = AuthResult { ok: true, name: Some(name.clone()), url: relay.cfg.public_url.clone(), ..Default::default() };
            frame::write_json(&mut p.w, &ok).await?;
            host(relay, name, key_text, session, p.r).await?;
        }
        "viewer" => {
            let wanted = a.host.unwrap_or_default();
            let h = relay.hosts.lock().unwrap().get(&wanted).cloned();
            let known = relay.store.may_view(&wanted, &key_text);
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
            let problem = match (&h, known || paired) {
                (_, false) => Some("This browser is not paired with that machine, or the pairing link has expired."),
                (None, true) => Some("That machine is offline."),
                _ => None,
            };
            if let Some(text) = problem {
                frame::write_json(&mut p.w, &refuse(text)).await?;
                p.w.shutdown().await?;
                return Ok(());
            }
            frame::write_json(&mut p.w, &AuthResult { ok: true, ..Default::default() }).await?;
            drop(guard);
            let r = viewer(relay.clone(), h.unwrap(), p).await;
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

async fn host(relay: Arc<Relay>, name: String, key: String, session: Session, mut r: impl AsyncRead + Unpin) -> Result<()> {
    let h = Arc::new(Host {
        name: name.clone(),
        key,
        session: session.clone(),
        viewers: Default::default(),
        offers: Default::default(),
    });
    if let Some(old) = relay.hosts.lock().unwrap().insert(name.clone(), h.clone()) {
        old.session.close(2, b"the same machine connected again");
    }
    eprintln!("{name}: online");

    let media = async {
        let mut bucket = Bucket::new(relay.cfg.max_mbps_per_session);
        while let Ok(d) = session.read_datagram().await {
            if !bucket.take(d.len()) {
                continue;
            }
            for v in h.viewers.read().unwrap().values().filter(|v| v.active.load(Relaxed)) {
                v.link.send(d.clone());
            }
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
                    relay.store.grant(&h.name, &wire::b64(&key), true)?;
                }
                HostCmd::Revoke { key } => {
                    relay.passes.lock().unwrap().remove(&(h.name.clone(), key.clone()));
                    relay.store.grant(&h.name, &key, false)?;
                }
                HostCmd::Active { viewer } => {
                    if let Some(v) = h.viewers.read().unwrap().get(&viewer) {
                        v.active.store(true, Relaxed);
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
    let res = tokio::select! { _ = media => Ok(()), r = commands => r };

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
    eprintln!("{name}: offline");
    res
}

async fn viewer<R, W>(relay: Arc<Relay>, h: Arc<Host>, mut p: Peer<R, W>) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let id = relay.next_viewer.fetch_add(1, Relaxed);
    let (mut hw, mut hr) = timeout(AUTH_TIME, h.session.open_bi()).await??;
    frame::write_json(&mut hw, &ViewerOpen { viewer: id }).await?;
    let v = Arc::new(Viewer { active: AtomicBool::new(false), link: p.link, close: Notify::new() });
    h.viewers.write().unwrap().insert(id, v.clone());
    eprintln!("{}: viewer {id} connected", h.name);

    let up = tokio::io::copy(&mut p.r, &mut hw);
    let down = tokio::io::copy(&mut hr, &mut p.w);
    let input = async {
        while let Some(d) = p.dgrams.recv().await {
            // Feedback and pointer moves are tiny.
            if d.len() <= 256 {
                let mut b = BytesMut::with_capacity(d.len() + 4);
                b.put_u32(id);
                b.put(d);
                let _ = h.session.send_datagram(b.freeze());
            }
        }
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
        _ = input => {}
        _ = v.close.notified() => {}
    }
    h.viewers.write().unwrap().remove(&id);
    let _ = hw.finish();
    let _ = p.w.shutdown().await;
    eprintln!("{}: viewer {id} left", h.name);
    Ok(())
}
