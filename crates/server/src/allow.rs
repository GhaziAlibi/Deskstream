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

/// The list. People edit it on the page, and it is kept in the state directory.
#[derive(Debug)]
pub struct Allowed {
    path: PathBuf,
    nets: RwLock<Vec<Net>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Change {
    Add(String),
    Remove(String),
}

impl Allowed {
    pub fn load(dir: &Path) -> Result<Arc<Self>> {
        let path = dir.join("allowed-ips.json");
        let nets = match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).with_context(|| format!("{} is corrupt", path.display()))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        Ok(Arc::new(Self { path, nets: RwLock::new(nets) }))
    }

    pub fn has(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.nets.read().unwrap().iter().any(|n| n.contains(ip))
    }

    pub fn list(&self) -> Vec<String> {
        self.nets.read().unwrap().iter().map(Net::to_string).collect()
    }

    /// The error is for the person who asked.
    pub fn change(&self, c: Change) -> Result<(), String> {
        let mut nets = self.nets.write().unwrap();
        let mut new = nets.clone();
        match c {
            Change::Add(s) => {
                let net = Net::try_from(s.trim().to_string()).map_err(|_| "This is neither an IP address nor a network like 203.0.113.0/24.")?;
                if new.contains(&net) {
                    return Ok(());
                }
                if new.len() >= MOST {
                    return Err(format!("There is room for {MOST} addresses. Remove one first."));
                }
                new.push(net);
            }
            Change::Remove(s) => new.retain(|n| n.to_string() != s),
        }
        let text: Vec<String> = new.iter().map(Net::to_string).collect();
        crate::store::write_private(&self.path, &serde_json::json!(text).to_string()).map_err(|e| {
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
            for m in meta.iter_mut().take(n).filter(|m| !self.allowed.has(m.addr.ip())) {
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

    #[test]
    fn the_list_is_kept() {
        let dir = std::env::temp_dir().join(format!("ds-allow-{}", wire::b64(&wire::random::<6>())));
        std::fs::create_dir_all(&dir).unwrap();
        let a = Allowed::load(&dir).unwrap();
        let has = |a: &Allowed, ip: &str| a.has(ip.parse().unwrap());
        assert!(!has(&a, "203.0.113.7"), "nobody at first");
        for s in [" 203.0.113.7 ", "203.0.113.7", "198.51.100.9/24", "2001:db8:1:2:3::4/64"] {
            a.change(Change::Add(s.into())).unwrap();
        }
        for bad in ["", "home", "1.2.3.4/33", "example.com"] {
            assert!(a.change(Change::Add(bad.into())).is_err(), "{bad}");
        }
        assert_eq!(a.list(), ["203.0.113.7", "198.51.100.0/24", "2001:db8:1:2::/64"]);
        assert!(has(&a, "203.0.113.7") && has(&a, "::ffff:203.0.113.7") && has(&a, "198.51.100.200") && has(&a, "2001:db8:1:2::9"));
        assert!(!has(&a, "203.0.113.8") && !has(&a, "2001:db8:1:3::9"));
        a.change(Change::Remove("203.0.113.7".into())).unwrap();
        let again = Allowed::load(&dir).unwrap();
        assert!(!has(&again, "203.0.113.7") && has(&again, "198.51.100.1"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
