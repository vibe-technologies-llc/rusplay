mod follow;
mod surface;

use std::sync::Arc;

pub(crate) use rusplay_input::wayland::{
    HostCursorObserver as CursorObserver, WaylandCapture as Capture,
};
use rusplay_input::{InputEvent, capture::CaptureOptions, wayland::WaylandTarget};
use wgpu::rwh::{RawDisplayHandle, RawWindowHandle};

pub(crate) use self::{follow::DisplayFollower as Follower, surface::ChildSurface as Surface};
use crate::{ClientError, DisplayImage, current_display, window::WindowTarget};

pub(crate) fn wayland_target(target: &WindowTarget) -> Result<WaylandTarget, ClientError> {
    match (target.display, target.window) {
        (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) => {
            Ok(WaylandTarget {
                display: display.display,
                surface: window.surface,
            })
        }

        _ => Err(ClientError::WindowHandleUnsupported),
    }
}

pub(crate) unsafe fn attach_capture(
    target: &WindowTarget,
    options: CaptureOptions,
    on_thread_start: impl FnOnce() + Send + 'static,
    sink: impl FnMut(&[InputEvent]) + Send + 'static,
) -> Result<Capture, ClientError> {
    let target = wayland_target(target)?;

    Ok(unsafe { Capture::attach_with_thread_start(target, options, on_thread_start, sink) }?)
}

pub(crate) fn stop_capture(capture: Capture) -> Result<(), ClientError> {
    Ok(capture.stop()?)
}

pub(crate) fn display_image(_surface: &Surface) -> Option<DisplayImage> {
    current_display()
}

pub(crate) fn start_follower(
    surface: &Arc<Surface>,
    publish: impl FnMut(DisplayImage) + Send + 'static,
) -> Option<Follower> {
    Follower::start(Arc::clone(surface), publish).ok()
}
