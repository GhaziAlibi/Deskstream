//! `deskstream bench`: capture and encode with no network, to see what this machine can do.

use crate::{config::Config, share::Pacer};
use anyhow::Result;
use std::time::{Duration, Instant};

pub async fn run(cfg: Config, secs: u64) -> Result<()> {
    let s = cfg.share.clone();
    let mut opt = cfg.media();
    opt.input = false;
    let (mut pipe, _) = media::open(&opt).await?;
    tokio::task::spawn_blocking(move || {
        let until = Instant::now() + Duration::from_secs(5);
        while pipe.size().0 == 0 {
            pipe.wait(Duration::from_millis(500))?;
            anyhow::ensure!(Instant::now() < until, "no picture arrived from the screen");
        }
        for codec in s.codecs {
            let (width, height) = media::scaled(pipe.size(), 1.0);
            let e = media::EncoderConfig { codec, width, height, fps: s.fps, bitrate: s.max_mbps * 800_000 };
            let name = match pipe.open_encoder(e) {
                Ok(n) => n.unwrap_or_default(),
                Err(err) => {
                    println!("{codec:?}: {err:#}\n");
                    continue;
                }
            };
            println!("{codec:?} with {name}, {width}x{height} at {} fps, {} s. Move something on screen.", s.fps, secs);
            let mut pacer = Pacer::new(s.fps);
            let (mut gaps, mut enc, mut bytes, mut fresh) = (vec![], vec![], 0, 0u32);
            let mut buf = Vec::new();
            let start = Instant::now();
            let mut last = start;
            while start.elapsed() < Duration::from_secs(secs) {
                let new = pacer.next(&mut pipe)?;
                buf.clear();
                let t = Instant::now();
                if pipe.encode(enc.is_empty(), &mut buf)?.is_none() {
                    continue;
                }
                enc.push(t.elapsed().as_secs_f64() * 1000.0);
                gaps.push(last.elapsed().as_secs_f64() * 1000.0);
                last = Instant::now();
                bytes += buf.len();
                fresh += new as u32;
            }
            if gaps.len() < 2 {
                println!("  hardly any frame came out\n");
                continue;
            }
            gaps.remove(0);
            for v in [&mut gaps, &mut enc] {
                v.sort_by(f64::total_cmp);
            }
            let at = |v: &[f64], p: f64| v[((v.len() - 1) as f64 * p) as usize];
            println!("  frames sent     {:.1} per second", enc.len() as f64 / secs as f64);
            println!("  new pictures    {:.1} per second (the rest repeat a still screen)", fresh as f64 / secs as f64);
            println!("  frame interval  median {:.2} ms, 99% {:.2} ms, worst {:.2} ms", at(&gaps, 0.5), at(&gaps, 0.99), at(&gaps, 1.0));
            println!("  encode call     median {:.2} ms, 99% {:.2} ms", at(&enc, 0.5), at(&enc, 0.99));
            println!("  bitrate         {:.1} Mbps\n", bytes as f64 * 8.0 / secs as f64 / 1e6);
        }
        anyhow::Ok(())
    })
    .await?
}
