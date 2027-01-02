//! A list whose lines come and go where they are, so that nothing around them jumps.

use crate::theme;
use eframe::egui::{Align, Layout, Rect, Sense, Ui, emath::easing, vec2};

/// How long a line takes to open or close, in seconds.
const TIME: f64 = 0.18;
const HEIGHT: f32 = theme::LINE;

struct Line<T> {
    id: String,
    item: T,
    /// `None`: it was there from the start.
    came: Option<f64>,
    went: Option<f64>,
}

pub struct List<T> {
    lines: Vec<Line<T>>,
    /// Before that, nothing is new.
    begun: bool,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self { lines: vec![], begun: false }
    }
}

impl<T> List<T> {
    /// What should be in it now. Lines that are gone stay in their place until they are closed.
    pub fn follow(&mut self, now: impl IntoIterator<Item = (String, T)>, time: f64) {
        let came = std::mem::replace(&mut self.begun, true).then_some(time);
        let old = std::mem::take(&mut self.lines);
        let known = |id: &str| old.iter().find(|l| l.id == *id && l.went.is_none());
        self.lines = now.into_iter().map(|(id, item)| Line { came: known(&id).map_or(came, |l| l.came), id, item, went: None }).collect();
        let mut before: Option<String> = None;
        for mut l in old {
            let id = l.id.clone();
            if !self.lines.iter().any(|n| n.id == id) {
                let went = *l.went.get_or_insert(time);
                if time - went >= TIME {
                    continue;
                }
                let at = before.and_then(|b| self.lines.iter().position(|n| n.id == b)).map_or(0, |i| i + 1);
                self.lines.insert(at, l);
            }
            before = Some(id);
        }
    }

    /// `empty` is what it says when nothing is in it.
    pub fn draw(&mut self, ui: &mut Ui, empty: impl FnOnce(&mut Ui), mut line: impl FnMut(&mut Ui, &T)) {
        let time = ui.input(|i| i.time);
        self.lines.retain(|l| l.went.is_none_or(|w| time - w < TIME));
        if self.lines.is_empty() {
            return fixed(ui, 1.0, 1.0, empty);
        }
        // The last one leaves its place to the words for nothing.
        let last = self.lines.iter().all(|l| l.went.is_some());
        for (i, l) in self.lines.iter().enumerate() {
            let part = |since: f64| easing::cubic_out(((time - since) / TIME).clamp(0.0, 1.0) as f32);
            let open = match (l.went, l.came) {
                (Some(t), _) => 1.0 - part(t),
                (_, Some(t)) => part(t),
                _ => 1.0,
            };
            if open < 1.0 {
                ui.ctx().request_repaint();
            }
            ui.push_id(&l.id, |ui| {
                fixed(ui, if last { 1.0 } else { open }, open, |ui| {
                    if i > 0 {
                        theme::rule_at_top(ui);
                    }
                    if l.went.is_some() {
                        ui.disable();
                    }
                    line(ui, &l.item);
                });
            });
        }
    }
}

/// A line of the usual height, of which only a part may be open.
fn fixed(ui: &mut Ui, open: f32, seen: f32, add: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT * open), Sense::hover());
    let whole = Rect::from_min_size(rect.min, vec2(rect.width(), HEIGHT));
    theme::within(ui, "line", whole, Layout::top_down(Align::Min), |ui| {
        if open < 1.0 {
            ui.shrink_clip_rect(rect);
        }
        ui.multiply_opacity(seen);
        add(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_close_where_they_were() {
        let mut l = List::default();
        let ids = |l: &List<()>| l.lines.iter().map(|l| format!("{}{}", l.id, if l.went.is_some() { "-" } else if l.came.is_some() { "+" } else { "" })).collect::<Vec<_>>().join(" ");
        let mut now = |all: &str, time: f64| {
            l.follow(all.split_whitespace().map(|s| (s.to_string(), ())), time);
            ids(&l)
        };
        assert_eq!(now("a b c", 1.0), "a b c");
        assert_eq!(now("a c", 2.0), "a b- c");
        assert_eq!(now("a c d", 2.1), "a b- c d+");
        assert_eq!(now("d", 2.15), "a- b- c- d+");
        assert_eq!(now("d", 2.2), "a- c- d+", "b has had its time");
        assert_eq!(now("d a", 2.25), "d+ a+ c-", "back before it was closed");
        assert_eq!(now("", 9.0), "d- a-");
        assert_eq!(now("", 10.0), "");
    }
}
