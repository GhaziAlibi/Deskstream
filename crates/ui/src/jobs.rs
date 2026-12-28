//! What the buttons do, one after another on a thread of its own, so that the window never waits.

use anyhow::{Context, Result, bail};
use client::{config, join, pair, pin, start, trust::Trust};
use std::{path::{Path, PathBuf}, sync::mpsc};

pub enum Job {
    Start,
    Stop,
    Join(String),
    /// Settings of `[share]`, as they are written in the config.
    Save(Vec<(&'static str, String)>),
    Leave(String),
    LoginOpens(String, bool),
    SetPin(String),
    RemovePin,
    Unpair(String),
    Kick(String),
    Offer,
    Invite,
    Log,
}

/// What came of a job, where the files do not show it.
pub enum Done {
    Nothing,
    Joined(join::Joined),
    Offer(pair::Offer),
    Invite(String),
    Log(String),
}

pub enum News {
    /// A server wants a code before this computer may join. Dropping the sender gives up.
    Code(join::Ask, mpsc::Sender<String>),
    Done(Result<Done>),
}

/// Runs jobs until the sender is gone. `tell` must not wait.
pub fn spawn(path: PathBuf, tell: impl Fn(News) + Send + 'static) -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("cannot start a runtime");
        for job in rx {
            tell(News::Done(rt.block_on(run(&path, job, &tell))));
        }
    });
    tx
}

pub async fn run(path: &Path, job: Job, tell: &impl Fn(News)) -> Result<Done> {
    let load = || config::load(path);
    match job {
        Job::Start => begin(path).await?,
        Job::Stop => {
            start::halt(path).await?;
        }
        Job::Join(address) => {
            let mut ask = |a| {
                let (tx, rx) = mpsc::channel();
                tell(News::Code(a, tx));
                rx.recv().context("no code was given, so this computer has not joined")
            };
            let joined = join::enter(path, address.trim(), join::hostname(), &mut ask).await?;
            // It has joined, whatever comes of this.
            start::begin(path).await.with_context(|| format!("this computer joined {} as {}, but", joined.place.page(), joined.name))?;
            return Ok(Done::Joined(joined));
        }
        Job::Save(values) => {
            config::save_share(path, &values)?;
            let cfg = load()?;
            if config::shared(&cfg.dir)? {
                if cfg.share.enabled {
                    start::begin(path).await.context("the settings are saved, but")?;
                } else {
                    start::halt(path).await?;
                }
            }
        }
        Job::Leave(url) => {
            config::remove_server(path, &url)?;
            again(path).await?;
        }
        Job::LoginOpens(url, on) => {
            let s = load()?.find(&url).context("this computer is no longer on that server")?;
            config::set_login_opens(path, &s, on)?;
            again(path).await?;
        }
        Job::SetPin(new) => pin::set(&load()?.dir, &new)?,
        Job::RemovePin => pin::remove(&load()?.dir)?,
        Job::Unpair(fp) => {
            if !Trust::new(&load()?.dir).remove(&fp)? {
                bail!("{fp} was not paired any more");
            }
        }
        Job::Kick(fp) => {
            Trust::new(&load()?.dir).remove_guest(&fp)?;
        }
        Job::Offer => {
            let cfg = load()?;
            return Ok(Done::Offer(pair::offer(&cfg, pair::places(&cfg))?));
        }
        Job::Invite => return Ok(Done::Invite(pair::invite(&load()?)?)),
        Job::Log => return Ok(Done::Log(start::log(path)?)),
    }
    Ok(Done::Nothing)
}

/// Starts sharing, which somebody just asked for, so it is also allowed from now on.
pub async fn begin(path: &Path) -> Result<()> {
    if path.exists() && !config::load(path)?.share.enabled {
        config::save_share(path, &[("enabled", "true".into())])?;
    }
    start::begin(path).await.map(drop)
}

/// Applies a change of the config, if this screen is shared.
async fn again(path: &Path) -> Result<()> {
    if config::shared(&config::load(path)?.dir)? {
        start::begin(path).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{look, tests::folder};

    #[test]
    fn jobs_change_the_files() {
        let dir = folder();
        let path = dir.join("client.toml");
        let text = config::add_server(&config::template("https://a.example", None), "https://b.example", None);
        std::fs::write(&path, text).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let go = |job| rt.block_on(run(&path, job, &|_| {}));

        go(Job::Save(vec![("clipboard", "true".into()), ("fps", "60".into())])).unwrap();
        assert!(look(&path).share.clipboard && look(&path).share.fps == 60 && !look(&path).shared);
        assert!(go(Job::Save(vec![("fps", "0".into())])).is_err());
        go(Job::LoginOpens("https://b.example".into(), true)).unwrap();
        assert_eq!(look(&path).places[1].login_opens, Some(true));
        go(Job::Leave("https://a.example".into())).unwrap();
        assert!(look(&path).places.len() == 1 && go(Job::Leave("https://b.example".into())).is_err());

        assert!(go(Job::SetPin("123".into())).is_err());
        go(Job::SetPin("123456".into())).unwrap();
        assert!(look(&path).pin);
        go(Job::RemovePin).unwrap();
        assert!(!look(&path).pin);

        assert!(go(Job::Offer).is_err(), "it has no name yet");
        let cfg = config::load(&path).unwrap();
        cfg.servers()[0].identity(true).unwrap();
        cfg.servers()[0].save("desk", None).unwrap();
        let Done::Offer(o) = go(Job::Offer).unwrap() else { panic!() };
        assert!(o.used(&cfg).is_none());
        let t = Trust::new(&dir);
        assert!(t.redeem(&o.secret));
        assert_eq!(o.used(&cfg), Some(None));
        t.add(&[3; 32], client::trust::Role::Owner).unwrap();
        let fp = wire::e2e::fingerprint(&[3; 32]);
        assert_eq!(o.used(&cfg), Some(Some(fp.clone())));
        go(Job::Unpair(fp.clone())).unwrap();
        assert!(look(&path).paired.is_empty() && go(Job::Unpair(fp)).is_err());
        assert!(go(Job::Invite).is_err());
        assert!(matches!(go(Job::Stop), Ok(Done::Nothing)), "nothing to stop is fine");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
