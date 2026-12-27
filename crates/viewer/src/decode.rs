//! Decoding on Linux, see decode.c.

use anyhow::{Result, bail};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    sync::{Arc, Mutex},
};
use wire::packet::Codec;

#[repr(C)]
struct Raw(c_void);
#[repr(C)]
struct Frame(c_void);

#[repr(C)]
struct Shown {
    w: c_int,
    h: c_int,
    planes: c_int,
    data: [*const u8; 3],
    stride: [c_int; 3],
    id: i64,
}

unsafe extern "C" {
    fn ds_dec_open(codec: c_int, hardware: c_int) -> *mut Raw;
    fn ds_dec_close(d: *mut Raw);
    fn ds_dec_name(d: *const Raw) -> *const c_char;
    fn ds_dec_frame(d: *mut Raw, data: *const u8, len: c_int, id: i64, into: *mut Frame, out: *mut Shown) -> c_int;
    fn ds_dec_has_av1() -> c_int;
    fn ds_frame_new() -> *mut Frame;
    fn ds_frame_free(f: *mut Frame);
}

/// The names of what this computer decodes, and apart from them those that came later, as
/// `ToHost::Hello` wants them.
pub fn playable() -> (Vec<Codec>, Vec<String>) {
    let old = [Codec::Hevc, Codec::H264].into_iter().filter(|c| Decoder::open(*c, false).is_ok()).collect();
    // SAFETY: a plain call. Only where the graphics card does it, as others are faster otherwise.
    let av1 = unsafe { ds_dec_has_av1() } != 0;
    (old, av1.then(|| "av1".to_string()).into_iter().collect())
}

type Pool = Arc<Mutex<Vec<Memory>>>;

struct Memory(*mut Frame);

// SAFETY: only one thread has it at a time.
unsafe impl Send for Memory {}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: made by ds_frame_new, and freed once.
        unsafe { ds_frame_free(self.0) }
    }
}

/// A picture in memory. Its memory is used again when it is dropped.
pub struct Picture {
    /// With what the encoder added to round the size up.
    pub w: i32,
    pub h: i32,
    /// NV12 for two, I420 for three.
    pub planes: Vec<(*const u8, i32)>,
    memory: Option<Memory>,
    pool: Pool,
}

// SAFETY: the memory belongs to the picture alone.
unsafe impl Send for Picture {}

impl Drop for Picture {
    fn drop(&mut self) {
        let mut p = self.pool.lock().unwrap();
        if p.len() < 4 {
            p.extend(self.memory.take());
        }
    }
}

pub struct Decoder {
    raw: *mut Raw,
    pool: Pool,
    pub codec: Codec,
}

impl Decoder {
    /// On the graphics card if `hardware` and that is possible, else on the processor.
    pub fn open(codec: Codec, hardware: bool) -> Result<Self> {
        // To compare the two, and for drivers that decode wrongly.
        let hardware = hardware && std::env::var_os("DESKSTREAM_SOFTWARE").is_none();
        // SAFETY: a plain call.
        let raw = unsafe { ds_dec_open(codec as c_int, hardware as c_int) };
        if raw.is_null() {
            bail!("this FFmpeg cannot decode {codec:?}");
        }
        Ok(Self { raw, pool: Pool::default(), codec })
    }

    /// What decodes, such as "vaapi".
    pub fn name(&self) -> String {
        // SAFETY: the text lives as long as the decoder.
        unsafe { CStr::from_ptr(ds_dec_name(self.raw)) }.to_string_lossy().into_owned()
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        // SAFETY: a new frame is empty and valid.
        let memory = self.pool.lock().unwrap().pop().unwrap_or_else(|| Memory(unsafe { ds_frame_new() }));
        let mut s = Shown { w: 0, h: 0, planes: 0, data: [std::ptr::null(); 3], stride: [0; 3], id: 0 };
        // SAFETY: `data` is copied, and what `s` points at belongs to `memory`.
        match unsafe { ds_dec_frame(self.raw, data.as_ptr(), data.len() as c_int, 0, memory.0, &mut s) } {
            1 => {
                let planes = (0..s.planes as usize).map(|i| (s.data[i], s.stride[i])).collect();
                Ok(Some(Picture { w: s.w, h: s.h, planes, memory: Some(memory), pool: self.pool.clone() }))
            }
            0 => Ok(None),
            _ => bail!("the decoder failed"),
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: opened by ds_dec_open, and closed once.
        unsafe { ds_dec_close(self.raw) }
    }
}
