//! The sharing side: media thread, sender thread, and one task per viewer.

use crate::{watching::{self, Watcher}, clipboard, clipboard::Clipboard, config::{self, Config, Server}, files, pin, rate, rate::Rate, timing::{self, Timing}, trust::{Role, Trust}};
use anyhow::{Context, Result, bail};
use bytes::Bytes;
use media::{EncoderConfig, Pipe};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed},
        mpsc as std_mpsc,
    },
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, sync::{Semaphore, mpsc}};
use net::{RecvStream, SendStream, Session};
use wire::{
    e2e::{self, Identity, Key},
    fec, frame,
    msg::*,
    packet::{self, Codec, VideoHeader},
};

const TS_WRAP: u128 = 1 << 32;
/// How often guests, all together, can make the machine send a keyframe.
const GUEST_IDR: Duration = Duration::from_secs(2);
/// Unused links for guests at one time. The relay holds 16 in all.
const MAX_INVITES: usize = 8;
/// Viewers send something every second. An owner silent for this long no longer shares.
const SILENCE: Duration = Duration::from_secs(15);
/// Connections for files, of all owners together.
const MAX_FILE_LINKS: usize = 8;
/// How long the machine waits for a PIN.
const PIN_TIME: Duration = Duration::from_secs(180);
/// How long after a visit the same page may come back without the PIN, for lost connections.
const UNLOCKED: Duration = Duration::from_secs(300);

struct ViewerState {
    codecs: Vec<Codec>,
    rate: Rate,
    out: mpsc::Sender<ToViewer>,
    dgram_key: Key,
    last_ctr: u32,
    key: [u8; 32],
    max_height: Option<u32>,
    max_mbps: Option<u32>,
    role: Role,
    /// Not paired: let in for its login to the page of the relay.
    by_login: bool,
    /// When it came, in seconds since 1970.
    since: u64,
    heard: Instant,
    /// It does without the picture for now.
    paused: bool,
}

impl ViewerState {
    fn guest(&self) -> bool {
        self.role == Role::Guest
    }

    /// Its access was taken back.
    fn removed(&self, trust: &Trust) -> bool {
        !self.by_login && trust.role(&self.key).is_none()
    }
}

/// A viewer: the link it came through, and its number there.
type Id = u64;
type Viewers = HashMap<Id, ViewerState>;

fn id_of(link: usize, viewer: u32) -> Id {
    (link as u64) << 32 | viewer as u64
}

fn link_of(id: Id) -> usize {
    (id >> 32) as usize
}

/// The way to one relay. This machine is online at all of them, but everyone watching at one time
/// comes through the same.
struct Link {
    server: Server,
    session: RwLock<Option<Session>>,
    /// To the relay, while connected.
    cmd: Mutex<Option<mpsc::UnboundedSender<HostCmd>>>,
    /// Keys the relay has not been told to forget yet.
    stale: Mutex<Vec<[u8; 32]>>,
    /// The relay can leave out the picture for one viewer.
    pauses: AtomicBool,
}

impl Link {
    fn new(server: Server, stale: Vec<[u8; 32]>) -> Self {
        Self { server, session: RwLock::new(None), cmd: Mutex::new(None), stale: Mutex::new(stale), pauses: AtomicBool::new(false) }
    }

    fn tell(&self, m: HostCmd) {
        if let Some(c) = &*self.cmd.lock().unwrap() {
            let _ = c.send(m);
        }
    }

    /// The machine itself refuses this key already. This only tidies up at the relay.
    fn revoke(&self, key: [u8; 32]) {
        match &*self.cmd.lock().unwrap() {
            Some(c) => drop(c.send(HostCmd::Revoke { key: wire::b64(&key) })),
            None => self.stale.lock().unwrap().push(key),
        }
    }
}

/// Why somebody may not watch.
#[derive(Debug)]
struct Refusal {
    text: String,
    busy: bool,
}

impl From<String> for Refusal {
    fn from(text: String) -> Self {
        Self { text, busy: false }
    }
}

impl From<Refusal> for ToViewer {
    fn from(r: Refusal) -> Self {
        ToViewer::Bye { text: r.text, busy: r.busy }
    }
}

fn busy() -> Refusal {
    Refusal { text: "It is in use through another server. Try again when they are done.".into(), busy: true }
}

/// Everyone gets the same video, so an owner has to play what the others do.
fn no_common_codec() -> Refusal {
    Refusal { text: "Somebody else is watching, and there is no video format that both browsers can play. Try again when they are done, or use another browser.".into(), busy: true }
}

/// Current media key. Everyone watching holds the same one; it changes whenever somebody joins
/// or leaves, so nobody can read what was sent before or after their visit.
struct MediaKey {
    epoch: u8,
    raw: [u8; 32],
    key: Key,
}

/// The displays of this machine.
#[derive(Default)]
struct Screens {
    list: Vec<Display>,
    /// The one to show. It may take a moment until it is.
    want: usize,
}

/// A right PIN, for as long as the page that entered it stays connected and a little longer.
struct Unlock {
    key: [u8; 32],
    /// The stored PIN it was checked against. Another PIN ends it.
    pin: String,
    /// Connections that use it now.
    open: u32,
    left: Instant,
}

/// One connection that uses an `Unlock`.
struct Visit(Arc<Shared>, String);

impl Drop for Visit {
    fn drop(&mut self) {
        if let Some(u) = self.0.unlocked.lock().unwrap().get_mut(&self.1) {
            u.open -= 1;
            u.left = Instant::now();
        }
    }
}

struct Shared {
    cfg: Config,
    unlocked: Mutex<HashMap<String, Unlock>>,
    start: Instant,
    viewers: Mutex<Viewers>,
    /// The owner's connection that shares with guests. Ends with it. Locked after `viewers`, and
    /// held while guests' access is given or taken, so none can slip in as sharing stops.
    sharing: Mutex<Option<Id>>,
    /// Keys of the guests who may use mouse and keyboard. Locked last. Held while their input is
    /// passed on, so that none follows once it was taken back.
    control: Mutex<HashSet<[u8; 32]>>,
    trust: Trust,
    /// What the encoder produces now. Locked after `viewers`.
    codec: Mutex<Option<Codec>>,
    /// Why there is nothing to see although all is well.
    note: Mutex<Option<&'static str>>,
    guest_idr: Mutex<Option<Instant>>,
    /// Locked after `viewers`.
    screens: Mutex<Screens>,
    /// The display in the picture that viewers get, which is what their input refers to.
    shown: AtomicUsize,
    links: Vec<Link>,
    /// The link of everyone watching, or of the last who did. Changes with `viewers` locked.
    active: AtomicUsize,
    wake: Condvar,
    media_key: RwLock<Arc<MediaKey>>,
    /// A keyframe is needed.
    idr: AtomicBool,
    /// Number of the newest keyframe sent, to ignore requests it already answers.
    last_key: AtomicU32,
    next_frame: AtomicU32,
    audio_seq: AtomicU32,
    /// Where files go and come from, if that is allowed.
    folder: Option<Arc<files::Folder>>,
    file_pace: Arc<files::Throttle>,
    file_links: Semaphore,
    /// A microphone for apps here, if that is allowed, and who speaks. Locked after `viewers`.
    mic: Option<media::mic::Mic>,
    speaker: Mutex<Option<Id>>,
    input: mpsc::Sender<(Id, Input)>,
    has_input: AtomicBool,
    clip: Option<Clipboard>,
    stopped: AtomicBool,
    /// Set DESKSTREAM_DEBUG to log what viewers report.
    debug: bool,
    timing: Timing,
}

fn new_key(epoch: u8) -> Arc<MediaKey> {
    let raw = wire::random();
    Arc::new(MediaKey { epoch, raw, key: Key::new(&raw) })
}

impl Shared {
    fn unlock(self: &Arc<Self>, key: [u8; 32], pin: &str) -> Visit {
        let token = wire::b64(&wire::random::<32>());
        self.unlocked.lock().unwrap().insert(token.clone(), Unlock { key, pin: pin.into(), open: 1, left: Instant::now() });
        Visit(self.clone(), token)
    }

    /// Goes on with an earlier `unlock`, if it still holds for this browser and this PIN.
    fn resume(self: &Arc<Self>, key: &[u8; 32], pin: &str, token: Option<String>) -> Option<Visit> {
        let mut all = self.unlocked.lock().unwrap();
        all.retain(|_, u| u.pin == pin && (u.open > 0 || u.left.elapsed() < UNLOCKED));
        let token = token?;
        all.get_mut(&token).filter(|u| u.key == *key)?.open += 1;
        Some(Visit(self.clone(), token))
    }

    /// The link in use. Guests and their invites exist only there.
    fn link(&self) -> &Link {
        &self.links[self.active.load(Relaxed)]
    }

    fn session(&self) -> Option<Session> {
        self.link().session.read().unwrap().clone()
    }

    /// Whether somebody watches through another link than this one.
    fn taken(&self, viewers: &Viewers, link: usize) -> bool {
        viewers.keys().any(|id| link_of(*id) != link)
    }

    /// Ends visits of guests: no more media from this moment, and a last message saying why.
    fn cut(&self, viewers: &mut Viewers, which: impl Fn(&ViewerState) -> bool, why: &str) {
        let ids: Vec<Id> = viewers.iter().filter(|(_, v)| v.guest() && which(v)).map(|(i, _)| *i).collect();
        for id in &ids {
            // With its `out` gone, the viewer's task sends what is queued and finishes.
            if let Some(v) = viewers.remove(id) {
                let _ = v.out.try_send(ToViewer::Bye { text: why.into(), busy: false });
            }
            self.drop_soon(*id);
        }
        if !ids.is_empty() {
            self.rekey(viewers);
        }
    }

    /// For a viewer that does not read its last messages.
    fn drop_soon(&self, id: Id) {
        let viewer = id as u32;
        if let Some(c) = self.links[link_of(id)].cmd.lock().unwrap().clone() {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let _ = c.send(HostCmd::Drop { viewer });
            });
        }
    }

    fn guests(&self, viewers: &Viewers) -> Vec<Guest> {
        self.trust.guests().iter().map(|g| Guest {
            fingerprint: e2e::fingerprint(&g.key()),
            added: g.added,
            watching: viewers.values().any(|v| v.key == g.key()),
            control: self.controls(&g.key()),
        }).collect()
    }

    /// Tells every owner who may watch.
    fn announce(&self, viewers: &Viewers) {
        let by = *self.sharing.lock().unwrap();
        let guests = self.guests(viewers);
        let links: Vec<String> = self.trust.offers().iter().filter(|o| o.role == Role::Guest).map(|o| e2e::pair_id(&o.secret)).collect();
        for (id, v) in viewers.iter().filter(|(_, v)| !v.guest()) {
            let _ = v.out.try_send(ToViewer::Sharing { on: by.is_some(), yours: by == Some(*id), guests: guests.clone(), links: links.clone(), control: self.has_input.load(Relaxed) });
        }
    }

    /// The message with the displays to choose from.
    fn displays(&self) -> ToViewer {
        let s = self.screens.lock().unwrap();
        ToViewer::Displays { list: s.list.clone(), current: s.want }
    }

    fn announce_displays(&self, viewers: &Viewers) {
        for v in viewers.values().filter(|v| !v.guest()) {
            let _ = v.out.try_send(self.displays());
        }
    }

    /// Notes what a newly opened capture offers, and keeps the choice made before if it still holds.
    fn set_displays(&self, list: Vec<Display>, first: usize) {
        let viewers = self.viewers.lock().unwrap();
        self.shown.store(first, Relaxed);
        {
            let mut s = self.screens.lock().unwrap();
            if s.list != list {
                *s = Screens { list, want: first };
            }
        }
        self.announce_displays(&viewers);
    }

    /// Shows display `id` to everyone, once the media thread gets to it.
    fn choose_display(&self, viewers: &Viewers, id: usize) {
        {
            let mut s = self.screens.lock().unwrap();
            if id < s.list.len() {
                s.want = id;
            }
        }
        // Also when nothing changed, so that the menu of whoever asked shows what is true.
        self.announce_displays(viewers);
    }

    /// Stays with the display shown so far, as the one asked for did not work.
    fn keep_display(&self, why: &str) {
        let viewers = self.viewers.lock().unwrap();
        let failed = {
            let mut s = self.screens.lock().unwrap();
            let shown = self.shown.load(Relaxed);
            if s.want == shown {
                return;
            }
            std::mem::replace(&mut s.want, shown) + 1
        };
        eprintln!("display {failed}: {why}");
        for v in viewers.values().filter(|v| !v.guest()) {
            let _ = v.out.try_send(ToViewer::Error { text: format!("Display {failed} cannot be shown: {why}") });
        }
        self.announce_displays(&viewers);
    }

    fn start_sharing(&self, viewers: &Viewers, id: Id) {
        {
            let mut s = self.sharing.lock().unwrap();
            if s.is_none() && viewers.get(&id).is_some_and(|v| !v.guest()) {
                self.end_guests();
                *s = Some(id);
                self.trust.set_sharing(Some(&self.links[link_of(id)].server.url));
                eprintln!("sharing with guests");
            }
        }
        self.announce(viewers);
    }

    fn stop_sharing(&self, viewers: &mut Viewers) {
        {
            let mut s = self.sharing.lock().unwrap();
            if s.take().is_none() {
                return;
            }
            self.end_guests();
            self.trust.set_sharing(None);
        }
        self.cut(viewers, |_| true, "The owner stopped sharing.");
        self.announce(viewers);
        eprintln!("no longer sharing with guests");
    }

    /// Forgets all guests and their links. Call with `sharing` locked.
    fn end_guests(&self) {
        self.control.lock().unwrap().clear();
        match self.trust.end_guests() {
            Ok((keys, links)) => {
                keys.into_iter().for_each(|k| self.link().revoke(k));
                links.into_iter().for_each(|id| self.link().tell(HostCmd::Offer { id, secs: 0, proof: None }));
            }
            Err(e) => eprintln!("cannot remove guests: {e:#}"),
        }
    }

    fn invite(&self) -> Result<ToViewer> {
        let s = self.sharing.lock().unwrap();
        if s.is_none() {
            bail!("Sharing is off.");
        }
        if self.trust.offers().iter().filter(|o| o.role == Role::Guest).count() >= MAX_INVITES {
            bail!("There are {MAX_INVITES} unused links already. Use one of them, or wait until they expire.");
        }
        let secret = self.trust.invite()?;
        let secs = crate::trust::OFFER_SECS;
        self.link().tell(HostCmd::Offer { id: e2e::pair_id(&secret), secs, proof: None });
        Ok(ToViewer::Invite { secret: wire::b64(&secret), secs })
    }

    fn kick(&self, viewers: &mut Viewers, fingerprint: &str) -> Result<()> {
        if let Some(key) = self.trust.remove_guest(fingerprint)? {
            self.control.lock().unwrap().remove(&key);
            self.link().revoke(key);
            self.cut(viewers, |v| v.key == key, "The owner ended your access.");
            eprintln!("guest {fingerprint} was removed");
        }
        self.announce(viewers);
        Ok(())
    }

    fn controls(&self, guest: &[u8; 32]) -> bool {
        self.control.lock().unwrap().contains(guest)
    }

    /// Gives a guest mouse and keyboard, or takes them back and lets go of what they hold.
    async fn give_control(&self, fingerprint: &str, on: bool) {
        let ids: Vec<Id> = {
            let viewers = self.viewers.lock().unwrap();
            let key = self.trust.guests().iter().map(|g| g.key()).find(|k| e2e::fingerprint(k) == fingerprint);
            // Sharing may have stopped meanwhile, which forgets all of them.
            if let Some(key) = key.filter(|_| self.sharing.lock().unwrap().is_some() && (!on || self.has_input.load(Relaxed))) {
                let mut c = self.control.lock().unwrap();
                if if on { c.insert(key) } else { c.remove(&key) } {
                    eprintln!("guest {fingerprint} {} mouse and keyboard", if on { "may use" } else { "may no longer use" });
                }
                drop(c);
                viewers.iter().filter(|(_, v)| v.guest() && v.key == key).map(|(id, v)| {
                    let _ = v.out.try_send(ToViewer::Control { on });
                    *id
                }).collect()
            } else {
                vec![]
            }
        };
        if !on {
            for id in ids {
                let _ = self.input.send((id, Input::ReleaseAll)).await;
            }
        }
        self.announce(&self.viewers.lock().unwrap());
    }

    /// Notes what is being encoded, and parts with guests who cannot play it.
    fn set_codec(&self, codec: Codec) {
        let mut viewers = self.viewers.lock().unwrap();
        if self.codec.lock().unwrap().replace(codec) == Some(codec) {
            return;
        }
        let gone: Vec<[u8; 32]> = viewers.values().filter(|v| v.guest() && !v.codecs.contains(&codec)).map(|v| v.key).collect();
        if gone.is_empty() {
            return;
        }
        for key in &gone {
            self.forget_guest(key);
        }
        self.cut(&mut viewers, |v| gone.contains(&v.key), &cannot_play(codec));
        self.announce(&viewers);
    }

    fn forget_guest(&self, key: &[u8; 32]) {
        match self.trust.remove_guest(&e2e::fingerprint(key)) {
            Ok(Some(key)) => {
                self.control.lock().unwrap().remove(&key);
                self.link().revoke(key);
            }
            Ok(None) => {}
            Err(e) => eprintln!("cannot remove a guest: {e:#}"),
        }
    }

    /// Adds a viewer, or says why they may not watch.
    fn admit(&self, id: Id, v: ViewerState) -> std::result::Result<(), Refusal> {
        let mut viewers = self.viewers.lock().unwrap();
        if self.taken(&viewers, link_of(id)) {
            return Err(busy());
        }
        if v.guest() {
            // Looked up again, as sharing may have stopped since the handshake.
            if self.sharing.lock().unwrap().is_none() || self.trust.role(&v.key) != Some(Role::Guest) {
                return Err("The owner stopped sharing.".to_string().into());
            }
            if let Some(c) = *self.codec.lock().unwrap()
                && !v.codecs.contains(&c)
            {
                self.forget_guest(&v.key);
                self.announce(&viewers);
                return Err(cannot_play(c).into());
            }
        }
        if !v.guest() {
            if self.common_codecs(viewers.values().chain([&v])).is_empty() {
                return Err(no_common_codec());
            }
            let _ = v.out.try_send(self.displays());
        }
        // The first one hears it from the media thread, where that runs.
        if (!viewers.is_empty() || media::asks()) && let Some(text) = *self.note.lock().unwrap() {
            let _ = v.out.try_send(ToViewer::Error { text: text.into() });
        }
        self.active.store(link_of(id), Relaxed);
        viewers.insert(id, v);
        self.rekey(&mut viewers);
        if self.sharing.lock().unwrap().is_some() {
            self.announce(&viewers);
        }
        self.wake.notify_all();
        self.watch_clipboard(&viewers);
        Ok(())
    }

    fn leave(&self, id: Id) {
        let mut viewers = self.viewers.lock().unwrap();
        if viewers.remove(&id).is_some() {
            self.rekey(&mut viewers);
        }
        if *self.sharing.lock().unwrap() == Some(id) {
            self.stop_sharing(&mut viewers);
        } else if self.sharing.lock().unwrap().is_some() {
            self.announce(&viewers);
        }
        self.speak(&viewers, id, false);
        self.watch_clipboard(&viewers);
    }

    /// Gives the microphone to viewer `id`, or takes it back.
    fn speak(&self, viewers: &Viewers, id: Id, on: bool) {
        let Some(mic) = &self.mic else { return };
        let mut speaker = self.speaker.lock().unwrap();
        if on {
            if *speaker == Some(id) || !viewers.get(&id).is_some_and(|v| !v.guest()) {
                return;
            }
            mic.begin();
            *speaker = Some(id);
        } else {
            if *speaker != Some(id) {
                return;
            }
            mic.end();
            *speaker = None;
        }
        eprintln!("the microphone is {}", if on { "on" } else { "off" });
        for (i, v) in viewers.iter().filter(|(_, v)| !v.guest()) {
            let _ = v.out.try_send(ToViewer::Mic { on, yours: on && *i == id });
        }
    }

    /// The clipboard is for owners only.
    fn watch_clipboard(&self, viewers: &Viewers) {
        if let Some(c) = &self.clip {
            c.watch(viewers.values().any(|v| !v.guest()));
        }
    }

    /// Whether to answer a request for a keyframe, which costs everyone watching.
    fn may_ask_idr(&self, role: Role) -> bool {
        if role == Role::Owner {
            return true;
        }
        let mut last = self.guest_idr.lock().unwrap();
        let ok = last.is_none_or(|t| t.elapsed() >= GUEST_IDR);
        if ok {
            *last = Some(Instant::now());
        }
        ok
    }

    fn rekey(&self, viewers: &mut Viewers) {
        let mut k = self.media_key.write().unwrap();
        *k = new_key(k.epoch.wrapping_add(1));
        viewers.retain(|id, v| {
            let told = v.out.try_send(ToViewer::Key { epoch: k.epoch, key: wire::b64(&k.raw) });
            // So much waits for it that there is no room for the key, without which it would see nothing
            // more. Its visit ends, and it connects again once it can. One that is closed is leaving.
            let full = matches!(told, Err(mpsc::error::TrySendError::Full(_)));
            if full {
                eprintln!("viewer {} does not keep up, and has to connect again", e2e::fingerprint(&v.key));
                self.drop_soon(*id);
            }
            !full
        });
        self.idr.store(true, Relaxed);
        self.note_watchers(viewers);
    }

    fn note_watchers(&self, viewers: &Viewers) {
        watching::save(&self.cfg.dir, viewers.iter().map(|(id, v)| Watcher {
            fingerprint: e2e::fingerprint(&v.key),
            guest: v.guest(),
            by_login: v.by_login,
            since: v.since,
            page: self.links[link_of(*id)].server.page(),
        }).collect());
    }

    /// Lowest rate and strongest FEC any owner needs, as everyone gets the same stream. Guests
    /// take it as it is, and whoever does not look at it needs nothing.
    fn budget(&self) -> (f64, f64) {
        let v = self.viewers.lock().unwrap();
        let max = self.cfg.share.max_mbps as f64 * 1e6;
        v.values().filter(|v| !v.guest() && !v.paused).fold((max, 10.0), |(t, p), v| {
            let chosen = v.max_mbps.map_or(max, |m| m as f64 * 1e6);
            (t.min(v.rate.target).min(chosen), f64::max(p, v.rate.parity))
        })
    }

    /// Size to encode before any reduction for bandwidth: the screen, within the limits set in the
    /// config and by every owner.
    fn full_size(&self, screen: (u32, u32)) -> (u32, u32) {
        let v = self.viewers.lock().unwrap();
        let limits = v.values().filter(|v| !v.guest() && !v.paused).filter_map(|v| v.max_height).chain(self.cfg.share.max_height().ok().flatten());
        match limits.min() {
            Some(h) if h < screen.1 => media::scaled(screen, h as f32 / screen.1 as f32),
            _ => screen,
        }
    }

    /// Codecs every owner can play, best first.
    fn codecs(&self) -> Vec<Codec> {
        self.common_codecs(self.viewers.lock().unwrap().values())
    }

    fn common_codecs<'a>(&self, viewers: impl Iterator<Item = &'a ViewerState>) -> Vec<Codec> {
        let owners: Vec<_> = viewers.filter(|v| !v.guest()).collect();
        self.cfg.share.codecs.iter().copied().filter(|c| owners.iter().all(|v| v.codecs.contains(c))).collect()
    }

    /// How this machine is connected, for the log.
    fn way(&self) -> String {
        match self.session().map(|s| (s.rtt(), s.traffic())) {
            Some((Some(rtt), _)) => format!("server over QUIC {:.0} ms away", rtt.as_secs_f64() * 1000.0),
            Some((_, Some((dropped, waited)))) => format!("server over TCP, {dropped} packets dropped, one waited {:.0} ms", waited.as_secs_f64() * 1000.0),
            _ => "no server".into(),
        }
    }

    fn watched(&self) -> bool {
        !self.viewers.lock().unwrap().is_empty()
    }

    /// Waits a moment when there are viewers, but none that looks at the picture.
    fn unseen(&self) -> bool {
        let v = self.viewers.lock().unwrap();
        let unseen = !v.is_empty() && v.values().all(|v| v.paused);
        if unseen {
            drop(self.wake.wait_timeout(v, Duration::from_millis(200)).unwrap());
        }
        unseen
    }

    /// Stops sending the picture to one viewer, or goes on.
    fn pause(&self, id: Id, on: bool) {
        let mut viewers = self.viewers.lock().unwrap();
        let link = &self.links[link_of(id)];
        let Some(v) = viewers.get_mut(&id).filter(|v| v.paused != on && link.pauses.load(Relaxed)) else { return };
        v.paused = on;
        v.rate.pause();
        // First, so that the relay lets the keyframe through.
        link.tell(HostCmd::Pause { viewer: id as u32, on });
        if !on && self.may_ask_idr(v.role) {
            self.idr.store(true, Relaxed);
        }
        self.wake.notify_all();
    }

    fn millis(&self) -> u32 {
        (self.start.elapsed().as_millis() % TS_WRAP) as u32
    }
}

fn cannot_play(codec: Codec) -> String {
    let name = match codec {
        Codec::Hevc => "HEVC",
        Codec::H264 => "H.264",
        Codec::Av1 => "AV1",
    };
    format!("This browser cannot play the shared video, which is {name}. Ask for a new link and open it in another browser.")
}

/// What a guest may not send, with mouse and keyboard or without. The page has no such controls for
/// guests, but only this counts.
fn owners_only(m: &ToHost) -> Option<&'static str> {
    match m {
        ToHost::Clip { .. } => Some("clipboard"),
        ToHost::Share { .. } => Some("share"),
        ToHost::Invite => Some("invite"),
        ToHost::Kick { .. } => Some("kick"),
        ToHost::Control { .. } => Some("control"),
        ToHost::Quality { .. } => Some("quality"),
        ToHost::Display { .. } => Some("display"),
        ToHost::Files { .. } => Some("files"),
        ToHost::Mic { .. } => Some("microphone"),
        ToHost::Attention => Some("Ctrl+Alt+Del"),
        ToHost::Stats { .. } => Some("statistics"),
        ToHost::Hello { .. } | ToHost::Pin { .. } | ToHost::Idr { .. } | ToHost::Ping { .. } | ToHost::Pause { .. } => None,
    }
}

/// Decides when each frame goes out: as soon as the screen changes, and at a steady rate when it
/// does not, so the viewer always gets the configured frame rate.
pub struct Pacer {
    interval: Duration,
    last_sent: Instant,
    last_new: Instant,
    /// Smoothed time between new pictures.
    source: Duration,
    /// The last frame showed nothing new.
    repeated: bool,
    /// How much earlier than usual the last frame went out. The next repeat makes up for it.
    early: Duration,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        let now = Instant::now();
        let interval = Duration::from_secs(1) / fps;
        Self { interval, last_sent: now, last_new: now, source: interval, repeated: false, early: Duration::ZERO }
    }

    /// Returns when a frame is due; true when the picture is new.
    pub fn next(&mut self, pipe: &mut Pipe) -> Result<bool> {
        let mut fresh = false;
        loop {
            let now = Instant::now();
            let due = self.due(fresh);
            if now >= due {
                // Stay on the beat instead of drifting by the processing time.
                self.last_sent = if now - due < self.interval { due } else { now };
                (self.repeated, self.early) = (!fresh, Duration::ZERO);
                return Ok(fresh);
            }
            if pipe.wait(due - now)? {
                fresh = true;
                if self.arrived(Instant::now()) {
                    return Ok(true);
                }
            }
        }
    }

    /// When to send without waiting any longer, with a new picture at hand or the old one.
    fn due(&self, fresh: bool) -> Instant {
        let due = self.last_sent + self.interval;
        if fresh {
            return due;
        }
        // A repeat just before a new picture would only hold that up. Some jitter is normal.
        let (due, next) = (due + self.early, self.last_new + self.source);
        let soon = next < due + self.interval * 7 / 10;
        if soon { due.max(next + self.interval / 2) } else { due }
    }

    /// Notes a new picture. Whether it goes out now, rather than at the next beat.
    fn arrived(&mut self, now: Instant) -> bool {
        let gap = (now - self.last_new).min(self.interval * 8);
        self.source = (self.source * 7 + gap) / 8;
        self.last_new = now;
        let since = now - self.last_sent;
        // After a repeat there is nothing that it could crowd.
        if since < self.interval * 7 / 10 && !self.repeated {
            return false;
        }
        (self.last_sent, self.repeated, self.early) = (now, false, self.interval.saturating_sub(since));
        true
    }
}

struct Encoded {
    key: bool,
    codec: Codec,
    w: u16,
    h: u16,
    data: Vec<u8>,
    ts: u32,
    at: Instant,
}

fn media_thread(sh: Arc<Shared>, mut pipe: Pipe, tx: std_mpsc::SyncSender<Encoded>) -> Result<()> {
    let s = &sh.cfg.share;
    loop {
        // Codecs that no encoder here manages. Tried again for the next one who watches.
        let mut broken: HashSet<Codec> = HashSet::new();
        // Nobody watching: capture nothing, use nothing.
        pipe.close_encoder();
        pipe.set_active(false);
        *sh.codec.lock().unwrap() = None;
        *sh.note.lock().unwrap() = None;
        {
            let mut v = sh.viewers.lock().unwrap();
            while v.is_empty() {
                if sh.stopped.load(Relaxed) || pipe.outdated(true) {
                    return Ok(());
                }
                v = sh.wake.wait_timeout(v, Duration::from_millis(500)).unwrap().0;
            }
        }
        pipe.set_active(true);
        let _audio = s.audio.then(|| start_audio(&sh)).flatten();
        let mut pacer = Pacer::new(s.fps);
        let mut cur: Option<EncoderConfig> = None;
        let mut scale = 1.0f32;
        let (mut opened, mut scaled_at) = (Instant::now(), Instant::now());
        let mut waited = Instant::now();
        let mut counted = (0u32, 0u32, Instant::now());
        let mut noted = None;
        let (mut sent, mut new, mut summed, mut encoder) = (0u32, 0u32, Instant::now(), String::new());

        while sh.watched() {
            if sh.stopped.load(Relaxed) {
                return Ok(());
            }
            if pipe.outdated(false) {
                bail!("a display was removed or turned off");
            }
            let note = pipe.note();
            if note != noted {
                noted = note;
                let v = sh.viewers.lock().unwrap();
                *sh.note.lock().unwrap() = note;
                for v in v.values().filter(|_| note.is_some()) {
                    let _ = v.out.try_send(ToViewer::Error { text: note.unwrap().into() });
                }
            }
            let to = sh.screens.lock().unwrap().want;
            if to != pipe.display() {
                pipe.switch(to)?;
                cur = None;
                waited = Instant::now();
            }
            if sh.unseen() {
                continue;
            }
            let fresh = pacer.next(&mut pipe)?;
            sent += 1;
            new += fresh as u32;
            if fresh && let Some(age) = pipe.age() {
                sh.timing.add("picture age", age.as_secs_f64() * 1000.0);
            }
            if let (true, Some(c)) = (sh.timing.on() && summed.elapsed() >= timing::EVERY, cur) {
                let secs = summed.elapsed().as_secs_f64();
                let (target, parity) = sh.budget();
                sh.timing.sum_up(&format!(
                    "{:?} {}x{} with {encoder}: {:.0} of {} fps, {:.0} new, {:.1} Mbps allowed, FEC {parity:.0}%, {}",
                    c.codec, c.width, c.height, sent as f64 / secs, s.fps, new as f64 / secs, target / 1e6, sh.way(),
                ));
                (sent, new, summed) = (0, 0, Instant::now());
            }
            if sh.debug {
                counted.0 += 1;
                counted.1 += fresh as u32;
                if counted.2.elapsed() > Duration::from_secs(1) {
                    eprintln!("sent {} frames, {} new", counted.0, counted.1);
                    counted = (0, 0, Instant::now());
                }
            }
            if pipe.size().0 == 0 {
                if waited.elapsed() > Duration::from_secs(5) {
                    sh.keep_display("no picture comes from it. It may be off.");
                    eprintln!("still waiting for the first picture of the screen");
                    waited = Instant::now();
                }
                continue;
            }
            let (target, parity) = sh.budget();
            let bitrate = rate::encoder_share(target, parity);
            let full = sh.full_size(pipe.size());
            if scaled_at.elapsed() > Duration::from_secs(3) {
                let next = rate::scale(scale, s.min_scale, bitrate, full, s.fps);
                if next != scale {
                    scale = next;
                    scaled_at = Instant::now();
                }
            }
            // The last one may have left during the wait for the picture. Any codec would do for nobody.
            if !sh.watched() {
                break;
            }
            let Some(codec) = sh.codecs().into_iter().find(|c| !broken.contains(c)) else {
                if !broken.is_empty() && pipe.no_rest() {
                    broken.clear();
                    continue;
                }
                if !broken.is_empty() {
                    bail!("no video encoder of this machine works for the viewers");
                }
                bail!("viewers and this machine have no video codec in common");
            };
            let (width, height) = media::scaled(full, scale);
            let want = EncoderConfig { codec, width, height, fps: s.fps, bitrate };

            let reopen = match cur {
                None => true,
                Some(_) if !pipe.ready() => true,
                Some(c) if (c.codec, c.width, c.height) != (codec, width, height) => true,
                Some(c) => {
                    let ratio = bitrate as f64 / c.bitrate as f64;
                    if (0.97..1.03).contains(&ratio) {
                        false
                    } else if pipe.set_bitrate(bitrate) {
                        cur = Some(want);
                        false
                    } else {
                        // Reopening costs a keyframe, so only for changes worth one.
                        ratio < 0.8 || (ratio > 1.25 && opened.elapsed() > Duration::from_secs(4))
                    }
                }
            };
            let same = cur.is_some_and(|c| EncoderConfig { bitrate, ..c } == want) && pipe.ready();
            if reopen && same && pipe.restart(bitrate) {
                (cur, opened) = (Some(want), Instant::now());
                sh.idr.store(true, Relaxed);
            } else if reopen {
                match pipe.open_encoder(want) {
                    Ok(None) => {
                        cur = None;
                        continue;
                    }
                    Ok(Some(name)) => {
                        encoder.clone_from(&name);
                        if cur.is_none_or(|c| c.codec != codec) {
                            eprintln!("encoding {codec:?} {width}x{height} at {} fps with {name}", s.fps);
                        }
                    }
                    Err(e) => {
                        eprintln!("{e:#}");
                        broken.insert(codec);
                        cur = None;
                        continue;
                    }
                }
                cur = Some(want);
                sh.set_codec(codec);
                opened = Instant::now();
                sh.idr.store(true, Relaxed);
                if sh.shown.swap(pipe.display(), Relaxed) != pipe.display() {
                    eprintln!("showing display {}", pipe.display() + 1);
                    // Makes the input task notice now instead of with the next event.
                    let _ = sh.input.try_send((0, Input::ReleaseAll));
                }
            }
            let ts = sh.millis();
            let mut data = Vec::with_capacity(64 << 10);
            data.extend(packet::frame_prefix(codec, width as u16, height as u16));
            let force = sh.idr.swap(false, Relaxed);
            let began = Instant::now();
            let encoded = pipe.encode(force, &mut data)?;
            sh.timing.since("encode", began);
            if let Some(n) = pipe.behind() {
                sh.timing.add("behind", n as f64);
            }
            match encoded {
                Some(key) => {
                    let at = Instant::now();
                    if tx.send(Encoded { key, codec, w: width as u16, h: height as u16, data, ts, at }).is_err() {
                        return Ok(());
                    }
                    sh.timing.since("wait", at);
                }
                None if force => sh.idr.store(true, Relaxed),
                None => {}
            }
        }
    }
}

/// Encrypts, adds FEC and paces packets out.
fn sender_thread(sh: Arc<Shared>, rx: std_mpsc::Receiver<Encoded>) {
    let interval = Duration::from_secs(1) / sh.cfg.share.fps;
    let mut parity_buf = Vec::new();
    while let Ok(f) = rx.recv() {
        let Some(session) = sh.session() else { continue };
        let (target, parity) = sh.budget();
        let mk = sh.media_key.read().unwrap().clone();
        let id = sh.next_frame.fetch_add(1, Relaxed);
        if f.key {
            sh.last_key.store(id, Relaxed);
        }
        debug_assert_eq!(f.data[..5], packet::frame_prefix(f.codec, f.w, f.h));
        let mut body = f.data;
        let mut head = VideoHeader {
            key: f.key,
            epoch: mk.epoch,
            parity: parity.round() as u8,
            frame: id,
            len: (body.len() + e2e::TAG) as u32,
            idx: 0,
            ts: f.ts,
        };
        if head.len as usize > fec::MAX_FRAME {
            sh.idr.store(true, Relaxed);
            continue;
        }
        mk.key.seal(packet::VIDEO, id as u64, &head.aad(), &mut body, 0);
        let l = fec::Layout::new(body.len(), head.parity);
        parity_buf.clear();

        // Spread the frame over part of its interval so router queues see a stream, not a burst.
        let total = l.total();
        let natural = Duration::from_secs_f64(total as f64 * (fec::SHARD * 8) as f64 / (target * 3.0));
        let spread = natural.min(if f.key { interval * 5 / 2 } else { interval * 6 / 10 });
        let begin = Instant::now();
        for i in 0..total {
            if i % 8 == 0 && i > 0 {
                let at = begin + spread.mul_f64(i as f64 / total as f64);
                let left = at.saturating_duration_since(Instant::now());
                if left > Duration::from_micros(200) {
                    std::thread::sleep(left);
                }
            }
            head.idx = i as u16;
            if i == l.data {
                // Only now, as the frame itself does not have to wait for it.
                fec::encode(&l, &body, &mut parity_buf);
            }
            let shard = if i < l.data {
                &body[i * fec::SHARD..i * fec::SHARD + l.shard_len(i)]
            } else {
                &parity_buf[(i - l.data) * fec::SHARD..][..fec::SHARD]
            };
            let mut pkt = Vec::with_capacity(packet::VIDEO_HEADER + shard.len());
            head.write(&mut pkt);
            pkt.extend_from_slice(shard);
            session.send_datagram(Bytes::from(pkt));
        }
        sh.timing.since("send", f.at);
    }
}

fn start_audio(sh: &Arc<Shared>) -> Option<Box<dyn std::any::Any>> {
    let mut enc = media::audio::Encoder::new(128_000)?;
    let test = sh.cfg.share.display.starts_with("test");
    let sh = sh.clone();
    // Each packet goes twice: cheap, and it hides single losses. The copy follows later, as what
    // is lost is often a few packets in a row. Receivers wait 8 ms for it.
    let (copy, copies) = std_mpsc::channel::<(Instant, Session, Bytes)>();
    let spawned = std::thread::Builder::new().name("ds-copies".into()).spawn(move || {
        while let Ok((at, session, p)) = copies.recv() {
            std::thread::sleep((at + Duration::from_millis(5)).saturating_duration_since(Instant::now()));
            session.send_datagram(p);
        }
    });
    spawned.ok()?;
    let send = move |pcm: &[f32]| {
        let now = sh.millis();
        enc.push(pcm, |opus, ago| {
            let Some(session) = sh.session() else { return };
            let mk = sh.media_key.read().unwrap().clone();
            let seq = sh.audio_seq.fetch_add(1, Relaxed);
            let mut p = Vec::with_capacity(opus.len() + 24);
            // The low bits of when it began, on the clock that frames carry too.
            let [.., hi, lo] = now.wrapping_sub(ago as u32 / 48).to_be_bytes();
            p.extend([packet::AUDIO, hi, mk.epoch, lo]);
            p.extend(seq.to_be_bytes());
            let aad: [u8; 8] = p[..].try_into().unwrap();
            p.extend_from_slice(opus);
            mk.key.seal(packet::AUDIO, seq as u64, &aad, &mut p, 8);
            let p = Bytes::from(p);
            session.send_datagram(p.clone());
            let _ = copy.send((Instant::now(), session, p));
        });
    };
    if test {
        return Some(Box::new(media::test_pattern::Beeps::start(send)));
    }
    match media::AudioCapture::start(send) {
        Ok(a) => Some(Box::new(a)),
        Err(e) => {
            eprintln!("no sound: {e:#}");
            None
        }
    }
}

/// Applies input, and lets go of anything a viewer still held when it left.
async fn input_task(sh: Arc<Shared>, mut inj: Option<media::Injector>, mut rx: mpsc::Receiver<(Id, Input)>) -> mpsc::Receiver<(Id, Input)> {
    let mut held: HashMap<Id, HashSet<Held>> = HashMap::new();
    let mut later = None;
    let mut at = None;
    #[cfg(windows)]
    let (mut front, mut used) = ((Instant::now(), false), false);
    loop {
        let next = match later.take() {
            Some(x) => Some(x),
            None => tokio::time::timeout(Duration::from_millis(500), rx.recv()).await.ok().flatten(),
        };
        if sh.stopped.load(Relaxed) {
            return rx;
        }
        let shown = sh.shown.load(Relaxed);
        if let Some(inj) = &mut inj
            && at != Some(shown)
        {
            // A button pressed on one display must not come up on another.
            for ev in held.drain().flat_map(|(_, h)| h).map(Held::release) {
                if let Err(e) = inj.apply(ev).await {
                    eprintln!("input failed: {e:#}");
                }
            }
            inj.select(shown);
            at = Some(shown);
        }
        // Not for those who only watch, as some games look at what is plugged in.
        #[cfg(windows)]
        if let Some(inj) = &mut inj {
            used = (used || matches!(next, Some((_, ev)) if ev != Input::ReleaseAll)) && !sh.viewers.lock().unwrap().is_empty();
            inj.attend(used);
        }
        let Some((id, mut ev)) = next else { continue };
        let began = Instant::now();
        sh.timing.add("input queue", rx.len() as f64);
        // Of several positions in a row only the last matters.
        while let Input::Move { .. } = ev {
            match rx.try_recv() {
                Ok((i, m @ Input::Move { .. })) if i == id => ev = m,
                Ok(other) => {
                    later = Some(other);
                    break;
                }
                Err(_) => break,
            }
        }
        let Some(inj) = &mut inj else { continue };
        #[cfg(windows)]
        if matches!(ev, Input::Button { down: true, .. } | Input::Key { down: true, .. }) && front.0.elapsed() > Duration::from_secs(1) {
            let was = std::mem::replace(&mut front, (Instant::now(), crate::service::front_ignores_us())).1;
            if front.1 && !was {
                eprintln!("the program in front runs as administrator, so Windows ignores input from here");
                let text = "The program in front runs as administrator, so Windows ignores your mouse and keyboard there. Start it without administrator rights, or run \"deskstream service on\" as administrator on that computer.";
                for v in sh.viewers.lock().unwrap().values().filter(|v| !v.guest()) {
                    let _ = v.out.try_send(ToViewer::Error { text: text.into() });
                }
            }
        }
        let mut events = vec![ev];
        match ev {
            Input::Button { button, down, .. } => note(held.entry(id).or_default(), Held::Button(button), down),
            Input::Key { code, down, .. } => note(held.entry(id).or_default(), Held::Key(code), down),
            Input::ReleaseAll => {
                events = held.remove(&id).unwrap_or_default().into_iter().map(Held::release).collect();
            }
            _ => {}
        }
        for ev in events {
            if let Err(e) = inj.apply(ev).await {
                eprintln!("input failed: {e:#}");
                break;
            }
        }
        sh.timing.since("input", began);
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Held {
    Button(u8),
    Key(u16),
}

impl Held {
    fn release(self) -> Input {
        match self {
            Held::Button(button) => Input::Button { button, down: false, pos: None },
            Held::Key(code) => Input::Key { code, down: false, repeat: false },
        }
    }
}

fn note(set: &mut HashSet<Held>, what: Held, down: bool) {
    if down {
        set.insert(what);
    } else {
        set.remove(&what);
    }
}

/// Shares until something ends it, and notes what.
pub async fn run(cfg: Config) -> Result<()> {
    let dir = cfg.dir.clone();
    let Err(e) = share(cfg).await else { return Ok(()) };
    if e.is::<Running>() {
        return Err(e);
    }
    watching::ended(&dir, Some(&format!("{e:#}")));
    if e.is::<media::Declined>() {
        // Not a failure, after which systemd would start it again, and so ask again.
        eprintln!("{e:#}");
        return Ok(());
    }
    Err(e)
}

/// Another copy shares already.
#[derive(Debug)]
struct Running;

impl std::fmt::Display for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("this screen is already being shared; to stop that: deskstream share stop")
    }
}

impl std::error::Error for Running {}

async fn share(cfg: Config) -> Result<()> {
    // One that was just told to stop takes a moment.
    let until = Instant::now() + Duration::from_secs(3);
    let mut only = loop {
        match config::lock(&cfg.dir)? {
            Some(l) => break l,
            None if Instant::now() > until => bail!(Running),
            None => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    };
    // When it was written shows whether the config has changed since.
    std::io::Write::write_all(&mut only, std::process::id().to_string().as_bytes())?;
    cfg.servers().iter().for_each(Server::forget_state);
    watching::save(&cfg.dir, vec![]);
    watching::ask(&cfg.dir, false);
    watching::ended(&cfg.dir, None);
    let ids = cfg.servers().iter().map(|s| Ok(Arc::new(s.identity(false)?))).collect::<Result<Vec<_>>>()?;
    let (input_tx, mut input_rx) = mpsc::channel(1024);
    let (clip_tx, mut clip_rx) = mpsc::unbounded_channel::<String>();
    let folder = cfg.share.files.then(files::Folder::new).transpose()?.map(Arc::new);
    if let Some(f) = &folder {
        f.tidy();
    }
    let mic = if cfg.share.microphone {
        media::mic::Mic::open(&cfg.share.microphone_device).inspect_err(|e| eprintln!("no microphone: {e:#}")).ok()
    } else {
        None
    };
    let trust = Trust::new(&cfg.dir);
    // Left over if this program was cut short while it shared with guests.
    let (left, _) = trust.end_guests()?;
    trust.set_sharing(None);
    let sh = Arc::new(Shared {
        unlocked: Default::default(),
        sharing: Mutex::new(None),
        control: Default::default(),
        trust,
        codec: Mutex::new(None),
        note: Mutex::new(None),
        guest_idr: Mutex::new(None),
        screens: Default::default(),
        shown: AtomicUsize::new(0),
        links: cfg.servers().into_iter().map(|s| Link::new(s, left.clone())).collect(),
        active: AtomicUsize::new(0),
        start: Instant::now(),
        viewers: Default::default(),
        wake: Condvar::new(),
        media_key: RwLock::new(new_key(0)),
        idr: AtomicBool::new(true),
        last_key: AtomicU32::new(0),
        next_frame: AtomicU32::new(1),
        audio_seq: AtomicU32::new(0),
        folder,
        file_pace: Arc::new(files::Throttle::new()),
        file_links: Semaphore::new(MAX_FILE_LINKS),
        mic,
        speaker: Mutex::new(None),
        input: input_tx,
        has_input: AtomicBool::new(false),
        clip: cfg.share.clipboard.then(|| Clipboard::start(move |t| drop(clip_tx.send(t)))),
        stopped: AtomicBool::new(false),
        debug: std::env::var_os("DESKSTREAM_DEBUG").is_some(),
        timing: Timing::new(&cfg.dir, cfg.share.timing_log),
        cfg,
    });
    let s = sh.clone();
    tokio::spawn(async move {
        while let Some(text) = clip_rx.recv().await {
            for v in s.viewers.lock().unwrap().values().filter(|v| !v.guest()) {
                let _ = v.out.try_send(ToViewer::Clip { text: text.clone() });
            }
        }
    });

    let mut relays = tokio::task::JoinSet::new();
    for (link, id) in ids.into_iter().enumerate() {
        relays.spawn(relay_loop(sh.clone(), link, id));
    }
    let media = async {
        let mut before = false;
        loop {
            let (pipe, inj) = match media::open(&sh.cfg.media()).await {
                Ok(o) => o,
                // It did work, so the desktop may only have no display for a while.
                Err(e) if before && !e.is::<media::Declined>() => {
                    eprintln!("cannot capture the screen: {e:#}; trying again in 5 s");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            before = true;
            sh.has_input.store(inj.is_some(), Relaxed);
            sh.set_displays(pipe.displays().iter().map(|d| Display { width: d.width, height: d.height }).collect(), pipe.display());
            sh.stopped.store(false, Relaxed);
            let (tx, rx) = std_mpsc::sync_channel(3);
            let s = sh.clone();
            let sender = std::thread::Builder::new().name("ds-send".into()).spawn(move || sender_thread(s, rx))?;
            let s = sh.clone();
            let worker = tokio::task::spawn_blocking(move || media_thread(s, pipe, tx));
            let input = tokio::spawn(input_task(sh.clone(), inj, input_rx));
            let r = worker.await?;
            sh.stopped.store(true, Relaxed);
            input_rx = input.await?;
            let _ = sender.join();
            // Leaves time to notice a deliberate stop, see below.
            tokio::time::sleep(Duration::from_millis(500)).await;
            if let Err(e) = r {
                eprintln!("capture stopped: {e:#}. Starting it again.");
                // Or a display that cannot be captured would end every new attempt too.
                sh.keep_display("capturing it failed.");
                for v in sh.viewers.lock().unwrap().values() {
                    let _ = v.out.try_send(ToViewer::Error { text: format!("{e:#}") });
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let asking = async {
        let mut was = false;
        loop {
            let asks = media::asks();
            if asks != was {
                was = asks;
                watching::ask(&sh.cfg.dir, asks);
                let text = "The desktop of that computer asks whether its screen may be shared. Somebody has to answer the dialog there.";
                let v = sh.viewers.lock().unwrap();
                *sh.note.lock().unwrap() = asks.then_some(text);
                for v in v.values().filter(|_| asks) {
                    let _ = v.out.try_send(ToViewer::Error { text: text.into() });
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let r = tokio::select! {
        r = media => r,
        () = asking => unreachable!(),
        Some(r) = relays.join_next() => r.map_err(Into::into).flatten(),
        _ = async {
            // Starting again would undo a stop from the desktop, as the saved permission needs no
            // dialog. So that ends the program.
            while !media::stopped_by_user() {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            eprintln!("sharing was stopped from the desktop");
            watching::ended(&sh.cfg.dir, Some("it was stopped from the desktop."));
        } => {
            sh.stop_sharing(&mut sh.viewers.lock().unwrap());
            std::process::exit(0)
        }
        _ = async { tokio::select! { _ = stop_signal() => {}, _ = crate::start::asked_to_stop(&sh.cfg.dir) => {} } } => {
            sh.stop_sharing(&mut sh.viewers.lock().unwrap());
            tokio::time::sleep(Duration::from_millis(100)).await;
            for l in &sh.links {
                if let Some(s) = l.session.read().unwrap().as_ref() {
                    s.close("sharing stopped");
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            // The media thread may sit in a system call; nothing it holds needs a clean exit.
            std::process::exit(0)
        }
    };
    sh.stop_sharing(&mut sh.viewers.lock().unwrap());
    r
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("signal handler");
        tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

async fn relay_loop(sh: Arc<Shared>, link: usize, id: Arc<Identity>) -> Result<()> {
    let l = &sh.links[link];
    let mut wait = 1;
    loop {
        let began = Instant::now();
        let e = match serve(&sh, link, &id).await {
            Ok(()) => anyhow::anyhow!("connection closed"),
            Err(e) => e,
        };
        *l.session.write().unwrap() = None;
        *l.cmd.lock().unwrap() = None;
        {
            let mut v = sh.viewers.lock().unwrap();
            // Whoever watches through another relay stays.
            if !sh.taken(&v, link) {
                sh.stop_sharing(&mut v);
                v.clear();
                sh.note_watchers(&v);
            }
        }
        if began.elapsed() > Duration::from_secs(30) {
            wait = 1;
        }
        let which = if sh.links.len() > 1 { format!("{}: ", l.server.page()) } else { String::new() };
        eprintln!("{which}{e:#}; trying again in {wait} s");
        l.server.set_state(Some(&net::plain(&e)));
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(30);
    }
}

async fn serve(sh: &Arc<Shared>, link: usize, id: &Arc<Identity>) -> Result<()> {
    let l = &sh.links[link];
    let mut c = net::connect(&l.server.url, l.server.key.as_deref(), sh.cfg.share.max_mbps).await?;
    let AuthResult { name, url, login_opens, pause, .. } = c.auth(id, "host", None).await?;
    l.pauses.store(pause, Relaxed);
    let name = name.context("the relay sent no name")?;
    l.server.save(&name, url.as_deref())?;
    eprintln!("sharing as {name} through {}", l.server.page());
    if login_opens && l.server.login_opens.is_none() {
        eprintln!("browsers that log in there still have to be paired; to change that: deskstream join {}", l.server.page());
    }
    let need = packet::VIDEO_HEADER + fec::SHARD;
    if c.session.max_datagram_size() < need {
        bail!("this network carries only {} byte packets, {need} are needed", c.session.max_datagram_size());
    }
    *l.session.write().unwrap() = Some(c.session.clone());

    let (cmd, mut cmds) = mpsc::unbounded_channel::<HostCmd>();
    *l.cmd.lock().unwrap() = Some(cmd.clone());
    if login_opens {
        l.tell(HostCmd::Login { opens: l.server.login_opens == Some(true) });
    }
    l.server.set_state(None);
    let stale = std::mem::take(&mut *l.stale.lock().unwrap());
    stale.into_iter().for_each(|k| l.revoke(k));
    let mut incoming = c.session.incoming(c.r, id.clone());
    let mut w = c.w;
    let commands = async {
        while let Some(m) = cmds.recv().await {
            frame::write_json(&mut w, &m).await?;
        }
        anyhow::Ok(())
    };
    let trust = &sh.trust;
    let id_key = id.public();
    let housekeeping = async {
        let mut told: HashSet<String> = HashSet::new();
        let mut listed = vec![];
        loop {
            let guests_here = sh.sharing.lock().unwrap().is_some_and(|id| link_of(id) == link);
            for o in trust.offers().into_iter().filter(|o| o.role == Role::Owner || guests_here) {
                let id = e2e::pair_id(&o.secret);
                if told.insert(id.clone()) {
                    let proof = (o.role == Role::Owner).then(|| e2e::host_proof(&o.secret, &name, &id_key));
                    let _ = cmd.send(HostCmd::Offer { id, secs: o.left, proof });
                }
            }
            'watched: {
                let mut v = sh.viewers.lock().unwrap();
                if sh.taken(&v, link) {
                    break 'watched; // left to that link
                }
                let by = *sh.sharing.lock().unwrap();
                if by.is_some_and(|id| v.get(&id).is_none_or(|v| v.heard.elapsed() > SILENCE)) {
                    sh.stop_sharing(&mut v);
                }
                // Someone may have been removed with `kick`.
                let gone: Vec<[u8; 32]> = v.values().filter(|v| v.guest() && v.removed(trust)).map(|v| v.key).collect();
                gone.iter().for_each(|k| l.revoke(*k));
                sh.cut(&mut v, |v| gone.contains(&v.key), "The owner ended your access.");
                let now = sh.guests(&v);
                if now != listed {
                    sh.announce(&v);
                    listed = now;
                }
            }
            // Or with `unpair`.
            let gone: Vec<(u32, [u8; 32])> = sh.viewers.lock().unwrap().iter()
                .filter(|(i, v)| link_of(**i) == link && v.removed(trust)).map(|(i, v)| (*i as u32, v.key)).collect();
            for (viewer, key) in gone {
                let _ = cmd.send(HostCmd::Revoke { key: wire::b64(&key) });
                let _ = cmd.send(HostCmd::Drop { viewer });
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    let datagrams = async {
        while let Some(d) = c.session.read_datagram().await {
            on_datagram(sh, link, &d);
        }
    };
    let accept = async {
        while let Some((w, r)) = incoming.recv().await {
            let (sh, id, cmd) = (sh.clone(), id.clone(), cmd.clone());
            tokio::spawn(async move {
                if let Err(e) = viewer(sh, link, id, cmd, w, r).await {
                    eprintln!("viewer: {e:#}");
                }
            });
        }
    };
    tokio::select! {
        r = commands => r?,
        _ = housekeeping => {}
        _ = datagrams => {}
        _ = accept => {}
    }
    Err(c.session.closed().await)
}

fn on_datagram(sh: &Shared, link: usize, d: &[u8]) {
    if d.len() < 9 || d[4] != packet::INPUT {
        return;
    }
    let id = id_of(link, u32::from_be_bytes(d[..4].try_into().unwrap()));
    let ctr = u32::from_be_bytes(d[5..9].try_into().unwrap());
    let mut viewers = sh.viewers.lock().unwrap();
    let Some(v) = viewers.get_mut(&id) else { return };
    // Only ever forward: old positions are useless and replays are refused.
    if ctr <= v.last_ctr {
        return;
    }
    let mut body = d[9..].to_vec();
    let Ok(m) = v.dgram_key.open(packet::INPUT, ctr as u64, &[packet::INPUT], &mut body) else { return };
    v.last_ctr = ctr;
    v.heard = Instant::now();
    if let Some(f) = Feedback::parse(m) {
        v.rate.feedback(f, Instant::now());
        sh.timing.add("viewer queue", f.delay_ms as f64);
        if !v.guest() && f.expected > 0 {
            sh.file_pace.feedback(f.delay_ms, 1.0 - (f.received as f64 / f.expected as f64).min(1.0), Instant::now());
        }
        if sh.debug {
            eprintln!("viewer {id}: {f:?} -> {:.1} Mbps, {:.0}% FEC", v.rate.target / 1e6, v.rate.parity);
        }
    } else if let Some(ev @ (Input::Move { .. } | Input::Relative { .. })) = Input::parse(m) {
        // Held until it is passed on.
        let c = sh.control.lock().unwrap();
        if v.guest() && !c.contains(&v.key) {
            return;
        }
        let _ = sh.input.try_send((id, ev));
    } else if let Some(voice) = Voice::parse(m) {
        // Only the one who asked, and guests cannot ask.
        let mine = *sh.speaker.lock().unwrap() == Some(id);
        drop(viewers);
        if let (true, Some(mic)) = (mine, &sh.mic) {
            mic.packet(voice.seq, voice.before, voice.now);
        }
    }
}

pub async fn send_sealed(w: &mut SendStream, key: &Key, n: &mut u64, mut body: Vec<u8>) -> Result<()> {
    key.seal(0, *n, &[], &mut body, 0);
    *n += 1;
    frame::write(w, &body).await
}

/// One viewer, from handshake to goodbye.
async fn viewer(sh: Arc<Shared>, link: usize, id: Arc<Identity>, cmd: mpsc::UnboundedSender<HostCmd>, mut w: SendStream, mut r: RecvStream) -> Result<()> {
    let ViewerOpen { viewer: number, login } = frame::read_json(&mut r).await?;
    // The relay vouches for the login. That counts only where this machine has agreed to it.
    let login = login && sh.links[link].server.login_opens == Some(true);
    let vid = id_of(link, number);
    let trust = &sh.trust;
    let taken = || sh.taken(&sh.viewers.lock().unwrap(), link);
    let (keys, who, role, by_login, refused) = tokio::time::timeout(Duration::from_secs(10), async {
        let hello: e2e::Hello = frame::read_json(&mut r).await?;
        let (pending, reply) = e2e::host_reply(&id, &hello)?;
        frame::write_json(&mut w, &reply).await?;
        let fin: e2e::Finish = frame::read_json(&mut r).await?;
        let who = pending.viewer;
        let (secrets, roles): (Vec<Vec<u8>>, Vec<Role>) = trust.offers().into_iter().map(|o| (o.secret, o.role)).unzip();
        let mut role = trust.role(&who);
        // A guest who comes with a link may become an owner by it.
        let known = role == Some(Role::Owner) || (role == Some(Role::Guest) || login) && fin.mac.is_none();
        let (keys, used) = pending.finish(&fin, known, &secrets)?;
        // Before a code is used up, so that it still works when the machine is free.
        if taken() {
            return Ok((keys, who, role.unwrap_or_default(), false, true));
        }
        let by_login = login && used.is_none() && role != Some(Role::Owner);
        if by_login {
            role = Some(Role::Owner);
        }
        if let Some(i) = used {
            {
                let sharing = sh.sharing.lock().unwrap();
                if roles[i] == Role::Guest && sharing.is_none() {
                    bail!("a guest came while sharing with guests is off");
                }
                if !trust.redeem(&secrets[i]) {
                    bail!("this pairing code was already used");
                }
                trust.add(&who, roles[i])?;
            }
            role = Some(roles[i]);
            for l in &sh.links {
                l.tell(HostCmd::Offer { id: e2e::pair_id(&secrets[i]), secs: 0, proof: None });
            }
            let _ = cmd.send(HostCmd::Grant { key: wire::b64(&who) });
            eprintln!("{} {}", if roles[i] == Role::Guest { "let in guest" } else { "paired with" }, e2e::fingerprint(&who));
        }
        anyhow::Ok((keys, who, role.context("no role")?, by_login, false))
    })
    .await??;

    let (mut nr, mut nw) = (0u64, 0u64);
    if refused {
        eprintln!("{} has to wait: in use through another server", e2e::fingerprint(&who));
        return refuse(busy(), &keys.h2v, &mut nw, &mut w, &mut r).await;
    }
    let mut read = async |r: &mut RecvStream| -> Result<Vec<u8>> {
        let mut b = frame::read(r).await?;
        let len = keys.v2h.open(0, nr, &[], &mut b)?.len();
        nr += 1;
        b.truncate(len);
        Ok(b)
    };
    let guest = role == Role::Guest;
    let first = serde_json::from_slice(&read(&mut r).await?)?;
    // Guests have no PIN: what they may do is little, unless an owner gives them more, and only while
    // that owner shares.
    let lock = pin::stored(&sh.cfg.dir).filter(|_| !guest);
    let (codecs, unlock) = match first {
        ToHost::Hello { mut codecs, more, unlock } => {
            codecs.extend(more.iter().filter_map(|c| Codec::named(c)));
            (codecs, unlock)
        }
        ToHost::Files { unlock } => {
            let visit = lock.as_ref().and_then(|l| sh.resume(&who, l, unlock));
            let locked = lock.is_some() && visit.is_none();
            return file_link(sh.clone(), link, who, by_login, guest, locked, keys, nr, w, r).await;
        }
        _ => bail!("expected a hello"),
    };
    // Held until the visit ends.
    let mut visit = lock.as_ref().and_then(|l| sh.resume(&who, l, unlock));
    if lock.is_some() && visit.is_none() {
        let until = tokio::time::Instant::now() + PIN_TIME;
        let mut wrong = false;
        let left = || if by_login { Ok(trust.login_tries_left()) } else { trust.tries_left(&who) };
        while visit.is_none() {
            if left()? == 0 {
                let mut why = "The PIN was wrong too often. To open this machine from a new browser again, run \"deskstream pin\" on it.";
                if !by_login {
                    trust.remove(&e2e::fingerprint(&who))?;
                    sh.links[link].revoke(who);
                    eprintln!("{} is no longer paired, after too many wrong PINs", e2e::fingerprint(&who));
                    why = "The PIN was wrong too often, so this browser is no longer paired. Run \"deskstream pair\" on the machine to pair it again.";
                }
                return refuse(why.to_string().into(), &keys.h2v, &mut nw, &mut w, &mut r).await;
            }
            let ask = ToViewer::Pin { left: left()?, wrong };
            send_sealed(&mut w, &keys.h2v, &mut nw, serde_json::to_vec(&ask)?).await?;
            let given = loop {
                let m = tokio::time::timeout_at(until, read(&mut r)).await.context("nobody entered the PIN")??;
                // Whatever else the page sends has to wait until it is let in.
                if m.first() == Some(&b'{') && let ToHost::Pin { pin } = serde_json::from_slice(&m)? {
                    break pin;
                }
            };
            // Read again, as it may have been changed since, perhaps because somebody knows the old one.
            let Some(lock) = pin::stored(&sh.cfg.dir) else { break };
            let counted = if by_login { trust.take_login_try()? } else { trust.take_try(&who)? };
            let stored = lock.clone();
            if counted && tokio::task::spawn_blocking(move || pin::matches(&stored, &given)).await? {
                if by_login { trust.reset_login_tries()? } else { trust.reset_tries(&who)? }
                let v = sh.unlock(who, &lock);
                let m = ToViewer::Unlocked { token: v.1.clone() };
                send_sealed(&mut w, &keys.h2v, &mut nw, serde_json::to_vec(&m)?).await?;
                visit = Some(v);
                continue;
            }
            wrong = true;
            eprintln!("wrong PIN from {}", e2e::fingerprint(&who));
        }
        // It may have been unpaired while the PIN was typed.
        if !by_login && trust.role(&who) != Some(role) {
            bail!("no longer paired");
        }
    }
    if !guest && !codecs.iter().any(|c| sh.cfg.share.codecs.contains(c)) {
        let e = ToViewer::Error { text: "This browser cannot play any of the video codecs this machine offers.".into() };
        send_sealed(&mut w, &keys.h2v, &mut nw, serde_json::to_vec(&e)?).await?;
        bail!("no codec in common");
    }
    let s = &sh.cfg.share;
    let info = ToViewer::Info {
        name: sh.links[link].server.name().unwrap_or_default(),
        input: sh.has_input.load(Relaxed) && (!guest || sh.controls(&who)),
        clipboard: !guest && s.clipboard,
        audio: s.audio,
        fps: s.fps,
        share: !guest,
        guest,
        files: !guest && sh.folder.is_some(),
        record: !guest,
        mic: !guest && sh.mic.is_some(),
        #[cfg(windows)]
        attention: !guest && sh.has_input.load(Relaxed) && crate::service::has_keys(),
        #[cfg(not(windows))]
        attention: false,
        log: !guest && sh.timing.on(),
        pause: sh.links[link].pauses.load(Relaxed),
    };

    let (out, mut outbox) = mpsc::channel(64);
    out.try_send(info).context("no room for the first message")?;
    let admitted = sh.admit(vid, ViewerState {
        codecs,
        rate: Rate::new(s.max_mbps as f64 * 1e6, Instant::now()),
        out,
        dgram_key: keys.v2h_dgram,
        last_ctr: 0,
        key: who,
        max_height: None,
        max_mbps: None,
        role,
        by_login,
        since: crate::trust::now(),
        heard: Instant::now(),
        paused: false,
    });
    if let Err(why) = admitted {
        return refuse(why, &keys.h2v, &mut nw, &mut w, &mut r).await;
    }
    let _ = cmd.send(HostCmd::Active { viewer: number });
    eprintln!("{} {} is watching", if guest { "guest" } else { "viewer" }, e2e::fingerprint(&who));

    let writer = async {
        while let Some(m) = outbox.recv().await {
            send_sealed(&mut w, &keys.h2v, &mut nw, serde_json::to_vec(&m)?).await?;
        }
        anyhow::Ok(())
    };
    let reader = async {
        let mut refused: HashSet<&'static str> = HashSet::new();
        // Logged once per visit and kind.
        let mut refuse = |what| {
            if refused.insert(what) {
                eprintln!("refused {what} from guest {}", e2e::fingerprint(&who));
            }
        };
        loop {
            let m = read(&mut r).await?;
            if let Some(v) = sh.viewers.lock().unwrap().get_mut(&vid) {
                v.heard = Instant::now();
            }
            if m.first() != Some(&b'{') {
                let ev = Input::parse(&m);
                if !guest {
                    if let Some(ev) = ev {
                        let _ = sh.input.send((vid, ev)).await;
                    }
                    continue;
                }
                // First the room for it, then the question whether they may, with nothing in between.
                let Ok(room) = sh.input.reserve().await else { continue };
                let c = sh.control.lock().unwrap();
                match ev {
                    _ if !c.contains(&who) => refuse("input"),
                    Some(ev) => room.send((vid, ev)),
                    None => {}
                }
                continue;
            }
            let m = serde_json::from_slice(&m)?;
            if guest && let Some(what) = owners_only(&m) {
                refuse(what);
                continue;
            }
            match m {
                ToHost::Hello { .. } | ToHost::Pin { .. } | ToHost::Files { .. } => {}
                ToHost::Stats { via, rtt, queue, fps, decode, waiting, lost, repaired } => {
                    let via = if via == "QUIC" { "QUIC" } else { "TCP" };
                    sh.timing.say(&format!(
                        "viewer {vid} over {via}: round trip {rtt:.0} ms, queue {queue:.0} ms, {fps:.0} fps, decode {decode:.1} ms, {waiting} waiting, {lost} lost, {repaired} repaired"
                    ));
                }
                ToHost::Quality { max_height, max_mbps } => {
                    if let Some(v) = sh.viewers.lock().unwrap().get_mut(&vid) {
                        v.max_height = max_height.map(|h| h.max(144));
                        v.max_mbps = max_mbps.map(|m| m.max(1));
                    }
                }
                ToHost::Idr { after } => {
                    if after >= sh.last_key.load(Relaxed) && sh.may_ask_idr(role) {
                        sh.idr.store(true, Relaxed);
                    }
                }
                ToHost::Clip { text } => {
                    if let Some(c) = &sh.clip
                        && text.len() <= clipboard::MAX
                    {
                        c.set(text);
                    }
                }
                ToHost::Share { on } => {
                    let mut v = sh.viewers.lock().unwrap();
                    if on { sh.start_sharing(&v, vid) } else { sh.stop_sharing(&mut v) }
                }
                ToHost::Invite => {
                    // Locked throughout, so that no list without this link follows it.
                    let v = sh.viewers.lock().unwrap();
                    let m = sh.invite().unwrap_or_else(|e| ToViewer::Error { text: format!("{e:#}") });
                    if let Some(v) = v.get(&vid) {
                        let _ = v.out.try_send(m);
                    }
                }
                ToHost::Display { id } => sh.choose_display(&sh.viewers.lock().unwrap(), id),
                ToHost::Pause { on } => sh.pause(vid, on),
                ToHost::Mic { on } => sh.speak(&sh.viewers.lock().unwrap(), vid, on),
                ToHost::Attention => {
                    #[cfg(windows)]
                    if sh.has_input.load(Relaxed) {
                        crate::service::press_keys();
                    }
                }
                ToHost::Control { guest, on } => sh.give_control(&guest, on).await,
                ToHost::Kick { guest } => sh.kick(&mut sh.viewers.lock().unwrap(), &guest)?,
                ToHost::Ping { id } => {
                    if let Some(v) = sh.viewers.lock().unwrap().get(&vid) {
                        let _ = v.out.try_send(ToViewer::Pong { id });
                    }
                }
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let (ended, res) = tokio::select! { r = writer => (r.is_ok(), r), r = reader => (false, r) };

    let _ = sh.input.send((vid, Input::ReleaseAll)).await;
    sh.leave(vid);
    if ended {
        goodbye(&mut w, &mut r).await;
    }
    eprintln!("viewer {} left", e2e::fingerprint(&who));
    // A closed stream is how every visit ends.
    if res.as_ref().is_err_and(|e| e.is::<serde_json::Error>()) { res } else { Ok(()) }
}

/// A connection for files. It never becomes active at the relay, so no media is sent to it.
async fn file_link(sh: Arc<Shared>, link: usize, who: [u8; 32], by_login: bool, guest: bool, locked: bool, keys: e2e::SessionKeys, nr: u64, mut w: SendStream, mut r: RecvStream) -> Result<()> {
    let slot = sh.file_links.try_acquire();
    let refusal = match (&sh.folder, &slot) {
        _ if guest => Some("Guests can only watch.".to_string()),
        _ if locked => Some("This machine wants its PIN first. Open it again.".into()),
        (None, _) => Some("File transfer is off on this machine.".into()),
        (_, Err(_)) => Some("Too many file connections are open.".into()),
        (Some(f), _) => f.make().err().map(|e| format!("{e:#}")),
    };
    if guest {
        eprintln!("refused files from guest {}", e2e::fingerprint(&who));
    }
    if let Some(text) = refusal {
        let bye = serde_json::to_vec(&FileTell::Bye { text })?;
        let _ = tokio::time::timeout(Duration::from_secs(2), send_sealed(&mut w, &keys.h2v, &mut 0, bye)).await;
        goodbye(&mut w, &mut r).await;
        return Ok(());
    }
    let folder = sh.folder.clone().context("no folder")?;
    let allowed = || (by_login || sh.trust.role(&who) == Some(Role::Owner)) && !sh.taken(&sh.viewers.lock().unwrap(), link);
    let res = files::serve(folder, sh.file_pace.clone(), allowed, keys, nr, &mut w, &mut r).await;
    // As with viewers, a closed stream is the usual end.
    match res {
        Err(e) if e.is::<std::io::Error>() => Ok(()),
        r => r.context("files"),
    }
}

/// Says why somebody may not watch, as the last message.
async fn refuse(why: Refusal, key: &Key, n: &mut u64, w: &mut SendStream, r: &mut RecvStream) -> Result<()> {
    let bye = serde_json::to_vec(&ToViewer::from(why))?;
    let _ = tokio::time::timeout(Duration::from_secs(2), send_sealed(w, key, n, bye)).await;
    goodbye(w, r).await;
    Ok(())
}

/// Lets the last message arrive: closing at once could overtake it at the relay.
async fn goodbye(w: &mut SendStream, r: &mut RecvStream) {
    let _ = w.shutdown().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), async { while frame::read(r).await.is_ok() {} }).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> (Shared, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ds-share-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("client.toml");
        std::fs::write(&file, config::add_server(&config::template("https://127.0.0.1", None), "https://127.0.0.2", None)).unwrap();
        let cfg = crate::config::load(&file).unwrap();
        let sh = Shared {
            unlocked: Default::default(),
            sharing: Mutex::new(None),
            control: Default::default(),
            trust: Trust::new(&cfg.dir),
            codec: Mutex::new(None),
        note: Mutex::new(None),
            guest_idr: Mutex::new(None),
            screens: Default::default(),
            shown: AtomicUsize::new(0),
            links: cfg.servers().into_iter().map(|s| Link::new(s, vec![])).collect(),
            active: AtomicUsize::new(0),
            start: Instant::now(),
            viewers: Default::default(),
            wake: Condvar::new(),
            media_key: RwLock::new(new_key(0)),
                idr: AtomicBool::new(false),
            last_key: AtomicU32::new(0),
            next_frame: AtomicU32::new(1),
            audio_seq: AtomicU32::new(0),
            folder: None,
            file_pace: Arc::new(files::Throttle::new()),
            file_links: Semaphore::new(1),
            mic: None,
            speaker: Mutex::new(None),
            input: mpsc::channel(8).0,
            has_input: AtomicBool::new(true),
            clip: None,
            stopped: AtomicBool::new(false),
            debug: false,
            timing: Timing::new(&cfg.dir, false),
            cfg,
        };
        (sh, dir)
    }

    /// Sends what a source with this time between pictures gives, at most 120 a second. Returns the
    /// frames per second, and how long new pictures waited, on average and at worst.
    fn pace(gap: impl Fn(u32) -> f64) -> (f64, f64, f64) {
        let start = Instant::now();
        let at = |ms: f64| start + Duration::from_secs_f64(ms / 1000.0);
        let mut p = Pacer { last_sent: start, last_new: start, ..Pacer::new(120) };
        let (mut frames, mut waits, mut fresh) = (0, vec![], None);
        let mut next = gap(0);
        for i in 1.. {
            // Whatever is due before the next picture.
            while p.due(fresh.is_some()) <= at(next) {
                let due = p.due(fresh.is_some());
                (p.last_sent, p.repeated, p.early) = (due, fresh.is_none(), Duration::ZERO);
                waits.extend(fresh.take().map(|t: Instant| (due - t).as_secs_f64() * 1000.0));
                frames += 1;
            }
            if next > 5000.0 {
                break;
            }
            if p.arrived(at(next)) {
                waits.push(0.0);
                frames += 1;
                fresh = None;
            } else {
                fresh = Some(at(next));
            }
            next += gap(i);
        }
        (frames as f64 / 5.0, waits.iter().sum::<f64>() / waits.len() as f64, waits.iter().copied().fold(0.0, f64::max))
    }

    #[test]
    fn new_pictures_do_not_wait_for_repeats() {
        // With some jitter, as real ones have.
        let every = |ms: f64| move |i: u32| ms + [0.0, 0.8, -0.8, 0.4, -0.4][i as usize % 5];
        for ms in [8.34, 11.1, 13.3, 16.7, 20.0, 33.3] {
            let (fps, wait, worst) = pace(every(ms));
            assert!(wait < 0.5 && worst < 4.0, "every {ms} ms: waits {wait} ms, {worst} at worst");
            assert!(fps < 124.0, "{fps} frames at one every {ms} ms");
        }
        // The configured rate, where there is room for repeats.
        assert!(pace(every(16.7)).0 > 110.0 && pace(every(33.3)).0 > 110.0 && pace(|_| 1e4).0 > 118.0);
        // Without any rhythm, neither too many go out nor does one wait for long.
        let (fps, _, worst) = pace(|i| [3.0, 19.0, 7.0, 42.0, 5.0, 12.0, 27.0][i as usize % 7]);
        assert!(fps < 124.0 && worst < 8.4, "{fps} frames, {worst} ms at worst");
    }

    #[test]
    fn whoever_does_not_look_holds_nobody_back() {
        let (sh, dir) = shared();
        let (a, mut told) = someone(1, Role::Owner, BOTH);
        let (mut b, _b) = someone(2, Role::Owner, BOTH);
        (b.rate.target, b.max_height) = (3e6, Some(480));
        sh.admit(1, a).unwrap();
        sh.admit(2, b).unwrap();
        let (cmd, mut cmds) = mpsc::unbounded_channel();
        *sh.links[0].cmd.lock().unwrap() = Some(cmd);
        sh.pause(2, true);
        assert!(cmds.try_recv().is_err() && sh.budget().0 == 3e6, "the relay cannot do that");
        sh.links[0].pauses.store(true, Relaxed);
        sh.pause(2, true);
        assert!(matches!(cmds.try_recv(), Ok(HostCmd::Pause { viewer: 2, on: true })));
        assert!(sh.budget().0 > 3e6 && sh.full_size((1920, 1080)) == (1920, 1080) && !sh.unseen());
        sh.pause(1, true);
        assert!(sh.unseen() && sh.watched());
        sh.idr.store(false, Relaxed);
        sh.pause(2, false);
        assert!(!sh.unseen() && sh.idr.load(Relaxed) && sh.budget().0 == 3e6);
        // It still hears about everything else.
        while told.try_recv().is_ok() {}
        sh.announce_displays(&sh.viewers.lock().unwrap());
        assert!(told.try_recv().is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_right_pin_holds_for_one_browser_and_one_pin() {
        let (sh, dir) = shared();
        let sh = Arc::new(sh);
        let v = sh.unlock([1; 32], "a");
        let token = Some(v.1.clone());
        assert!(sh.resume(&[1; 32], "a", token.clone()).is_some(), "while connected");
        assert!(sh.resume(&[2; 32], "a", token.clone()).is_none(), "another browser");
        assert!(sh.resume(&[1; 32], "a", None).is_none() && sh.resume(&[1; 32], "a", Some("x".into())).is_none());
        drop(v);
        assert!(sh.resume(&[1; 32], "a", token.clone()).is_some(), "soon after");
        sh.unlocked.lock().unwrap().values_mut().for_each(|u| u.left = Instant::now().checked_sub(UNLOCKED).unwrap());
        assert!(sh.resume(&[1; 32], "a", token).is_none(), "later");
        let v = sh.unlock([1; 32], "a");
        assert!(sh.resume(&[1; 32], "b", Some(v.1.clone())).is_none(), "the PIN was changed");
        drop(v);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_choice_of_display_holds_only_while_it_makes_sense() {
        let (sh, dir) = shared();
        let d = |width| Display { width, height: 1080 };
        let want = || sh.screens.lock().unwrap().want;
        let (owner, mut o) = someone(1, Role::Owner, BOTH);
        sh.set_displays(vec![d(1920), d(1280)], 0);
        sh.admit(1, owner).unwrap();
        let told = |rx: &mut mpsc::Receiver<ToViewer>| {
            let mut last = None;
            while let Ok(m) = rx.try_recv() {
                if let ToViewer::Displays { list, current } = m { last = Some((list.len(), current)); }
            }
            last
        };
        assert_eq!(told(&mut o), Some((2, 0)));
        sh.choose_display(&sh.viewers.lock().unwrap(), 2);
        assert_eq!((told(&mut o), want()), (Some((2, 0)), 0));
        sh.choose_display(&sh.viewers.lock().unwrap(), 1);
        assert_eq!((told(&mut o), want()), (Some((2, 1)), 1));
        // It never came to be shown.
        sh.keep_display("off");
        assert_eq!((told(&mut o), want()), (Some((2, 0)), 0));

        sh.choose_display(&sh.viewers.lock().unwrap(), 1);
        sh.set_displays(vec![d(1920), d(1280)], 0);
        assert_eq!(want(), 1, "capture started again");
        sh.set_displays(vec![d(1920)], 0);
        assert_eq!((told(&mut o), want()), (Some((1, 0)), 0));

        sh.start_sharing(&sh.viewers.lock().unwrap(), 1);
        sh.trust.add(&[2; 32], Role::Guest).unwrap();
        let (g, mut rx) = someone(2, Role::Guest, BOTH);
        sh.admit(2, g).unwrap();
        sh.choose_display(&sh.viewers.lock().unwrap(), 0);
        assert_eq!(told(&mut rx), None, "guests have no menu");
        assert_eq!(owners_only(&ToHost::Display { id: 0 }), Some("display"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn someone(n: u8, role: Role, codecs: &[Codec]) -> (ViewerState, mpsc::Receiver<ToViewer>) {
        let (out, rx) = mpsc::channel(64);
        let v = ViewerState {
            codecs: codecs.to_vec(),
            rate: Rate::new(40e6, Instant::now()),
            out,
            dgram_key: Key::new(&[n; 32]),
            last_ctr: 0,
            key: [n; 32],
            max_height: None,
            max_mbps: None,
            role,
            by_login: false,
            since: n as u64,
            heard: Instant::now(),
            paused: false,
        };
        (v, rx)
    }

    fn bye(rx: &mut mpsc::Receiver<ToViewer>) -> Option<String> {
        while let Ok(m) = rx.try_recv() {
            if let ToViewer::Bye { text, .. } = m {
                return Some(text);
            }
        }
        None
    }

    const BOTH: &[Codec] = &[Codec::Hevc, Codec::H264];

    #[test]
    fn guests_come_and_go_with_sharing() {
        let (sh, dir) = shared();
        let (owner, _o) = someone(1, Role::Owner, BOTH);
        sh.trust.add(&[1; 32], Role::Owner).unwrap();
        sh.admit(1, owner).unwrap();
        assert!(sh.invite().is_err());
        sh.trust.add(&[2; 32], Role::Guest).unwrap();
        assert!(sh.admit(2, someone(2, Role::Guest, BOTH).0).is_err(), "sharing is off");

        // Starting forgets whoever is left from before.
        sh.start_sharing(&sh.viewers.lock().unwrap(), 1);
        assert!(sh.trust.guests().is_empty() && sh.trust.sharing());
        for _ in 0..MAX_INVITES {
            sh.invite().unwrap();
        }
        assert!(sh.invite().is_err());

        let mut guests = vec![];
        for n in [2, 3] {
            sh.trust.add(&[n; 32], Role::Guest).unwrap();
            let (g, rx) = someone(n, Role::Guest, BOTH);
            sh.admit(n as Id, g).unwrap();
            guests.push(rx);
        }
        let epoch = sh.media_key.read().unwrap().epoch;
        sh.kick(&mut sh.viewers.lock().unwrap(), &e2e::fingerprint(&[2; 32])).unwrap();
        assert!(bye(&mut guests[0]).is_some() && bye(&mut guests[1]).is_none());
        assert_ne!(sh.media_key.read().unwrap().epoch, epoch);
        assert!(sh.admit(4, someone(2, Role::Guest, BOTH).0).is_err(), "kicked");
        sh.kick(&mut sh.viewers.lock().unwrap(), &e2e::fingerprint(&[1; 32])).unwrap();
        assert!(sh.viewers.lock().unwrap().contains_key(&1), "owners cannot be kicked");

        // The owner's browser closes.
        sh.leave(1);
        assert!(bye(&mut guests[1]).is_some() && sh.viewers.lock().unwrap().is_empty());
        assert!(sh.trust.guests().is_empty() && sh.trust.offers().is_empty() && !sh.trust.sharing());
        assert_eq!(sh.trust.role(&[1; 32]), Some(Role::Owner));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn guests_get_control_only_from_an_owner_and_lose_it_with_their_access() {
        let (mut sh, dir) = shared();
        let (tx, mut input) = mpsc::channel(8);
        sh.input = tx;
        let (owner, mut o) = someone(1, Role::Owner, BOTH);
        sh.trust.add(&[1; 32], Role::Owner).unwrap();
        sh.admit(1, owner).unwrap();
        sh.start_sharing(&sh.viewers.lock().unwrap(), 1);
        let mut rx = vec![];
        for n in [2, 3] {
            sh.trust.add(&[n; 32], Role::Guest).unwrap();
            let (g, r) = someone(n, Role::Guest, BOTH);
            sh.admit(n as Id, g).unwrap();
            rx.push(r);
        }
        fn told(rx: &mut mpsc::Receiver<ToViewer>) -> Option<bool> {
            std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|m| if let ToViewer::Control { on } = m { Some(on) } else { None }).last()
        }
        let print = |n: u8| e2e::fingerprint(&[n; 32]);
        assert!(!sh.controls(&[2; 32]) && !sh.controls(&[3; 32]), "nobody has it at first");

        sh.give_control(&print(2), true).await;
        assert!(sh.controls(&[2; 32]) && !sh.controls(&[3; 32]));
        assert_eq!((told(&mut rx[0]), told(&mut rx[1])), (Some(true), None));
        let listed = std::iter::from_fn(|| o.try_recv().ok()).filter_map(|m| if let ToViewer::Sharing { guests, control, .. } = m { Some((control, guests)) } else { None }).last().unwrap();
        assert!(listed.0 && listed.1.iter().all(|g| g.control == (g.fingerprint == print(2))));
        assert!(input.try_recv().is_err());

        // Taken back: what they hold is let go.
        sh.give_control(&print(2), false).await;
        assert!(!sh.controls(&[2; 32]) && told(&mut rx[0]) == Some(false));
        assert_eq!(input.try_recv().unwrap(), (2, Input::ReleaseAll));

        // A kick and the end of sharing take it as well.
        sh.give_control(&print(2), true).await;
        sh.give_control(&print(3), true).await;
        sh.kick(&mut sh.viewers.lock().unwrap(), &print(2)).unwrap();
        assert!(!sh.controls(&[2; 32]) && sh.controls(&[3; 32]));
        sh.give_control(&print(2), true).await;
        assert!(!sh.controls(&[2; 32]), "no guest any more");
        sh.stop_sharing(&mut sh.viewers.lock().unwrap());
        assert!(!sh.controls(&[3; 32]));
        sh.give_control(&print(3), true).await;
        sh.give_control(&print(1), true).await;
        assert!(sh.control.lock().unwrap().is_empty());
        assert_eq!(owners_only(&ToHost::Control { guest: print(3), on: true }), Some("control"));

        // Nothing to give where nobody may use the mouse.
        sh.start_sharing(&sh.viewers.lock().unwrap(), 1);
        sh.trust.add(&[4; 32], Role::Guest).unwrap();
        sh.has_input.store(false, Relaxed);
        sh.give_control(&print(4), true).await;
        assert!(!sh.controls(&[4; 32]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_server_at_a_time() {
        let (sh, dir) = shared();
        let (home, away) = (id_of(0, 7), id_of(1, 7));
        assert_eq!((link_of(home), link_of(away), away as u32), (0, 1, 7));
        sh.admit(home, someone(1, Role::Owner, BOTH).0).unwrap();
        assert!(sh.admit(away, someone(2, Role::Owner, BOTH).0).unwrap_err().busy);
        sh.admit(id_of(0, 8), someone(3, Role::Owner, BOTH).0).unwrap();
        sh.leave(home);
        assert!(sh.admit(away, someone(2, Role::Owner, BOTH).0).unwrap_err().busy, "one is still there");
        sh.leave(id_of(0, 8));
        assert_eq!(sh.active.load(Relaxed), 0);
        sh.admit(away, someone(2, Role::Owner, BOTH).0).unwrap();
        assert_eq!(sh.active.load(Relaxed), 1);
        assert!(sh.admit(home, someone(1, Role::Owner, BOTH).0).unwrap_err().busy);

        // Guests come the same way as who invites them.
        sh.start_sharing(&sh.viewers.lock().unwrap(), away);
        assert_eq!(sh.trust.sharing_at().as_deref(), Some("https://127.0.0.2"));
        sh.trust.add(&[4; 32], Role::Guest).unwrap();
        assert!(sh.admit(id_of(0, 9), someone(4, Role::Guest, BOTH).0).unwrap_err().busy);
        sh.admit(id_of(1, 9), someone(4, Role::Guest, BOTH).0).unwrap();
        sh.leave(home);
        assert_eq!(sh.viewers.lock().unwrap().len(), 2, "an old visit elsewhere ends nothing");
        sh.leave(away);
        assert!(sh.viewers.lock().unwrap().is_empty());
        assert_eq!(*sh.links[1].stale.lock().unwrap(), [[4; 32]]);
        assert!(sh.links[0].stale.lock().unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn owners_need_a_codec_in_common() {
        let (sh, dir) = shared();
        sh.admit(1, someone(1, Role::Owner, &[Codec::Hevc]).0).unwrap();
        assert!(sh.admit(2, someone(2, Role::Owner, &[Codec::H264]).0).unwrap_err().busy);
        assert_eq!(sh.codecs(), [Codec::Hevc], "whoever was there goes on");
        sh.admit(2, someone(2, Role::Owner, BOTH).0).unwrap();
        sh.leave(1);
        sh.admit(3, someone(3, Role::Owner, &[Codec::H264]).0).unwrap();
        assert_eq!(sh.codecs(), [Codec::H264]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nobody_stays_without_the_key() {
        let (sh, dir) = shared();
        let (slow, mut rx) = someone(1, Role::Owner, BOTH);
        sh.admit(1, slow).unwrap();
        let (quick, mut other) = someone(2, Role::Owner, BOTH);
        sh.admit(2, quick).unwrap();
        while sh.viewers.lock().unwrap()[&1].out.try_send(ToViewer::Pong { id: 0 }).is_ok() {}
        sh.admit(3, someone(3, Role::Owner, BOTH).0).unwrap();
        assert!(!sh.viewers.lock().unwrap().contains_key(&1), "has to connect again");
        while rx.try_recv().is_ok() {}
        assert!(rx.is_closed());
        let now = sh.media_key.read().unwrap().epoch;
        assert!(std::iter::from_fn(|| other.try_recv().ok()).any(|m| matches!(m, ToViewer::Key { epoch, .. } if epoch == now)));
        sh.leave(1);
        assert_eq!(sh.viewers.lock().unwrap().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn who_watches_is_noted() {
        let (sh, dir) = shared();
        let seen = || watching::load(&dir).into_iter().map(|w| (w.fingerprint, w.guest, w.page)).collect::<Vec<_>>();
        assert!(seen().is_empty());
        let fp = |n| e2e::fingerprint(&[n; 32]);
        sh.trust.add(&[2; 32], Role::Owner).unwrap();
        sh.admit(id_of(1, 7), someone(2, Role::Owner, BOTH).0).unwrap();
        sh.start_sharing(&sh.viewers.lock().unwrap(), id_of(1, 7));
        sh.trust.add(&[1; 32], Role::Guest).unwrap();
        sh.admit(id_of(1, 8), someone(1, Role::Guest, BOTH).0).unwrap();
        let page = sh.links[1].server.page();
        assert_eq!(seen(), [(fp(1), true, page.clone()), (fp(2), false, page.clone())], "the oldest first");
        sh.leave(id_of(1, 8));
        assert_eq!(seen(), [(fp(2), false, page)]);
        sh.leave(id_of(1, 7));
        assert!(seen().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn guests_do_not_change_the_stream() {
        let (sh, dir) = shared();
        sh.admit(1, someone(1, Role::Owner, BOTH).0).unwrap();
        sh.start_sharing(&sh.viewers.lock().unwrap(), 1);
        let before = (sh.budget(), sh.full_size((1920, 1080)), sh.codecs());
        sh.trust.add(&[2; 32], Role::Guest).unwrap();
        let (mut g, mut rx) = someone(2, Role::Guest, &[Codec::H264]);
        (g.max_height, g.max_mbps, g.rate.target, g.rate.parity) = (Some(144), Some(1), 1e6, 60.0);
        sh.admit(2, g).unwrap();
        assert_eq!((sh.budget(), sh.full_size((1920, 1080)), sh.codecs()), before);

        sh.set_codec(Codec::H264);
        assert!(bye(&mut rx).is_none());
        sh.set_codec(Codec::Hevc);
        assert!(bye(&mut rx).unwrap().contains("HEVC") && sh.trust.guests().is_empty());
        sh.trust.add(&[3; 32], Role::Guest).unwrap();
        assert!(sh.admit(3, someone(3, Role::Guest, &[Codec::H264]).0).unwrap_err().text.contains("HEVC"));
        assert!(sh.trust.guests().is_empty());

        assert!(sh.may_ask_idr(Role::Guest) && !sh.may_ask_idr(Role::Guest) && sh.may_ask_idr(Role::Owner));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn guest_datagrams_move_nothing() {
        let (mut sh, dir) = shared();
        let (tx, mut rx) = mpsc::channel(8);
        sh.input = tx;
        sh.trust.add(&[2; 32], Role::Guest).unwrap();
        sh.admit(1, someone(1, Role::Owner, BOTH).0).unwrap();
        sh.start_sharing(&sh.viewers.lock().unwrap(), 1);
        sh.trust.add(&[2; 32], Role::Guest).unwrap();
        sh.admit(2, someone(2, Role::Guest, BOTH).0).unwrap();
        for (id, arrives) in [(2u32, false), (1, true)] {
            let mut body = vec![1, 0, 1, 0, 1];
            Key::new(&[id as u8; 32]).seal(packet::INPUT, 1, &[packet::INPUT], &mut body, 0);
            let d = [&id.to_be_bytes()[..], &[packet::INPUT], &1u32.to_be_bytes(), &body].concat();
            on_datagram(&sh, 0, &d);
            assert!(rx.len() <= 1);
            on_datagram(&sh, 1, &d);
            assert_eq!(rx.try_recv().is_ok(), arrives, "viewer {id}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
