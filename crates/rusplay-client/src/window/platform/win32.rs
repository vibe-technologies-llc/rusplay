mod capture;
mod follow;
mod handle;
mod hook;
mod subclass;
mod surface;
mod worker;

use std::sync::Arc;

use rusplay_input::{InputEvent, capture::CaptureOptions};

use self::handle::Window;
pub(crate) use self::{
    capture::{Capture, CursorObserver},
    surface::ChildSurface as Surface,
};
use crate::{ClientError, DisplayImage, display::window_display, window::WindowTarget};

pub(crate) unsafe fn attach_capture(
    target: &WindowTarget,
    options: CaptureOptions,
    on_thread_start: impl FnOnce() + Send + 'static,
    sink: impl FnMut(&[InputEvent]) + Send + 'static,
) -> Result<Capture, ClientError> {
    let window = Window::of_target(target)?;

    Capture::attach(window, options, on_thread_start, sink)
}

pub(crate) fn stop_capture(capture: Capture) -> Result<(), ClientError> {
    capture.stop()
}

pub(crate) use self::follow::Follower;

pub(crate) fn display_image(surface: &Surface) -> Option<DisplayImage> {
    window_display(surface.address())
}

pub(crate) fn start_follower(
    surface: &Arc<Surface>,
    publish: impl FnMut(DisplayImage) + Send + 'static,
) -> Option<Follower> {
    Follower::start(surface.address(), publish).ok()
}
