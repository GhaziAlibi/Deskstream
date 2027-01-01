//! Screen, sound and input for each operating system, behind one set of types.

pub mod audio;
mod av1;
pub mod mic;
#[cfg(any(windows, test))]
mod patience;
pub mod test_pattern;

#[cfg(target_os = "linux")]
mod failed;
#[cfg(target_os = "linux")]
mod filler;
#[cfg(target_os = "linux")]
mod kms;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod outputs;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
pub use linux::{AudioCapture, Declined, Injector, Pipe, asks, open, stopped_by_user};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_hid;
#[cfg(windows)]
mod windows_mf;
#[cfg(windows)]
pub use {windows::{AudioCapture, Declined, Injector, Pipe, asks, open, stopped_by_user}, windows_hid::try_devices};

use std::path::PathBuf;
pub use wire::packet::Codec;

/// What to share, from the `[share]` section of the config.
#[derive(Clone, Debug)]
pub struct Options {
    /// The display to begin with: "primary" or a number, counted from 0. Or "test". Or "login", for
    /// the login screen on Linux.
    pub display: String,
    pub fps: u32,
    pub input: bool,
    /// Use a keyboard and a mouse of our own, for games that do not hear programs. Only on Windows,
    /// for administrators, with the driver installed.
    pub devices: bool,
    /// "auto", "nvenc", "vaapi", "vulkan", "software" on Linux. Windows always uses Media Foundation.
    pub encoder: String,
    /// Render node, for machines with more than one GPU.
    pub gpu: String,
    /// Import screen buffers on the GPU instead of copying through memory.
    pub zero_copy: bool,
    /// Holds the token that lets Wayland skip the permission dialog next time, and notes about
    /// encoders that failed.
    pub state_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncoderConfig {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

/// One of the displays that can be shown. Sizes are for telling them apart in a menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub width: u32,
    pub height: u32,
}

/// Encoders want even sizes.
pub fn scaled(size: (u32, u32), scale: f32) -> (u32, u32) {
    let f = |v: u32| ((v as f32 * scale / 2.0).round() as u32 * 2).max(64);
    if scale >= 1.0 { (size.0 & !1, size.1 & !1) } else { (f(size.0), f(size.1)) }
}
