//! The window: what it knows, and what goes on around the pages.

use crate::{QUIT, SHOW, command::{self, Question, Running}, glyph::{self, Glyph}, jobs::{self, Done, Job, News, Pairing}, list::List, pages, theme::{self, colors, strong}, watch::Watch};
use client::{config::Share, join, say::Offer, status::{Paired, State}, watching::Watcher};
use eframe::egui::{self, Align, Align2, CentralPanel, Color32, Context, Frame, Key, Label, Layout, Margin, Modifiers, Panel, RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2};
use std::{collections::VecDeque, path::PathBuf, sync::{Arc, Mutex, mpsc}, time::{Duration, Instant}};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Sharing,
    Servers,
    Settings,
    More,
}

const PAGES: [(Page, &str, Glyph, Key); 4] = [
    (Page::Sharing, "Sharing", Glyph::Screen, Key::Num1),
    (Page::Servers, "Servers", Glyph::Server, Key::Num2),
    (Page::Settings, "Settings", Glyph::Sliders, Key::Num3),
    (Page::More, "More", Glyph::Tools, Key::Num4),
];

pub struct Notice {
    pub text: String,
    pub bad: bool,
    /// When it goes by itself.
    pub until: Option<Instant>,
}

/// What is asked in a window over this one.
pub enum Dialog {
    Sure(Sure),
    Pin,
    Join,
    Login,
    LoginScreen,
    Log,
}

/// Asked before what cannot be undone.
pub struct Sure {
    pub title: String,
    pub text: String,
    pub button: &'static str,
    pub then: Box<dyn FnOnce(&mut App)>,
}

/// A job that goes on, or that is done but not to be seen yet.
struct Work {
    job: Job,
    words: &'static str,
    since: Instant,
    done: Option<Instant>,
}

/// No longer than this until what was done can be seen.
const SEEN: Duration = Duration::from_millis(1500);
/// Most jobs are done sooner, and nobody needs to read about those.
const SLOW: Duration = Duration::from_millis(350);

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
    /// The server that the last code was for. `None`: all of them.
    pub pair_at: Option<String>,
    /// How long to measure each format, in seconds.
    pub seconds: u32,
    pub ask: Option<(join::Ask, mpsc::Sender<String>)>,
    /// Somebody gave up that question. What the command then says is no news.
    gave_up: bool,
    pub running: Option<Running>,
    pub dialog: Option<Dialog>,
    pub browsers: List<Paired>,
    pub guests: List<Paired>,
    pub watchers: List<Watcher>,
    /// In the order in which it is done.
    work: VecDeque<Work>,
    pub ctx: Context,
    jobs: mpsc::Sender<Job>,
    news: mpsc::Receiver<News>,
    #[cfg(test)]
    tell: mpsc::Sender<News>,
    watch: Watch,
    show: Arc<Mutex<Option<String>>>,
    /// What had the keyboard in the last picture.
    typing: Option<egui::Id>,
}

/// How often to see whether another copy wants this window shown, or gone.
const EVERY: Duration = Duration::from_millis(700);

impl App {
    pub fn new(path: PathBuf, notice: Option<String>, ctx: &Context) -> Self {
        let (tx, news) = mpsc::channel();
        #[cfg(test)]
        let tell = tx.clone();
        let c = ctx.clone();
        let jobs = jobs::spawn(path.clone(), move |n| {
            let _ = tx.send(n);
            c.request_repaint();
        });
        let c = ctx.clone();
        let watch = Watch::new(path.clone(), move || c.request_repaint());
        let state = watch.now();
        let show = Arc::new(Mutex::new(None));
        let (asked, quit, w, c) = (path.with_file_name(SHOW), path.with_file_name(QUIT), Arc::downgrade(&show), ctx.clone());
        std::thread::spawn(move || {
            while let Some(w) = w.upgrade() {
                if quit.exists() {
                    // From here, as a window that is hidden may not get to draw, and so to close.
                    command::end_all();
                    std::process::exit(0);
                }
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
            seconds: 10,
            ask: None,
            gave_up: false,
            running: None,
            dialog: None,
            browsers: List::default(),
            guests: List::default(),
            watchers: List::default(),
            work: VecDeque::new(),
            ctx: ctx.clone(),
            jobs,
            news,
            #[cfg(test)]
            tell,
            watch,
            show,
            typing: None,
        };
        if let Some(n) = notice {
            app.fail(n);
        }
        app
    }

    /// As a job does.
    #[cfg(test)]
    pub fn tell(&self, n: News) {
        self.tell.send(n).unwrap();
    }

    pub fn fail(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { text: text.into(), bad: true, until: None });
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { text: text.into(), bad: false, until: None });
    }

    pub fn copy(&mut self, text: impl Into<String>) {
        self.ctx.copy_text(text.into());
        self.notice = Some(Notice { text: "Copied".into(), bad: false, until: Some(Instant::now() + Duration::from_secs(2)) });
    }

    /// `words` say what goes on until it is done.
    pub fn job(&mut self, job: Job, words: &'static str) {
        self.notice = None;
        self.work.push_back(Work { job: job.clone(), words, since: Instant::now(), done: None });
        let _ = self.jobs.send(job);
    }

    /// Makes a code for one more browser.
    pub fn pair(&mut self, at: Option<String>) {
        self.pair_at = at.clone();
        self.job(Job::Offer(at), "Making a code");
    }

    /// Whether such a job goes on. Only what it is about has to wait for it, not the whole window.
    pub fn doing(&self, what: impl Fn(&Job) -> bool) -> bool {
        self.work.iter().any(|w| what(&w.job))
    }

    pub fn idle(&self) -> bool {
        self.work.is_empty()
    }

    pub fn sure(&mut self, title: impl Into<String>, text: impl Into<String>, button: &'static str, then: impl FnOnce(&mut App) + 'static) {
        self.notice = None;
        self.dialog = Some(Dialog::Sure(Sure { title: title.into(), text: text.into(), button, then: Box::new(then) }));
    }

    pub fn ask_in(&mut self, dialog: Dialog) {
        self.notice = None;
        self.dialog = Some(dialog);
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
                    // Or what is typed goes on into the field behind the question.
                    self.ctx.memory_mut(|m| m.focused().map(|f| m.surrender_focus(f)));
                }
                News::Done(r) => {
                    self.ask = None;
                    let gave_up = std::mem::take(&mut self.gave_up);
                    self.watch.look();
                    let i = self.work.iter().position(|w| w.done.is_none());
                    match r {
                        Ok(d) => {
                            if let Some(w) = i.and_then(|i| self.work.get_mut(i)) {
                                w.done = Some(Instant::now());
                                if matches!(w.job, Job::SetPin(_)) {
                                    self.close();
                                }
                            }
                            self.done(d);
                        }
                        Err(e) => {
                            i.map(|i| self.work.remove(i));
                            if !gave_up {
                                self.fail(format!("{e:#}"));
                            }
                        }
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
        self.work.retain(|w| w.done.is_none_or(|t| {
            let seen = if matches!(w.job, Job::Save(_)) { self.state.share.changes(&self.edited).is_empty() } else { w.job.seen(&self.state) };
            !seen && t.elapsed() < SEEN
        }));
        if !self.work.is_empty() {
            self.ctx.request_repaint_after(SLOW);
        }
        let time = self.ctx.input(|i| i.time);
        let of = |guest: bool| self.state.paired.iter().filter(move |v| v.guest == guest).map(|v| (v.fingerprint.clone(), v.clone()));
        self.browsers.follow(of(false), time);
        self.guests.follow(of(true), time);
        self.watchers.follow(self.state.watching.iter().map(|w| (format!("{} {} {}", w.fingerprint, w.since, w.page), w.clone())), time);
        if let Some(t) = self.notice.as_ref().and_then(|n| n.until) {
            match t.checked_duration_since(Instant::now()) {
                Some(left) => self.ctx.request_repaint_after(left),
                None => self.notice = None,
            }
        }
        if self.offered.as_ref().is_some_and(|o| o.end.is_none()) {
            // The time that is left.
            self.ctx.request_repaint_after(Duration::from_secs(1));
        }
        let show = self.show.lock().unwrap().take();
        if let Some(text) = show {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if !text.is_empty() {
                self.fail(text);
            }
        }
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Nothing => {}
            Done::Joined(j) => {
                self.close();
                let page = j.page;
                let mut text = format!("This computer is on {page} as {}, and its screen is shared.", j.name);
                if j.login_opens {
                    text += " To watch, open that page on another device and log in.";
                } else if j.new {
                    // No browser knows this server yet.
                    self.page = Page::Servers;
                    self.pair(None);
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
            Done::Log(text) => {
                self.log = Some(if text.trim().is_empty() { "There is nothing yet.".into() } else { text });
                self.dialog = Some(Dialog::Log);
            }
        }
    }

    /// Closes the dialog, and forgets what was typed there.
    pub fn close(&mut self) {
        (self.dialog, self.log, self.login) = (None, None, None);
        self.typed = Typed { code: std::mem::take(&mut self.typed.code), answer: std::mem::take(&mut self.typed.answer), ..Typed::default() };
        if self.notice.as_ref().is_some_and(|n| n.bad) {
            self.notice = None;
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        self.news();
        self.keys(ui);
        let c = colors(ui);
        Panel::left("pages").resizable(false).exact_size(204.0).show_separator_line(false)
            .frame(Frame::new().fill(c.side).inner_margin(Margin { left: 10, right: 10, top: 12, bottom: 12 }))
            .show(ui, |ui| self.menu(ui));
        let content = ui.available_rect_before_wrap();
        ui.painter().vline(content.left(), content.y_range(), Stroke::new(1.0, c.line));
        // In a wide window the page stays in the middle, and its title with it.
        let side = ((content.width() - 48.0 - theme::PAGE) / 2.0).max(0.0).floor();
        Panel::top("title").exact_size(52.0).show_separator_line(false).frame(Frame::new().fill(c.bg).inner_margin(Margin::symmetric(24, 0))).show(ui, |ui| middle(ui, side, |ui| self.title(ui)));
        let unsaved = self.page == Page::Settings && self.running.is_none() && self.state.joined && !self.changes().is_empty();
        Panel::bottom("save").show_separator_line(false).frame(Frame::new().fill(c.side).inner_margin(Margin::symmetric(24, 11))).show_collapsible(ui, &mut { unsaved }, |ui| middle(ui, side, |ui| pages::settings::save(self, ui)));
        let page = CentralPanel::no_frame().frame(Frame::new().fill(c.bg)).show(ui, |ui| {
            ScrollArea::vertical().id_salt(self.page as u8).auto_shrink(false).show(ui, |ui| {
                Frame::new().inner_margin(Margin { left: 24, right: 24, top: 2, bottom: 24 }).show(ui, |ui| {
                    let width = ui.available_width().min(theme::PAGE);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(side);
                        ui.vertical(|ui| {
                            ui.set_width(width);
                            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                            self.page(ui);
                            self.follow_keyboard(ui);
                        });
                    });
                });
            });
        }).response.rect;
        self.dialogs();
        self.notice(page);
    }

    fn page(&mut self, ui: &mut Ui) {
        if let Some(p) = &self.state.problem {
            theme::group(ui, |ui| theme::block(ui, |ui| theme::wrong(ui, p)));
        }
        if self.running.is_some() {
            return self.command(ui);
        }
        match self.page {
            Page::Sharing => pages::sharing::draw(self, ui),
            Page::Servers => pages::servers::draw(self, ui),
            Page::Settings => pages::settings::draw(self, ui),
            Page::More => pages::more::draw(self, ui),
        }
    }

    /// The Tab key may go to what is above or below the part that can be seen.
    fn follow_keyboard(&mut self, ui: &Ui) {
        let now = ui.memory(|m| m.focused());
        if now != self.typing
            && let Some(r) = now.and_then(|id| ui.ctx().read_response(id)).filter(|r| r.layer_id == ui.layer_id())
            && !r.interact_rect.contains_rect(r.rect)
        {
            ui.scroll_to_rect(r.rect.expand2(vec2(0.0, 12.0)), None);
        }
        self.typing = now;
    }

    fn keys(&mut self, ui: &Ui) {
        for (page, _, _, key) in PAGES {
            if self.dialog.is_none() && self.offered.is_none() && self.ask.is_none() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, key)) {
                self.go(page);
            }
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W) || i.consume_key(Modifiers::COMMAND, Key::Q)) {
            ui.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub fn go(&mut self, page: Page) {
        (self.page, self.notice) = (page, None);
    }

    /// This computer and how it is, and below that the pages.
    fn menu(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::hover());
        glyph::screen(ui.painter(), egui::Rect::from_center_size(pos2(rect.left() + 24.0, rect.center().y), vec2(34.0, 29.0)), self.lit(ui), !self.state.watching.is_empty());
        let words = self.state.words();
        // All of it does not fit here.
        let words = words.strip_suffix(", nobody is watching").unwrap_or(&words);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.with_min_x(rect.left() + 50.0).shrink2(vec2(0.0, 5.0))), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(Label::new(strong(self.state.name().unwrap_or("This computer"))).truncate());
            ui.add(Label::new(RichText::new(words).size(12.0).color(c.dim)).truncate());
        });
        ui.add_space(10.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (page, name, sign, _) in PAGES {
            let here = self.page == page;
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), here, name));
            let p = ui.painter();
            if here || r.hovered() {
                p.rect_filled(rect, 7.0, if here { c.here } else { c.here.gamma_multiply(0.5) });
            }
            glyph::draw(p, sign, pos2(rect.left() + 20.0, rect.center().y), 18.0, if here { c.accent } else { c.dim });
            p.text(pos2(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, name, egui::TextStyle::Body.resolve(ui.style()), c.fg);
            theme::ring(ui, &r, rect, 7.0);
            if r.clicked() {
                self.go(page);
            }
        }
    }

    /// How far the screen is lit, as that takes a moment.
    pub fn lit(&self, ui: &Ui) -> f32 {
        ui.ctx().animate_bool_with_time_and_easing(egui::Id::unique("lit"), self.state.open(), 0.3, egui::emath::easing::cubic_out)
    }

    /// What does not scroll: where one is, what goes on, and what can be done there.
    fn title(&mut self, ui: &mut Ui) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.running.is_none() && self.state.joined {
                match self.page {
                    Page::Servers => pages::servers::action(self, ui),
                    _ => {}
                }
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let name = self.running.as_ref().map_or_else(|| PAGES.iter().find(|p| p.0 == self.page).map_or("", |p| p.1), |r| r.title);
                ui.label(RichText::new(name).heading());
                if let Some(w) = self.work.front().filter(|w| w.done.is_none() && w.since.elapsed() >= SLOW && self.ask.is_none()) {
                    ui.add_space(6.0);
                    ui.add(egui::Spinner::new().size(13.0).color(colors(ui).dim));
                    theme::small(ui, format!("{}\u{2026}", w.words));
                }
            });
        });
    }

    /// Lies over the page, so that nothing moves when it comes and goes.
    fn notice(&mut self, page: egui::Rect) {
        // A dialog shows it itself, and so does the page for the first server, whose fields it would cover.
        let first = !self.state.joined && self.page == Page::Sharing && self.notice.as_ref().is_some_and(|n| n.bad);
        if self.dialog.is_some() || self.ask.is_some() || first {
            return;
        }
        let Some(n) = &self.notice else { return };
        let ctx = self.ctx.clone();
        let mut close = false;
        egui::Area::new(egui::Id::unique("notice")).order(egui::Order::Tooltip).pivot(Align2::CENTER_BOTTOM).fixed_pos(page.center_bottom() - vec2(0.0, 16.0)).show(&ctx, |ui| {
            let c = colors(ui);
            let shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(70) };
            Frame::new().fill(c.over).stroke(Stroke::new(1.0, c.edge)).corner_radius(9).shadow(shadow).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                let width = (page.width() - 48.0).min(520.0) - 80.0;
                let galley = ui.painter().layout(n.text.clone(), egui::TextStyle::Body.resolve(ui.style()), c.fg, width);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    glyph::draw(ui.painter(), if n.bad { Glyph::Alert } else { Glyph::Done }, rect.center(), 18.0, if n.bad { c.bad } else { c.accent });
                    ui.allocate_ui(galley.size(), |ui| ui.add(Label::new(&n.text).selectable(true).wrap()));
                    close = n.until.is_none() && theme::sign(ui, Glyph::Close, "Close", false).clicked();
                });
            });
        });
        if close {
            self.notice = None;
        }
    }

    /// What went wrong with what a dialog did.
    pub fn trouble(&self, ui: &mut Ui) {
        if let Some(n) = self.notice.as_ref().filter(|n| n.bad) {
            theme::wrong(ui, &n.text);
        }
    }

    pub fn dialogs(&mut self) {
        let ctx = self.ctx.clone();
        if self.ask.is_some() {
            return self.code(&ctx);
        }
        if self.offered.is_some() {
            return pages::servers::offered(self, &ctx);
        }
        match &self.dialog {
            None => {}
            Some(Dialog::Sure(_)) => self.are_you_sure(&ctx),
            Some(Dialog::Pin) => pages::settings::set_pin(self, &ctx),
            Some(Dialog::Join) => pages::servers::join(self, &ctx),
            Some(Dialog::Login) => pages::more::make_login(self, &ctx),
            Some(Dialog::LoginScreen) => pages::more::login_screen(self, &ctx),
            Some(Dialog::Log) => pages::more::show_log(self, &ctx),
        }
    }

    fn are_you_sure(&mut self, ctx: &Context) {
        let Some(Dialog::Sure(s)) = &self.dialog else { return };
        let ((yes, no), left) = theme::dialog(ctx, "sure", &s.title, 400.0, |ui| {
            ui.label(&s.text);
            theme::buttons(ui, |ui| {
                let no = ui.button("Cancel");
                // Enter must not do it by accident.
                if ui.memory(|m| m.focused().is_none()) {
                    no.request_focus();
                }
                (theme::danger(ui, s.button).clicked(), no.clicked())
            })
        });
        if yes || no || left {
            let Some(Dialog::Sure(s)) = self.dialog.take() else { return };
            if yes {
                (s.then)(self);
            }
        }
    }

    fn code(&mut self, ctx: &Context) {
        let Some((ask, _)) = &self.ask else { return };
        let (page, own, wrong) = (ask.page.clone(), ask.own, ask.wrong.clone());
        let ((go, stop), left) = theme::dialog(ctx, "code", "This computer is new to that server", 420.0, |ui| {
            ui.label("Log in on this page, on any device, to get a code:");
            if ui.link(&page).clicked() {
                self.open(&page);
            }
            if own {
                theme::small(ui, "The browser warns about the certificate, because the server made its own: choose Advanced, then Proceed.");
            }
            let r = theme::field(ui, "Code", &mut self.typed.code, "ABCD-EFGH-JKLM", false);
            begin(ui, &r);
            if let Some(w) = wrong {
                theme::wrong(ui, w);
            }
            let ready = !self.typed.code.trim().is_empty();
            let enter = ready && theme::entered(ui, &r);
            theme::buttons(ui, |ui| {
                let stop = ui.button("Cancel").clicked();
                (ui.add_enabled_ui(ready, |ui| theme::primary(ui, "Join").clicked()).inner || enter, stop)
            })
        });
        if go && let Some((_, tx)) = self.ask.take() {
            let _ = tx.send(self.typed.code.trim().to_string());
        }
        if stop || left {
            (self.ask, self.gave_up) = (None, true);
        }
    }

    /// A command that runs, in place of the page.
    fn command(&mut self, ui: &mut Ui) {
        let height = (ui.clip_rect().height() - 90.0).max(160.0);
        let Some(r) = &mut self.running else { return };
        let (end, asks) = (r.end(), r.asks());
        theme::terminal(ui, r.text().trim_end(), if asks.is_some() { height - 70.0 } else { height });
        if let Some(q) = &asks {
            let (name, secret) = match q {
                Question::Pin => ("New PIN, at least 6 characters", true),
                Question::Code => ("Code", false),
            };
            let f = theme::field(ui, name, &mut self.typed.answer, "", secret);
            begin(ui, &f);
            let enough = self.typed.answer.trim().chars().count() >= if secret { 6 } else { 1 };
            if enough && theme::entered(ui, &f) {
                r.answer(&std::mem::take(&mut self.typed.answer));
            }
        }
        let mut close = false;
        ui.horizontal(|ui| match end {
            None => {
                let enough = self.typed.answer.trim().chars().count() >= if asks == Some(Question::Pin) { 6 } else { 1 };
                if asks.is_some() && ui.add_enabled_ui(enough, |ui| theme::primary(ui, "Continue").clicked()).inner {
                    r.answer(&std::mem::take(&mut self.typed.answer));
                }
                if ui.button("Cancel").clicked() {
                    r.cancel();
                }
                if asks.is_none() {
                    ui.add(egui::Spinner::new().size(14.0).color(colors(ui).dim));
                }
            }
            Some(ok) => {
                close = theme::primary(ui, "Back").clicked();
                if !ok {
                    theme::wrong(ui, "That did not work.");
                }
            }
        });
        if close {
            self.running = None;
            self.typed.answer.clear();
        }
    }
}

/// Leaves the same room on both sides.
fn middle(ui: &mut Ui, side: f32, add: impl FnOnce(&mut Ui)) {
    let rect = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), add);
}

/// Typing begins here, unless something else has the keyboard already.
pub fn begin(ui: &Ui, r: &egui::Response) {
    if ui.memory(|m| m.focused().is_none()) && !ui.input(|i| i.key_pressed(Key::Enter)) {
        r.request_focus();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui);
    }
}
