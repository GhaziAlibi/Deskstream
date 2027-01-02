//! The window: first the computers there are, then the one that was opened.

use crate::{
    Opt,
    ask::{Asks, Question},
    link::Visit,
    paint::Paint,
    relay::{self, Machine, Relay, Shared},
    start::{Act, News, Questions, Start},
    view::{Do, View},
};
use anyhow::{Result, bail};
use egui::{Pos2, Vec2, pos2, vec2};
use sdl3_sys::everything::*;
use std::{
    ffi::{CStr, CString},
    path::Path,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, task::{AbortHandle, JoinHandle}};

const TITLE: &str = "Deskstream Viewer";
/// How often the servers are asked while somebody looks at the list.
const LOOK: Duration = Duration::from_secs(20);

static WAKE: AtomicU32 = AtomicU32::new(0);
static WAKING: AtomicBool = AtomicBool::new(false);

pub fn error() -> String {
    // SAFETY: SDL always returns a text.
    unsafe { CStr::from_ptr(SDL_GetError()) }.to_string_lossy().into_owned()
}

/// Tells the window that there is something for it. For any thread.
pub fn wake() {
    let kind = WAKE.load(Relaxed);
    if kind != 0 && !WAKING.swap(true, Relaxed) {
        let mut e = SDL_Event { user: SDL_UserEvent { r#type: kind, ..Default::default() } };
        // SAFETY: SDL copies the event, and takes them from any thread.
        unsafe { SDL_PushEvent(&mut e) };
    }
}

/// Before any other use of SDL, on the main thread.
pub fn init() {
    // SAFETY: plain calls. Without sound, the picture is still worth it.
    unsafe {
        SDL_SetHint(SDL_HINT_NO_SIGNAL_HANDLERS, c"1".as_ptr());
        SDL_SetHint(SDL_HINT_VIDEO_ALLOW_SCREENSAVER, c"0".as_ptr());
        SDL_SetHint(SDL_HINT_MOUSE_FOCUS_CLICKTHROUGH, c"1".as_ptr());
        SDL_SetAppMetadata(c"Deskstream".as_ptr(), std::ptr::null(), c"deskstream-view".as_ptr());
        SDL_SetHint(SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES, c"240".as_ptr());
        SDL_InitSubSystem(SDL_INIT_AUDIO);
    }
}

/// The window itself, and what draws in it.
pub struct Screen {
    pub win: *mut SDL_Window,
    pub ren: *mut SDL_Renderer,
    pub full: bool,
    largest: usize,
}

impl Screen {
    fn open(title: &str, full: bool) -> Result<Self> {
        // SAFETY: plain calls on the main thread, with errors checked.
        unsafe {
            if !SDL_InitSubSystem(SDL_INIT_VIDEO) {
                bail!("cannot open a window: {}", error());
            }
            WAKE.store(SDL_RegisterEvents(1), Relaxed);
            let (mut win, mut ren) = (null_mut(), null_mut());
            let mut flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY;
            if full {
                flags |= SDL_WINDOW_FULLSCREEN;
            }
            // Where the window is measured in pixels, as on Windows, those may be small.
            let scale = SDL_GetDisplayContentScale(SDL_GetPrimaryDisplay()).clamp(1.0, 4.0);
            let size = |n: f32| (n * scale) as i32;
            let title = CString::new(title).unwrap_or_default();
            if !SDL_CreateWindowAndRenderer(title.as_ptr(), size(1280.0), size(720.0), flags, &mut win, &mut ren) {
                bail!("cannot open a window: {}", error());
            }
            SDL_SetWindowMinimumSize(win, size(480.0), size(320.0));
            // Waiting for the screen would only make pictures older.
            SDL_SetRenderVSync(ren, SDL_RENDERER_VSYNC_DISABLED);
            SDL_SetWindowKeyboardGrab(win, full);
            let mut icon = look::icon::draw(64, look::icon::Look::On);
            let s = SDL_CreateSurfaceFrom(64, 64, SDL_PIXELFORMAT_RGBA32, icon.as_mut_ptr().cast(), 64 * 4);
            if !s.is_null() {
                // SDL copies it.
                SDL_SetWindowIcon(win, s);
                SDL_DestroySurface(s);
            }
            let largest = SDL_GetNumberProperty(SDL_GetRendererProperties(ren), SDL_PROP_RENDERER_MAX_TEXTURE_SIZE_NUMBER, 2048).clamp(2048, 8192) as usize;
            Ok(Self { win, ren, full, largest })
        }
    }

    /// Size of the window in pixels, and how many of those a unit of the mouse's position is.
    pub fn room(&self) -> ((f32, f32), f32) {
        let (mut w, mut h) = (0, 0);
        // SAFETY: both pointers are valid.
        let density = unsafe {
            SDL_GetRenderOutputSize(self.ren, &mut w, &mut h);
            SDL_GetWindowPixelDensity(self.win)
        };
        ((w.max(1) as f32, h.max(1) as f32), if density > 0.0 { density } else { 1.0 })
    }

    /// How many pixels a unit of text and controls is.
    pub fn scale(&self) -> f32 {
        // SAFETY: the window is open.
        let s = unsafe { SDL_GetWindowDisplayScale(self.win) };
        if s > 0.0 { s } else { 1.0 }
    }

    /// In the units of text and controls.
    pub fn size(&self) -> Vec2 {
        let ((w, h), _) = self.room();
        vec2(w, h) / self.scale()
    }

    /// From the units of the mouse's position to those of text and controls.
    pub fn point(&self, x: f32, y: f32) -> Pos2 {
        let f = self.room().1 / self.scale();
        pos2(x * f, y * f)
    }

    pub fn largest_texture(&self) -> usize {
        self.largest
    }

    pub fn set_full(&mut self, on: bool) {
        self.full = on;
        // SAFETY: the window is open.
        unsafe { SDL_SetWindowFullscreen(self.win, on) };
    }

    /// Whether shortcuts of this desktop go to the machine too.
    pub fn grab(&self, on: bool) {
        // SAFETY: the window is open.
        unsafe { SDL_SetWindowKeyboardGrab(self.win, on) };
    }

    fn title(&self, t: &str) {
        let t = CString::new(t).unwrap_or_default();
        // SAFETY: SDL copies the text.
        unsafe { SDL_SetWindowTitle(self.win, t.as_ptr()) };
    }

    fn clear(&self) {
        // SAFETY: the window is open.
        unsafe {
            SDL_SetRenderDrawColor(self.ren, 0, 0, 0, 255);
            SDL_RenderClear(self.ren);
        }
    }

    fn show(&self) {
        // SAFETY: the window is open.
        unsafe { SDL_RenderPresent(self.ren) };
    }

    /// What was drawn, as a file.
    fn save(&self, file: &Path) -> Result<()> {
        let name = CString::new(file.as_os_str().as_encoded_bytes())?;
        // SAFETY: all pointers are valid, and SDL allows the surface to be null where it is freed.
        let ok = unsafe {
            let s = SDL_RenderReadPixels(self.ren, std::ptr::null());
            let ok = !s.is_null() && SDL_SavePNG(s, name.as_ptr());
            SDL_DestroySurface(s);
            ok
        };
        if !ok {
            bail!("cannot save the picture: {}", error());
        }
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: made by `open`, and gone after this.
        unsafe {
            WAKE.store(0, Relaxed);
            SDL_DestroyRenderer(self.ren);
            SDL_DestroyWindow(self.win);
            SDL_QuitSubSystem(SDL_INIT_VIDEO);
        }
    }
}

/// Waits for something to happen and passes on all of it, or until `each` says that the rest must wait.
fn events(wait: Duration, mut each: impl FnMut(&SDL_Event) -> bool) {
    let mut e = SDL_Event::default();
    // SAFETY: `e` is valid.
    unsafe {
        let mut some = SDL_WaitEventTimeout(&mut e, wait.as_millis().clamp(1, 60_000) as i32);
        WAKING.store(false, Relaxed);
        while some {
            if e.r#type != WAKE.load(Relaxed) && !each(&e) {
                break;
            }
            some = SDL_PollEvent(&mut e);
        }
    }
}

/// Whether what is typed next may be for another field. Programs that fill in passwords are quick.
fn moves_on(e: &SDL_Event) -> bool {
    // SAFETY: the type says which part of the union is filled in.
    unsafe {
        match SDL_EventType(e.r#type) {
            SDL_EVENT_KEY_DOWN => matches!(e.key.scancode, SDL_SCANCODE_ESCAPE | SDL_SCANCODE_TAB | SDL_SCANCODE_RETURN | SDL_SCANCODE_KP_ENTER),
            SDL_EVENT_MOUSE_BUTTON_DOWN | SDL_EVENT_MOUSE_BUTTON_UP => true,
            _ => false,
        }
    }
}

/// What goes on besides the window.
struct Desk<'a> {
    rt: &'a Runtime,
    state: Shared,
    opt: &'a Opt,
    asks: Asks,
    start: Start,
    view: Option<View>,
    news: (mpsc::Sender<News>, mpsc::Receiver<News>),
    job: Option<AbortHandle>,
    /// Those that were left, until they have said goodbye.
    ending: Vec<JoinHandle<()>>,
    looked: Instant,
    quit: bool,
}

impl Desk<'_> {
    fn act(&mut self, a: Act, screen: &mut Screen) {
        let (state, tcp, asks, most) = (self.state.clone(), self.opt.tcp, self.asks.clone(), self.opt.most);
        if matches!(a, Act::Open { .. } | Act::Add { .. } | Act::LogIn(_)) {
            self.start.calm();
        }
        match a {
            Act::Open { url, name } => {
                let n = name.clone();
                self.open(name, async move {
                    let mut r = Relay::meet(state, &url, tcp, asks).await?;
                    let m = r.named(&n).await?;
                    Ok(Visit::new(r, m, most))
                });
            }
            Act::Add { address, code } => match relay::parse_link(&address) {
                Err(e) => self.start.fail(format!("{e:#}")),
                Ok(Some((url, m))) => self.open(m.name.clone(), async move { Ok(Visit::new(Relay::meet(state, &url, tcp, asks).await?, m, most)) }),
                Ok(None) if code.is_empty() => self.list(address),
                Ok(None) => match relay::code(&code) {
                    Err(e) => self.start.fail(format!("{e:#}")),
                    Ok(c) => self.open("the computer with this code".into(), async move {
                        let mut r = Relay::meet(state, &address, tcp, asks).await?;
                        let m: Machine = r.find(&c).await?;
                        Ok(Visit::new(r, m, most))
                    }),
                },
            },
            Act::LogIn(url) => self.list(url),
            Act::Forget(url) => {
                let r = self.state.lock().unwrap().change(|all| drop(all.remove(&url)));
                if let Err(e) = r {
                    self.start.fail(format!("{e:#}"));
                }
            }
            Act::Look => self.look(),
            Act::Stop => {
                if let Some(j) = self.job.take() {
                    j.abort();
                }
                self.start.busy = false;
                self.leave(screen);
            }
            Act::Quit => self.quit = true,
        }
        self.start.follow(&self.state.lock().unwrap());
    }

    fn open(&mut self, name: String, visit: impl Future<Output = Result<Visit>> + Send + 'static) {
        self.view = Some(View::open(self.rt, name, visit));
    }

    /// Asks a server for its machines, and the person for what that takes.
    fn list(&mut self, address: String) {
        let (state, tcp, asks, tx) = (self.state.clone(), self.opt.tcp, self.asks.clone(), self.news.0.clone());
        self.start.busy = true;
        self.job = Some(self.rt.spawn(async move {
            let r = async {
                let mut r = Relay::meet(state, &address, tcp, asks).await?;
                let all = r.list().await?;
                Ok((r.url, all))
            };
            let _ = tx.send(News::Added(r.await));
            wake();
        }).abort_handle());
    }

    /// Asks all servers for their machines, and nobody for anything.
    fn look(&mut self) {
        self.looked = Instant::now();
        let all: Vec<String> = self.state.lock().unwrap().servers.keys().cloned().collect();
        for url in all {
            let (state, tcp, tx) = (self.state.clone(), self.opt.tcp, self.news.0.clone());
            self.rt.spawn(async move {
                let r = async { Relay::meet(state, &url, tcp, Asks::Nobody).await?.list().await };
                let _ = tx.send(News::Listed(url.clone(), r.await));
                wake();
            });
        }
    }

    /// Back to the list.
    fn leave(&mut self, screen: &mut Screen) {
        let Some(v) = self.view.take() else { return };
        if v.on() {
            self.start.opened();
            screen.title(TITLE);
        }
        self.look();
        self.ending.retain(|t| !t.is_finished());
        self.ending.push(v.close(screen));
        screen.grab(false);
        if screen.full {
            screen.set_full(false);
        }
    }

    /// What was held on machines is let go before the connections end.
    fn goodbye(mut self, screen: &mut Screen) {
        self.leave(screen);
        let all = std::mem::take(&mut self.ending);
        let _ = self.rt.block_on(async { tokio::time::timeout(Duration::from_millis(700), async { for t in all { let _ = t.await; } }).await });
    }
}

/// Runs until the person closes the window. `first` is done at once; after leaving the machine that this
/// opens, the window closes too.
pub fn run(rt: &Runtime, state: Shared, opt: &Opt, first: Option<Act>) -> Result<()> {
    init();
    let mut screen = Screen::open(TITLE, false)?;
    let mut paint = Paint::new();
    let (ask, asked) = mpsc::channel::<Question>();
    let asks = Asks::Window(Arc::new(move |q| {
        let _ = ask.send(q);
        wake();
    }));
    let mut questions = Questions::default();
    let mut d = Desk { rt, state, opt, asks, start: Start::default(), view: None, news: mpsc::channel(), job: None, ending: vec![], looked: Instant::now(), quit: false };
    let mut focused = true;
    d.start.follow(&d.state.lock().unwrap());
    let mut only = false;
    match first {
        // The first page has the fields already.
        Some(Act::Add { address, code }) if address.is_empty() => d.start.add(address, code),
        Some(a) => {
            if let Act::Add { address, code } = &a {
                d.start.add(address.clone(), code.clone());
            }
            d.act(a, &mut screen);
            only = d.view.is_some();
        }
        None => {}
    }
    d.look();
    let mut anew = true;
    let r = loop {
        let wait = if d.view.is_some() { Duration::from_millis(100) } else { Duration::from_secs(1) };
        let (mut dirty, asking) = (false, questions.any());
        let wait = if anew { Duration::ZERO } else { paint.rest().map_or(wait, |r| r.min(wait)) };
        events(wait, |e| {
            // SAFETY: every event begins with its type.
            let kind = SDL_EventType(unsafe { e.r#type });
            match kind {
                SDL_EVENT_QUIT | SDL_EVENT_WINDOW_CLOSE_REQUESTED => d.quit = true,
                SDL_EVENT_WINDOW_FOCUS_LOST => focused = false,
                SDL_EVENT_WINDOW_FOCUS_GAINED => {
                    focused = true;
                    if d.view.is_none() && d.looked.elapsed() > Duration::from_secs(5) {
                        d.look();
                    }
                }
                SDL_EVENT_RENDER_TARGETS_RESET | SDL_EVENT_RENDER_DEVICE_RESET => {
                    paint.lost(&screen);
                    d.view.iter_mut().for_each(View::forget);
                    anew = true;
                }
                _ => {}
            }
            dirty |= matches!(kind, SDL_EVENT_WINDOW_EXPOSED | SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED);
            let taken = d.view.as_mut().filter(|v| v.on()).is_some_and(|v| v.event(&mut screen, e, asking));
            if !taken {
                anew |= paint.event(e, &screen);
            }
            taken || !moves_on(e)
        });
        while let Ok(q) = asked.try_recv() {
            questions.push(q);
            d.view.iter_mut().for_each(|v| v.release(&screen));
            anew = true;
        }
        anew |= questions.tidy();
        while let Ok(n) = d.news.1.try_recv() {
            d.start.follow(&d.state.lock().unwrap());
            d.start.news(n);
            anew = true;
        }
        if let Some(v) = &mut d.view {
            let was = v.on();
            let end = v.hear(Some(&screen));
            if v.on() && !was {
                screen.title(&format!("{} - Deskstream", v.title()));
                d.start.opened();
                if opt.full {
                    screen.set_full(true);
                    screen.grab(true);
                }
                anew = true;
            }
            match end {
                Some(why) => {
                    d.quit |= only && why.is_none();
                    only = false;
                    d.leave(&mut screen);
                    d.start.follow(&d.state.lock().unwrap());
                    if let Some(w) = why {
                        d.start.fail(w);
                    }
                    anew = true;
                }
                None if v.leaving => {
                    d.quit |= only;
                    d.leave(&mut screen);
                    anew = true;
                }
                None => match v.look(&screen) {
                    Ok(new) => dirty |= new,
                    Err(e) => break Err(e),
                },
            }
        } else if focused && d.looked.elapsed() > LOOK {
            d.look();
        }
        if d.quit {
            break Ok(());
        }
        if let Some(v) = &mut d.view
            && std::mem::take(&mut v.changed)
        {
            anew = true;
            if !v.controls() && !questions.any() {
                paint.leave();
            }
        }
        if anew || paint.rest().is_some_and(|r| r.is_zero()) {
            let (mut acts, mut dos): (Vec<Act>, Vec<Do>) = (vec![], vec![]);
            paint.run(&screen, |ui| {
                match &mut d.view {
                    Some(v) if v.on() => v.over(ui, screen.full, &mut dos),
                    // A question is about the same, and goes first.
                    v => d.start.draw(ui, v.as_ref().filter(|_| !questions.any()).map(|v| v.name.as_str()), &mut acts),
                }
                questions.draw(ui.ctx());
            });
            anew = !acts.is_empty() || !dos.is_empty();
            dirty = true;
            for a in acts {
                d.act(a, &mut screen);
            }
            for w in dos {
                if let Some(v) = &mut d.view {
                    v.act(&mut screen, w);
                }
            }
        }
        if dirty {
            screen.clear();
            if let Some(v) = d.view.as_ref().filter(|v| v.on()) {
                v.draw(&screen);
            }
            paint.draw(&screen);
            screen.show();
        }
    };
    d.goodbye(&mut screen);
    paint.close();
    r
}

/// Saves one picture of a machine, for scripts.
pub fn picture(rt: &Runtime, opt: &Opt, file: &Path, visit: Visit) -> Result<()> {
    init();
    let mut v = View::open(rt, String::new(), async { Ok(visit) });
    // Until the machine lets this viewer in, there are only questions in the terminal.
    let mut screen: Option<(Screen, Instant)> = None;
    let r = loop {
        if screen.is_some() {
            events(Duration::from_millis(100), |_| true);
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(why) = v.hear(screen.as_ref().map(|s| &s.0)) {
            break why.map_or(Ok(()), |w| Err(anyhow::anyhow!(w)));
        }
        let Some((s, since)) = &screen else {
            if v.on() {
                screen = Some((Screen::open(TITLE, opt.full)?, Instant::now()));
            }
            continue;
        };
        if let Err(e) = v.look(s) {
            break Err(e);
        }
        // The first pictures are often of low quality.
        if v.pictures > 0 && since.elapsed() > Duration::from_secs(2) {
            s.clear();
            v.draw(s);
            let r = s.save(file);
            if opt.stats {
                v.lines().iter().for_each(|l| eprintln!("{l}"));
            }
            break r;
        }
    };
    if let Some((s, _)) = &screen {
        let end = v.close(s);
        let _ = rt.block_on(async { tokio::time::timeout(Duration::from_millis(700), end).await });
    }
    r
}
