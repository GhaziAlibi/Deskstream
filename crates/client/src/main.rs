//! Shares this machine's screen, and manages which browsers may open it.

mod bench;
mod clipboard;
mod files;
mod config;
mod join;
mod net;
mod pin;
mod rate;
mod share;
mod trust;
mod tune;

use anyhow::{Context, Result, bail};
use std::time::Duration;
use wire::msg::AuthResult;

const USAGE: &str = "\
deskstream [--config FILE] COMMAND

  join ADDRESS        connect to your server and share this screen
  share               the same again, later
  pair                print a code that lets one more browser open this machine
  viewers             list paired browsers
  unpair FINGERPRINT  remove one
  pin [--remove]      set a PIN that paired browsers must enter on every visit
  invite              print a link that lets one guest watch, while sharing with guests is on
  kick FINGERPRINT    remove a guest
  view NAME           open another machine in the browser
  tune [--apply]      test the network and this machine, and suggest the best settings
  bench [SECONDS]     measure capture and encoding of the real screen
  enroll URL CODE [--server-key KEY]
                      register with a code instead of `join`";

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str| -> Result<Option<String>> {
        let Some(i) = args.iter().position(|a| a == flag) else { return Ok(None) };
        if i + 1 >= args.len() {
            bail!("{flag} needs a value");
        }
        args.remove(i);
        Ok(Some(args.remove(i)))
    };
    let path = take("--config")?.map(Into::into).unwrap_or_else(config::default_path);
    let pin = take("--server-key")?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let rt = || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
    match args[..] {
        [] | ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["join", address] => rt()?.block_on(join::run(&path, address)),
        ["enroll", url, code] => rt()?.block_on(enroll(&path, url, code, pin)),
        ["share"] => {
            let cfg = config::load(&path)?;
            if !cfg.share.enabled {
                bail!("sharing is off; set enabled = true under [share] in {}", path.display());
            }
            rt()?.block_on(share::run(cfg))
        }
        ["pair"] => pair(config::load(&path)?),
        ["viewers"] => {
            let cfg = config::load(&path)?;
            let all = trust::Trust::new(&cfg.dir).all();
            if all.is_empty() {
                println!("No browser is paired. Run: deskstream pair");
            }
            for v in all {
                let what = if v.role == trust::Role::Guest { "guest since" } else { "paired" };
                println!("{}\t{what} {}", wire::e2e::fingerprint(&v.key()), trust::ago(v.added));
            }
            Ok(())
        }
        ["unpair", fp] => {
            let cfg = config::load(&path)?;
            if !trust::Trust::new(&cfg.dir).remove(fp)? {
                bail!("no paired browser has the fingerprint {fp}");
            }
            println!("Removed. If it is connected, it is cut off within a few seconds.");
            Ok(())
        }
        ["pin"] => pin::ask(&config::load(&path)?.dir),
        ["pin", "--remove"] => pin::remove(&config::load(&path)?.dir),
        ["invite"] => {
            let cfg = config::load(&path)?;
            let t = trust::Trust::new(&cfg.dir);
            if !t.sharing() {
                bail!("sharing with guests is off; open this machine in a paired browser and click Share");
            }
            let name = std::fs::read_to_string(cfg.dir.join("name")).context("start `deskstream share` first")?;
            println!("{}\n\nIt lets one guest watch, and works for 5 minutes.", link(&cfg, &name, &t.invite()?)?);
            Ok(())
        }
        ["kick", fp] => {
            let cfg = config::load(&path)?;
            if trust::Trust::new(&cfg.dir).remove_guest(fp)?.is_none() {
                bail!("no guest has the fingerprint {fp}");
            }
            println!("Removed. If the guest is watching, that ends within a few seconds.");
            Ok(())
        }
        ["view", name] => {
            let cfg = config::load(&path)?;
            open_browser(&format!("{}/#view={name}", cfg.page()))
        }
        ["tune"] => rt()?.block_on(tune::run(config::load(&path)?, &path, false)),
        ["tune", "--apply"] => rt()?.block_on(tune::run(config::load(&path)?, &path, true)),
        ["bench"] => rt()?.block_on(bench::run(config::load(&path)?, 10)),
        ["bench", s] => rt()?.block_on(bench::run(config::load(&path)?, s.parse().context("SECONDS must be a number")?)),
        _ => bail!("unknown command\n\n{USAGE}"),
    }
}

async fn enroll(path: &std::path::Path, url: &str, code: &str, pin: Option<String>) -> Result<()> {
    let dir = path.parent().context("bad config path")?;
    std::fs::create_dir_all(dir)?;
    let id = config::identity(&dir.join("device.key"), true)?;
    let mut c = net::connect(url, pin.as_deref(), 10).await?;
    let r: AuthResult = c.auth(&id, "enroll", Some(code)).await?;
    let name = r.name.context("the relay sent no name")?;
    config::save_page(dir, r.url.as_deref())?;
    if path.exists() {
        println!("Enrolled as {name}. {} was kept; check that server = \"{url}\".", path.display());
    } else {
        std::fs::write(path, config::template(url, pin.as_deref()))?;
        println!("Enrolled as {name}. Review {} and then run: deskstream share", path.display());
    }
    Ok(())
}

fn link(cfg: &config::Config, name: &str, secret: &[u8]) -> Result<String> {
    let key = wire::b64(&cfg.identity()?.public());
    Ok(format!("{}/#pair={}.{key}.{}", cfg.page(), name.trim(), wire::b64(secret)))
}

/// How to pair one browser with this machine: by typing a code, or with a link.
pub fn pair_text(cfg: &config::Config, name: &str, code: &str, secret: &[u8]) -> Result<String> {
    let server = cfg.page();
    Ok(format!(
        "On the device to watch from, open  {server}  and type this code:\n\n  {code}\n\nOr open this link:\n\n  {}\n",
        link(cfg, name, secret)?
    ))
}

fn pair(cfg: config::Config) -> Result<()> {
    let name = std::fs::read_to_string(cfg.dir.join("name"))
        .context("start `deskstream share` once before pairing, so that this machine knows its name")?;
    let t = trust::Trust::new(&cfg.dir);
    let (code, secret) = t.offer()?;
    println!("{}", pair_text(&cfg, &name, &code, &secret)?);
    println!("They work once, for 5 minutes, while sharing runs. Anyone who has them can use them, so keep them private.");
    let before = t.all().len();
    for _ in 0..trust::OFFER_SECS {
        std::thread::sleep(Duration::from_secs(1));
        if !t.offered(&secret) {
            if let Some(v) = t.all().last().filter(|_| t.all().len() > before) {
                println!("Paired with {}.", wire::e2e::fingerprint(&v.key()));
            }
            return Ok(());
        }
    }
    println!("The code has expired.");
    Ok(())
}

fn open_browser(url: &str) -> Result<()> {
    #[cfg(windows)]
    let mut c = {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    c.spawn().with_context(|| format!("cannot open a browser; go to {url}"))?;
    Ok(())
}
