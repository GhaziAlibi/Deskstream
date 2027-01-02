//! The look that all windows of Deskstream share, and what only this one needs of it.

pub use look::theme::*;

/// Light or dark like the rest of the desktop, also when that changes. The window library tells on Windows,
/// but not on Linux, where the portal knows. Without a portal it stays dark.
#[cfg(target_os = "linux")]
pub fn follow(ctx: &eframe::egui::Context) {
    use eframe::egui::ThemePreference;
    use zbus::{blocking::{Connection, Proxy}, zvariant::OwnedValue};
    const OF: (&str, &str) = ("org.freedesktop.appearance", "color-scheme");
    let ctx = ctx.clone();
    let set = move |v: OwnedValue| {
        if let Ok(n) = u32::try_from(v) {
            ctx.set_theme(if n == 1 { ThemePreference::Dark } else { ThemePreference::Light });
            ctx.request_repaint();
        }
    };
    let watch = move || -> zbus::Result<()> {
        let bus = Connection::session()?;
        let portal = Proxy::new(&bus, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings")?;
        let changes = portal.receive_signal("SettingChanged")?;
        set(portal.call("ReadOne", &OF)?);
        for m in changes {
            let (space, key, value): (String, String, OwnedValue) = m.body().deserialize()?;
            if (space.as_str(), key.as_str()) == OF {
                set(value);
            }
        }
        Ok(())
    };
    std::thread::spawn(move || {
        if let Err(e) = watch() {
            eprintln!("cannot follow light and dark: {e}");
        }
    });
}
