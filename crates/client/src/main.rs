//! Shares this machine's screen, and manages which browsers may open it.

#[cfg(target_os = "linux")]
use client::login_screen;
#[cfg(windows)]
use client::service;
use client::{VERSION, bench, config, join, open_browser, pair, pin, share, start, timing, trust, tune};
use anyhow::{Context, Result, bail};
use wire::msg::AuthResult;

const USAGE: &str = "\
deskstream join SERVER    put this computer on your server, and share its screen
deskstream share start    share it, now and after every login
deskstream share stop     stop that
deskstream list           list your servers
deskstream leave SERVER   leave one, by its number in the list or its address

Everything else: deskstream help";

const MORE: &str = "\
More commands, all with [--config FILE]:

  share               share in this window, until Ctrl+C
  pair [SERVER]       print a code that lets one more browser open this machine, where logging in to
                      the server's page is not enough
  viewers             list paired browsers
  unpair FINGERPRINT  remove one
  pin [--remove]      set a PIN that browsers must enter on every visit
  password USER       print the login for the server's page, to put in the server's config
  invite              print a link that lets one guest watch, while sharing with guests is on
  kick FINGERPRINT    remove a guest
  login-screen on [SERVER]
                      also share the login screen of this Linux computer. Asks for root and a PIN
  login-screen pair   let one more browser see it; `login-screen off` stops it
  service on [SERVER]
                      share this Windows computer from a service, with its login and lock screens and
                      questions about administrator rights. Asks for a PIN; needs an administrator
  service pair        let one more browser open it; `service off` stops it
  view NAME [SERVER]  open another machine in the browser
  tune [--apply]      test the network and this machine, and suggest the best settings
  log                 print how long each step took while somebody watched, to find a delay
  bench [SECONDS]     measure capture and encoding of the real screen
  enroll URL CODE [--server-key KEY]
                      register with a code instead of `join`
  version             print the version";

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
    let given: Option<std::path::PathBuf> = take("--config")?.map(Into::into);
    let path = given.clone().unwrap_or_else(config::default_path);
    let pin = take("--server-key")?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let rt = || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
    match args[..] {
        [] => start::overview(&path, USAGE),
        ["share", "start"] => rt()?.block_on(start::start(&path, None)),
        ["share", "stop"] | ["stop"] => rt()?.block_on(start::end(&path)),
        ["version" | "--version" | "-V" | "-v"] => {
            println!("deskstream {VERSION}");
            Ok(())
        }
        ["help" | "--help" | "-h"] => {
            println!("{}\n\n{MORE}", USAGE.rsplit_once("\n\n").map_or(USAGE, |(u, _)| u));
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
        #[cfg(target_os = "linux")]
        ["login-screen", "on"] => rt()?.block_on(login_screen::on(None)),
        #[cfg(target_os = "linux")]
        ["login-screen", "on", address] => rt()?.block_on(login_screen::on(Some(address))),
        #[cfg(target_os = "linux")]
        ["login-screen", "pair"] => login_screen::pair(),
        #[cfg(target_os = "linux")]
        ["login-screen", "off"] => login_screen::off(),
        #[cfg(target_os = "linux")]
        ["login-screen", "run"] => rt()?.block_on(login_screen::run(given)),
        #[cfg(windows)]
        ["service", "on"] => rt()?.block_on(service::on(None)),
        #[cfg(windows)]
        ["service", "on", address] => rt()?.block_on(service::on(Some(address))),
        #[cfg(windows)]
        ["service", "pair"] => service::pair(),
        #[cfg(windows)]
        ["service", "off"] => service::off(),
        #[cfg(windows)]
        ["service", "main"] => service::main(),
        #[cfg(windows)]
        ["service", "work", keys] => rt()?.block_on(service::work(keys)),
        ["pair"] => {
            let cfg = config::load(&path)?;
            pair::run(&cfg, pair::places(&cfg))
        }
        ["pair", address] => {
            let cfg = config::load(&path)?;
            let at = known(&cfg, address)?;
            pair::run(&cfg, vec![at])
        }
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
            for s in cfg.servers().iter().filter(|s| s.login_opens == Some(true)) {
                println!("It can come back by logging in at {}.", s.page());
            }
            Ok(())
        }
        ["log"] => timing::print(&path),
        ["pin"] => pin::ask(&config::load(&path)?.dir),
        ["pin", "--remove"] => pin::remove(&config::load(&path)?.dir),
        ["password", user] => {
            let password = pin::prompt(&format!("New password for {user}, at least {} characters", wire::login::LENGTH.start()))?;
            let text = toml::to_string(&wire::login::Account::new(user, &password)?)?;
            // Apart from the part to copy, so that only that ends up in a file.
            eprintln!("Put this at the end of server.toml on the server, in place of any [login] there, and restart it:\n");
            print!("[login]\n{text}");
            Ok(())
        }
        ["invite"] => {
            println!("{}\n\nIt lets one guest watch, and works for 5 minutes.", pair::invite(&config::load(&path)?)?);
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
        ["list"] | ["servers"] => start::list(&path),
        ["leave", address] => {
            let at = known(&config::load(&path)?, address)?;
            let page = at.page();
            config::remove_server(&path, &at.url)?;
            println!("Left {page}.");
            rt()?.block_on(start::refresh(&path))
        }
        ["view", name] => open_browser(&format!("{}/#view={name}", config::load(&path)?.servers()[0].page())),
        ["view", name, address] => {
            let at = known(&config::load(&path)?, address)?;
            open_browser(&format!("{}/#view={name}", at.page()))
        }
        ["tune"] => rt()?.block_on(tune::run(config::load(&path)?, &path, false)),
        ["tune", "--apply"] => rt()?.block_on(tune::run(config::load(&path)?, &path, true)),
        ["bench"] => rt()?.block_on(bench::run(config::load(&path)?, 10)),
        ["bench", s] => rt()?.block_on(bench::run(config::load(&path)?, s.parse().context("SECONDS must be a number")?)),
        _ => bail!("unknown command\n\n{USAGE}"),
    }
}

/// A server of this machine: its number in `deskstream list`, or its address as written in the config
/// or as given to `join`.
fn known(cfg: &config::Config, server: &str) -> Result<config::Server> {
    let found = match server.parse::<usize>() {
        Ok(n) => n.checked_sub(1).and_then(|i| cfg.servers().into_iter().nth(i)),
        Err(_) => cfg.find(server).or_else(|| cfg.find(&net::parse(server).ok()?.0)),
    };
    found.with_context(|| format!("{server} is not in `deskstream list`"))
}

async fn enroll(path: &std::path::Path, url: &str, code: &str, pin: Option<String>) -> Result<()> {
    let path = &std::path::absolute(path)?;
    let dir = path.parent().context("bad config path")?;
    std::fs::create_dir_all(dir)?;
    let old = path.exists().then(|| config::load(path)).transpose()?;
    let place = config::Server::place(dir, old.as_ref(), url);
    let id = place.identity(true)?;
    let mut c = net::connect(url, pin.as_deref(), 10).await?;
    let r: AuthResult = c.auth(&id, "enroll", Some(code)).await?;
    let name = r.name.context("the relay sent no name")?;
    place.save(&name, r.url.as_deref())?;
    let kept = old.is_some();
    if let Some(old) = old {
        if old.find(url).is_some() && !place.is(url) {
            config::readdress(path, &place, url, pin.as_deref())?;
        } else if old.find(url).is_none() {
            std::fs::write(path, config::add_server(&std::fs::read_to_string(path)?, url, pin.as_deref()))?;
            config::load(path)?;
        }
    } else {
        std::fs::write(path, config::template(url, pin.as_deref()))?;
    }
    if start::agree(path, url, r.login_opens)? {
        println!("Every browser that logs in at {} can open this computer, once it is shared.", place.page());
    }
    if kept {
        println!("Enrolled as {name}. The other settings in {} were kept.", path.display());
    } else {
        println!("Enrolled as {name}. Review {} and then run: deskstream share start", path.display());
    }
    Ok(())
}
