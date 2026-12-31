//! A driver for Windows that makes the keyboard and mouse of the people who watch real devices. Many
//! games, and what they bring against cheating, take no input from SendInput: it has no device behind
//! it. This runs in user mode, in a process that Windows starts for each device, so it can neither
//! crash the system nor needs a signature from Microsoft.
//!
//! It knows nothing about keyboards or mice. Whoever creates the device, which takes an administrator,
//! says in its properties what it is and names a pipe. Every report that comes through the pipe goes to
//! Windows as if a cable had brought it. When the pipe ends, all keys and buttons are let go, which are
//! in report 1.
//!
//! Based on how Microsoft's sample vhidmini2 does it: below mshidumdf.sys, which belongs to Windows.
#![cfg(windows)]
#![allow(non_snake_case)]

mod wdf;

use std::{
    collections::{BTreeMap, VecDeque},
    ffi::c_void,
    fs::File,
    io::Read,
    os::windows::io::AsRawHandle,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::JoinHandle,
    time::Duration,
};
use wdf::*;

/// The same as in crates/media/src/windows_hid.rs.
const KEYS: Guid = Guid(0x6d3f_1c52, 0x8a0e, 0x4b7d, [0x9e, 0x41, 0x5a, 0x27, 0xc4, 0x08, 0xd1, 0x36]);
/// Vendor, product and version, two bytes each, and then the report descriptor.
const WHAT: PropertyKey = PropertyKey { set: KEYS, id: 2 };
const PIPE: PropertyKey = PropertyKey { set: KEYS, id: 3 };
const NAME: PropertyKey = PropertyKey { set: KEYS, id: 4 };

/// Reports that wait for Windows to ask. It always does, unless the device is turned off.
const MOST: usize = 1024;

/// This process has one device, as the INF asks for.
struct Device {
    /// Reads of Windows that wait for a report.
    reads: Handle,
    waiting: VecDeque<Vec<u8>>,
    /// The last report of each kind, for programs that ask what is held.
    last: BTreeMap<u8, Vec<u8>>,
    /// What Windows set, such as how finely the wheel counts.
    features: BTreeMap<u8, Vec<u8>>,
    ids: [u16; 3],
    descriptor: Vec<u8>,
    pipe: String,
    name: String,
    feeder: Option<JoinHandle<()>>,
}

// The handle is for calls that are allowed from any thread.
unsafe impl Send for Device {}

static DEVICE: Mutex<Option<Device>> = Mutex::new(None);
static STOP: AtomicBool = AtomicBool::new(false);

fn device() -> MutexGuard<'static, Option<Device>> {
    DEVICE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Called by Windows once the driver is loaded.
#[unsafe(no_mangle)]
unsafe extern "system" fn FxDriverEntryUm(loader: *const Loader, context: *mut c_void, driver: *mut c_void, path: *const c_void) -> Status {
    // SAFETY: Windows passes what it promises, for the time of the call.
    unsafe {
        let s = bind(loader, context);
        if s < 0 {
            return s;
        }
        let config = DriverConfig { size: size_of::<DriverConfig>() as u32, add: Some(add), unload: None, flags: 0, tag: 0 };
        driver_create(driver, path, &config)
    }
}

unsafe extern "system" fn add(_: Handle, mut init: Handle) -> Status {
    // SAFETY: every structure has the size that it says, and outlives its call.
    unsafe {
        fdo_init_set_filter(init);
        device_init_set_callbacks(init, &PowerCallbacks::new(prepare, release));
        let (mut dev, mut queue, mut reads) = (NONE, NONE, NONE);
        let s = device_create(&mut init, &mut dev);
        if s < 0 {
            return s;
        }
        let mut q = QueueConfig::new(PARALLEL);
        q.default = 1;
        q.control = Some(control);
        q.presented = u32::MAX;
        let s = queue_create(dev, &q, &mut queue);
        if s < 0 {
            return s;
        }
        let s = queue_create(dev, &QueueConfig::new(MANUAL), &mut reads);
        if s < 0 {
            return s;
        }

        let Some(what) = property(dev, &WHAT).filter(|w| w.len() > 6) else { return CONFIGURATION };
        let text = |b: Vec<u8>| {
            let wide: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            String::from_utf16_lossy(&wide)
        };
        let Some(pipe) = property(dev, &PIPE).map(text) else { return CONFIGURATION };
        *device() = Some(Device {
            reads,
            waiting: VecDeque::new(),
            last: BTreeMap::new(),
            features: BTreeMap::new(),
            ids: std::array::from_fn(|i| u16::from_le_bytes([what[i * 2], what[i * 2 + 1]])),
            descriptor: what[6..].to_vec(),
            pipe,
            name: property(dev, &NAME).map(text).unwrap_or_default(),
            feeder: None,
        });
        OK
    }
}

/// Before the device works.
unsafe extern "system" fn prepare(_: Handle, _: Handle, _: Handle) -> Status {
    if let Some(d) = device().as_mut() {
        STOP.store(false, Relaxed);
        let pipe = d.pipe.clone();
        d.feeder = std::thread::Builder::new().name("feeder".into()).spawn(move || feed(&pipe)).ok();
    }
    OK
}

/// After it stopped working. What it was made of goes away next.
unsafe extern "system" fn release(_: Handle, _: Handle) -> Status {
    let feeder = device().as_mut().and_then(|d| d.feeder.take());
    if let Some(t) = feeder {
        STOP.store(true, Relaxed);
        while !t.is_finished() {
            // SAFETY: the thread is there until it is joined. Again and again, as it could be about to read.
            unsafe { CancelSynchronousIo(t.as_raw_handle()) };
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = t.join();
    }
    OK
}

/// Hands on what comes through the pipe: one byte for the length, then the report.
fn feed(pipe: &str) {
    // The other side makes the pipe before the device, so it is there.
    if let Ok(mut from) = File::open(pipe) {
        let mut b = [0; 256];
        while !STOP.load(Relaxed) {
            if from.read_exact(&mut b[..1]).is_err() {
                break;
            }
            let n = b[0] as usize;
            if n == 0 || from.read_exact(&mut b[..n]).is_err() {
                break;
            }
            give(b[..n].to_vec());
        }
    }
    // Nobody is there any more who could let go of a key. Others than this one would move the pointer.
    let held = device().as_ref().and_then(|d| d.last.get(&1).cloned());
    if let Some(mut r) = held {
        r[1..].fill(0);
        give(r);
    }
}

/// Answers a read of Windows with this report, now or as soon as one comes.
fn give(report: Vec<u8>) {
    let mut d = device();
    let Some(d) = d.as_mut() else { return };
    d.last.insert(report[0], report.clone());
    let mut request = NONE;
    // SAFETY: the queue exists until `release` has ended the thread that calls this.
    if d.waiting.is_empty() && unsafe { queue_retrieve_next(d.reads, &mut request) } >= 0 {
        // SAFETY: the request was just handed to us.
        unsafe { answer(request, &report) };
    } else {
        if d.waiting.len() == MOST {
            d.waiting.pop_front();
        }
        d.waiting.push_back(report);
    }
}

/// Copies this to whoever asked, and is done with the request.
unsafe fn answer(request: Handle, with: &[u8]) {
    // SAFETY: the buffer has at least the length that is asked for.
    unsafe {
        let (mut to, mut room) = (std::ptr::null_mut(), 0);
        let s = request_output(request, with.len(), &mut to, &mut room);
        if s >= 0 {
            std::ptr::copy_nonoverlapping(with.as_ptr(), to.cast(), with.len());
        }
        request_complete(request, s, if s >= 0 { with.len() } else { 0 });
    }
}

/// What was sent along with a request.
unsafe fn input<'a>(request: Handle) -> &'a [u8] {
    // SAFETY: it stays until the request is completed.
    unsafe {
        let (mut from, mut len) = (std::ptr::null_mut(), 0);
        if request_input(request, 1, &mut from, &mut len) < 0 { &[] } else { std::slice::from_raw_parts(from.cast(), len) }
    }
}

unsafe extern "system" fn control(_: Handle, request: Handle, out: usize, _: usize, code: u32) {
    // SAFETY: each request is completed or put into the other queue, once.
    unsafe {
        let mut d = device();
        let Some(d) = d.as_mut() else { return request_complete(request, NOT_SUPPORTED, 0) };
        match code {
            GET_DEVICE_DESCRIPTOR => {
                let n = (d.descriptor.len() as u16).to_le_bytes();
                answer(request, &[9, 0x21, 0x11, 0x01, 0, 1, 0x22, n[0], n[1]]);
            }
            GET_REPORT_DESCRIPTOR => answer(request, &d.descriptor),
            GET_DEVICE_ATTRIBUTES => {
                let mut b = [0; 32];
                b[0] = 32;
                for (i, id) in d.ids.iter().enumerate() {
                    b[4 + i * 2..][..2].copy_from_slice(&id.to_le_bytes());
                }
                answer(request, &b);
            }
            READ_REPORT => match d.waiting.pop_front() {
                Some(r) => answer(request, &r),
                None => {
                    let s = request_forward(request, d.reads);
                    if s < 0 {
                        request_complete(request, s, 0);
                    }
                }
            },
            // Lights of a keyboard, for example.
            WRITE_REPORT | SET_OUTPUT_REPORT => {
                let n = input(request).len();
                request_complete(request, OK, n);
            }
            // The number of the report comes as the length of the other buffer.
            SET_FEATURE => {
                let r = input(request).to_vec();
                let n = r.len();
                d.features.insert(out as u8, r);
                request_complete(request, OK, n);
            }
            GET_FEATURE | GET_INPUT_REPORT => {
                let id = input(request).first().copied().unwrap_or(0);
                let known = if code == GET_FEATURE { &d.features } else { &d.last };
                let mut r = known.get(&id).cloned().unwrap_or_else(|| vec![id]);
                r.resize(out.min(256), 0);
                answer(request, &r);
            }
            GET_STRING => {
                let text = match input(request).first() {
                    Some(14) => "Deskstream",
                    Some(15) => &d.name,
                    _ => return request_complete(request, NOT_SUPPORTED, 0),
                };
                answer(request, &text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>());
            }
            _ => request_complete(request, NOT_IMPLEMENTED, 0),
        }
    }
}
