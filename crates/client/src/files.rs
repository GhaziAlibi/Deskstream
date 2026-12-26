//! File transfer with owners: one folder, both ways, over a connection apart from the video.

use crate::share::send_sealed;
use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    fs::OpenOptions,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, watch},
    task::{AbortHandle, JoinSet},
};
use web_transport_quinn::{RecvStream, SendStream};
use wire::{e2e::SessionKeys, frame, msg::{FileAsk, FileEntry, FileTell}};

/// First byte of a message that carries a piece of a file. Then the transfer's number, 4 bytes.
const PIECE: u8 = 1;
/// Bytes on the way that the browser has not confirmed yet.
const WINDOW: u64 = 2 << 20;
/// Transfers at a time on one connection.
const MAX_JOBS: usize = 4;
const MAX_LISTED: usize = 1000;
const TEMP: (&str, &str) = (".deskstream-", ".part");

// ---------------------------------------------------------------- the folder

pub struct Folder(PathBuf);

/// Names that mean something else than a file of that name. Browsers send plain names, so nothing
/// that comes from the page is refused here.
fn check_name(name: &str, windows: bool) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        bail!("This is not a file name.");
    }
    if name.starts_with(TEMP.0) {
        bail!("This name is used for unfinished files.");
    }
    if windows {
        let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
        let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
        if name.contains(['<', '>', ':', '"', '|', '?', '*'])
            || name.ends_with(['.', ' '])
            || matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || numbered("COM")
            || numbered("LPT")
        {
            bail!("Windows does not allow this file name.");
        }
    }
    Ok(())
}

/// "photo.jpg", then "photo (1).jpg", and so on.
fn numbered(name: &str, n: u32) -> String {
    let p = Path::new(name);
    match (n, p.file_stem().and_then(|s| s.to_str()), p.extension().and_then(|s| s.to_str())) {
        (0, ..) => name.into(),
        (_, Some(stem), Some(ext)) => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// The user's download folder, wherever the desktop has put it.
fn downloads() -> Result<PathBuf> {
    #[cfg(windows)]
    return Ok(PathBuf::from(std::env::var_os("USERPROFILE").context("USERPROFILE is not set")?).join("Downloads"));
    #[cfg(not(windows))]
    {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
        let named = std::fs::read_to_string(config.join("user-dirs.dirs")).ok().and_then(|t| {
            let v = t.lines().find_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?.trim_matches('"').to_string();
            match v.strip_prefix("$HOME") {
                Some(rest) => Some(home.join(rest.trim_start_matches('/'))),
                None => v.starts_with('/').then(|| v.into()),
            }
        });
        Ok(named.unwrap_or_else(|| home.join("Downloads")))
    }
}

impl Folder {
    pub fn new() -> Result<Self> {
        Ok(Self(downloads()?.join("Deskstream")))
    }

    pub fn make(&self) -> Result<()> {
        std::fs::create_dir_all(&self.0).with_context(|| format!("The folder {} cannot be created", self.0.display()))
    }

    /// Removes what transfers left behind when this program was cut short.
    pub fn tidy(&self) {
        for e in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let ours = e.file_name().to_str().is_some_and(|n| n.starts_with(TEMP.0) && n.ends_with(TEMP.1));
            if ours && e.file_type().is_ok_and(|t| t.is_file()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// Plain files directly in the folder, newest first.
    fn list(&self) -> Result<Vec<FileEntry>> {
        let mut all: Vec<FileEntry> = std::fs::read_dir(&self.0)?.flatten().filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            check_name(&name, cfg!(windows)).ok()?;
            let m = e.metadata().ok()?; // of a link itself, not of what it points to
            let modified = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            m.is_file().then_some(FileEntry { name, size: m.len(), modified })
        }).collect();
        all.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)));
        all.truncate(MAX_LISTED);
        Ok(all)
    }

    fn open(&self, name: &str) -> Result<(std::fs::File, u64)> {
        check_name(name, cfg!(windows))?;
        let mut o = OpenOptions::new();
        o.read(true);
        // Opens a link itself or fails, so a link cannot lead out of the folder. Checked on the
        // open file, so nothing can be swapped in between. A pipe must not make us wait either.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NOFOLLOW | libc::O_NONBLOCK);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut o, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        let f = o.open(self.0.join(name)).map_err(|e| match e.kind() {
            ErrorKind::NotFound => anyhow::anyhow!("This file is no longer there."),
            _ => anyhow::anyhow!("This file cannot be opened."),
        })?;
        let m = f.metadata()?;
        if !m.is_file() {
            bail!("This is not a plain file.");
        }
        Ok((f, m.len()))
    }

    fn create(&self, name: &str, size: u64) -> Result<Put> {
        check_name(name, cfg!(windows))?;
        // Leaves room for a number within the 255 bytes most file systems allow.
        if name.len() > 240 {
            bail!("This file name is too long.");
        }
        let random: String = wire::random::<8>().iter().map(|b| format!("{b:02x}")).collect();
        let temp = self.0.join(format!("{}{random}{}", TEMP.0, TEMP.1));
        let file = OpenOptions::new().write(true).create_new(true).open(&temp).context("The folder cannot be written to")?;
        Ok(Put { file: tokio::fs::File::from_std(file), temp, name: name.into(), size, got: 0 })
    }

    /// Gives a complete file its name, or a numbered one if that is taken.
    fn finish(&self, temp: &Path, name: &str) -> Result<String> {
        for n in 0..10_000 {
            let name = numbered(name, n);
            let to = self.0.join(&name);
            // Renaming would replace an existing file. This claims the name first, or fails.
            match OpenOptions::new().write(true).create_new(true).open(&to) {
                Ok(_) => {
                    return match std::fs::rename(temp, &to) {
                        Ok(()) => Ok(name),
                        Err(e) => {
                            let _ = std::fs::remove_file(&to);
                            Err(e.into())
                        }
                    };
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                // Windows answers this way for a folder of that name.
                Err(_) if to.is_dir() => {}
                Err(e) => return Err(e.into()),
            }
        }
        bail!("There are too many files with this name.")
    }
}

/// A file on its way in. Until it is complete it has a temporary name, and is removed if dropped.
struct Put {
    file: tokio::fs::File,
    temp: PathBuf,
    name: String,
    size: u64,
    got: u64,
}

impl Put {
    async fn write(&mut self, piece: &[u8]) -> Result<()> {
        self.got += piece.len() as u64;
        if self.got > self.size {
            bail!("The file is longer than announced.");
        }
        self.file.write_all(piece).await?;
        Ok(())
    }

    async fn finish(mut self, folder: &Folder) -> Result<String> {
        // Also reports what went wrong with earlier writes.
        self.file.flush().await?;
        folder.finish(&self.temp, &self.name)
    }
}

impl Drop for Put {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.temp);
    }
}

// ---------------------------------------------------------------- pace

/// Speed of downloads, which share the machine's upload with the video. It follows what viewers
/// report, and gives way at a shorter queue than the one that makes the video give way.
pub struct Throttle(Mutex<Pace>);

struct Pace {
    bps: f64,
    /// When the next piece may go.
    next: Instant,
    heard: Instant,
    cut: Instant,
}

const SLOWEST: f64 = 1e6;
const START: f64 = 4e6;
const FASTEST: f64 = 400e6;

impl Throttle {
    pub fn new() -> Self {
        let now = Instant::now();
        Self(Mutex::new(Pace { bps: START, next: now, heard: now, cut: now }))
    }

    /// `delay_ms` is the video's queue on the way, `loss` the part of it that got lost, 0 to 1.
    pub fn feedback(&self, delay_ms: u16, loss: f64, now: Instant) {
        let mut p = self.0.lock().unwrap();
        let dt = now.saturating_duration_since(p.heard).as_secs_f64().min(0.5);
        p.heard = now;
        if delay_ms > 20 || loss > 0.08 {
            if now.saturating_duration_since(p.cut) > Duration::from_millis(200) {
                p.bps = (p.bps * 0.6).max(SLOWEST);
                p.cut = now;
            }
        } else if delay_ms < 10 && now.saturating_duration_since(p.cut) > Duration::from_millis(400) {
            p.bps = (p.bps * (1.0 + 0.8 * dt)).min(FASTEST);
        }
    }

    /// Books the next piece: how large it may be, and when it may go.
    fn book(&self, now: Instant) -> (usize, Instant) {
        let mut p = self.0.lock().unwrap();
        if now.saturating_duration_since(p.next) > Duration::from_secs(1) {
            // What was learned before a pause says little, and it grew without being tried.
            p.bps = p.bps.min(START);
        }
        // About 10 ms each, so that a piece alone makes no queue.
        let n = ((p.bps / 800.0) as usize).clamp(4 << 10, 64 << 10);
        let at = p.next.max(now);
        p.next = at + Duration::from_secs_f64(n as f64 * 8.0 / p.bps);
        (n, at)
    }
}

// ---------------------------------------------------------------- one connection

type Out = mpsc::Sender<Vec<u8>>;

async fn tell(out: &Out, m: FileTell) -> Result<()> {
    out.send(serde_json::to_vec(&m)?).await.context("closed")
}

struct Get {
    task: AbortHandle,
    confirmed: watch::Sender<u64>,
}

async fn send_file(folder: Arc<Folder>, pace: Arc<Throttle>, out: Out, id: u32, name: String, mut confirmed: watch::Receiver<u64>) {
    let r = async {
        let (f, size) = folder.open(&name)?;
        let mut f = tokio::fs::File::from_std(f);
        tell(&out, FileTell::Ready { id, size }).await?;
        let mut sent = 0;
        while sent < size {
            confirmed.wait_for(|c| sent.saturating_sub(*c) < WINDOW).await?;
            let (n, at) = pace.book(Instant::now());
            tokio::time::sleep_until(at.into()).await;
            let mut m = vec![PIECE];
            m.extend(id.to_be_bytes());
            let n = (n as u64).min(size - sent);
            // Short only at the end of the file, which came earlier than its size said.
            if (&mut f).take(n).read_to_end(&mut m).await? as u64 != n {
                bail!("The file changed while it was read.");
            }
            sent += n;
            out.send(m).await.context("closed")?;
        }
        tell(&out, FileTell::Done { id, name: name.clone() }).await
    };
    if let Err(e) = r.await {
        let _ = tell(&out, FileTell::Failed { id, text: format!("{e:#}") }).await;
    }
}

/// Serves one browser until it leaves or `allowed` turns false. `nr` counts the messages read so far.
pub async fn serve(folder: Arc<Folder>, pace: Arc<Throttle>, allowed: impl Fn() -> bool, keys: SessionKeys, mut nr: u64,
    w: &mut SendStream, r: &mut RecvStream) -> Result<()> {
    let (out, mut outbox) = mpsc::channel::<Vec<u8>>(4);
    let writer = async {
        let mut nw = 0;
        while let Some(m) = outbox.recv().await {
            send_sealed(w, &keys.h2v, &mut nw, m).await?;
        }
        anyhow::Ok(())
    };
    let reader = async {
        let mut puts: HashMap<u32, Put> = HashMap::new();
        let mut gets: HashMap<u32, Get> = HashMap::new();
        // Ends all downloads when dropped.
        let mut tasks = JoinSet::new();
        loop {
            let mut b = frame::read(r).await?;
            let len = keys.v2h.open(0, nr, &[], &mut b)?.len();
            nr += 1;
            b.truncate(len);
            while tasks.try_join_next().is_some() {}
            gets.retain(|_, g| !g.task.is_finished());
            if b.first() == Some(&PIECE) {
                let id = u32::from_be_bytes(b.get(1..5).context("bad message")?.try_into()?);
                // Pieces may still arrive after a transfer failed or was cancelled.
                let Some(p) = puts.get_mut(&id) else { continue };
                let res = p.write(&b[5..]).await;
                let (got, complete) = (p.got, p.got == p.size);
                match res {
                    Err(e) => {
                        puts.remove(&id);
                        tell(&out, FileTell::Failed { id, text: format!("{e:#}") }).await?;
                    }
                    Ok(()) => {
                        tell(&out, FileTell::Got { id, bytes: got }).await?;
                        if complete && let Some(p) = puts.remove(&id) {
                            tell(&out, received(p.finish(&folder).await, id)).await?;
                        }
                    }
                }
                continue;
            }
            match serde_json::from_slice(&b)? {
                FileAsk::List => {
                    let f = folder.clone();
                    let list = tokio::task::spawn_blocking(move || f.list()).await?.unwrap_or_default();
                    tell(&out, FileTell::List { folder: folder.0.display().to_string(), list }).await?;
                }
                FileAsk::Put { id, .. } | FileAsk::Get { id, .. } if puts.contains_key(&id) || gets.contains_key(&id) => {
                    bail!("transfer {id} exists already");
                }
                FileAsk::Put { id, .. } | FileAsk::Get { id, .. } if puts.len() + gets.len() >= MAX_JOBS => {
                    tell(&out, FileTell::Failed { id, text: "Too many transfers at once.".into() }).await?;
                }
                FileAsk::Put { id, name, size } => match folder.create(&name, size) {
                    Ok(p) if size == 0 => tell(&out, received(p.finish(&folder).await, id)).await?,
                    Ok(p) => drop(puts.insert(id, p)),
                    Err(e) => tell(&out, FileTell::Failed { id, text: format!("{e:#}") }).await?,
                },
                FileAsk::Get { id, name } => {
                    let (confirmed, seen) = watch::channel(0);
                    let task = tasks.spawn(send_file(folder.clone(), pace.clone(), out.clone(), id, name, seen));
                    gets.insert(id, Get { task, confirmed });
                }
                FileAsk::Got { id, bytes } => {
                    if let Some(g) = gets.get(&id) {
                        let _ = g.confirmed.send(bytes);
                    }
                }
                FileAsk::Cancel { id } => {
                    puts.remove(&id);
                    if let Some(g) = gets.remove(&id) {
                        g.task.abort();
                    }
                }
            }
        }
        #[allow(unreachable_code)]
        anyhow::Ok(())
    };
    let removed = async {
        while allowed() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    tokio::select! { r = writer => r, r = reader => r, _ = removed => Ok(()) }
}

fn received(r: Result<String>, id: u32) -> FileTell {
    match r {
        Ok(name) => {
            eprintln!("received file {name:?}");
            FileTell::Done { id, name }
        }
        Err(e) => FileTell::Failed { id, text: format!("{e:#}") },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> Folder {
        let d = std::env::temp_dir().join(format!("ds-files-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(d.join("in")).unwrap();
        std::fs::write(d.join("secret"), "outside").unwrap();
        Folder(d.join("in"))
    }

    fn end(f: Folder) {
        std::fs::remove_dir_all(f.0.parent().unwrap()).unwrap();
    }

    async fn put(f: &Folder, name: &str, data: &[u8]) -> Result<String> {
        let mut p = f.create(name, data.len() as u64)?;
        p.write(data).await?;
        p.finish(f).await
    }

    #[test]
    fn names_stay_names() {
        for bad in ["", ".", "..", "../x", "a/b", "/etc/passwd", "..\\x", "C:\\x", "a\0b", "a\nb", ".deskstream-1.part"] {
            assert!(check_name(bad, false).is_err() && check_name(bad, true).is_err(), "{bad:?}");
        }
        for bad in ["CON", "con.txt", "Aux", "nul.tar.gz", "COM1", "lpt9.log", "COM¹", "NUL .txt", "a:b", "x?", "end.", "end ", "a|b"] {
            assert!(check_name(bad, true).is_err() && check_name(bad, false).is_ok(), "{bad:?}");
        }
        for good in ["a.txt", "..a", ".hidden", "été 2026 (1).pdf", "COM", "COM10", "console", "名前"] {
            assert!(check_name(good, true).is_ok(), "{good:?}");
        }
        assert_eq!([numbered("a.tar.gz", 0), numbered("a.tar.gz", 2), numbered("a", 1), numbered(".x", 1)], ["a.tar.gz", "a.tar (2).gz", "a (1)", ".x (1)"]);
    }

    #[tokio::test]
    async fn files_arrive_and_never_replace_one() {
        let f = folder();
        assert_eq!(put(&f, "a.txt", b"one").await.unwrap(), "a.txt");
        assert_eq!(put(&f, "a.txt", b"two").await.unwrap(), "a (1).txt");
        std::fs::create_dir(f.0.join("b")).unwrap();
        assert_eq!(put(&f, "b", b"").await.unwrap(), "b (1)");
        assert_eq!(std::fs::read(f.0.join("a.txt")).unwrap(), b"one");
        assert_eq!(std::fs::read(f.0.join("a (1).txt")).unwrap(), b"two");
        assert!(put(&f, "../out", b"x").await.is_err() && !f.0.parent().unwrap().join("out").exists());
        assert!(put(&f, &"x".repeat(241), b"x").await.is_err());

        // Unfinished ones are not listed, and go away.
        let mut p = f.create("c", 3).unwrap();
        p.write(b"12").await.unwrap();
        assert_eq!(f.list().unwrap().len(), 3);
        assert!(p.write(b"34").await.is_err(), "longer than announced");
        drop(p);
        assert_eq!(std::fs::read_dir(&f.0).unwrap().count(), 4);
        std::fs::write(f.0.join(".deskstream-00.part"), "left over").unwrap();
        f.tidy();
        assert_eq!(std::fs::read_dir(&f.0).unwrap().count(), 4);
        end(f);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_do_not_lead_out() {
        let f = folder();
        let out = f.0.parent().unwrap().to_path_buf();
        std::os::unix::fs::symlink(out.join("secret"), f.0.join("link")).unwrap();
        std::os::unix::fs::symlink(&out, f.0.join("dir")).unwrap();
        std::os::unix::fs::symlink(out.join("new"), f.0.join("dangling")).unwrap();
        std::fs::write(f.0.join("real"), "inside").unwrap();
        assert_eq!(f.list().unwrap().into_iter().map(|e| (e.name, e.size)).collect::<Vec<_>>(), [("real".to_string(), 6)]);
        assert!(f.open("real").is_ok());
        for bad in ["link", "dir", "dangling", "../secret", "dir/secret", ".", "missing"] {
            assert!(f.open(bad).is_err(), "{bad}");
        }
        // Uploads neither follow nor replace links.
        assert_eq!(put(&f, "link", b"x").await.unwrap(), "link (1)");
        assert_eq!(put(&f, "dangling", b"x").await.unwrap(), "dangling (1)");
        assert_eq!(std::fs::read(out.join("secret")).unwrap(), b"outside");
        assert!(!out.join("new").exists());
        end(f);
    }

    #[test]
    fn downloads_give_way_to_the_video() {
        let t = Throttle::new();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let bps = || t.0.lock().unwrap().bps;
        for i in 0..200 {
            t.feedback(2, 0.0, at(i * 50));
        }
        assert!(bps() > 100e6, "a free link is used, {}", bps());
        for i in 200..260 {
            t.feedback(25, 0.0, at(i * 50));
        }
        assert_eq!(bps(), SLOWEST);
        // After a pause it starts carefully.
        for i in 260..700 {
            t.feedback(2, 0.0, at(i * 50));
        }
        assert!(bps() > START);
        let (n, when) = t.book(at(36_000));
        assert_eq!((n, when, bps()), (5000, at(36_000), START));
        assert_eq!(t.book(at(36_000)).1, at(36_010));
    }
}
