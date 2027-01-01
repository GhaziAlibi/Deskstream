//! The `deskstream` command. The window does everything through it too, with `--json`.

#[cfg(target_os = "linux")]
use crate::login_screen;
#[cfg(windows)]
use crate::service;
use crate::{VERSION, bench, config, join, open_browser, pair, pin, say::{Said, say}, share, start, status, timing, trust, tune};
use anyhow::{Context, Result, bail};
use std::process::ExitCode;
use wire::msg::AuthResult;

const USAGE: &str = "\
deskstream join SERVER    put this computer on your server, and share its screen
deskstream share start    share it, until you stop it or log out
deskstream share stop     stop that
deskstream list           list your servers
deskstream leave SERVER   leave one, by its number in the list or its address

Everything else: deskstream help";

const MORE: &str = "\
More commands, all with [--config FILE]:

  status              whether this screen is shared, and who is watching
  set                 list the settings
  set KEY=VALUE...    change some, such as fps=60 clipboard=true
  share               share in this window, until Ctrl+C
  share log           print what sharing had to say, when something is wrong
  set on_start=true   share after every login, and whenever Deskstream starts
  login-opens on [SERVER]
                      let browsers that log in to the server's page open this machine without pairing;
                      `off` stops that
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
  service pair        let one more browser open it; `service off` removes it. `share stop` also stops
                      it, until `share start`
  service games on    let games that ignore viewers hear those of the service, through a driver; `off`
                      removes it. Online games may ban you for it
  open [SERVER]       open the server's page in the browser
  view NAME [SERVER]  open another machine in the browser
  tune [--apply]      test the network and this machine, and suggest the best settings
  log                 print how long each step took while somebody watched, to find a delay
  bench [SECONDS]     measure capture and encoding of the real screen
                      Both take --pause, to stop sharing meanwhile
  enroll URL CODE [--server-key KEY]
                      register with a code instead of `join`
  version             print the version

For other programs, --json prints a line of JSON for each thing, and `status --follow` one whenever
something changes, until its input ends.";

pub fn main(mut args: Vec<String>) -> ExitCode {
    let mut has = |flag: &str| args.iter().position(|a| a == flag).map(|i| args.remove(i)).is_some();
    let json = has("--json");
    match run(args, json) {
        Ok(()) => {
            if json {
                let _ = say(&Said::Done);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            if !json {
                eprintln!("Error: {e:?}");
            } else if let Err(e) = say(&Said::Error(net::plain(&e))) {
                eprintln!("{e:#}");
            }
            ExitCode::FAILURE
        }
    }
}

/// In words, or as they are for a program.
fn text(json: bool, text: String) -> Result<()> {
    if json {
        return say(&Said::Text(text));
    }
    println!("{}", text.trim_end());
    Ok(())
}

/// A program gives the code in the next line.
fn ask(a: join::Ask) -> Result<String> {
    say(&Said::Ask(a))?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    match line.trim() {
        "" => bail!("no code was given, so this computer has not joined"),
        code => Ok(code.into()),
    }
}

/// Applies a change of the config, if this screen is shared.
async fn apply(path: &std::path::Path, json: bool) -> Result<()> {
    if start::refresh(path).await? && !json {
        start::start(path, None).await?;
    }
    Ok(())
}

fn rt() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()
}

fn set(path: &std::path::Path, pairs: &[&str], json: bool) -> Result<()> {
    let cfg = config::load(path)?;
    let new = pairs.iter().map(|p| cfg.share.typed(p)).collect::<Result<Vec<_>>>()?;
    // Whoever is watching is not cut off for what only matters at the next start.
    let later = new.iter().all(|(k, _)| *k == "on_start") && !start::out_of_date(path, &cfg);
    config::save_share(path, &new)?;
    if later && config::shared(&cfg.dir)? {
        start::still_current(&cfg.dir)?;
    }
    if !json {
        println!("Saved.");
    }
    rt()?.block_on(apply(path, json)).context("the settings are saved, but")
}

/// The server that is meant when none is named.
fn only(cfg: &config::Config) -> Result<config::Server> {
    let mut all = cfg.servers();
    if all.len() > 1 {
        bail!("say on which server; see `deskstream list`");
    }
    Ok(all.remove(0))
}

fn run(mut args: Vec<String>, json: bool) -> Result<()> {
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
    let pause = args.iter().position(|a| a == "--pause").map(|i| args.remove(i)).is_some();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if let [what, .., "--help" | "-h"] | [what, "help"] | ["help" | "--help" | "-h", what, ..] = args[..]
        && let Some(about) = about(what)
    {
        println!("{about}");
        return Ok(());
    }
    // Commands also work without it.
    #[cfg(windows)]
    if let Err(e) = crate::at_login::adopt(&path) {
        eprintln!("cannot note in the config that sharing starts at login: {e:#}");
    }
    match args[..] {
        [] => start::overview(&path, USAGE),
        ["share", "start"] => rt()?.block_on(async {
            start::allow(&path).await?;
            let shared = start::everything(&path).await?;
            match shared {
                _ if json => Ok(()),
                Some(_) => start::start(&path, None).await,
                None => {
                    println!("The service shares this computer.\n\nTo stop: deskstream share stop");
                    Ok(())
                }
            }
        }),
        ["share", "stop"] | ["stop"] if json => rt()?.block_on(start::halt(&path)).map(drop),
        ["share", "stop"] | ["stop"] => rt()?.block_on(start::end(&path)),
        ["share", "log"] => text(json, start::log(&path)?),
        // Its name before `on_start` did the same on every system.
        ["share", "at-login", on @ ("on" | "off")] => set(&path, &[if on == "on" { "on_start=true" } else { "on_start=false" }], json),
        ["status", "--follow"] => status::follow(&path),
        ["status"] if json => say(&Said::Status(Box::new(status::look(&path)))),
        ["status"] => {
            status::print(&status::look(&path));
            Ok(())
        }
        ["set"] => {
            let all: Vec<_> = config::load(&path)?.share.all().iter().map(|(k, v)| format!("{k} = {v}")).collect();
            text(json, all.join("\n"))
        }
        ["set", ref pairs @ ..] => set(&path, pairs, json),
        ["login-opens", on @ ("on" | "off"), ref server @ ..] if server.len() < 2 => {
            let cfg = config::load(&path)?;
            let at = server.first().map_or_else(|| only(&cfg), |s| known(&cfg, s))?;
            config::set_login_opens(&path, &at, on == "on")?;
            if !json {
                println!("Saved. {}", if on == "on" { "Browsers that log in there need no pairing, if the server allows that." } else { "Browsers that log in there have to be paired." });
            }
            rt()?.block_on(apply(&path, json))
        }
        ["version" | "--version" | "-V" | "-v"] => {
            println!("deskstream {VERSION}");
            Ok(())
        }
        ["help" | "--help" | "-h"] => {
            println!("{}\n\n{MORE}", USAGE.rsplit_once("\n\n").map_or(USAGE, |(u, _)| u));
            Ok(())
        }
        ["join", address] if json => rt()?.block_on(async {
            let (joined, _) = join::enter(&path, address, join::hostname(), &mut ask).await?;
            // It has joined, whatever comes of this.
            start::begin(&path).await.with_context(|| format!("this computer joined {} as {}, but", joined.page, joined.name))?;
            say(&Said::Joined(joined))
        }),
        ["join", address] => rt()?.block_on(join::run(&path, address)),
        ["enroll", url, code] => rt()?.block_on(enroll(&path, url, code, pin, json)),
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
        ["service", "games", on @ ("on" | "off")] => service::games(on == "on"),
        // For tests: the driver alone, without a server.
        #[cfg(windows)]
        ["service", "driver", on @ ("on" | "off")] => service::driver(on == "on"),
        #[cfg(windows)]
        ["service", "main"] => service::main(),
        #[cfg(windows)]
        ["service", "work", keys] => rt()?.block_on(service::work(keys)),
        ["pair"] => {
            let cfg = config::load(&path)?;
            pair::run(&cfg, pair::places(&cfg), json)
        }
        ["pair", address] => {
            let cfg = config::load(&path)?;
            let at = known(&cfg, address)?;
            pair::run(&cfg, vec![at], json)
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
            if json {
                return Ok(());
            }
            println!("Removed. If it is connected, it is cut off within a few seconds.");
            for s in cfg.servers().iter().filter(|s| s.login_opens == Some(true)) {
                println!("It can come back by logging in at {}.", s.page());
            }
            Ok(())
        }
        ["log"] if json => text(json, timing::read(&path)?.1),
        ["log"] => timing::print(&path),
        ["pin"] if json => pin::set(&config::load(&path)?.dir, &pin::prompt("New PIN")?),
        ["pin"] => pin::ask(&config::load(&path)?.dir),
        ["pin", "--remove"] => {
            pin::remove(&config::load(&path)?.dir)?;
            if !json {
                println!("Removed. Browsers get in without one again.");
            }
            Ok(())
        }
        ["password", user] => {
            let password = pin::prompt(&format!("New password for {user}, at least {} characters", wire::login::LENGTH.start()))?;
            let login = format!("[login]\n{}", toml::to_string(&wire::login::Account::new(user, &password)?)?);
            if json {
                return text(json, login);
            }
            // Apart from the part to copy, so that only that ends up in a file.
            eprintln!("Put this at the end of server.toml on the server, in place of any [login] there, and restart it:\n");
            print!("{login}");
            Ok(())
        }
        ["invite"] => {
            let link = pair::invite(&config::load(&path)?)?;
            text(json, if json { link } else { format!("{link}\n\nIt lets one guest watch, and works for 5 minutes.") })
        }
        ["kick", fp] => {
            let cfg = config::load(&path)?;
            if trust::Trust::new(&cfg.dir).remove_guest(fp)?.is_none() {
                bail!("no guest has the fingerprint {fp}");
            }
            if json {
                return Ok(());
            }
            println!("Removed. If the guest is watching, that ends within a few seconds.");
            Ok(())
        }
        ["list"] | ["servers"] => start::list(&path),
        ["leave", address] => {
            let at = known(&config::load(&path)?, address)?;
            let page = at.page();
            let rt = rt()?;
            rt.block_on(start::leave(&path, &at.url))?;
            if json {
                return rt.block_on(apply(&path, json));
            }
            println!("Left {page}.");
            if !path.exists() {
                println!("This computer is on no server now, and its screen is not shared.");
            }
            rt.block_on(apply(&path, json))
        }
        ["open"] => open_browser(&only(&config::load(&path)?)?.page()),
        ["open", address] => open_browser(&known(&config::load(&path)?, address)?.page()),
        ["view", name] => open_browser(&format!("{}/#view={name}", config::load(&path)?.servers()[0].page())),
        ["view", name, address] => {
            let at = known(&config::load(&path)?, address)?;
            open_browser(&format!("{}/#view={name}", at.page()))
        }
        // Some drivers end the whole program when the graphics card fails. Sharing has to go on then too.
        #[cfg(unix)]
        ["tune" | "bench", ..] if pause => rt()?.block_on(start::paused(&path, &args)),
        ["tune"] => measure(&path, pause, tune::run(config::load(&path)?, &path, false)),
        ["tune", "--apply"] => measure(&path, pause, tune::run(config::load(&path)?, &path, true)),
        ["bench"] => measure(&path, pause, bench::run(config::load(&path)?, 10)),
        ["bench", s] => {
            let s = s.parse().ok().filter(|s| *s > 0).context("SECONDS must be a number above 0")?;
            measure(&path, pause, bench::run(config::load(&path)?, s))
        }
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

/// What the help says about one command.
fn about(what: &str) -> Option<String> {
    let mut out: Vec<&str> = vec![];
    let mut inside = false;
    for l in USAGE.lines().chain(MORE.lines()) {
        // Its first line begins with it, and what belongs to that stands further right.
        let bare = l.strip_prefix("deskstream ").or_else(|| l.strip_prefix("  ").filter(|l| !l.starts_with(' ')));
        if let Some(b) = bare {
            inside = b.split(' ').next() == Some(what);
        } else if !l.starts_with(' ') {
            inside = false;
        }
        if inside {
            out.push(l.strip_prefix("deskstream ").unwrap_or(l).trim_start_matches("  "));
        }
    }
    (!out.is_empty()).then(|| out.iter().map(|l| if l.starts_with(what) { format!("deskstream {l}") } else { format!("           {}", l.trim_start()) }).collect::<Vec<_>>().join("\n"))
}

fn measure(path: &std::path::Path, pause: bool, work: impl Future<Output = Result<()>>) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    #[cfg(unix)]
    let r = {
        let _ = (path, pause);
        rt.block_on(work)
    };
    #[cfg(not(unix))]
    let r = rt.block_on(async { if pause { start::paused(path, work).await } else { work.await } });
    // After Ctrl+C, a measurement may still go on.
    rt.shutdown_background();
    r
}

async fn enroll(path: &std::path::Path, url: &str, code: &str, pin: Option<String>, json: bool) -> Result<()> {
    let path = &std::path::absolute(path)?;
    let dir = path.parent().context("bad config path")?;
    std::fs::create_dir_all(dir)?;
    let old = path.exists().then(|| config::load(path)).transpose()?;
    let mut place = config::Server::place(dir, old.as_ref(), url);
    let id = place.identity(true)?;
    let mut c = net::connect(url, pin.as_deref(), 10).await?;
    let r: AuthResult = c.auth(&id, "enroll", Some(code)).await?;
    let name = r.name.context("the relay sent no name")?;
    place.save(&name, r.url.as_deref())?;
    let kept = old.is_some();
    let new = old.as_ref().is_none_or(|c| c.find(url).is_none());
    if let Some(old) = old {
        if old.find(url).is_some() && !place.is(url) {
            config::readdress(path, &place, url, pin.as_deref())?;
        } else if old.find(url).is_none() {
            config::write(path, &config::add_server(&std::fs::read_to_string(path)?, url, pin.as_deref()))?;
        }
    } else {
        (place, _) = config::create(path, &place, url, pin.as_deref())?;
    }
    let login_opens = start::agree(path, url, r.login_opens)?;
    if json {
        return say(&Said::Joined(join::Joined { name, page: place.page(), own: pin.is_some(), new, login_opens }));
    }
    if login_opens {
        println!("Every browser that logs in at {} can open this computer, once it is shared.", place.page());
    }
    if kept {
        println!("Enrolled as {name}. The other settings in {} were kept.", path.display());
    } else {
        println!("Enrolled as {name}. Review {} and then run: deskstream share start", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_for_one_command() {
        let join = about("join").unwrap();
        assert!(join.starts_with("deskstream join SERVER") && join.lines().count() == 1, "{join}");
        let tune = about("tune").unwrap();
        assert!(tune.starts_with("deskstream tune [--apply]") && !tune.contains("bench"), "{tune}");
        let service = about("service").unwrap();
        assert!(service.contains("deskstream service games on") && service.contains("administrator") && !service.contains("open [SERVER]"), "{service}");
        assert!(about("share").unwrap().contains("share log") && about("nothing").is_none());
    }
}
