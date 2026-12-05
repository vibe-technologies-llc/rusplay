#[cfg(any(target_os = "macos", test))]
mod appkit;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod win32;
#[cfg(any(windows, test))]
mod win32_mapping;

use wgpu::rwh::{RawDisplayHandle, RawWindowHandle};

#[cfg(target_os = "macos")]
pub(crate) use self::appkit::{
    Capture, CursorObserver, Follower, Surface, attach_capture, display_image, start_follower,
    stop_capture,
};
#[cfg(target_os = "linux")]
pub(crate) use self::wayland::{
    Capture, CursorObserver, Follower, Surface, attach_capture, display_image, start_follower,
    stop_capture,
};
#[cfg(windows)]
pub(crate) use self::win32::{
    Capture, CursorObserver, Follower, Surface, attach_capture, display_image, start_follower,
    stop_capture,
};

#[derive(Clone, Copy, Debug)]
pub struct WindowTarget {
    pub window: RawWindowHandle,
    pub display: RawDisplayHandle,
}
