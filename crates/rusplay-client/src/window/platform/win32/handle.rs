use std::{io, iter, ptr};

use wgpu::rwh::RawWindowHandle;
use windows_sys::Win32::{
    Foundation::{ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, POINT, RECT},
    Graphics::Gdi::{ClientToScreen, ScreenToClient},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            GA_ROOT, GetAncestor, GetClientRect, GetCursorPos, RegisterClassExW,
            RegisterWindowMessageW, WNDCLASSEXW, WNDPROC, WindowFromPoint,
        },
    },
};

use crate::{
    ClientError,
    window::{
        WindowTarget,
        platform::win32_mapping::{DeviceRect, dpi_scale},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window(HWND);

unsafe impl Send for Window {}
unsafe impl Sync for Window {}

impl Window {
    pub(super) fn of_target(target: &WindowTarget) -> Result<Self, ClientError> {
        match target.window {
            RawWindowHandle::Win32(handle) => Ok(Self(handle.hwnd.get() as HWND)),
            _ => Err(ClientError::WindowHandleUnsupported),
        }
    }

    pub(super) fn from_raw(raw: HWND) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    pub(super) fn raw(self) -> HWND {
        self.0
    }

    pub(super) fn address(self) -> isize {
        self.0 as isize
    }

    pub(super) fn root(self) -> Self {
        Self::from_raw(unsafe { GetAncestor(self.0, GA_ROOT) }).unwrap_or(self)
    }

    pub(super) fn scale(self) -> f64 {
        dpi_scale(unsafe { GetDpiForWindow(self.0) })
    }

    pub(super) fn client_rect(self) -> Option<DeviceRect> {
        let mut rect = RECT::default();

        (unsafe { GetClientRect(self.0, &raw mut rect) } != 0).then_some(DeviceRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    }

    pub(super) fn client_origin_on_screen(self) -> Option<(i32, i32)> {
        let mut origin = POINT { x: 0, y: 0 };

        (unsafe { ClientToScreen(self.0, &raw mut origin) } != 0).then_some((origin.x, origin.y))
    }

    pub(super) fn cursor_in_client(self) -> Option<CursorSpot> {
        let mut point = POINT::default();

        if unsafe { GetCursorPos(&raw mut point) } == 0 {
            return None;
        }

        let under = Self::from_raw(unsafe { WindowFromPoint(point) }).map(Self::root);

        if unsafe { ScreenToClient(self.0, &raw mut point) } == 0 {
            return None;
        }

        let inside = under == Some(self.root())
            && self
                .client_rect()
                .is_some_and(|rect| rect.contains(point.x, point.y));

        Some(CursorSpot {
            x: point.x,
            y: point.y,
            inside,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CursorSpot {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) inside: bool,
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(iter::once(0)).collect()
}

pub(super) fn module() -> HINSTANCE {
    unsafe { GetModuleHandleW(ptr::null()) }
}

pub(super) fn win32_failure(call: &'static str) -> ClientError {
    ClientError::Win32Call {
        call,
        source: io::Error::last_os_error(),
    }
}

pub(super) fn register_class(
    class: &'static str,
    procedure: WNDPROC,
) -> Result<Vec<u16>, ClientError> {
    let name = wide(class);
    let description = WNDCLASSEXW {
        cbSize: struct_size::<WNDCLASSEXW>(),
        lpfnWndProc: procedure,
        hInstance: module(),
        lpszClassName: name.as_ptr(),
        ..WNDCLASSEXW::default()
    };

    if unsafe { RegisterClassExW(&raw const description) } == 0 {
        let source = io::Error::last_os_error();
        let already_registered = source
            .raw_os_error()
            .is_some_and(|code| u32::try_from(code) == Ok(ERROR_CLASS_ALREADY_EXISTS));

        if !already_registered {
            return Err(ClientError::WindowClassRegistration { class, source });
        }
    }

    Ok(name)
}

pub(super) fn register_message(name: &'static str) -> Result<u32, ClientError> {
    let wide_name = wide(name);

    match unsafe { RegisterWindowMessageW(wide_name.as_ptr()) } {
        0 => Err(win32_failure("RegisterWindowMessageW")),
        message => Ok(message),
    }
}

pub(super) fn struct_size<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or(u32::MAX)
}
