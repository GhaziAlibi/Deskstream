//! The displays as the compositor lists them: which there are, and how large each is for the
//! pointer. The portal tells that only once, and ends a session without saying that it did so because
//! a display went away.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    protocol::{wl_output::WlOutput, wl_registry},
};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1::ZxdgOutputManagerV1, zxdg_output_v1 as xdg};

/// Place and size in the units that the pointer moves in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Area {
    pub at: (i32, i32),
    pub size: (i32, i32),
}

#[derive(Default)]
struct Known {
    /// By the number that the compositor gave them.
    all: HashMap<u32, Area>,
    came: Option<Instant>,
    went: Option<Instant>,
}

/// Up to date for as long as somebody has it.
#[derive(Clone)]
pub(crate) struct Outputs(Arc<Mutex<Known>>);

impl Outputs {
    /// `None` without Wayland, or where the compositor does not tell.
    pub fn watch() -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let mut queue: EventQueue<Watcher> = conn.new_event_queue();
        let known = Arc::new(Mutex::new(Known::default()));
        let mut w = Watcher { known: known.clone(), manager: None, outputs: HashMap::new() };
        conn.display().get_registry(&queue.handle(), ());
        // What there is, then what each of them is like.
        queue.roundtrip(&mut w).ok()?;
        queue.roundtrip(&mut w).ok()?;
        w.manager.as_ref()?;
        known.lock().unwrap().came = None;
        let here = Arc::downgrade(&known);
        std::thread::Builder::new().name("ds-outputs".into()).spawn(move || {
            while here.strong_count() > 1 && queue.blocking_dispatch(&mut w).is_ok() {}
        }).ok()?;
        Some(Self(known))
    }

    pub fn all(&self) -> HashMap<u32, Area> {
        self.0.lock().unwrap().all.clone()
    }

    pub fn size(&self, id: u32) -> Option<(i32, i32)> {
        self.0.lock().unwrap().all.get(&id).map(|a| a.size)
    }

    /// Whether one went away within this time.
    pub fn lost_one(&self, within: Duration) -> bool {
        self.0.lock().unwrap().went.is_some_and(|t| t.elapsed() < within)
    }

    /// Whether one was added, and nothing has changed since for this long.
    pub fn has_new(&self, quiet: Duration) -> bool {
        let k = self.0.lock().unwrap();
        k.came.is_some_and(|t| t.elapsed() > quiet) && k.went.is_none_or(|t| t.elapsed() > quiet)
    }
}

/// Which of them is at this place and of this size. The place is not always known.
pub(crate) fn find(all: &HashMap<u32, Area>, at: Option<(i32, i32)>, size: (i32, i32)) -> Option<u32> {
    let mut fits = all.iter().filter(|(_, a)| a.size == size && at.is_none_or(|at| a.at == at));
    let first = *fits.next()?.0;
    fits.next().is_none().then_some(first)
}

struct Watcher {
    known: Arc<Mutex<Known>>,
    manager: Option<ZxdgOutputManagerV1>,
    outputs: HashMap<u32, (WlOutput, Option<xdg::ZxdgOutputV1>)>,
}

impl Watcher {
    /// Asks for the details of those that came before this could be asked, too.
    fn ask(&mut self, queue: &QueueHandle<Self>) {
        let Some(m) = &self.manager else { return };
        for (id, (output, details)) in &mut self.outputs {
            details.get_or_insert_with(|| m.get_xdg_output(output, queue, *id));
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Watcher {
    fn event(s: &mut Self, r: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, queue: &QueueHandle<Self>) {
        match e {
            wl_registry::Event::Global { name, interface, version } => {
                if interface == WlOutput::interface().name {
                    s.outputs.insert(name, (r.bind(name, version.min(2), queue, ()), None));
                } else if interface == ZxdgOutputManagerV1::interface().name {
                    s.manager = Some(r.bind(name, version.min(2), queue, ()));
                }
                s.ask(queue);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some((_, details)) = s.outputs.remove(&name) {
                    if let Some(d) = details {
                        d.destroy();
                    }
                    let mut k = s.known.lock().unwrap();
                    k.all.remove(&name);
                    k.went = Some(Instant::now());
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg::ZxdgOutputV1, u32> for Watcher {
    fn event(s: &mut Self, _: &xdg::ZxdgOutputV1, e: xdg::Event, id: &u32, _: &Connection, _: &QueueHandle<Self>) {
        let mut k = s.known.lock().unwrap();
        if !k.all.contains_key(id) {
            k.came = Some(Instant::now());
        }
        let a = k.all.entry(*id).or_default();
        match e {
            xdg::Event::LogicalPosition { x, y } => a.at = (x, y),
            xdg::Event::LogicalSize { width, height } => a.size = (width, height),
            _ => {}
        }
    }
}

/// Nothing else that they say matters here.
macro_rules! ignore {
    ($($what:ty),*) => {$(
        impl Dispatch<$what, ()> for Watcher {
            fn event(_: &mut Self, _: &$what, _: <$what as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore!(WlOutput, ZxdgOutputManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_display_of_a_stream() {
        let hd = (1920, 1080);
        let all = HashMap::from([(3, Area { at: (0, 0), size: hd }), (5, Area { at: (1920, 0), size: hd }), (9, Area { at: (3840, 0), size: (1280, 800) })]);
        assert_eq!(find(&all, Some((1920, 0)), hd), Some(5));
        assert_eq!(find(&all, None, (1280, 800)), Some(9));
        assert_eq!(find(&all, None, hd), None, "either could be it");
        assert_eq!(find(&all, Some((0, 0)), (1280, 800)), None);
    }
}
