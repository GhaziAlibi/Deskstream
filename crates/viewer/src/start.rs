//! What the window shows while no machine is open: the machines of each server, and how to add one.

use crate::{
    ask::{LoginFirst, Question},
    link::reason,
    state::State,
};
use anyhow::Result;
use egui::{Align, Align2, CentralPanel, Context, Frame, Id, Key, Label, Layout, Margin, Modifiers, Panel, RichText, Role, ScrollArea, Sense, Spinner, Ui, WidgetInfo, pos2, vec2};
use look::{
    glyph::{self, Glyph},
    theme::{self, colors, strong},
};
use std::collections::VecDeque;
use wire::msg::HostEntry;

/// What the person wants.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open { url: String, name: String },
    /// An address alone or with a code, or a pairing link.
    Add { address: String, code: String },
    LogIn(String),
    Forget(String),
    /// Ask every server again.
    Look,
    /// Give up what goes on.
    Stop,
    Quit,
}

/// What came of it.
pub enum News {
    Listed(String, Result<Vec<HostEntry>>),
    Added(Result<(String, Vec<HostEntry>)>),
}

struct Machine {
    name: String,
    /// `None`: the server does not say.
    online: Option<bool>,
}

struct Server {
    url: String,
    machines: Vec<Machine>,
    /// It was asked at least once.
    known: bool,
    trouble: Option<String>,
    login: bool,
}

enum Dialog {
    Add,
    Forget(String),
}

#[derive(Default)]
pub struct Start {
    servers: Vec<Server>,
    address: String,
    code: String,
    dialog: Option<Dialog>,
    trouble: Option<String>,
    /// A server is being added, or logged in to.
    pub busy: bool,
}

/// An address as people know it.
fn short(url: &str) -> &str {
    url.strip_prefix("https://").unwrap_or(url)
}

impl Start {
    /// Takes over which servers are remembered, and the machines that were opened there.
    pub fn follow(&mut self, state: &State) {
        let mut old = std::mem::take(&mut self.servers);
        self.servers = state.servers.iter().map(|(url, s)| {
            let mut now = match old.iter().position(|o| o.url == *url) {
                Some(i) => old.swap_remove(i),
                None => Server { url: url.clone(), machines: vec![], known: false, trouble: None, login: false },
            };
            for name in s.machines.keys() {
                if !now.machines.iter().any(|m| m.name == *name) {
                    now.machines.push(Machine { name: name.clone(), online: None });
                }
            }
            now
        }).collect();
    }

    fn listed(&mut self, url: &str, all: Vec<HostEntry>) {
        let Some(s) = self.servers.iter_mut().find(|s| s.url == url) else { return };
        // Those it does not name were opened with a link, or are no longer there.
        let rest: Vec<_> = s.machines.drain(..).filter(|m| !all.iter().any(|h| h.name == m.name)).map(|m| Machine { online: None, ..m }).collect();
        s.machines = all.into_iter().map(|h| Machine { name: h.name, online: Some(h.online) }).chain(rest).collect();
        s.machines.sort_by(|a, b| (a.online != Some(true), &a.name).cmp(&(b.online != Some(true), &b.name)));
        (s.known, s.trouble, s.login) = (true, None, false);
    }

    /// After `follow`, as the server may be new.
    pub fn news(&mut self, n: News) {
        match n {
            News::Listed(url, Ok(all)) => self.listed(&url, all),
            News::Listed(url, Err(e)) => {
                let Some(s) = self.servers.iter_mut().find(|s| s.url == url) else { return };
                s.machines.iter_mut().for_each(|m| m.online = None);
                s.known = true;
                s.login = e.is::<LoginFirst>();
                s.trouble = (!s.login).then(|| net::plain(&e));
            }
            News::Added(r) => {
                self.busy = false;
                match r {
                    Ok((url, all)) => {
                        self.listed(&url, all);
                        self.opened();
                    }
                    Err(e) => self.trouble = reason(&e),
                }
            }
        }
    }

    /// What was typed has done its work.
    pub fn opened(&mut self) {
        (self.dialog, self.trouble) = (None, None);
        (self.address, self.code) = Default::default();
    }

    /// What went wrong before is no longer of interest.
    pub fn calm(&mut self) {
        self.trouble = None;
    }

    pub fn fail(&mut self, why: String) {
        self.trouble = Some(why);
    }

    /// Shows the fields with this in them.
    pub fn add(&mut self, address: String, code: String) {
        (self.address, self.code, self.trouble) = (address, code, None);
        self.dialog = Some(Dialog::Add);
    }

    fn new_one(&mut self) {
        let only = if let [s] = &self.servers[..] { short(&s.url).into() } else { String::new() };
        self.add(only, String::new());
    }

    /// `opening`: the machine that is being opened.
    pub fn draw(&mut self, ui: &mut Ui, opening: Option<&str>, acts: &mut Vec<Act>) {
        let (c, ctx) = (colors(ui), ui.ctx().clone());
        let quiet = self.dialog.is_none() && opening.is_none() && !self.busy;
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::W) || i.consume_key(Modifiers::COMMAND, Key::Q) {
                acts.push(Act::Quit);
            }
            if quiet && i.consume_key(Modifiers::NONE, Key::F5) {
                acts.push(Act::Look);
            }
        });
        let first = self.servers.is_empty();
        let side = ((ui.available_width() - 48.0 - theme::PAGE) / 2.0).max(0.0).floor();
        Panel::top("title").exact_size(60.0).show_separator_line(false).frame(Frame::new().fill(c.bg).inner_margin(Margin::symmetric(24, 0))).show(ui, |ui| {
            let rect = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
            theme::within(ui, "title", rect, Layout::right_to_left(Align::Center), |ui| {
                if !first {
                    if theme::primary(ui, "Add computer").clicked() {
                        self.new_one();
                    }
                    if theme::sign(ui, Glyph::Again, "Look again", false).clicked() {
                        acts.push(Act::Look);
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(34.0, 29.0), Sense::hover());
                    glyph::screen(ui.painter(), rect, 1.0, false);
                    ui.add_space(4.0);
                    ui.label(RichText::new(if first { "Deskstream Viewer" } else { "Your computers" }).heading());
                });
            });
        });
        let page = CentralPanel::no_frame().frame(Frame::new().fill(c.bg)).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                Frame::new().inner_margin(Margin { left: 24, right: 24, top: 4, bottom: 24 }).show(ui, |ui| {
                    let width = ui.available_width().min(theme::PAGE);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(side);
                        ui.vertical(|ui| {
                            ui.set_width(width);
                            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                            if first {
                                theme::group(ui, |ui| theme::block(ui, |ui| {
                                    ui.label(strong("See and use a computer that is shared with Deskstream").size(15.0));
                                    self.form(ui, false, acts);
                                }));
                            } else {
                                self.servers(ui, acts);
                            }
                        });
                    });
                });
            });
        }).response.rect;
        match &self.dialog {
            Some(Dialog::Add) if !first => {
                let (no, left) = theme::dialog(&ctx, "add", "Add a computer", 440.0, |ui| self.form(ui, true, acts));
                if no || left && opening.is_none() {
                    if self.busy {
                        acts.push(Act::Stop);
                    }
                    self.opened();
                }
            }
            Some(Dialog::Forget(url)) => {
                let url = url.clone();
                let text = format!("This forgets the login for {} and the computers that were opened there. To see them again, log in or pair with them once more.", short(&url));
                let ((yes, no), left) = theme::dialog(&ctx, "forget", "Forget this server?", 400.0, |ui| {
                    ui.label(text);
                    theme::buttons(ui, |ui| {
                        let no = ui.button("Cancel");
                        // Enter must not do it by accident.
                        if ui.memory(|m| m.focused().is_none()) {
                            no.request_focus();
                        }
                        (theme::danger(ui, "Forget").clicked(), no.clicked())
                    })
                });
                if yes {
                    acts.push(Act::Forget(url));
                }
                if yes || no || left {
                    self.dialog = None;
                }
            }
            _ => self.notice(&ctx, page),
        }
        if let Some(name) = opening {
            let (no, left) = theme::dialog(&ctx, "opening", &format!("Connecting to {name}"), 340.0, |ui| {
                ui.horizontal(|ui| {
                    ui.add(Spinner::new().size(18.0).color(c.accent));
                    theme::small(ui, "This takes a moment.");
                });
                theme::buttons(ui, |ui| ui.button("Cancel").clicked())
            });
            if no || left {
                acts.push(Act::Stop);
            }
        }
    }

    /// The fields to add a computer or a server. Whether the person does not want to after all.
    fn form(&mut self, ui: &mut Ui, can_leave: bool, acts: &mut Vec<Act>) -> bool {
        let (link, busy) = (self.address.contains("#pair="), self.busy);
        let (mut go, mut no) = (false, false);
        ui.add_enabled_ui(!busy, |ui| {
            let r = theme::field(ui, "Address of your server, or a pairing link", &mut self.address, "203.0.113.5", false);
            theme::begin(ui, &r);
            go |= theme::entered(ui, &r);
            if !link {
                let r = theme::field(ui, "Pairing code", &mut self.code, "ABCD-EFGH", false);
                go |= theme::entered(ui, &r);
                theme::small(ui, "For a code, click Pair a browser in Deskstream on the computer you want to see, or run there: deskstream pair");
                theme::small(ui, "Leave it empty where a login is enough, or to see computers that this one was paired with before.");
            }
        });
        if let Some(t) = &self.trouble {
            theme::wrong(ui, t);
        }
        let ready = !self.address.trim().is_empty() && !busy;
        theme::buttons(ui, |ui| {
            go |= ui.add_enabled_ui(ready, |ui| theme::primary(ui, if link || !self.code.trim().is_empty() { "Connect" } else { "Continue" }).clicked()).inner;
            if can_leave || busy {
                no = ui.button("Cancel").clicked();
            }
            if busy {
                ui.add(Spinner::new().size(16.0).color(colors(ui).dim));
            }
        });
        if go && ready {
            self.trouble = None;
            acts.push(Act::Add { address: self.address.trim().into(), code: if link { String::new() } else { self.code.trim().into() } });
        }
        if no && !can_leave {
            acts.push(Act::Stop);
        }
        no
    }

    fn servers(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let c = colors(ui);
        for s in &self.servers {
            ui.push_id(&s.url, |ui| {
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 30.0), Layout::right_to_left(Align::Center), |ui| {
                    if theme::sign(ui, Glyph::Bin, &format!("Forget {}", short(&s.url)), true).clicked() {
                        self.dialog = Some(Dialog::Forget(s.url.clone()));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(strong(short(&s.url))).truncate());
                        if !s.known {
                            ui.add(Spinner::new().size(13.0).color(c.dim));
                        }
                    });
                });
                theme::group(ui, |ui| {
                    for (i, m) in s.machines.iter().enumerate() {
                        if i > 0 {
                            theme::rule(ui);
                        }
                        if machine(ui, m) {
                            acts.push(Act::Open { url: s.url.clone(), name: m.name.clone() });
                        }
                    }
                    if !s.machines.is_empty() && (s.login || s.trouble.is_some()) {
                        theme::rule(ui);
                    }
                    if s.login {
                        theme::Row::new("This server has a login").more("Log in to see all computers").glyph(Glyph::Lock).show(ui, |ui| {
                            if theme::primary(ui, "Log in").clicked() {
                                acts.push(Act::LogIn(s.url.clone()));
                            }
                        });
                    } else if let Some(t) = &s.trouble {
                        theme::block(ui, |ui| theme::wrong(ui, t));
                    } else if s.machines.is_empty() {
                        theme::block(ui, |ui| theme::small(ui, if s.known { "There is no computer for you here yet. Click Add computer and type its pairing code." } else { "Asking the server\u{2026}" }));
                    }
                });
            });
            ui.add_space(8.0);
        }
    }

    /// What went wrong, over the page.
    fn notice(&mut self, ctx: &Context, page: egui::Rect) {
        // The first page shows it in its fields.
        let Some(t) = self.trouble.clone().filter(|_| !self.servers.is_empty()) else { return };
        let mut close = false;
        egui::Area::new(Id::unique("notice")).order(egui::Order::Foreground).pivot(Align2::CENTER_BOTTOM).fixed_pos(page.center_bottom() - vec2(0.0, 16.0)).show(ctx, |ui| {
            let c = colors(ui);
            Frame::new().fill(c.over).stroke(egui::Stroke::new(1.0, c.edge)).corner_radius(9).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                let width = (page.width() - 48.0).min(560.0) - 80.0;
                let words = ui.painter().layout(t.clone(), egui::TextStyle::Body.resolve(ui.style()), c.fg, width).size();
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    glyph::draw(ui.painter(), Glyph::Alert, rect.center(), 18.0, c.bad);
                    ui.allocate_ui(words, |ui| ui.add(Label::new(&t).selectable(true).wrap()));
                    close = theme::sign(ui, Glyph::Close, "Close", false).clicked();
                });
            });
        });
        if close {
            self.trouble = None;
        }
    }
}

/// A line that opens a machine, wherever it is clicked.
fn machine(ui: &mut Ui, m: &Machine) -> bool {
    let c = colors(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), theme::LINE), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("Open {}", m.name)));
    let hot = r.hovered() || r.has_focus();
    let back = rect.expand2(vec2(8.0, -4.0));
    if hot {
        ui.painter().rect_filled(back, 7.0, if r.is_pointer_button_down_on() { c.down } else { c.over });
    }
    let on = m.online == Some(true);
    glyph::draw(ui.painter(), Glyph::Screen, pos2(rect.left() + 10.0, rect.center().y), 20.0, if on { c.accent } else { c.dim });
    let words = rect.with_min_x(rect.left() + 32.0).with_max_x(rect.right() - 60.0).shrink2(vec2(0.0, 9.0));
    theme::within(ui, "words", words, Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add(Label::new(&m.name).truncate());
        theme::small(ui, match m.online {
            Some(true) => "Online",
            Some(false) => "Offline",
            None => "Opened before",
        });
    });
    if hot {
        ui.painter().text(pos2(rect.right(), rect.center().y), Align2::RIGHT_CENTER, "Open", egui::TextStyle::Body.resolve(ui.style()), c.accent);
    }
    theme::ring(ui, &r, back, 7.0);
    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Questions that came up, one after the other.
#[derive(Default)]
pub struct Questions {
    open: VecDeque<Question>,
    typed: (String, String),
}

impl Questions {
    pub fn push(&mut self, q: Question) {
        self.open.push_back(q);
    }

    pub fn any(&self) -> bool {
        !self.open.is_empty()
    }

    /// Forgets those nobody waits for any more. Whether there were some.
    pub fn tidy(&mut self) -> bool {
        let before = self.open.len();
        if self.open.front().is_some_and(Question::gone) {
            self.typed = Default::default();
        }
        self.open.retain(|q| !q.gone());
        before != self.open.len()
    }

    pub fn draw(&mut self, ctx: &Context) {
        let Some(q) = self.open.front() else { return };
        let (one, two) = (&mut self.typed.0, &mut self.typed.1);
        let ((yes, no), left) = match q {
            Question::Trust { server, key, .. } => theme::dialog(ctx, "trust", "Is this your server?", 440.0, |ui| {
                ui.label(format!("{} made its own certificate, so nobody else vouches for it. This is its key:", short(server)));
                ui.add(Label::new(RichText::new(key).monospace()).selectable(true).wrap());
                theme::small(ui, "It should be the server_key that the server prints when it starts.");
                answers(ui, "Trust it", true, false)
            }),
            Question::Login { server, wrong, .. } => theme::dialog(ctx, "login", &format!("Log in to {}", short(server)), 380.0, |ui| {
                let r = theme::field(ui, "User", one, "", false);
                theme::begin(ui, &r);
                let on = theme::entered(ui, &r);
                let r = theme::field(ui, "Password", two, "", true);
                if on {
                    r.request_focus();
                }
                if *wrong {
                    theme::wrong(ui, "The user or the password is wrong.");
                }
                let ready = !one.is_empty() && !two.is_empty();
                answers(ui, "Log in", ready, theme::entered(ui, &r))
            }),
            Question::Pin { machine, left, .. } => theme::dialog(ctx, "pin", &format!("PIN of {machine}"), 340.0, |ui| {
                let r = theme::field(ui, "PIN", one, "", true);
                theme::begin(ui, &r);
                if let Some(n) = left {
                    theme::wrong(ui, format!("That was not the PIN. Tries left: {n}"));
                }
                answers(ui, "Unlock", !one.is_empty(), theme::entered(ui, &r))
            }),
        };
        if yes || no || left {
            let (one, two) = std::mem::take(&mut self.typed);
            match self.open.pop_front() {
                Some(Question::Trust { answer, .. }) if yes => drop(answer.send(())),
                Some(Question::Login { answer, .. }) if yes => drop(answer.send((one.trim().into(), two))),
                Some(Question::Pin { answer, .. }) if yes => drop(answer.send(one)),
                // Whoever asked hears that nobody will answer.
                _ => {}
            }
            ctx.request_repaint();
        }
    }
}

/// The two ways out of a question.
fn answers(ui: &mut Ui, yes: &str, ready: bool, entered: bool) -> (bool, bool) {
    theme::buttons(ui, |ui| {
        let yes = ui.add_enabled_ui(ready, |ui| theme::primary(ui, yes).clicked()).inner;
        (yes || entered && ready, ui.button("Cancel").clicked())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Stopped;
    use egui_kittest::{Harness, kittest::Queryable};
    use tokio::sync::oneshot;

    #[derive(Default)]
    struct All {
        start: Start,
        questions: Questions,
        opening: Option<String>,
        acts: Vec<Act>,
    }

    fn window(all: All) -> Harness<'static, All> {
        let mut w = Harness::builder().with_size(vec2(900.0, 600.0)).build_ui_state(|ui, a: &mut All| {
            theme::set(ui.ctx(), false);
            a.start.draw(ui, a.opening.as_deref(), &mut a.acts);
            a.questions.draw(ui.ctx());
        }, all);
        w.run_steps(4);
        w
    }

    fn state(servers: &[(&str, &[&str])]) -> State {
        let mut s = State::load(std::env::temp_dir().join("deskstream-view-none")).unwrap();
        for (url, machines) in servers {
            let one = s.servers.entry(url.to_string()).or_default();
            one.machines = machines.iter().map(|m| (m.to_string(), String::new())).collect();
        }
        s
    }

    fn host(name: &str, online: bool) -> HostEntry {
        serde_json::from_value(serde_json::json!({ "name": name, "key": "", "online": online })).unwrap()
    }

    fn click(w: &mut Harness<'static, All>, name: &str) {
        w.get_by_role_and_label(Role::Button, name).click();
        w.run_steps(4);
    }

    #[test]
    fn the_first_computer_is_added() {
        let mut w = window(All::default());
        // The address has the keyboard already, and Tab goes on to the code.
        w.event(egui::Event::Text("h.example".into()));
        w.run_steps(2);
        w.key_press(Key::Tab);
        w.run_steps(2);
        w.event(egui::Event::Text("ab2c-d3ef ".into()));
        w.run_steps(2);
        w.key_press(Key::Enter);
        w.run_steps(4);
        assert_eq!(w.state().acts, [Act::Add { address: "h.example".into(), code: "ab2c-d3ef".into() }]);
        // It did not work.
        w.state_mut().start.fail("this code is not valid".into());
        w.run_steps(2);
        w.get_by_label("this code is not valid");
        // A link needs no code.
        let mut w = window(All::default());
        w.event(egui::Event::Text("https://h/#pair=x".into()));
        w.run_steps(2);
        assert!(w.query_by_label("Pairing code").is_none());
        click(&mut w, "Connect");
        assert_eq!(w.state().acts, [Act::Add { address: "https://h/#pair=x".into(), code: String::new() }]);
    }

    #[test]
    fn machines_are_listed_and_opened() {
        let (a, b) = ("https://a:8443", "https://b");
        let mut all = All::default();
        let s = state(&[(a, &["old"]), (b, &[])]);
        all.start.follow(&s);
        all.start.news(News::Listed(a.into(), Ok(vec![host("off", false), host("desk", true)])));
        all.start.news(News::Listed(b.into(), Err(LoginFirst.into())));
        let mut w = window(all);
        let names: Vec<_> = w.state().start.servers[0].machines.iter().map(|m| (m.name.clone(), m.online)).collect();
        assert_eq!(names, [("desk".into(), Some(true)), ("off".into(), Some(false)), ("old".into(), None)]);
        click(&mut w, "Open desk");
        click(&mut w, "Log in");
        assert_eq!(w.state().acts, [Act::Open { url: a.into(), name: "desk".into() }, Act::LogIn(b.into())]);
        // The server is away: what was opened before is still there, and why.
        w.state_mut().start.news(News::Listed(a.into(), Err(anyhow::anyhow!("no way there"))));
        w.run_steps(2);
        w.get_by_label_contains("no way there");
        w.get_by_role_and_label(Role::Button, "Open old");
        // Forgetting asks first.
        w.state_mut().acts.clear();
        click(&mut w, "Forget a:8443");
        assert!(w.state().acts.is_empty());
        click(&mut w, "Cancel");
        assert!(w.state().acts.is_empty());
        click(&mut w, "Forget a:8443");
        click(&mut w, "Forget");
        assert_eq!(w.state().acts, [Act::Forget(a.into())]);
        w.state_mut().start.follow(&state(&[(b, &[])]));
        w.run_steps(2);
        assert!(w.query_by_label("a:8443").is_none());
    }

    #[test]
    fn opening_can_be_given_up() {
        let mut all = All { opening: Some("desk".into()), ..Default::default() };
        all.start.follow(&state(&[("https://a", &["desk"])]));
        let mut w = window(all);
        w.get_by_label("Connecting to desk");
        w.key_press(Key::Escape);
        w.run_steps(2);
        assert_eq!(w.state().acts, [Act::Stop]);
    }

    #[test]
    fn giving_up_adding_says_nothing() {
        let mut all = All::default();
        all.start.follow(&state(&[("https://a", &[])]));
        all.start.busy = true;
        all.start.news(News::Added(Err(Stopped.into())));
        assert!(!all.start.busy && all.start.trouble.is_none());
    }

    #[test]
    fn questions_are_answered() {
        let (answer, mut trusted) = oneshot::channel();
        let (login, mut logged_in) = oneshot::channel();
        let (pin, mut unlocked) = oneshot::channel();
        let (gone, given_up) = oneshot::channel();
        let mut all = All::default();
        all.questions.push(Question::Pin { machine: "gone".into(), left: None, answer: gone });
        all.questions.push(Question::Trust { server: "https://h".into(), key: "KEY".into(), answer });
        all.questions.push(Question::Login { server: "https://h".into(), wrong: true, answer: login });
        all.questions.push(Question::Pin { machine: "desk".into(), left: Some(3), answer: pin });
        drop(given_up);
        assert!(all.questions.tidy() && !all.questions.tidy());
        let mut w = window(all);
        w.get_by_label("KEY");
        // Enter alone must not trust anybody.
        w.key_press(Key::Enter);
        w.run_steps(2);
        assert!(trusted.try_recv().is_err() && w.state().questions.open.len() == 3);
        click(&mut w, "Trust it");
        assert!(trusted.try_recv().is_ok());
        w.get_by_label("The user or the password is wrong.");
        for t in ["me", "secret"] {
            w.event(egui::Event::Text(t.into()));
            w.run_steps(2);
            w.key_press(Key::Enter);
            w.run_steps(4);
        }
        assert_eq!(logged_in.try_recv().unwrap(), ("me".to_string(), "secret".to_string()));
        w.get_by_label_contains("Tries left: 3");
        // Nothing of the login is left in the field.
        w.event(egui::Event::Text("4829".into()));
        w.run_steps(2);
        w.key_press(Key::Enter);
        w.run_steps(4);
        assert_eq!(unlocked.try_recv().unwrap(), "4829");
        assert!(!w.state().questions.any());
    }

    #[test]
    fn a_login_can_be_typed_without_a_pause() {
        let (answer, mut login) = oneshot::channel();
        let mut all = All::default();
        all.questions.push(Question::Login { server: "https://h".into(), wrong: false, answer });
        let mut w = window(all);
        w.event(egui::Event::Text("me".into()));
        w.key_press(Key::Tab);
        w.run_steps(1);
        w.event(egui::Event::Text("secret".into()));
        w.key_press(Key::Enter);
        w.run_steps(1);
        assert_eq!(login.try_recv().unwrap(), ("me".to_string(), "secret".to_string()));
    }

    #[test]
    fn cancelling_a_question_is_an_answer() {
        let (answer, mut pin) = oneshot::channel::<String>();
        let mut all = All::default();
        all.questions.push(Question::Pin { machine: "desk".into(), left: None, answer });
        let mut w = window(all);
        click(&mut w, "Cancel");
        assert_eq!(pin.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }
}
