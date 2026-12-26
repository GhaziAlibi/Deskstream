//! `deskstream join ADDRESS`: everything from nothing to sharing, in one command.

use crate::{config, net, share, trust::Trust};
use anyhow::{Context, Result, bail};
use std::path::Path;
use wire::{DEFAULT_PORT, msg::AuthResult};

/// This computer's name in the form the server accepts.
pub fn hostname() -> String {
    let raw = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_default();
    let name: String = raw.trim().to_lowercase().chars()
        .map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '-' })
        .take(28).collect();
    let name = name.trim_matches('-');
    if name.is_empty() { "pc".into() } else { name.into() }
}

/// "1.2.3.4", "1.2.3.4:9000", "name.example.com" or a full https address, to a full address.
/// The flag says whether to expect a self-signed certificate.
fn parse(address: &str) -> Result<(String, bool)> {
    let given = if address.contains("://") { address.to_string() } else { format!("https://{address}") };
    let u: url::Url = given.parse().with_context(|| format!("{address} is not an address"))?;
    if u.scheme() != "https" {
        bail!("the address must start with https:// or be just an IP or a name");
    }
    let host = u.host_str().context("the address has no host")?;
    // A public name can have a real certificate, so a bad one there is a warning sign.
    let own = !matches!(u.host(), Some(url::Host::Domain(d)) if d.contains('.') && !d.ends_with(".local") && !d.ends_with(".lan"));
    let port = u.port().unwrap_or(if own && !address.contains("://") { DEFAULT_PORT } else { 443 });
    Ok((if port == 443 { format!("https://{host}") } else { format!("https://{host}:{port}") }, own))
}

pub async fn run(path: &Path, address: &str) -> Result<()> {
    let (server, own) = parse(address)?;
    let dir = path.parent().context("bad config path")?;
    std::fs::create_dir_all(dir)?;
    let id = config::identity(&dir.join("device.key"), true)?;
    let old = config::load(path).ok().filter(|c| c.server.trim_end_matches('/') == server);

    // The key seen the first time is the only one accepted from then on.
    let known = old.as_ref().and_then(|c| c.server_key.clone());
    let (mut c, pin) = match known {
        Some(k) => (net::connect(&server, Some(&k), 10).await?, Some(k)),
        None if own => net::connect_first(&server).await.map(|(c, k)| (c, Some(k)))?,
        None => (net::connect(&server, None, 10).await?, None),
    };
    let r: AuthResult = c.auth(&id, "join", None).await?;
    let name = r.name.context("the server sent no name")?;
    config::save_page(dir, r.url.as_deref())?;
    c.session.close(0, b"done");

    let text = match &old {
        // Joining means sharing. Everything else stays as it was set.
        Some(_) => config::set_share(&std::fs::read_to_string(path)?, &[("enabled", "true".into())]),
        None => config::set_share(&config::template(&server, pin.as_deref()), &[("enabled", "true".into()), ("allow_input", "true".into())]),
    };
    if old.is_none() && path.exists() {
        std::fs::rename(path, path.with_extension("toml.old"))?;
    }
    std::fs::write(path, text)?;
    let cfg = config::load(path)?;
    config::write_private(&cfg.dir.join("name"), name.as_bytes())?;

    let control = if cfg.share.allow_input { "viewers can use the mouse and keyboard" } else { "viewers can only watch" };
    println!("Joined as {name}. Sharing this screen; {control}.\n");
    let trust = Trust::new(&cfg.dir);
    if trust.all().is_empty() {
        let (code, secret) = trust.offer()?;
        println!("{}\nThe code and the link work once, for 5 minutes.\n", crate::pair_text(&cfg, &name, &code, &secret)?);
    } else {
        println!("To watch, open {} in a browser you paired before.\nTo add another browser, run: deskstream pair\n", cfg.page());
    }
    if own && cfg.page() == server {
        println!("The browser warns about the certificate, because the server made its own: choose Advanced, then Proceed.");
    }
    println!("Press Ctrl+C to stop sharing.\n");
    share::run(cfg).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        for (a, url, own) in [
            ("51.2.3.4", "https://51.2.3.4:8443", true),
            ("51.2.3.4:9000", "https://51.2.3.4:9000", true),
            ("https://51.2.3.4:8443", "https://51.2.3.4:8443", true),
            ("myserver", "https://myserver:8443", true),
            ("stream.example.com", "https://stream.example.com", false),
            ("[2001:db8::1]", "https://[2001:db8::1]:8443", true),
        ] {
            assert_eq!(parse(a).unwrap(), (url.to_string(), own), "{a}");
        }
        assert!(parse("http://x").is_err());
        let h = hostname();
        assert!(!h.is_empty() && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    }
}
