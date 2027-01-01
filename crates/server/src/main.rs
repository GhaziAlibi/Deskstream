//! Relay: authenticates devices, forwards ciphertext between them, serves the viewer page.

mod allow;
mod config;
mod http;
mod login;
mod relay;
#[cfg(target_os = "linux")]
mod service;
mod store;
mod tls;

use anyhow::{Context, Result, bail};
use quinn::Runtime as _;
use std::{net::SocketAddr, sync::Arc, time::Duration};

const USAGE: &str = "\
deskstream-server [--config FILE] COMMAND

  start            run in the background, now and after every boot, and let machines join
                   for the next 10 minutes
  allow            only let machines join for 10 minutes, for a server started with `run`
  stop             stop it and do not start it again
  run              run in this terminal or in a container; needs no config file
  enroll NAME      print a one-time code that registers a machine called NAME
  devices          list registered machines
  remove NAME      unregister a machine

The default config file is /etc/deskstream/server.toml";

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut path = config::DEFAULT_PATH.to_string();
    if let Some(i) = args.iter().position(|a| a == "--config") {
        if i + 1 >= args.len() {
            bail!("--config needs a file name");
        }
        path = args.remove(i + 1);
        args.remove(i);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if matches!(args[..], [] | ["help" | "--help" | "-h"]) {
        println!("{USAGE}");
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    match args[..] {
        ["start"] => return service::start(&path),
        ["stop"] => return service::stop(),
        _ => {}
    }
    let cfg = config::load(&path)?;
    let store = store::Store::new(&cfg.state_dir)?;
    match args[..] {
        ["run"] => tokio::runtime::Runtime::new()?.block_on(run(cfg, store)),
        ["allow"] => {
            store.open_joining()?;
            let at = cfg.public_url.as_deref().unwrap_or("SERVER_ADDRESS");
            println!("Computers can join for the next 10 minutes: deskstream join {at}");
            Ok(())
        }
        ["enroll", name] => {
            let code = store.new_code(name)?;
            let pin = std::fs::read_to_string(cfg.state_dir.join("server-key")).ok().filter(|_| cfg.self_signed);
            let direct = pin.map(|p| format!(" --server-key {p}")).unwrap_or_default();
            // The proxy has a certificate of its own.
            let (at, pin) = cfg.public_url.clone().map_or_else(|| (cfg.url(), direct), |u| (u, String::new()));
            println!("On {name}, within 10 minutes, run:\n\n  deskstream enroll {at} {code}{pin}\n");
            Ok(())
        }
        ["devices"] => {
            for (name, d) in store.all()? {
                let key = wire::unb64_32(&d.key).context("corrupt device list")?;
                println!("{name}\t{}\t{} paired viewer(s)", wire::e2e::fingerprint(&key), d.viewers.len());
            }
            Ok(())
        }
        ["remove", name] => {
            if !store.remove(name)? {
                bail!("no machine called {name}");
            }
            println!("Removed {name}. If it is connected, it is cut off within a few seconds.");
            Ok(())
        }
        _ => bail!("unknown command\n\n{USAGE}"),
    }
}

async fn run(cfg: config::Config, store: store::Store) -> Result<()> {
    store.all()?;
    let tls = tls::setup(&cfg).await?;
    let mut addr: SocketAddr = cfg.listen.parse().context("listen must look like [::]:443 or 0.0.0.0:443")?;
    if addr.ip() == std::net::Ipv6Addr::UNSPECIFIED && std::net::UdpSocket::bind("[::1]:0").is_err() {
        wire::log!("this system has no IPv6; listening on IPv4 only");
        addr.set_ip(std::net::Ipv4Addr::UNSPECIFIED.into());
    }

    let mut quic = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls.quic.clone())?,
    ));
    quic.transport_config(Arc::new(wire::cc::transport(cfg.max_mbps_per_session)));
    let socket = std::net::UdpSocket::bind(addr).with_context(|| format!("cannot bind UDP {addr}"))?;
    // A keyframe is a burst of hundreds of packets. The kernel caps this at net.core.rmem_max.
    let sizes = socket2::SockRef::from(&socket);
    let _ = sizes.set_recv_buffer_size(4 << 20);
    let _ = sizes.set_send_buffer_size(4 << 20);
    let mut socket = quinn::TokioRuntime.wrap_udp_socket(socket)?;
    let allowed = cfg.only_allowed_ips.then(|| allow::Allowed::load(&cfg.state_dir)).transpose()?;
    if let Some(allowed) = &allowed {
        socket = Arc::new(allow::Filtered { socket, allowed: allowed.clone() });
    }
    let endpoint = quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        Some(quic),
        socket,
        Arc::new(quinn::TokioRuntime),
    )?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot bind TCP {addr}"))?;

    let relay = relay::Relay::new(cfg, store, allowed)?;
    match &relay.cfg.public_url {
        Some(url) => wire::log!("relay ready at {url}, through a trusted proxy that connects to port {}", relay.cfg.port()),
        None => wire::log!("relay ready on {} (UDP for media, TCP for the web page)", relay.cfg.url()),
    }
    if let Some(a) = &relay.allowed {
        let from = |l| Some(a.list(l).join(", ")).filter(|l| !l.is_empty()).unwrap_or("nowhere, until an address is allowed on the page".into());
        wire::log!("computers can connect directly from {}", from(allow::List::Stream));
        if let Some(at) = relay.cfg.direct_video {
            wire::log!("browsers that have logged in can watch directly, at {at}, from {}", from(allow::List::Watch));
        }
    }
    if let Some(l) = &relay.cfg.login {
        let then = if relay.cfg.login_opens { ", and can then open every computer that agrees to it" } else { "" };
        wire::log!("browsers have to log in as {}{then}", l.user);
    }
    if let Some(pin) = &tls.pin {
        wire::log!("self-signed certificate; clients need server_key = \"{pin}\"");
    }

    let r = relay.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            r.drop_removed();
        }
    });

    let r = relay.clone();
    let quic_ep = endpoint.clone();
    tokio::spawn(async move {
        while let Some(incoming) = quic_ep.accept().await {
            let Some(guard) = r.admit(incoming.remote_address().ip(), relay::MAX_PENDING) else {
                incoming.refuse();
                continue;
            };
            let r = r.clone();
            tokio::spawn(async move {
                let _ = relay::webtransport(r, incoming, guard).await;
            });
        }
    });

    let web = tokio::spawn(http::serve(relay, listener, tls));
    tokio::select! {
        r = web => r??,
        _ = shutdown() => wire::log!("stopping"),
    }
    endpoint.close(0u32.into(), b"relay stopping");
    let _ = tokio::time::timeout(Duration::from_secs(1), endpoint.wait_idle()).await;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("signal handler");
        tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
