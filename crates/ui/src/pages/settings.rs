//! What viewers may do, and the picture they get. Everything but the PIN is saved together, as sharing has
//! to start again for it.

use crate::{app::{App, Dialog, begin}, glyph::Glyph, jobs::Job, theme::{self, Row, colors}};
use eframe::egui::{Align, ComboBox, Context, DragValue, Label, Layout, Response, RichText, Ui, vec2};
use wire::packet::Codec;

pub fn draw(app: &mut App, ui: &mut Ui) {
    if !app.state.joined {
        return super::join_first(app, ui);
    }
    ui.add_space(4.0);
    let s = &mut app.edited;
    theme::group(ui, |ui| {
        theme::switch(ui, &mut s.enabled, "Sharing is allowed", "Nothing is shared while this is off");
    });
    theme::section(ui, "People who open this computer can");
    theme::group(ui, |ui| {
        theme::switch(ui, &mut s.allow_input, "Use the mouse and keyboard", "Without this they only watch");
        theme::rule(ui);
        theme::switch(ui, &mut s.clipboard, "Copy and paste text", "Between this computer and theirs, both ways");
        theme::rule(ui);
        theme::switch(ui, &mut s.files, "Send and get files", "To and from Downloads/Deskstream here");
        theme::rule(ui);
        theme::switch(ui, &mut s.audio, "Hear the sound", "");
        theme::rule(ui);
        theme::switch(ui, &mut s.microphone, "Speak into a microphone here", "Programs on this computer hear them");
        if cfg!(windows) && s.microphone {
            theme::block(ui, |ui| theme::field(ui, "Output of the virtual cable", &mut s.microphone_device, "CABLE Input", false));
        }
    });
    pin(app, ui);
    let s = &mut app.edited;
    theme::section(ui, "Picture");
    theme::group(ui, |ui| {
        let native = [("native", "As on the screen"), ("2160p", "2160p"), ("1440p", "1440p"), ("1080p", "1080p"), ("720p", "720p")];
        Row::new("Largest resolution").control(ui, |ui| choose(ui, "resolution", &mut s.resolution, &native));
        theme::rule(ui);
        Row::new("Frame rate").more("Pictures per second").control(ui, |ui| ui.add(DragValue::new(&mut s.fps).range(1..=480).suffix(" fps")));
        theme::rule(ui);
        Row::new("Highest bitrate").more("It goes lower by itself when the line is slow").control(ui, |ui| {
            ui.add(DragValue::new(&mut s.max_mbps).range(1..=1000).suffix(" Mbps"))
        });
        theme::rule(ui);
        Row::new("Lowest resolution").more("How far it may drop before the frame rate suffers").control(ui, |ui| {
            // It only ever drops to these.
            let mut lowest = if s.min_scale > 0.75 { "1" } else if s.min_scale > 0.5 { "0.75" } else { "0.5" }.to_string();
            let before = lowest.clone();
            let r = choose(ui, "lowest", &mut lowest, &[("1", "100 %"), ("0.75", "75 %"), ("0.5", "50 %")]);
            if lowest != before {
                s.min_scale = lowest.parse().unwrap_or(s.min_scale);
            }
            r
        });
        theme::rule(ui);
        let names: Vec<(String, String)> = (0..displays().max(s.display.parse().map_or(0, |n: usize| n.saturating_add(1).min(16)))).map(|n| (n.to_string(), format!("Display {}", n + 1))).collect();
        let mut displays = vec![("primary", "The main one")];
        displays.extend(names.iter().map(|(v, name)| (v.as_str(), name.as_str())));
        Row::new("Display to begin with").more("Viewers can switch").control(ui, |ui| choose(ui, "display", &mut s.display, &displays));
    });
    theme::section(ui, "Formats");
    theme::group(ui, |ui| {
        for (i, (codec, name, more)) in [
            (Codec::Av1, "AV1", "Best picture for the bitrate. Needs a graphics card that encodes it"),
            (Codec::Hevc, "HEVC", "Better than H.264"),
            (Codec::H264, "H.264", "Plays everywhere"),
        ].into_iter().enumerate() {
            if i > 0 {
                theme::rule(ui);
            }
            let mut on = s.codecs.contains(&codec);
            // One has to stay.
            let last = on && s.codecs.len() == 1;
            ui.add_enabled_ui(!last, |ui| {
                if theme::switch(ui, &mut on, name, more).changed() {
                    toggle(&mut s.codecs, codec);
                }
            });
        }
    });
    theme::small(ui, "The best one that everybody can play is used.");
    theme::section(ui, "When there is a delay");
    theme::group(ui, |ui| {
        theme::switch(ui, &mut s.timing_log, "Log how long each step takes", "Numbers only. To see it, watch for a minute and look under More");
    });
    if cfg!(target_os = "linux") {
        theme::section(ui, "Graphics card");
        theme::group(ui, |ui| {
            let encoders = [("auto", "Choose by itself"), ("nvenc", "NVENC"), ("vaapi", "VA-API"), ("vulkan", "Vulkan"), ("software", "Processor")];
            Row::new("Encoder").control(ui, |ui| choose(ui, "encoder", &mut s.encoder, &encoders));
            theme::rule(ui);
            let found = cards();
            let mut cards = vec![("", "Choose by itself")];
            cards.extend(found.iter().map(|c| (c.as_str(), c.as_str())));
            Row::new("Card").more("For computers with more than one").control(ui, |ui| choose(ui, "gpu", &mut s.gpu, &cards));
            theme::rule(ui);
            theme::switch(ui, &mut s.zero_copy, "Skip the copy through memory", "AMD and Intel only. Experimental");
        });
    }
}

/// Asked for by this computer, whatever the server let through.
fn pin(app: &mut App, ui: &mut Ui) {
    theme::section(ui, "PIN");
    theme::group(ui, |ui| {
        let more = match (app.state.pin, app.state.locked_out) {
            (_, true) => "There were too many wrong PINs from browsers that only logged in. Set the PIN again to let them try",
            (true, _) => "Browsers must enter it on every visit",
            _ => "Optional. Browsers would have to enter it on every visit",
        };
        let row = Row::new(if app.state.pin { "A PIN is set" } else { "No PIN" }).more(more).bad(app.state.locked_out).glyph(Glyph::Lock).right(if app.state.pin { 180.0 } else { 110.0 });
        row.show(ui, |ui| {
            let idle = !app.doing(|j| matches!(j, Job::SetPin(_) | Job::RemovePin));
            ui.add_enabled_ui(idle, |ui| {
                if app.state.pin && theme::sign(ui, Glyph::Bin, "Remove the PIN", true).clicked() {
                    app.sure("Remove the PIN?", "Browsers then open this computer without it.", "Remove", |app| app.job(Job::RemovePin, "Removing the PIN"));
                }
                if ui.button(if app.state.pin { "Change the PIN" } else { "Set a PIN" }).clicked() {
                    app.ask_in(Dialog::Pin);
                }
            });
        });
    });
}

pub fn set_pin(app: &mut App, ctx: &Context) {
    let going = app.doing(|j| matches!(j, Job::SetPin(_)));
    let ((set, stop), left) = theme::dialog(ctx, "pin", if app.state.pin { "Change the PIN" } else { "Set a PIN" }, 360.0, |ui| {
        ui.label("Browsers must enter it on every visit.");
        let first = theme::field(ui, "New PIN, at least 6 characters", &mut app.typed.pin, "", true);
        begin(ui, &first);
        let r = theme::field(ui, "Again", &mut app.typed.again, "", true);
        let same = app.typed.pin == app.typed.again;
        if !same && !app.typed.again.is_empty() && !app.typed.pin.starts_with(&app.typed.again) {
            theme::wrong(ui, "The two are different.");
        }
        app.trouble(ui);
        let ready = app.typed.pin.chars().count() >= 6 && same && !going;
        let enter = ready && theme::entered(ui, &r);
        theme::buttons(ui, |ui| {
            let stop = ui.button("Cancel").clicked();
            (ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Set the PIN").clicked()).inner || enter, stop)
        })
    });
    if set {
        app.job(Job::SetPin(app.typed.pin.clone()), "Setting the PIN");
    }
    if stop || left {
        app.close();
    }
}

/// Render nodes, as `gpu` in the config wants them.
fn cards() -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir("/dev/dri").into_iter().flatten().flatten()
        .filter_map(|f| f.path().to_str().map(Into::into)).filter(|p: &String| p.contains("/renderD")).collect();
    all.sort();
    all
}

/// A list to choose from. What is written in the config by hand stays, also when it is not in the list.
fn choose(ui: &mut Ui, id: &str, value: &mut String, all: &[(&str, &str)]) -> Response {
    let now = all.iter().find(|a| a.0 == value).map_or(value.as_str(), |a| a.1).to_string();
    ComboBox::from_id_salt(id).selected_text(now).show_ui(ui, |ui| {
        for (v, name) in all {
            ui.selectable_value(value, v.to_string(), *name);
        }
    }).response
}

/// How many displays there are. Where that cannot be told, as many as most have at most.
fn displays() -> usize {
    #[cfg(windows)]
    // SAFETY: a plain question.
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CMONITORS) } as usize;
    #[cfg(not(windows))]
    let n = std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten()
        .filter(|c| std::fs::read_to_string(c.path().join("status")).is_ok_and(|s| s.trim() == "connected")).count();
    if n == 0 { 4 } else { n }
}

/// Best first. The order of those already there may be on purpose, so it stays.
fn toggle(all: &mut Vec<Codec>, codec: Codec) {
    if let Some(i) = all.iter().position(|c| *c == codec) {
        all.remove(i);
        return;
    }
    let at = all.iter().position(|c| (*c as u8) < codec as u8).unwrap_or(all.len());
    all.insert(at, codec);
}

/// Shown while something is not saved.
pub fn save(app: &mut App, ui: &mut Ui) {
    let (shared, watching) = (app.state.shared, app.state.watching.len());
    let stops = shared && !app.edited.enabled;
    let (words, button) = match (stops, shared) {
        (true, _) => ("Saving this stops sharing.", "Save and stop sharing"),
        (_, true) if watching > 0 => ("This cuts off whoever is watching for a moment.", "Save and start again"),
        (_, true) => ("Sharing starts again to use this.", "Save and start again"),
        _ => ("Not saved yet.", "Save"),
    };
    let color = if shared && watching > 0 { colors(ui).bad } else { colors(ui).fg };
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 30.0), Layout::right_to_left(Align::Center), |ui| {
        ui.add_enabled_ui(!app.doing(|j| matches!(j, Job::Save(_))), |ui| {
            if ui.button("Undo").clicked() {
                app.edited = app.state.share.clone();
            }
            if theme::primary(ui, button).clicked() {
                app.job(Job::Save(app.changes()), "Saving");
            }
        });
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(Label::new(RichText::new(words).color(color)).wrap()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use Codec::*;

    #[test]
    fn formats_keep_their_order() {
        let mut c = vec![H264];
        for (what, want) in [(Av1, vec![Av1, H264]), (Hevc, vec![Av1, Hevc, H264]), (Av1, vec![Hevc, H264]), (Hevc, vec![H264])] {
            toggle(&mut c, what);
            assert_eq!(c, want);
        }
        let mut mine = vec![H264, Hevc];
        toggle(&mut mine, Av1);
        assert_eq!(mine, [Av1, H264, Hevc]);
        toggle(&mut mine, Av1);
        assert_eq!(mine, [H264, Hevc]);
    }
}
