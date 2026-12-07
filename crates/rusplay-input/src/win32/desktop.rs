use windows_sys::Win32::{
    Foundation::GetLastError,
    UI::{
        HiDpi::{
            DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            SetThreadDpiAwarenessContext,
        },
        WindowsAndMessaging::{
            GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SYSTEM_METRICS_INDEX,
        },
    },
};

use crate::win32::area::DesktopRect;

pub(super) struct PhysicalPixels {
    previous: DPI_AWARENESS_CONTEXT,
}

impl PhysicalPixels {
    pub fn enter() -> Self {
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

        Self { previous }
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.previous.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.previous) };
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Screens {
    pub desktop: DesktopRect,
    pub primary: DesktopRect,
}

impl Screens {
    pub fn query(_physical: &PhysicalPixels) -> Self {
        let left = metric(SM_XVIRTUALSCREEN);
        let top = metric(SM_YVIRTUALSCREEN);

        Self {
            desktop: DesktopRect::new(
                left,
                top,
                left.saturating_add(metric(SM_CXVIRTUALSCREEN)),
                top.saturating_add(metric(SM_CYVIRTUALSCREEN)),
            ),
            primary: DesktopRect::new(0, 0, metric(SM_CXSCREEN), metric(SM_CYSCREEN)),
        }
    }
}

fn metric(index: SYSTEM_METRICS_INDEX) -> i32 {
    unsafe { GetSystemMetrics(index) }
}

pub(super) fn last_error() -> u32 {
    unsafe { GetLastError() }
}
