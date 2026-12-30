//! Which addresses may reach the relay directly over QUIC, for a relay behind a proxy. Everybody
//! else gets no answer there, not even the certificate, which would tell whose server this is.

use crate::config::Net;
use anyhow::{Context as _, Result};
use quinn::{AsyncUdpSocket, UdpPoller, udp::{RecvMeta, Transmit}};
use std::{
    io::{self, IoSliceMut},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, RwLock},
    task::{Context, Poll},
};

const MOST: usize = 64;

/// What an address may do there.
#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum List {
    /// Share a computer.
    Stream,
    /// See and use one, in a browser that has logged in.
    Watch,
}

/// The lists. People edit them on the page, and they are kept in the state directory.
#[derive(Debug)]
pub struct Allowed([Kept; 2]);

#[derive(Debug)]
struct Kept {
    path: PathBuf,
    nets: RwLock<Vec<Net>>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    list: List,
    add: Option<String>,
    remove: Option<String>,
}

fn read(path: &Path) -> Result<Option<Vec<Net>>> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(serde_json::from_str(&t).with_context(|| format!("{} is corrupt", path.display()))?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn write(path: &Path, nets: &[Net]) -> Result<()> {
    let text: Vec<String> = nets.iter().map(Net::to_string).collect();
    crate::store::write_private(path, &serde_json::json!(text).to_string())
}

impl Allowed {
    pub fn load(dir: &Path) -> Result<Arc<Self>> {
        // The first was once the only one, and older versions still read it.
        let [stream, watch] = ["allowed-ips.json", "allowed-to-watch.json"].map(|f| dir.join(f));
        let streams = read(&stream)?.unwrap_or_default();
        let watches = match read(&watch)? {
            Some(w) => w,
            None => {
                write(&watch, &streams)?;
                streams.clone()
            }
        };
        Ok(Arc::new(Self([(stream, streams), (watch, watches)].map(|(path, nets)| Kept { path, nets: RwLock::new(nets) }))))
    }

    pub fn has(&self, list: List, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.0[list as usize].nets.read().unwrap().iter().any(|n| n.contains(ip))
    }

    /// Whether it is on any of them.
    fn knows(&self, ip: IpAddr) -> bool {
        self.has(List::Stream, ip) || self.has(List::Watch, ip)
    }

    pub fn list(&self, list: List) -> Vec<String> {
        self.0[list as usize].nets.read().unwrap().iter().map(Net::to_string).collect()
    }

    /// The error is for the person who asked.
    pub fn change(&self, c: Change) -> Result<(), String> {
        let kept = &self.0[c.list as usize];
        let mut nets = kept.nets.write().unwrap();
        let mut new = nets.clone();
        if let Some(s) = c.remove {
            new.retain(|n| n.to_string() != s);
        }
        if let Some(s) = c.add {
            let net = Net::try_from(s.trim().to_string()).map_err(|_| "This is neither an IP address nor a network like 203.0.113.0/24.")?;
            if !new.contains(&net) {
                if new.len() >= MOST {
                    return Err(format!("There is room for {MOST} addresses. Remove one first."));
                }
                new.push(net);
            }
        }
        write(&kept.path, &new).map_err(|e| {
            eprintln!("cannot save the allowed addresses: {e:#}");
            "The server could not save this."
        })?;
        *nets = new;
        Ok(())
    }
}

/// A socket that is deaf to addresses that are not allowed.
#[derive(Debug)]
pub struct Filtered {
    pub socket: Arc<dyn AsyncUdpSocket>,
    pub allowed: Arc<Allowed>,
}

impl AsyncUdpSocket for Filtered {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.socket.clone().create_io_poller()
    }
    fn try_send(&self, t: &Transmit) -> io::Result<()> {
        self.socket.try_send(t)
    }
    fn poll_recv(&self, cx: &mut Context, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta]) -> Poll<io::Result<usize>> {
        let r = self.socket.poll_recv(cx, bufs, meta);
        if let Poll::Ready(Ok(n)) = r {
            for m in meta.iter_mut().take(n).filter(|m| !self.allowed.knows(m.addr.ip())) {
                // Quinn takes nothing from an empty one.
                m.len = 0;
            }
        }
        r
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    fn max_transmit_segments(&self) -> usize {
        self.socket.max_transmit_segments()
    }
    fn max_receive_segments(&self) -> usize {
        self.socket.max_receive_segments()
    }
    fn may_fragment(&self) -> bool {
        self.socket.may_fragment()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use List::*;

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ds-allow-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn add(list: List, s: &str) -> Change {
        Change { list, add: Some(s.into()), remove: None }
    }
    fn remove(list: List, s: &str) -> Change {
        Change { list, add: None, remove: Some(s.into()) }
    }

    #[test]
    fn the_list_is_kept() {
        let dir = folder();
        let a = Allowed::load(&dir).unwrap();
        let has = |a: &Allowed, ip: &str| a.has(Stream, ip.parse().unwrap());
        assert!(!has(&a, "203.0.113.7"), "nobody at first");
        for s in [" 203.0.113.7 ", "203.0.113.7", "198.51.100.9/24", "2001:db8:1:2:3::4/64"] {
            a.change(add(Stream, s)).unwrap();
        }
        for bad in ["", "home", "1.2.3.4/33", "example.com"] {
            assert!(a.change(add(Stream, bad)).is_err(), "{bad}");
        }
        assert_eq!(a.list(Stream), ["203.0.113.7", "198.51.100.0/24", "2001:db8:1:2::/64"]);
        assert!(has(&a, "203.0.113.7") && has(&a, "::ffff:203.0.113.7") && has(&a, "198.51.100.200") && has(&a, "2001:db8:1:2::9"));
        assert!(!has(&a, "203.0.113.8") && !has(&a, "2001:db8:1:3::9"));
        a.change(remove(Stream, "203.0.113.7")).unwrap();
        let again = Allowed::load(&dir).unwrap();
        assert!(!has(&again, "203.0.113.7") && has(&again, "198.51.100.1"));
        assert!(again.list(Watch).is_empty(), "the other one is apart");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_list_is_for_one_thing() {
        let dir = folder();
        // From before there were two: these could do both.
        std::fs::write(dir.join("allowed-ips.json"), r#"["203.0.113.7"]"#).unwrap();
        let ip: IpAddr = "203.0.113.7".parse().unwrap();
        let a = Allowed::load(&dir).unwrap();
        assert!(a.has(Stream, ip) && a.has(Watch, ip));
        a.change(remove(Watch, "203.0.113.7")).unwrap();
        a.change(add(Watch, "198.51.100.1")).unwrap();
        let a = Allowed::load(&dir).unwrap();
        assert!(a.has(Stream, ip) && !a.has(Watch, ip) && a.knows(ip));
        assert_eq!((a.list(Stream), a.list(Watch)), (vec!["203.0.113.7".to_string()], vec!["198.51.100.1".to_string()]));
        a.change(remove(Stream, "203.0.113.7")).unwrap();
        assert!(!a.knows(ip) && a.knows("198.51.100.1".parse().unwrap()));
        for bad in [r#"{"add":"1.2.3.4"}"#, r#"{"list":"all","add":"1.2.3.4"}"#] {
            assert!(serde_json::from_str::<Change>(bad).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
