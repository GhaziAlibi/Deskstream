//! The few parts of the Windows Driver Framework that are needed, from the headers of its version 2.15,
//! which Windows 10 and later have. They are in Microsoft's repository Windows-Driver-Frameworks.
//! A framework function is found by its place in a table, and takes the driver's globals first.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicPtr, Ordering::Relaxed},
};

pub type Status = i32;
pub type Handle = *mut c_void;
pub const NONE: Handle = std::ptr::null_mut();

pub const OK: Status = 0;
pub const NOT_IMPLEMENTED: Status = 0xC000_0002_u32 as i32;
pub const NOT_SUPPORTED: Status = 0xC000_00BB_u32 as i32;
pub const CONFIGURATION: Status = 0xC000_0182_u32 as i32;

const fn hid(id: u32) -> u32 {
    0xB << 16 | id << 2 | 3
}
pub const GET_DEVICE_DESCRIPTOR: u32 = hid(0);
pub const GET_REPORT_DESCRIPTOR: u32 = hid(1);
pub const READ_REPORT: u32 = hid(2);
pub const WRITE_REPORT: u32 = hid(3);
pub const GET_STRING: u32 = hid(4);
pub const GET_DEVICE_ATTRIBUTES: u32 = hid(9);
pub const SET_FEATURE: u32 = hid(20);
pub const GET_FEATURE: u32 = hid(21);
pub const SET_OUTPUT_REPORT: u32 = hid(22);
pub const GET_INPUT_REPORT: u32 = hid(23);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

#[repr(C)]
pub struct PropertyKey {
    pub set: Guid,
    pub id: u32,
}

#[repr(C)]
pub struct PropertyData {
    size: u32,
    key: *const PropertyKey,
    language: u32,
    flags: u32,
}

#[repr(C)]
pub struct DriverConfig {
    pub size: u32,
    pub add: Option<unsafe extern "system" fn(Handle, Handle) -> Status>,
    pub unload: Option<unsafe extern "system" fn(Handle)>,
    pub flags: u32,
    pub tag: u32,
}

type Unused = Option<unsafe extern "system" fn()>;

#[repr(C)]
pub struct PowerCallbacks {
    size: u32,
    before: [Unused; 4],
    prepare: Option<unsafe extern "system" fn(Handle, Handle, Handle) -> Status>,
    release: Option<unsafe extern "system" fn(Handle, Handle) -> Status>,
    after: [Unused; 11],
}

impl PowerCallbacks {
    pub fn new(prepare: unsafe extern "system" fn(Handle, Handle, Handle) -> Status, release: unsafe extern "system" fn(Handle, Handle) -> Status) -> Self {
        Self { size: size_of::<Self>() as u32, before: [None; 4], prepare: Some(prepare), release: Some(release), after: [None; 11] }
    }
}

pub const PARALLEL: i32 = 2;
pub const MANUAL: i32 = 3;

#[repr(C)]
pub struct QueueConfig {
    size: u32,
    dispatch: i32,
    power_managed: i32,
    empty_requests: u8,
    pub default: u8,
    before: [Unused; 3],
    pub control: Option<unsafe extern "system" fn(Handle, Handle, usize, usize, u32)>,
    after: [Unused; 4],
    pub presented: u32,
    driver: Handle,
}

impl QueueConfig {
    pub fn new(dispatch: i32) -> Self {
        let size = size_of::<Self>() as u32;
        // 2 leaves it to the framework.
        Self { size, dispatch, power_managed: 2, empty_requests: 0, default: 0, before: [None; 3], control: None, after: [None; 4], presented: 0, driver: NONE }
    }
}

// ---------------------------------------------------------------- the way to the framework

/// What the process that hosts drivers offers them. Every driver that was linked with Microsoft's
/// WdfDriverStubUm.lib relies on this, so it stays as it is.
#[repr(C)]
pub struct Loader {
    size: u32,
    bind: unsafe extern "system" fn(*mut c_void, *const BindInfo, *mut Handle) -> Status,
}

#[repr(C)]
struct BindInfo {
    size: u32,
    component: *const u16,
    version: [u32; 3],
    count: u32,
    table: *mut *mut c_void,
    /// Windows writes to it, so it is of a kind that is kept where that is allowed.
    module: AtomicPtr<c_void>,
}
// Nobody else writes to it, and Windows does so once.
unsafe impl Sync for BindInfo {}

const COMPONENT: [u16; 11] = {
    let (text, mut wide, mut i) = (b"WUDFx02000", [0; 11], 0);
    while i < text.len() {
        wide[i] = text[i] as u16;
        i += 1;
    }
    wide
};
static COMPONENT_NAME: [u16; 11] = COMPONENT;
static TABLE: AtomicPtr<c_void> = AtomicPtr::new(NONE);
static GLOBALS: AtomicPtr<c_void> = AtomicPtr::new(NONE);
static INFO: BindInfo = BindInfo {
    size: size_of::<BindInfo>() as u32,
    component: COMPONENT_NAME.as_ptr(),
    version: [2, 15, 0],
    count: 257,
    table: TABLE.as_ptr(),
    module: AtomicPtr::new(NONE),
};

pub unsafe fn bind(loader: *const Loader, context: *mut c_void) -> Status {
    // SAFETY: the structure is as long as it says.
    unsafe {
        if loader.is_null() || ((*loader).size as usize) < size_of::<Loader>() {
            return NOT_SUPPORTED;
        }
        let mut globals = NONE;
        let s = ((*loader).bind)(context, &INFO, &mut globals);
        GLOBALS.store(globals, Relaxed);
        s
    }
}

macro_rules! framework {
    ($($name:ident = $place:literal ($($arg:ident: $t:ty),*) $(-> $r:ty)?;)*) => {
        $(pub unsafe fn $name($($arg: $t),*) $(-> $r)? {
            // SAFETY: `bind` filled the table, which has 257 places, and this one has a function of this kind.
            unsafe {
                let f = *TABLE.load(Relaxed).cast::<*const c_void>().add($place);
                let f: unsafe extern "system" fn(Handle $(, $t)*) $(-> $r)? = std::mem::transmute(f);
                f(GLOBALS.load(Relaxed) $(, $arg)*)
            }
        })*
    };
}

framework! {
    device_init_set_callbacks = 19 (init: Handle, callbacks: *const PowerCallbacks);
    device_create_with = 25 (init: *mut Handle, attributes: *const c_void, device: *mut Handle) -> Status;
    device_query_property = 54 (device: Handle, data: *const PropertyData, len: u32, to: *mut c_void, need: *mut u32, kind: *mut u32) -> Status;
    driver_create_with = 57 (driver: Handle, path: *const c_void, attributes: *const c_void, config: *const DriverConfig, out: *mut Handle) -> Status;
    fdo_init_set_filter = 67 (init: Handle);
    queue_create_with = 85 (device: Handle, config: *const QueueConfig, attributes: *const c_void, queue: *mut Handle) -> Status;
    queue_retrieve_next = 91 (queue: Handle, request: *mut Handle) -> Status;
    request_complete = 164 (request: Handle, status: Status, len: usize);
    request_input = 168 (request: Handle, least: usize, buffer: *mut *mut c_void, len: *mut usize) -> Status;
    request_output = 169 (request: Handle, least: usize, buffer: *mut *mut c_void, len: *mut usize) -> Status;
    request_forward = 174 (request: Handle, queue: Handle) -> Status;
}

pub unsafe fn driver_create(driver: Handle, path: *const c_void, config: &DriverConfig) -> Status {
    // SAFETY: as for the function of the framework.
    unsafe { driver_create_with(driver, path, NONE, config, std::ptr::null_mut()) }
}

pub unsafe fn device_create(init: *mut Handle, device: *mut Handle) -> Status {
    // SAFETY: as for the function of the framework.
    unsafe { device_create_with(init, NONE, device) }
}

pub unsafe fn queue_create(device: Handle, config: &QueueConfig, queue: *mut Handle) -> Status {
    // SAFETY: as for the function of the framework.
    unsafe { queue_create_with(device, config, NONE, queue) }
}

/// A property of the device, if it has it.
pub unsafe fn property(device: Handle, key: &PropertyKey) -> Option<Vec<u8>> {
    let data = PropertyData { size: size_of::<PropertyData>() as u32, key, language: 0, flags: 0 };
    let (mut need, mut kind, mut b) = (0, 0, vec![0; 4096]);
    // SAFETY: the buffer has the length that is passed.
    let s = unsafe { device_query_property(device, &data, b.len() as u32, b.as_mut_ptr().cast(), &mut need, &mut kind) };
    b.truncate(need as usize);
    (s >= 0).then_some(b)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn CancelSynchronousIo(thread: *mut c_void) -> i32;
}
