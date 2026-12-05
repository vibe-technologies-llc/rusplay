#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
mod follow;
#[cfg(any(target_os = "macos", test))]
mod geometry;
#[cfg(any(target_os = "macos", test))]
mod keys;
#[cfg(target_os = "macos")]
mod main_thread;
#[cfg(target_os = "macos")]
mod surface;
#[cfg(target_os = "macos")]
#[allow(clippy::disallowed_types)]
mod view;

#[cfg(target_os = "macos")]
pub(crate) use self::{
    capture::{Capture, CursorObserver, attach_capture, stop_capture},
    follow::{Follower, display_image, start_follower},
    surface::Surface,
};
