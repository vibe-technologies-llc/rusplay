use std::{ffi::c_void, mem};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, TRUE},
        Graphics::{
            Dwm::{
                DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWINDOWATTRIBUTE,
                DwmGetWindowAttribute,
            },
            Gdi::ClientToScreen,
        },
        System::Threading::{
            GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetClientRect, GetWindowLongPtrW, GetWindowRect,
            GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, PWSTR},
};

use crate::{
    CaptureError,
    dxgi::outputs::wide_string,
    window::{DesktopArea, OpenWindow, WindowGeometry, choose_window, file_name},
};

const MAX_TITLE_UNITS: usize = 512;
const MAX_PATH_UNITS: usize = 32_768;

pub(super) fn find_window(wanted: &str) -> Result<HWND, CaptureError> {
    let own_process = unsafe { GetCurrentProcessId() };
    let handles: Vec<HWND> = top_level_windows()
        .into_iter()
        .filter(|window| process_of(*window) != own_process && is_on_the_desktop(*window))
        .collect();
    let windows: Vec<OpenWindow> = handles.iter().map(|window| describe(*window)).collect();

    choose_window(wanted, &windows)
        .and_then(|index| handles.get(index).copied())
        .ok_or_else(|| CaptureError::CapturedWindowNotFound {
            wanted: wanted.to_owned(),
        })
}

pub(super) fn geometry(window: HWND) -> Option<WindowGeometry> {
    if unsafe { IsIconic(window) }.as_bool() {
        return None;
    }

    let client = client_area(window)?;
    let mut bounds = RECT::default();

    let measured = window_attribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, &mut bounds)
        || unsafe { GetWindowRect(window, &raw mut bounds) }.is_ok();

    if !measured {
        return None;
    }

    Some(WindowGeometry {
        frame: DesktopArea::between((bounds.left, bounds.top), (bounds.right, bounds.bottom))?,
        client,
    })
}

fn client_area(window: HWND) -> Option<DesktopArea> {
    let mut client = RECT::default();
    let mut origin = POINT::default();

    unsafe { GetClientRect(window, &raw mut client) }.ok()?;

    if !unsafe { ClientToScreen(window, &raw mut origin) }.as_bool() {
        return None;
    }

    DesktopArea::between(
        (origin.x, origin.y),
        (
            origin.x.saturating_add(client.right),
            origin.y.saturating_add(client.bottom),
        ),
    )
}

fn top_level_windows() -> Vec<HWND> {
    let mut windows: Vec<HWND> = Vec::new();

    let _ = unsafe { EnumWindows(Some(collect), LPARAM((&raw mut windows) as isize)) };

    windows
}

extern "system" fn collect(window: HWND, windows: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(windows.0 as *mut Vec<HWND>) };

    windows.push(window);

    TRUE
}

fn process_of(window: HWND) -> u32 {
    let mut process = 0;

    unsafe { GetWindowThreadProcessId(window, Some(&raw mut process)) };

    process
}

fn is_on_the_desktop(window: HWND) -> bool {
    let mut cloaked = 0_u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let extended_style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
    let is_tool = extended_style & WS_EX_TOOLWINDOW.0 != 0;

    unsafe { IsWindowVisible(window) }.as_bool()
        && !is_tool
        && !(window_attribute(window, DWMWA_CLOAKED, &mut cloaked) && cloaked != 0)
}

fn describe(window: HWND) -> OpenWindow {
    let mut title = [0_u16; MAX_TITLE_UNITS];

    unsafe { GetWindowTextW(window, &mut title) };

    OpenWindow {
        title: wide_string(&title),
        program: program_of(process_of(window)).unwrap_or_default(),
    }
}

fn program_of(process: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) }.ok()?;
    let mut path = vec![0_u16; MAX_PATH_UNITS];

    let mut length = u32::try_from(path.len()).unwrap_or_default();

    let read = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &raw mut length,
        )
    };
    let _ = unsafe { CloseHandle(handle) };

    read.ok()?;

    Some(file_name(&wide_string(&path)).to_owned())
}

fn window_attribute<T: Copy>(window: HWND, attribute: DWMWINDOWATTRIBUTE, value: &mut T) -> bool {
    unsafe {
        DwmGetWindowAttribute(
            window,
            attribute,
            (&raw mut *value).cast::<c_void>(),
            u32::try_from(mem::size_of::<T>()).unwrap_or_default(),
        )
    }
    .is_ok()
}

#[cfg(test)]
mod tests {
    use rusplay_core::Resolution;
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SW_MINIMIZE, SW_SHOWNOACTIVATE, ShowWindow,
            WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
        },
        core::w,
    };

    use super::*;
    use crate::hardware::missing;

    struct TestWindow(HWND);

    impl TestWindow {
        fn open() -> Option<Self> {
            let created = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("Rusplay capture test"),
                    WS_OVERLAPPEDWINDOW,
                    40,
                    30,
                    640,
                    480,
                    None,
                    None,
                    None,
                    None,
                )
            };
            let Ok(window) = created else {
                missing("a desktop to open a window on");
                return None;
            };

            let _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };

            Some(Self(window))
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn an_open_window_is_listed_with_its_title_and_program() {
        let Some(window) = TestWindow::open() else {
            return;
        };
        let program = std::env::current_exe().unwrap();

        let described = describe(window.0);

        assert!(top_level_windows().contains(&window.0));
        assert!(is_on_the_desktop(window.0));
        assert_eq!(described.title, "Rusplay capture test");
        assert_eq!(
            described.program.to_lowercase(),
            program
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_lowercase()
        );
    }

    #[test]
    fn this_process_is_never_the_captured_window() {
        let Some(_window) = TestWindow::open() else {
            return;
        };

        assert!(matches!(
            find_window("Rusplay capture test"),
            Err(CaptureError::CapturedWindowNotFound { wanted }) if wanted == "Rusplay capture test"
        ));
    }

    #[test]
    fn the_client_area_lies_inside_the_frame_and_a_minimised_window_has_none() {
        let Some(window) = TestWindow::open() else {
            return;
        };

        let shown = geometry(window.0).unwrap();
        let picture = shown.picture(shown.frame.resolution).unwrap();
        let _ = unsafe { ShowWindow(window.0, SW_MINIMIZE) };

        assert!(shown.client.position.1 > shown.frame.position.1);
        assert!(shown.client.resolution.height < shown.frame.resolution.height);
        assert_eq!(
            picture.size,
            Resolution::new(
                shown.client.resolution.width & !1,
                shown.client.resolution.height & !1
            )
        );
        assert_eq!(geometry(window.0), None);
    }
}
