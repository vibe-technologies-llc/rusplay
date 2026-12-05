use std::{ffi::c_void, ptr::NonNull, sync::Arc};

use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use parking_lot::Mutex;
use wgpu::rwh::{AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle};

use super::{
    geometry::{Rect, child_frame},
    main_thread::{MainOnly, on_main},
    view::StreamView,
};
use crate::{
    ClientError,
    window::{
        WindowTarget,
        pacing::{Feedback, Submission},
    },
};

pub(super) unsafe fn parent_view(target: &WindowTarget) -> Result<Retained<NSView>, ClientError> {
    let RawWindowHandle::AppKit(handle) = target.window else {
        return Err(ClientError::WindowHandleUnsupported);
    };

    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
        .ok_or(ClientError::WindowHandleInvalid)
}

pub(super) fn bounds_of(view: &NSView) -> Rect {
    let bounds = view.bounds();

    Rect {
        x: bounds.origin.x,
        y: bounds.origin.y,
        width: bounds.size.width,
        height: bounds.size.height,
    }
}

fn top_anchored(flipped: bool) -> NSAutoresizingMaskOptions {
    let flexible_bottom = if flipped {
        NSAutoresizingMaskOptions::ViewMaxYMargin
    } else {
        NSAutoresizingMaskOptions::ViewMinYMargin
    };

    NSAutoresizingMaskOptions::ViewMaxXMargin | flexible_bottom
}

#[derive(Clone, Copy, Debug, Default)]
struct Placement {
    position: (i32, i32),
    size: Option<(u32, u32)>,
    mapped: bool,
}

struct Views {
    view: MainOnly<Retained<StreamView>>,
    parent: MainOnly<Retained<NSView>>,
    placement: Mutex<Placement>,
}

impl Views {
    fn place(&self, main: MainThreadMarker) {
        let placement = *self.placement.lock();
        let view = self.view.get(main);
        let parent = self.parent.get(main);

        let Some(size) = placement.size.filter(|_| placement.mapped) else {
            view.setHidden(true);
            return;
        };

        let flipped = parent.isFlipped();
        let frame = child_frame(placement.position, size, bounds_of(parent), flipped);

        view.setAutoresizingMask(top_anchored(flipped));
        view.setFrame(NSRect::new(
            NSPoint::new(frame.x, frame.y),
            NSSize::new(frame.width, frame.height),
        ));
        view.match_backing_scale();
        view.setHidden(false);
    }

    fn detach(&self, main: MainThreadMarker) {
        self.view.get(main).removeFromSuperview();
    }
}

pub(crate) struct Surface {
    views: Arc<Views>,
}

impl Surface {
    pub(crate) unsafe fn attach(target: &WindowTarget) -> Result<Self, ClientError> {
        let main = MainThreadMarker::new().ok_or(ClientError::NotOnMainThread {
            call: "Surface::attach",
        })?;
        let parent = unsafe { parent_view(target) }?;

        if parent.window().is_none() {
            return Err(ClientError::ParentViewWithoutWindow);
        }

        let view = StreamView::new(main);

        view.setWantsLayer(true);
        view.setHidden(true);
        view.setAutoresizingMask(top_anchored(parent.isFlipped()));
        parent.addSubview(&view);
        view.match_backing_scale();

        Ok(Self {
            views: Arc::new(Views {
                view: MainOnly::new(view, main),
                parent: MainOnly::new(parent, main),
                placement: Mutex::new(Placement::default()),
            }),
        })
    }

    pub(crate) fn surface_target(&self) -> Result<wgpu::SurfaceTargetUnsafe, ClientError> {
        let main = MainThreadMarker::new().ok_or(ClientError::NotOnMainThread {
            call: "Surface::surface_target",
        })?;
        let view: &StreamView = self.views.view.get(main);

        Ok(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(
                NonNull::from(view).cast::<c_void>(),
            )),
        })
    }

    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn set_position(&self, x: i32, y: i32) -> Result<(), ClientError> {
        self.update(|placement| placement.position = (x, y));

        Ok(())
    }

    pub(crate) fn set_destination(&self, width: u32, height: u32) {
        self.update(|placement| {
            placement.size = Some((width, height));
            placement.mapped = true;
        });
    }

    #[allow(clippy::unused_self)]
    pub(crate) fn has_presentation_feedback(&self) -> bool {
        false
    }

    pub(crate) fn request_feedback(&self, submission: Submission) {
        let _ = submission;

        let remapped = !std::mem::replace(&mut self.views.placement.lock().mapped, true);

        if remapped {
            on_main(&self.views, Views::place);
        }
    }

    #[allow(clippy::unused_self)]
    pub(crate) fn take_feedback(&self) -> Vec<Feedback> {
        Vec::new()
    }

    pub(crate) fn unmap(&self) {
        self.update(|placement| placement.mapped = false);
    }

    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    pub(crate) fn dispatch(&self) -> Result<(), ClientError> {
        Ok(())
    }

    fn update(&self, change: impl FnOnce(&mut Placement)) {
        change(&mut self.views.placement.lock());

        on_main(&self.views, Views::place);
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        on_main(&self.views, Views::detach);
    }
}
