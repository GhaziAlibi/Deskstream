//! The window: what it knows, and what goes on around the pages.

use crate::{SHOW, command::{Question, Running}, jobs::{self, Done, Job, News, Pairing}, pages, theme::{self, colors, strong}, watch::Watch};
use client::{config::Share, join, say::Offer, status::State};
use eframe::egui::{self, Align, CentralPanel, Context, Frame, Layout, Margin, Panel, RichText, ScrollArea, Sense, Ui, vec2};
use std::{path::PathBuf, sync::{Arc, Mutex, mpsc}, time::{Duration, Instant}};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Sharing,
    Browsers,
    Servers,
    Settings,
    More,
}

const PAGES: [(Page, &str); 5] =
    [(Page::Sharing, "Sharing"), (Page::Browsers, "Browsers"), (Page::Servers, "Servers"), (Page::Settings, "Settings"), (Page::More, "More")];

pub struct Notice {
    pub text: String,
    pub bad: bool,
}

/// A pairing code on show.
pub struct Offered {
    pub offer: Offer,
    pub until: Instant,
    /// What came of it.
    pub end: Option<String>,
    _waits: Pairing,
}

/// What is typed into the fields.
#[derive(Default)]
pub struct Typed {
    pub address: String,
    pub code: String,
    pub pin: String,
    pub again: String,
    pub special: String,
    pub answer: String,
    /// From `deskstream-server enroll`, with the key of the server.
    pub enroll: String,
    pub key: String,
    /// Another machine to open.
    pub machine: String,
    pub user: String,
    pub password: String,
    pub password_again: String,
}

pub struct App {
    pub path: PathBuf,
    pub page: Page,
    pub state: State,
    /// The settings as they are being edited.
    pub edited: Share,
    pub typed: Typed,
    pub notice: Option<Notice>,
    pub offered: Option<Offered>,
    pub invite: Option<String>,
    pub log: Option<String>,
    /// The login for a server, to put in its config.
    pub login: Option<String>,
    /// The server to pair a browser with, of several.
    pub pair_at: Option<String>,
    /// The server that another machine is on.
    pub view_at: Option<String>,
    /// How long to measure each format, in seconds.
    pub seconds: u32,
    pub ask: Option<(join::Ask, mpsc::Sender<String>)>,
    pub running: Option<Running>,
    /// What is being done, in words.
    pub busy: Option<&'static str>,
    pub ctx: Context,
    jobs: mpsc::Sender<Job>,
    news: mpsc::Receiver<News>,
    watch: Watch,
    show: Arc<Mutex<Option<String>>>,
}

/// How often to see whether another copy wants this window shown.
const EVERY: Duration = Duration::from_millis(700);

impl App {
    pub fn new(path: PathBuf, notice: Option<String>, ctx: &Context) -> Self {
        let (tx, news) = mpsc::channel();
        let c = ctx.clone();
        let jobs = jobs::spawn(path.clone(), move |n| {
            let _ = tx.send(n);
            c.request_repaint();
        });
        let c = ctx.clone();
        let watch = Watch::new(path.clone(), move || c.request_repaint());
        let state = watch.now();
        let show = Arc::new(Mutex::new(None));
        let (asked, w, c) = (path.with_file_name(SHOW), Arc::downgrade(&show), ctx.clone());
        std::thread::spawn(move || {
            while let Some(w) = w.upgrade() {
                if let Ok(text) = std::fs::read_to_string(&asked) {
                    let _ = std::fs::remove_file(&asked);
                    *w.lock().unwrap() = Some(text);
                    c.request_repaint();
                }
                drop(w);
                std::thread::sleep(EVERY);
            }
        });
        let mut app = Self {
            path,
            page: Page::Sharing,
            edited: state.share.clone(),
            state,
            typed: Typed::default(),
            notice: None,
            offered: None,
            invite: None,
            log: None,
            login: None,
            pair_at: None,
            view_at: None,
            seconds: 10,
            ask: None,
            running: None,
            busy: None,
            ctx: ctx.clone(),
            jobs,
            news,
            watch,
            show,
        };
        if let Some(n) = notice {
            app.fail(n);
        }
        app
    }

    pub fn fail(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { text: text.into(), bad: true });
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { text: text.into(), bad: false });
    }

    /// `words` say what goes on until it is done.
    pub fn job(&mut self, job: Job, words: &'static str) {
        self.notice = None;
        self.busy = Some(words);
        let _ = self.jobs.send(job);
    }

    pub fn open(&mut self, url: &str) {
        if let Err(e) = client::open_browser(url) {
            self.fail(format!("{e:#}"));
        }
    }

    pub fn changes(&self) -> Vec<(&'static str, String)> {
        self.state.share.changes(&self.edited)
    }

    fn news(&mut self) {
        while let Ok(n) = self.news.try_recv() {
            match n {
                News::Code(ask, tx) => {
                    self.typed.code.clear();
                    if ask.wrong.is_none() {
                        self.open(&ask.page.clone());
                    }
                    self.ask = Some((ask, tx));
                }
                News::Done(r) => {
                    (self.busy, self.ask) = (None, None);
                    self.watch.look();
                    match r {
                        Ok(d) => self.done(d),
                        Err(e) => self.fail(format!("{e:#}")),
                    }
                }
                News::Paired { code, end } => {
                    if let Some(o) = self.offered.as_mut().filter(|o| o.offer.code == code) {
                        o.end = Some(end);
                    }
                    self.watch.look();
                }
            }
        }
        let now = self.watch.now();
        if now != self.state {
            self.state.share.follow(&now.share, &mut self.edited);
            if !now.guests {
                self.invite = None;
            }
            self.state = now;
        }
        if self.offered.as_ref().is_some_and(|o| o.end.is_none()) {
            // The time that is left.
            self.ctx.request_repaint_after(Duration::from_secs(1));
        }
        if let Some(text) = self.show.lock().unwrap().take() {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if !text.is_empty() {
                self.notice = Some(Notice { text, bad: true });
            }
        }
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Nothing => {
                (self.typed.pin, self.typed.again) = Default::default();
            }
            Done::Joined(j) => {
                (self.typed.address, self.typed.enroll, self.typed.key) = Default::default();
                let page = j.page;
                let mut text = format!("This computer is on {page} as {}, and its screen is shared.", j.name);
                if j.login_opens {
                    text += " To watch, open that page on another device and log in.";
                } else if j.new {
                    // No browser knows this server yet.
                    self.page = Page::Browsers;
                    self.pair_at = None;
                    self.job(Job::Offer(None), "Making a code");
                }
                if j.own {
                    text += " The browser warns about the certificate, because the server made its own: choose Advanced, then Proceed.";
                }
                self.say(text);
            }
            Done::Offer(offer, waits) => {
                let until = Instant::now() + Duration::from_secs(offer.seconds);
                self.offered = Some(Offered { offer, until, end: None, _waits: waits });
            }
            Done::Login(text) => {
                (self.typed.password, self.typed.password_again) = Default::default();
                self.login = Some(text);
            }
            Done::Invite(link) => self.invite = Some(link),
            Done::Log(text) => self.log = Some(if text.trim().is_empty() { "There is nothing yet.".into() } else { text }),
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        self.news();
        let c = colors(ui);
        Panel::left("pages").resizable(false).exact_size(168.0).show_separator_line(false)
            .frame(Frame::new().fill(c.bg).inner_margin(Margin { left: 14, right: 6, top: 18, bottom: 14 }))
            .show(ui, |ui| self.menu(ui));
        if self.page == Page::Settings && self.running.is_none() && self.state.joined && !self.changes().is_empty() {
            Panel::bottom("save").show_separator_line(false).frame(Frame::new().fill(c.card).inner_margin(Margin::symmetric(20, 12))).show(ui, |ui| pages::settings::save(self, ui));
        }
        CentralPanel::no_frame().frame(Frame::new().fill(c.bg).inner_margin(Margin { left: 14, right: 0, top: 14, bottom: 0 })).show(ui, |ui| {
            ScrollArea::vertical().id_salt(self.page as u8).auto_shrink(false).show(ui, |ui| {
                Frame::new().inner_margin(Margin { left: 0, right: 20, top: 0, bottom: 20 }).show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(680.0));
                    self.above(ui);
                    if self.running.is_some() {
                        return self.command(ui);
                    }
                    match self.page {
                        Page::Sharing => pages::sharing::draw(self, ui),
                        Page::Browsers => pages::browsers::draw(self, ui),
                        Page::Servers => pages::servers::draw(self, ui),
                        Page::Settings => pages::settings::draw(self, ui),
                        Page::More => pages::more::draw(self, ui),
                    }
                });
            });
        });
    }

    fn menu(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
            logo(ui, rect);
            ui.label(strong("Deskstream").size(16.0));
        });
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        let c = colors(ui);
        for (page, name) in PAGES {
            let here = self.page == page;
            let text = if here { strong(name).color(c.accent) } else { RichText::new(name) };
            let b = egui::Button::new(text).fill(if here { c.card } else { c.bg }).stroke(egui::Stroke::NONE).right_text("").min_size(vec2(ui.available_width(), 34.0));
            let r = ui.add(b);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), here, name));
            if r.clicked() {
                self.page = page;
                (self.log, self.login, self.notice) = (None, None, None);
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let words = self.state.words();
            theme::small(ui, words);
        });
    }

    /// What concerns every page: what goes on, what went wrong, and questions.
    fn above(&mut self, ui: &mut Ui) {
        if let Some(words) = self.busy.filter(|_| self.ask.is_none()) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{words}…"));
            });
        }
        let mut close = false;
        if let Some(n) = &self.notice {
            theme::card(ui, |ui| {
                let color = if n.bad { colors(ui).bad } else { colors(ui).fg };
                ui.label(RichText::new(&n.text).color(color));
                close = ui.button("Close").clicked();
            });
        }
        if close {
            self.notice = None;
        }
        if self.ask.is_some() {
            self.code(ui);
        }
        if let Some(p) = &self.state.problem {
            let text = p.clone();
            theme::card(ui, |ui| ui.label(RichText::new(text).color(colors(ui).bad)));
        }
    }

    fn code(&mut self, ui: &mut Ui) {
        let Some((ask, _)) = &self.ask else { return };
        let (page, own, wrong) = (ask.page.clone(), ask.own, ask.wrong.clone());
        theme::card(ui, |ui| {
            ui.label(strong("This computer is new to that server"));
            ui.label("Log in on this page, on any device, to get a code:");
            if ui.link(&page).clicked() {
                self.open(&page);
            }
            if own {
                theme::small(ui, "The browser warns about the certificate, because the server made its own: choose Advanced, then Proceed.");
            }
            if let Some(w) = wrong {
                ui.label(RichText::new(w).color(colors(ui).bad));
            }
            let r = theme::field(ui, "Code", &mut self.typed.code, "ABCD-EFGH-JKLM", false);
            ui.horizontal(|ui| {
                let ready = !self.typed.code.trim().is_empty();
                let go = ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Join").clicked()).inner || ready && theme::entered(ui, &r);
                let stop = ui.button("Cancel").clicked();
                if go && let Some((_, tx)) = self.ask.take() {
                    let _ = tx.send(self.typed.code.trim().to_string());
                }
                if stop {
                    self.ask = None;
                }
            });
        });
    }

    /// A command that runs, in place of the page.
    fn command(&mut self, ui: &mut Ui) {
        let Some(r) = &mut self.running else { return };
        theme::title(ui, r.title);
        let end = r.end();
        let text = r.text();
        theme::card(ui, |ui| {
            if text.is_empty() {
                ui.spinner();
            }
            ui.add(egui::Label::new(RichText::new(text.trim_end()).monospace()).selectable(true).wrap());
        });
        if let Some(q) = r.asks() {
            let (name, secret) = match q {
                Question::Pin => ("New PIN, at least 6 characters", true),
                Question::Code => ("Code", false),
            };
            let f = theme::field(ui, name, &mut self.typed.answer, "", secret);
            let enough = self.typed.answer.trim().chars().count() >= if secret { 6 } else { 1 };
            if ui.add_enabled_ui(enough, |ui| theme::primary(ui, "Continue").clicked()).inner || enough && theme::entered(ui, &f) {
                r.answer(&std::mem::take(&mut self.typed.answer));
            }
        }
        let mut close = false;
        match end {
            None => {
                if ui.button("Cancel").clicked() {
                    r.cancel();
                }
            }
            Some(ok) => {
                if !ok {
                    ui.label(RichText::new("That did not work.").color(colors(ui).bad));
                }
                close = theme::primary(ui, "Back").clicked();
            }
        }
        if close {
            self.running = None;
            self.typed.answer.clear();
        }
    }
}

/// The same shape as the icon.
pub fn logo(ui: &Ui, rect: egui::Rect) {
    let u = rect.width() / 24.0;
    let at = |x: f32, y: f32| rect.min + vec2(x * u, y * u);
    let p = ui.painter();
    p.rect_filled(egui::Rect::from_min_max(at(1.0, 3.0), at(23.0, 21.0)), 4.0 * u, egui::Color32::from_rgb(0x0d, 0x6a, 0x5c));
    p.add(egui::Shape::convex_polygon(vec![at(10.0, 8.5), at(15.5, 12.0), at(10.0, 15.5)], egui::Color32::WHITE, egui::Stroke::NONE));
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui);
    }
}
