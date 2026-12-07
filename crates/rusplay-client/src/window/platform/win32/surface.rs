use std::{
    num::NonZeroIsize,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

use wgpu::rwh::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowThreadProcessId, HTTRANSPARENT,
        PostMessageW, SW_HIDE, SW_SHOWNA, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, ShowWindowAsync,
        WM_CLOSE, WM_ERASEBKGND, WM_NCHITTEST, WS_CHILD, WS_CLIPSIBLINGS, WS_DISABLED,
        WS_EX_NOPARENTNOTIFY, WS_VISIBLE,
    },
};

use super::handle::{Window, module, register_class, win32_failure};
use crate::{
    ClientError,
    window::{
        WindowTarget,
        pacing::{Feedback, Submission},
        platform::win32_mapping::{to_device, to_device_size},
    },
};

const SURFACE_CLASS: &str = "rusplay-stream-surface";
const ERASED: LRESULT = 1;
const UNCHANGED_POSITION_FLAGS: u32 =
    SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;

pub(crate) struct ChildSurface {
    window: Window,
    parent: Window,
    owner_thread: u32,
    hidden: AtomicBool,
}

impl ChildSurface {
    pub(crate) unsafe fn attach(target: &WindowTarget) -> Result<Self, ClientError> {
        let parent = Window::of_target(target)?;
        let class = register_class(SURFACE_CLASS, Some(surface_procedure))?;

        let raw = unsafe {
            CreateWindowExW(
                WS_EX_NOPARENTNOTIFY,
                class.as_ptr(),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_DISABLED | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                parent.raw(),
                ptr::null_mut(),
                module(),
                ptr::null(),
            )
        };
        let window = Window::from_raw(raw).ok_or_else(|| win32_failure("CreateWindowExW"))?;
        let owner_thread = unsafe { GetWindowThreadProcessId(window.raw(), ptr::null_mut()) };

        Ok(Self {
            window,
            parent,
            owner_thread,
            hidden: AtomicBool::new(false),
        })
    }

    pub(crate) fn address(&self) -> isize {
        self.window.address()
    }

    pub(crate) fn surface_target(&self) -> Result<wgpu::SurfaceTargetUnsafe, ClientError> {
        let hwnd =
            NonZeroIsize::new(self.window.address()).ok_or(ClientError::WindowHandleInvalid)?;
        let mut handle = Win32WindowHandle::new(hwnd);

        handle.hinstance = NonZeroIsize::new(module() as isize);

        Ok(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::Win32(handle),
        })
    }

    pub(crate) fn set_position(&self, x: i32, y: i32) -> Result<(), ClientError> {
        let scale = self.parent.scale();

        let placed = unsafe {
            SetWindowPos(
                self.window.raw(),
                ptr::null_mut(),
                to_device(f64::from(x), scale),
                to_device(f64::from(y), scale),
                0,
                0,
                UNCHANGED_POSITION_FLAGS | SWP_NOSIZE,
            )
        };

        if placed == 0 {
            return Err(win32_failure("SetWindowPos"));
        }

        Ok(())
    }

    pub(crate) fn set_destination(&self, width: u32, height: u32) {
        let scale = self.parent.scale();
        let show = if self.hidden.swap(false, Ordering::AcqRel) {
            SWP_SHOWWINDOW
        } else {
            0
        };

        unsafe {
            SetWindowPos(
                self.window.raw(),
                ptr::null_mut(),
                0,
                0,
                to_device_size(width, scale),
                to_device_size(height, scale),
                UNCHANGED_POSITION_FLAGS | SWP_NOMOVE | show,
            )
        };
    }

    #[allow(clippy::unused_self)]
    pub(crate) fn has_presentation_feedback(&self) -> bool {
        false
    }

    pub(crate) fn request_feedback(&self, submission: Submission) {
        let _ = submission;

        if self.hidden.swap(false, Ordering::AcqRel) {
            unsafe { ShowWindowAsync(self.window.raw(), SW_SHOWNA) };
        }
    }

    #[allow(clippy::unused_self)]
    pub(crate) fn take_feedback(&self) -> Vec<Feedback> {
        Vec::new()
    }

    pub(crate) fn unmap(&self) {
        if !self.hidden.swap(true, Ordering::AcqRel) {
            unsafe { ShowWindowAsync(self.window.raw(), SW_HIDE) };
        }
    }

    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    pub(crate) fn dispatch(&self) -> Result<(), ClientError> {
        Ok(())
    }
}

impl Drop for ChildSurface {
    fn drop(&mut self) {
        if unsafe { GetCurrentThreadId() } == self.owner_thread {
            unsafe { DestroyWindow(self.window.raw()) };
        } else {
            unsafe { PostMessageW(self.window.raw(), WM_CLOSE, 0, 0) };
        }
    }
}

unsafe extern "system" fn surface_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_ERASEBKGND => ERASED,
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}
