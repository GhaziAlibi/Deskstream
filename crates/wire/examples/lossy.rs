//! Bad network for tests: forwards UDP and TCP on one port, adding loss, delay and a rate limit.
//! lossy LISTEN TARGET LOSS_PERCENT DELAY_MS MBPS(0 = no limit)
//! Loss and delay apply in each direction.
use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::{TcpListener, TcpStream, UdpSocket}, sync::mpsc, time::{Instant, sleep_until}};

#[derive(Clone, Copy)]
struct Net { loss: f64, delay: Duration, bps: f64 }

/// One direction of one flow: serialise at the link rate, drop when the queue exceeds 250 ms.
fn pipe(n: Net, out: impl Fn(Vec<u8>) + Send + 'static) -> impl FnMut(&[u8]) {
    let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async {
            while let Some((at, p)) = rx.recv().await {
                if at > Instant::now() { sleep_until(at).await; }
                out(p);
            }
        });
    });
    let mut free = Instant::now();
    move |p| {
        let r = u32::from_be_bytes(wire::random::<4>()) as f64 / u32::MAX as f64;
        if r * 100.0 < n.loss { return; }
        let now = Instant::now();
        free = free.max(now);
        if n.bps > 0.0 {
            if free - now > Duration::from_millis(250) { return; }
            free += Duration::from_secs_f64(p.len() as f64 * 8.0 / n.bps);
        }
        let _ = tx.send((free + n.delay, p.to_vec()));
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (listen, target): (SocketAddr, SocketAddr) = (a[0].parse()?, a[1].parse()?);
    let net = Net { loss: a[2].parse()?, delay: Duration::from_secs_f64(a[3].parse::<f64>()? / 1000.0), bps: a[4].parse::<f64>()? * 1e6 };
    let tcp = TcpListener::bind(listen).await?;
    tokio::spawn(async move {
        while let Ok((mut c, _)) = tcp.accept().await {
            tokio::spawn(async move {
                let mut s = TcpStream::connect(target).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut c, &mut s).await;
            });
        }
    });
    let sock = Arc::new(UdpSocket::bind(listen).await?);
    let mut flows: HashMap<SocketAddr, Box<dyn FnMut(&[u8])>> = HashMap::new();
    let mut buf = vec![0; 65536];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
        if !flows.contains_key(&from) {
            let up = Arc::new(UdpSocket::bind("0.0.0.0:0").await?);
            up.connect(target).await?;
            let (u, s) = (up.clone(), sock.clone());
            let mut back = pipe(net, move |p| drop(s.try_send_to(&p, from)));
            tokio::spawn(async move {
                let mut b = vec![0; 65536];
                loop { if let Ok(n) = up.recv(&mut b).await { back(&b[..n]); } }
            });
            flows.insert(from, Box::new(pipe(net, move |p| drop(u.try_send(&p)))));
        }
        flows.get_mut(&from).unwrap()(&buf[..n]);
    }
}
