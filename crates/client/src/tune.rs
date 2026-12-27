//! `deskstream tune`: measures the link to the relay and the video encoder, then picks settings.
//! The frame rate comes first: resolution and bitrate are what gets adjusted.

use crate::{config, config::Config};
use anyhow::{Context, Result};
use media::{Codec, EncoderConfig};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use wire::{frame, probe};

const HEIGHTS: [u32; 4] = [2160, 1440, 1080, 720];

struct Network {
    up: probe::Link,
    down: probe::Link,
    rtt_ms: f64,
    cap: u32,
}

async fn network(cfg: &Config) -> Result<Network> {
    let at = cfg.servers().remove(0);
    let mut c = net::connect(&at.url, at.key.as_deref(), 200).await?;
    let cap = c.auth(&at.identity(false)?, "test", None).await?.max_mbps.context("the relay is too old for this test")?;
    let start = Instant::now();
    let now = move || start.elapsed().as_millis() as u32;
    let meter = Arc::new(Mutex::new(probe::Meter::default()));
    let (m, s) = (meter.clone(), c.session.clone());
    let listen = tokio::spawn(async move {
        while let Some(d) = s.read_datagram().await {
            m.lock().unwrap().packet(&d, now());
        }
    });
    // Before the test fills any queues.
    let mut rtt = c.session.rtt();
    if rtt.is_none() {
        for _ in 0..3 {
            let asked = Instant::now();
            // No such step, so the answer comes at once.
            frame::write_json(&mut c.w, &probe::Ask::Up { step: u8::MAX }).await?;
            frame::read_json::<probe::Got>(&mut c.r).await?;
            rtt = Some(rtt.unwrap_or(Duration::MAX).min(asked.elapsed()));
        }
    }
    let rtt_ms = rtt.unwrap_or_default().as_secs_f64() * 1000.0;
    let settle = Duration::from_millis(250) + Duration::from_secs_f64(rtt_ms / 1000.0);
    let mut step = 0u8;

    let mut up = probe::Search::new(cap);
    while let Some(mbps) = up.next() {
        step += 1;
        let s = c.session.clone();
        // A plain thread keeps better time than the async runtime.
        let sent = tokio::task::spawn_blocking(move || {
            let (begin, mut sent) = (Instant::now(), 0);
            loop {
                let t = begin.elapsed().as_secs_f64() * 1000.0;
                for _ in sent..probe::due(mbps, t.min(probe::STEP_MS as f64)) {
                    s.send_datagram(probe::packet(step, now()).into());
                    sent += 1;
                }
                if t >= probe::STEP_MS as f64 {
                    return sent;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        })
        .await?;
        tokio::time::sleep(settle).await;
        frame::write_json(&mut c.w, &probe::Ask::Up { step }).await?;
        up.add(mbps, sent, frame::read_json(&mut c.r).await?);
    }

    let mut down = probe::Search::new(cap);
    while let Some(mbps) = down.next() {
        step += 1;
        frame::write_json(&mut c.w, &probe::Ask::Down { step, mbps, ms: probe::STEP_MS }).await?;
        let sent: probe::Sent = frame::read_json(&mut c.r).await?;
        tokio::time::sleep(settle).await;
        let got = meter.lock().unwrap().result(step);
        down.add(mbps, sent.packets, got);
    }
    listen.abort();
    c.session.close("done");
    Ok(Network { up: up.link(), down: down.link(), rtt_ms, cap })
}

struct Speed {
    codec: Codec,
    height: u32,
    name: String,
    fps: f64,
}

fn width(height: u32) -> u32 {
    height * 16 / 9
}

/// Frames per second the encoder manages flat out, on a moving picture made in memory.
async fn encoder(cfg: &Config) -> Result<Vec<Speed>> {
    let mut out = vec![];
    for height in HEIGHTS {
        let mut opt = cfg.media();
        opt.display = format!("test:{}x{height}", width(height));
        opt.input = false;
        // Faster than any encoder, so that the source is never what limits the result.
        opt.fps = 2000;
        let (mut pipe, _) = media::open(&opt).await?;
        let (mut codecs, fps, mbps) = (cfg.share.codecs.clone(), cfg.share.fps, cfg.share.max_mbps);
        // Not in configs unless somebody put it there, but worth suggesting.
        if !codecs.contains(&Codec::Av1) {
            codecs.push(Codec::Av1);
        }
        let mut found = tokio::task::spawn_blocking(move || {
            let mut out = vec![];
            pipe.wait(Duration::from_millis(100))?;
            for codec in codecs {
                let e = EncoderConfig { codec, width: width(height), height, fps, bitrate: mbps * 800_000 };
                let Ok(name) = pipe.open_encoder(e) else { continue };
                let (mut n, mut buf) = (0, vec![]);
                // The first frames include start-up costs.
                let mut begin = Instant::now();
                for i in 0.. {
                    pipe.wait(Duration::from_millis(20))?;
                    buf.clear();
                    if pipe.encode(i == 0, &mut buf)?.is_some() {
                        n += 1;
                    }
                    if i == 9 {
                        begin = Instant::now();
                        n = 0;
                    }
                    if i > 9 && begin.elapsed() > Duration::from_millis(1200) {
                        break;
                    }
                }
                out.push(Speed { codec, height, name, fps: n as f64 / begin.elapsed().as_secs_f64() });
            }
            anyhow::Ok(out)
        })
        .await??;
        out.append(&mut found);
    }
    Ok(out)
}

/// Bitrate for a clean picture with motion, before error correction.
fn wanted(codec: Codec, height: u32, fps: u32) -> f64 {
    let per_pixel = match codec {
        Codec::H264 => 0.11,
        Codec::Hevc => 0.075,
        Codec::Av1 => 0.065,
    };
    (width(height) * height * fps) as f64 * per_pixel / 1e6
}

#[derive(Debug, PartialEq)]
struct Pick {
    codec: Codec,
    height: u32,
    fps: u32,
    max_mbps: u32,
}

/// Codecs from the most to the least data for the same picture.
fn thrift(codec: Codec) -> u8 {
    match codec {
        Codec::H264 => 0,
        Codec::Hevc => 1,
        Codec::Av1 => 2,
    }
}

/// Largest picture that both the encoder and the link can take at the asked frame rate; a lower
/// frame rate only when nothing works at the full one.
fn pick(speeds: &[(Codec, u32, f64)], up_mbps: u32, loss_pct: f32, fps: u32) -> Option<Pick> {
    // Leave room for everyone else on the line.
    let budget = up_mbps as f64 * 0.85;
    let video = budget / (1.10 + loss_pct as f64 * 0.06);
    let rates = [fps, 90, 60, 30].into_iter().filter(|f| *f <= fps);
    for fps in rates {
        // Room for a game or a busy desktop beside the encoder.
        let able: Vec<_> = speeds.iter().filter(|s| s.2 >= fps as f64 * 1.25).collect();
        let fits = able.iter().filter(|s| wanted(s.0, s.1, fps) <= video);
        // Same size: the codec that needs less.
        let best = fits.max_by_key(|s| (s.1, thrift(s.0)));
        // Too little bandwidth even for the smallest: take it anyway, it will be soft.
        let least = able.iter().min_by_key(|s| (s.1, 2 - thrift(s.0)));
        if let Some(&&(codec, height, _)) = best.or(least) {
            // More than twice the bitrate for a clean picture changes nothing anyone can see.
            let useful = wanted(codec, height, fps) * 2.0 * 1.2;
            return Some(Pick { codec, height, fps, max_mbps: budget.min(useful).max(2.0).round() as u32 });
        }
    }
    None
}

fn show(name: &str, l: probe::Link, cap: u32) {
    let note = match l {
        probe::Link { mbps: 0, .. } => " (under 5 Mbps, or UDP is throttled)".into(),
        probe::Link { at_limit: true, mbps, .. } if mbps == cap => " (the relay's max_mbps_per_session; the link may carry more)".to_string(),
        probe::Link { at_limit: true, .. } => " or more".into(),
        _ => String::new(),
    };
    println!("  {name:<9} {} Mbps{note}, {:.1}% loss", l.mbps, l.loss_pct.max(0.0));
}

pub async fn run(cfg: Config, path: &Path, apply: bool) -> Result<()> {
    let s = &cfg.share;
    println!("Testing the link to {} (up to 30 seconds)", cfg.server);
    let n = network(&cfg).await?;
    show("upload", n.up, n.cap);
    show("download", n.down, n.cap);
    println!("  round trip {:.0} ms\n", n.rtt_ms);

    println!("Testing the video encoder");
    let speeds = encoder(&cfg).await?;
    for v in &speeds {
        println!("  {:>4}p {:<5} {:>5.0} fps  {}", v.height, format!("{:?}", v.codec), v.fps, v.name);
    }
    let list: Vec<_> = speeds.iter().map(|v| (v.codec, v.height, v.fps)).collect();
    let Some(p) = pick(&list, n.up.mbps, n.up.loss_pct, s.fps) else {
        println!("\nNo encoder here keeps up even with 720p at 30 fps. Check the graphics driver.");
        return Ok(());
    };

    // Say what is in the way of something better, if anything.
    println!("\nBest settings for this machine and link:\n");
    let mut codecs = s.codecs.clone();
    if !codecs.contains(&p.codec) {
        codecs.push(p.codec);
    }
    codecs.sort_by_key(|c| *c != p.codec);
    let codecs: Vec<String> = codecs.iter().map(|c| format!("{:?}", format!("{c:?}").to_lowercase())).collect();
    let resolution = if p.height == HEIGHTS[0] { "native".into() } else { format!("{}p", p.height) };
    let values = [
        ("resolution", format!("{resolution:?}")),
        ("fps", p.fps.to_string()),
        ("max_mbps", p.max_mbps.to_string()),
        ("codecs", format!("[{}]", codecs.join(", "))),
    ];
    for (k, v) in &values {
        println!("  {k} = {v}");
    }
    println!();
    if let Some(up) = HEIGHTS.iter().rev().find(|h| **h > p.height) {
        let quick = list.iter().any(|v| v.1 == *up && v.2 >= p.fps as f64 * 1.25);
        let need = wanted(p.codec, *up, p.fps) * 1.10 / 0.85;
        if quick {
            println!("{up}p would need about {need:.0} Mbps of upload.");
        } else {
            println!("{up}p at {} fps is more than this encoder manages.", p.fps);
        }
    }
    if p.fps < s.fps {
        println!("{} fps is out of reach here, so this suggests {}.", s.fps, p.fps);
    }
    if n.down.mbps < n.up.mbps {
        println!("Download is the slower direction, which matters only when watching from here.");
    }
    println!("The bitrate still adapts while sharing; max_mbps is the ceiling.");
    println!("What the viewing device can receive is tested in its browser: \"Test this connection\" on the relay's page.");

    if apply {
        let text = std::fs::read_to_string(path)?;
        std::fs::write(path, config::set_share(&text, &values))?;
        config::load(path)?;
        println!("\nSaved to {}. To use them: deskstream share start", path.display());
    } else {
        println!("\nTo save them: deskstream tune --apply");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Codec::*;

    #[test]
    fn frame_rate_comes_first() {
        let gpu: Vec<_> = [(2160, 110.0), (1440, 240.0), (1080, 400.0), (720, 700.0)]
            .iter().flat_map(|&(h, f)| [(Hevc, h, f), (H264, h, f * 1.1)]).collect();
        let at = |up, loss| pick(&gpu, up, loss, 120).unwrap();
        // 2160p would fit this link but not this encoder at 120 fps.
        assert_eq!(at(200, 0.0), Pick { codec: Hevc, height: 1440, fps: 120, max_mbps: 80 });
        assert_eq!((at(40, 0.0).height, at(40, 0.0).max_mbps), (1080, 34));
        assert_eq!(at(18, 0.0).height, 720);
        assert_eq!((at(5, 0.0).height, at(5, 0.0).fps), (720, 120));
        assert!(at(30, 10.0).height < at(30, 0.0).height);
        let slow = [(H264, 1080, 60.0), (H264, 720, 100.0)];
        assert_eq!(pick(&slow, 100, 0.0, 120).unwrap().fps, 60);
        assert_eq!(pick(&slow, 100, 0.0, 120).unwrap().height, 720);
        assert_eq!(pick(&[], 100, 0.0, 120), None);
        let mut newer = gpu.clone();
        newer.push((Av1, 1440, 300.0));
        assert_eq!(pick(&newer, 200, 0.0, 120).unwrap().codec, Av1);
    }
}
