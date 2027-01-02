//! One visit to a machine: from the relay through the handshake to its last message.

use crate::{
    ask::Stopped,
    decode::{Decoder, Picture, playable},
    relay::{Machine, Relay},
    sound::Sound,
    stream::{Encoded, Ms, Out, Receiver},
};
use anyhow::{Context, Result, bail};
use net::{Extra, SendStream};
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed},
        mpsc as std_mpsc,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use wire::{
    e2e::{self, Key},
    frame,
    msg::{Display, ToHost, ToViewer},
    packet::INPUT,
};

/// What the window has to say.
pub enum ToNet {
    /// A message or input that must arrive, in order.
    Send(Vec<u8>),
    /// Input that is outdated soon.
    Fast(Vec<u8>),
    /// Nothing more for this long.
    Wait(Duration),
    /// The decoder needs a keyframe.
    Lost,
    Close,
}

pub fn tell(m: &ToHost) -> ToNet {
    ToNet::Send(serde_json::to_vec(m).unwrap_or_default())
}

/// What the machine offers to this viewer.
#[derive(Clone, Default)]
pub struct Offer {
    pub name: String,
    pub input: bool,
    pub clipboard: bool,
    pub attention: bool,
}

#[derive(Clone, Default)]
pub struct Stats {
    pub via: &'static str,
    pub mbps: f64,
    pub rtt: f64,
    pub delay: f64,
    pub lost: u32,
    pub repaired: u32,
}

/// What there is to show.
pub enum ToWindow {
    /// A guest was given mouse and keyboard, or no longer has them.
    Control(bool),
    Offer(Offer),
    Displays(Vec<Display>, usize),
    Clip(String),
    Notice(String),
    /// The connection was lost and is being made again. `None`: it is back.
    Again(Option<String>),
    Stats(Stats),
    /// No more will come. The reason, unless the person asked for it.
    End(Option<String>),
}

/// A picture and what is known about it.
pub struct Fresh {
    pub picture: Picture,
    /// The part of it that shows something.
    pub size: (u16, u16),
    pub decoder: String,
    pub codec: wire::packet::Codec,
}

/// Where the network leaves things for the window.
pub struct Ui {
    pub tx: std_mpsc::Sender<ToWindow>,
    /// Only the newest one is of interest.
    pub picture: Mutex<Option<Fresh>>,
    /// Average time to decode, in microseconds.
    pub decoding: AtomicU32,
}

impl Ui {
    pub fn end(&self, why: Option<String>) {
        self.say(ToWindow::End(why));
    }

    fn say(&self, m: ToWindow) {
        let _ = self.tx.send(m);
        crate::window::wake();
    }
}

/// Whom to visit, and how.
pub struct Visit {
    relay: Relay,
    /// Its secret is gone once it is used up.
    machine: Machine,
    /// Stands for the PIN when connecting again.
    unlock: Option<String>,
    most: Most,
    /// The machine let this viewer in.
    seen: bool,
}

/// What a slow connection can carry.
#[derive(Clone, Copy, Default)]
pub struct Most {
    pub height: Option<u32>,
    pub mbps: Option<u32>,
}

impl Visit {
    pub fn new(relay: Relay, machine: Machine, most: Most) -> Self {
        Self { relay, machine, unlock: None, most, seen: false }
    }
}

struct Job {
    frame: Encoded,
    at: Instant,
}

/// Decodes on a thread of its own, as that can take a while. Ends when `rx` closes.
fn decoding(rx: std_mpsc::Receiver<Job>, waiting: Arc<AtomicUsize>, ui: Arc<Ui>, back: mpsc::UnboundedSender<ToNet>) {
    let mut dec: Option<(Decoder, (u16, u16))> = None;
    let (mut took, mut failed) = (0.0f64, 0);
    while let Ok(Job { frame, at }) = rx.recv() {
        waiting.fetch_sub(1, Relaxed);
        let size = (frame.w, frame.h);
        if dec.as_ref().is_none_or(|(d, s)| d.codec != frame.codec || *s != size) {
            if !frame.key {
                continue;
            }
            // The graphics card may turn out to be unable to.
            dec = Decoder::open(frame.codec, failed < 3).map(|d| (d, size)).map_err(|e| eprintln!("{e:#}")).ok();
        }
        let Some((d, _)) = &mut dec else { continue };
        match d.decode(&frame.data) {
            Ok(Some(picture)) => {
                failed = 0;
                took += (at.elapsed().as_secs_f64() * 1e6 - took) / 16.0;
                ui.decoding.store(took as u32, Relaxed);
                *ui.picture.lock().unwrap() = Some(Fresh { picture, size, decoder: d.name(), codec: frame.codec });
                crate::window::wake();
            }
            Ok(None) => {}
            Err(e) => {
                failed += frame.key as u32;
                if failed == 3 {
                    eprintln!("{} cannot play this: {e:#}. Using the processor", d.name());
                }
                dec = None;
                let _ = back.send(ToNet::Lost);
            }
        }
    }
}

/// How a visit ended.
pub enum End {
    /// The person left.
    Left,
    /// For good, with the reason.
    Over(String),
    /// The server wants a login, and says why.
    Login(String),
}

async fn writer(mut w: SendStream, key: Key, mut rx: mpsc::UnboundedReceiver<ToNet>) -> Result<()> {
    let mut n = 0;
    while let Some(m) = rx.recv().await {
        match m {
            ToNet::Send(mut b) => {
                key.seal(0, n, &[], &mut b, 0);
                n += 1;
                frame::write(&mut w, &b).await?;
            }
            ToNet::Wait(t) => tokio::time::sleep(t).await,
            _ => {}
        }
    }
    Ok(())
}

/// Watches until something ends it. An error means that trying again may help.
async fn visit(v: &mut Visit, up: &mut mpsc::UnboundedReceiver<ToNet>, back: &mpsc::UnboundedSender<ToNet>, ui: &Arc<Ui>) -> Result<End> {
    let (id, asks) = (v.relay.identity()?, v.relay.asks().clone());
    let mut c = net::connect_to_page(&v.relay.url, &v.relay.known, v.relay.tcp).await?;
    let extra = Extra { host: Some(v.machine.name.clone()), pair: v.machine.secret.as_deref().map(e2e::pair_id), login: v.relay.ticket.clone(), ..Default::default() };
    let r = c.ask(&id, "viewer", extra).await?;
    if !r.ok {
        let why = r.error.unwrap_or("the server refused".into());
        if r.login {
            return Ok(End::Login(why));
        }
        bail!(why);
    }
    let (mut r, mut w, session) = (c.r, c.w, c.session);
    let (pending, hello) = e2e::viewer_hello(&id);
    frame::write_json(&mut w, &hello).await?;
    let reply = tokio::time::timeout(Duration::from_secs(10), frame::read_json(&mut r)).await.context("the machine does not answer")??;
    let (keys, finish) = pending.finish(&id, &v.machine.key, &reply, v.machine.secret.as_deref())?;
    frame::write_json(&mut w, &finish).await?;

    let (tx, rx) = mpsc::unbounded_channel();
    let mut writing = tokio::spawn(writer(w, keys.v2h, rx));
    let (intx, mut inbox) = mpsc::channel::<Result<ToViewer>>(64);
    let h2v = keys.h2v;
    let reading = tokio::spawn(async move {
        for n in 0.. {
            let m = async {
                let mut b = frame::read(&mut r).await.context("the connection was closed")?;
                anyhow::Ok(serde_json::from_slice(h2v.open(0, n, &[], &mut b)?)?)
            }
            .await;
            let failed = m.is_err();
            if intx.send(m).await.is_err() || failed {
                break;
            }
        }
    });
    let waiting = Arc::new(AtomicUsize::new(0));
    let (jobs, rx) = std_mpsc::channel();
    let (w2, u2, b2) = (waiting.clone(), ui.clone(), back.clone());
    let decoder = std::thread::Builder::new().name("ds-decode".into()).spawn(move || decoding(rx, w2, u2, b2))?;

    let send = |m: &ToHost| drop(tx.send(tell(m)));
    let (codecs, more) = playable();
    if codecs.is_empty() && more.is_empty() {
        bail!("this computer has no decoder for H.264, HEVC or AV1");
    }
    let limits = ToHost::Quality { max_height: v.most.height, max_mbps: v.most.mbps };
    send(&ToHost::Hello { codecs, more, unlock: v.unlock.clone() });

    let start = Instant::now();
    let now = || -> Ms { start.elapsed().as_secs_f64() * 1000.0 };
    let mut rec = Receiver::new(now());
    let mut stats = Stats { via: if session.rtt().is_some() { "QUIC" } else { "TCP" }, ..Default::default() };
    let mut sound: Option<Sound> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (mut ticks, mut sent, mut ping, mut out) = (0u32, 0u32, (0u32, Instant::now()), vec![]);
    // Input must not go out before the machine is ready for it.
    let mut open = false;
    let mut logs = false;
    // Until it is typed. Everything else goes on meanwhile.
    let mut pin: Option<Pin<Box<dyn Future<Output = Result<String>> + Send>>> = None;

    let end = loop {
        tokio::select! {
            m = inbox.recv() => match m.context("the connection was closed")?? {
                ToViewer::Pin { left, wrong } => {
                    let (asks, name) = (asks.clone(), v.machine.name.clone());
                    pin = Some(Box::pin(async move { asks.pin(&name, wrong.then_some(left)).await }));
                }
                ToViewer::Unlocked { token } => v.unlock = Some(token),
                ToViewer::Info { name, input, clipboard, audio, attention, log, .. } => {
                    (open, logs) = (true, log);
                    // It has done its work: the machine knows this viewer now.
                    v.machine.secret = None;
                    if !std::mem::replace(&mut v.seen, true) && let Err(e) = v.relay.entered(&v.machine.name, &v.machine.key) {
                        eprintln!("{e:#}");
                    }
                    send(&limits);
                    ui.say(ToWindow::Again(None));
                    ui.say(ToWindow::Offer(Offer { name: if name.is_empty() { v.machine.name.clone() } else { name }, input, clipboard, attention }));
                    if audio {
                        sound = Sound::open().map_err(|e| eprintln!("{e:#}")).ok();
                    }
                }
                ToViewer::Key { epoch, key } => {
                    let key = wire::unb64_32(&key).context("bad key")?;
                    rec.add_key(epoch, Key::new(&key), now(), &mut out);
                }
                ToViewer::Clip { text } => ui.say(ToWindow::Clip(text)),
                ToViewer::Pong { id } if id == ping.0 => stats.rtt = ping.1.elapsed().as_secs_f64() * 1000.0,
                ToViewer::Error { text } => {
                    if !v.seen {
                        eprintln!("{text}");
                    }
                    ui.say(ToWindow::Notice(text));
                }
                ToViewer::Displays { list, current } => ui.say(ToWindow::Displays(list, current)),
                ToViewer::Control { on } => {
                    ui.say(ToWindow::Control(on));
                    ui.say(ToWindow::Notice(if on { "You can use the mouse and keyboard now." } else { "You can only watch now." }.into()));
                }
                ToViewer::Bye { text, .. } => break End::Over(text),
                _ => {}
            },
            d = session.read_datagram() => rec.datagram(&d.context("the connection was closed")?, now(), &mut out),
            m = up.recv() => match m {
                Some(ToNet::Fast(mut b)) if open => {
                    sent += 1;
                    let mut p = vec![INPUT];
                    p.extend(sent.to_be_bytes());
                    keys.v2h_dgram.seal(INPUT, sent as u64, &[INPUT], &mut b, 0);
                    p.extend(b);
                    session.send_datagram(p.into());
                }
                Some(ToNet::Lost) => rec.lost(now(), &mut out),
                Some(ToNet::Close) | None => break End::Left,
                Some(m) if open => drop(tx.send(m)),
                Some(_) => {}
            },
            _ = tick.tick() => {
                ticks += 1;
                rec.check(now(), &mut out);
                if ticks.is_multiple_of(10) && let Some(b) = rec.report(now()) {
                    let _ = back.send(ToNet::Fast(b));
                }
                if ticks.is_multiple_of(100) {
                    let c = rec.counts;
                    (stats.mbps, stats.delay, stats.lost, stats.repaired) = (c.mbps, c.delay, c.lost, c.repaired);
                    ui.say(ToWindow::Stats(stats.clone()));
                }
                if ticks.is_multiple_of(200) && open {
                    ping = (ping.0 + 1, Instant::now());
                    send(&ToHost::Ping { id: ping.0 });
                }
                if ticks.is_multiple_of(400) && logs {
                    let Stats { via, rtt, delay: queue, lost, repaired, .. } = stats;
                    let waiting = waiting.load(Relaxed) as u32;
                    send(&ToHost::Stats { via: via.into(), rtt, queue, fps: 0.0, decode: 0.0, waiting, lost, repaired });
                }
            }
            p = async { pin.as_mut().unwrap().await }, if pin.is_some() => {
                pin = None;
                send(&ToHost::Pin { pin: p? });
            }
            r = &mut writing => { r??; bail!("the connection was closed") }
        }
        // Taken in rounds, as giving up on a frame can bring others.
        while !out.is_empty() {
            for o in std::mem::take(&mut out) {
                match o {
                    Out::Frame(frame) => {
                        // This computer decodes too slowly. Showing the present beats showing everything.
                        if waiting.load(Relaxed) > 12 {
                            rec.lost(now(), &mut out);
                            break;
                        }
                        waiting.fetch_add(1, Relaxed);
                        let _ = jobs.send(Job { frame, at: Instant::now() });
                    }
                    Out::Ask { after } => send(&ToHost::Idr { after }),
                    Out::Sound { opus, missing } => {
                        if let Some(s) = &mut sound {
                            s.play(&opus, missing);
                        }
                    }
                }
            }
        }
    };
    if matches!(end, End::Left) {
        // What was still held is let go first.
        drop(tx);
        let _ = tokio::time::timeout(Duration::from_millis(500), &mut writing).await;
    }
    writing.abort();
    reading.abort();
    session.close("left");
    drop(jobs);
    let _ = decoder.join();
    Ok(end)
}

/// An error as the person should read it. `None`: they know, as they did it.
pub fn reason(e: &anyhow::Error) -> Option<String> {
    (!e.is::<Stopped>()).then(|| net::plain(e))
}

/// Visits again and again until the person leaves or the machine says goodbye.
pub async fn stay(mut v: Visit, mut up: mpsc::UnboundedReceiver<ToNet>, back: mpsc::UnboundedSender<ToNet>, ui: Arc<Ui>) {
    let (mut tries, mut logged_in) = (0, false);
    let why = loop {
        let before = Instant::now();
        let failed = match visit(&mut v, &mut up, &back, &ui).await {
            Ok(End::Left) => break None,
            Ok(End::Over(why)) => break Some(why),
            // Right after a login, one more would not help.
            Ok(End::Login(why)) if logged_in => break Some(why),
            Ok(End::Login(why)) => match v.relay.log_in(&why).await {
                Ok(()) => {
                    logged_in = true;
                    continue;
                }
                Err(e) => break reason(&e),
            },
            Err(e) if e.is::<Stopped>() => break None,
            Err(e) => net::plain(&e),
        };
        logged_in = false;
        // Never got in: it would not help. Later the machine or the network is probably on its way back.
        if !v.seen {
            break Some(failed);
        }
        tries = if before.elapsed() > Duration::from_secs(20) { 0 } else { tries + 1 };
        ui.say(ToWindow::Again(Some(failed)));
        let wait = tokio::time::sleep(Duration::from_millis(1000 + 1000 * tries.min(9)));
        tokio::pin!(wait);
        let left = loop {
            tokio::select! {
                _ = &mut wait => break false,
                // What is typed meanwhile is not for the machine.
                m = up.recv() => if matches!(m, Some(ToNet::Close) | None) { break true },
            }
        };
        if left {
            break None;
        }
    };
    ui.end(why);
}
