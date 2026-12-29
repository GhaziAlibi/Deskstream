//! A reliable stream and datagrams over one WebSocket, for where QUIC does not get through. The
//! first byte of each message says which: 0 = bytes of the stream, 1 = a datagram.

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf},
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior, interval, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode}},
};

/// Where computers connect. Apart from `/ws`, which is for browsers, so that a proxy can ask only
/// those for a login.
pub const COMPUTERS: &str = "/computer";
/// The same for the page.
pub const PAGE: &str = "/ws";
const PING: Duration = Duration::from_secs(4);
/// Pings are answered, so nothing at all for this long means that the other side is gone.
const SILENCE: Duration = Duration::from_secs(20);
/// For the last messages.
const LAST: Duration = Duration::from_secs(2);

pub fn config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(1 << 20)).write_buffer_size(0)
}

#[derive(Default)]
struct Traffic {
    dropped: AtomicU32,
    /// The longest that one waited to be sent, in microseconds.
    waited: AtomicU32,
}

/// Sends datagrams, and can end the connection.
#[derive(Clone)]
pub struct Out {
    media: mpsc::Sender<(std::time::Instant, Bytes)>,
    traffic: Arc<Traffic>,
    close: Arc<watch::Sender<Option<&'static str>>>,
}

impl Out {
    /// Dropped when TCP falls behind, which beats showing old frames.
    pub fn datagram(&self, d: Bytes) {
        if self.media.try_send((std::time::Instant::now(), d)).is_err() {
            self.traffic.dropped.fetch_add(1, Relaxed);
        }
    }
    /// Since the last call: how many datagrams were dropped, and the longest that one waited here.
    pub fn traffic(&self) -> (u32, Duration) {
        (self.traffic.dropped.swap(0, Relaxed), Duration::from_micros(self.traffic.waited.swap(0, Relaxed) as u64))
    }
    pub fn close(&self, why: &'static str) {
        self.close.send_replace(Some(why));
    }
}

/// One end of a connection.
pub struct Ends {
    pub r: ReadHalf<DuplexStream>,
    pub w: WriteHalf<DuplexStream>,
    pub out: Out,
    pub datagrams: mpsc::Receiver<Bytes>,
    /// Why it ended, once it has.
    pub ended: watch::Receiver<Option<String>>,
    pub tasks: Tasks,
}

/// They run until the connection ends or both halves of the stream are gone, also when this is dropped.
pub struct Tasks {
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Tasks {
    /// Lets the last messages out, for a moment.
    pub async fn finish(mut self) {
        let _ = timeout(LAST, async { tokio::join!(&mut self.writer, &mut self.reader) }).await;
        self.writer.abort();
        self.reader.abort();
    }
}

/// Resolves when this side wants to end the connection.
async fn asked(c: &mut watch::Receiver<Option<&'static str>>) -> &'static str {
    let why = c.wait_for(Option::is_some).await.ok().and_then(|w| *w);
    match why {
        Some(w) => w,
        // Nobody is left who could ask.
        None => std::future::pending().await,
    }
}

pub fn run<S>(ws: WebSocketStream<S>) -> Ends
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sink, mut source) = ws.split();
    let (near, far) = tokio::io::duplex(64 << 10);
    let (mut far_r, mut far_w) = tokio::io::split(far);
    // Small on purpose, see `datagram`. A keyframe has to fit.
    let (media_tx, mut media) = mpsc::channel::<(std::time::Instant, Bytes)>(400);
    let traffic = Arc::new(Traffic::default());
    let counted = traffic.clone();
    let (dgram_tx, datagrams) = mpsc::channel::<Bytes>(400);
    let (close, mut closing) = watch::channel(None);
    let mut closing_too = closing.clone();
    let (end, ended) = watch::channel(None);

    let reader = tokio::spawn(async move {
        let why = loop {
            let m = tokio::select! {
                m = timeout(SILENCE, source.next()) => m,
                why = asked(&mut closing_too) => break why.to_string(),
            };
            match m {
                Err(_) => break format!("no answer for {} s", SILENCE.as_secs()),
                Ok(None) => break "connection closed".into(),
                Ok(Some(Err(e))) => break e.to_string(),
                Ok(Some(Ok(Message::Close(f)))) => {
                    break f.map(|f| f.reason.to_string()).filter(|r| !r.is_empty()).unwrap_or("connection closed".into());
                }
                Ok(Some(Ok(Message::Binary(b)))) => match b.first() {
                    Some(0) if far_w.write_all(&b[1..]).await.is_err() => break "connection closed".into(),
                    Some(1) => drop(dgram_tx.try_send(b.slice(1..))),
                    _ => {}
                },
                Ok(Some(Ok(_))) => {}
            }
        };
        end.send_replace(Some(why));
        drop(dgram_tx);
        let _ = far_w.shutdown().await;
        // Until the other side has closed as well. Leaving with data unread resets the connection,
        // and then the reason this side gave does not arrive.
        let _ = timeout(LAST, async { while let Some(Ok(_)) = source.next().await {} }).await;
    });
    let writer = tokio::spawn(async move {
        let mut buf = vec![0u8; 16 << 10];
        let mut ping = interval(PING);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ping.reset_at(Instant::now() + PING);
        let why = loop {
            let m = tokio::select! {
                biased;
                why = asked(&mut closing) => break why,
                n = far_r.read(&mut buf[1..]) => match n {
                    Ok(n) if n > 0 => {
                        buf[0] = 0;
                        Message::binary(buf[..n + 1].to_vec())
                    }
                    _ => break "",
                },
                _ = ping.tick() => Message::Ping(Bytes::new()),
                Some((at, d)) = media.recv() => {
                    counted.waited.fetch_max(at.elapsed().as_micros() as u32, Relaxed);
                    Message::binary([&[1u8], &d[..]].concat())
                }
            };
            // Also gives up when asked to end while TCP is stuck.
            let sent = tokio::select! {
                r = sink.send(m) => r.is_ok(),
                why = asked(&mut closing) => break why,
            };
            if !sent {
                return;
            }
        };
        let last = CloseFrame { code: CloseCode::Normal, reason: why.into() };
        let _ = timeout(Duration::from_secs(1), async {
            let _ = sink.send(Message::Close(Some(last))).await;
            sink.close().await
        }).await;
    });
    let (r, w) = tokio::io::split(near);
    Ends { r, w, out: Out { media: media_tx, traffic, close: Arc::new(close) }, datagrams, ended, tasks: Tasks { reader, writer } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;

    async fn pair() -> (Ends, Ends) {
        let (a, b) = tokio::io::duplex(1 << 20);
        let a = WebSocketStream::from_raw_socket(a, Role::Client, Some(config())).await;
        let b = WebSocketStream::from_raw_socket(b, Role::Server, Some(config())).await;
        (run(a), run(b))
    }

    #[tokio::test]
    async fn carries_both_kinds_and_says_why_it_ends() {
        let (mut a, mut b) = pair().await;
        a.w.write_all(b"hello").await.unwrap();
        a.out.datagram(Bytes::from_static(b"d1"));
        let mut got = [0; 5];
        b.r.read_exact(&mut got).await.unwrap();
        assert_eq!((&got, &b.datagrams.recv().await.unwrap()[..]), (b"hello", &b"d1"[..]));
        b.w.write_all(b"back").await.unwrap();
        a.r.read_exact(&mut got[..4]).await.unwrap();
        assert_eq!(&got[..4], b"back");

        b.out.close("enough");
        assert_eq!(a.ended.wait_for(Option::is_some).await.unwrap().as_deref(), Some("enough"));
        assert!(a.datagrams.recv().await.is_none());
        assert_eq!(a.r.read(&mut got).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn the_reason_arrives_while_data_is_on_the_way() {
        for _ in 0..20 {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (a, b) = tokio::join!(tokio::net::TcpStream::connect(l.local_addr().unwrap()), l.accept());
            let mut a = run(WebSocketStream::from_raw_socket(a.unwrap(), Role::Client, Some(config())).await);
            let mut b = run(WebSocketStream::from_raw_socket(b.unwrap().0, Role::Server, Some(config())).await);
            let out = a.out.clone();
            let flood = tokio::spawn(async move {
                loop {
                    out.datagram(Bytes::from(vec![0; 1200]));
                    tokio::task::yield_now().await;
                }
            });
            b.datagrams.recv().await.unwrap();
            b.out.close("removed");
            b.tasks.finish().await;
            assert_eq!(a.ended.wait_for(Option::is_some).await.unwrap().as_deref(), Some("removed"));
            flood.abort();
        }
    }

    #[tokio::test]
    async fn ends_when_the_stream_is_dropped() {
        let (a, mut b) = pair().await;
        drop(a);
        b.ended.wait_for(Option::is_some).await.unwrap();
    }
}
