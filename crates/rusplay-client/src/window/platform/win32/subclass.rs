use std::{
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};

use rusplay_input::LockState;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL, VK_NUMLOCK},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            HTCLIENT, PostMessageW, SendMessageW, SetCursor, WM_ACTIVATE, WM_KEYDOWN, WM_KEYUP,
            WM_MOUSEMOVE, WM_NCDESTROY, WM_SETCURSOR, WM_SETFOCUS, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

use super::handle::{Window, register_message};
use crate::ClientError;

const REFRESH_MESSAGE: &str = "rusplay-capture-cursor-refresh";
const DETACH_MESSAGE: &str = "rusplay-capture-detach";
const CURSOR_SET: LRESULT = 1;
const HANDLED: LRESULT = 0;
const TOGGLED: i16 = 1;

pub(super) struct CursorGate {
    hidden: AtomicBool,
    locks: AtomicU8,
    refresh_message: u32,
    detach_message: u32,
}

impl CursorGate {
    pub(super) fn set_hidden(&self, window: Window, hidden: bool) {
        if self.hidden.swap(hidden, Ordering::AcqRel) != hidden {
            unsafe { PostMessageW(window.raw(), self.refresh_message, 0, 0) };
        }
    }

    pub(super) fn locks(&self) -> LockState {
        LockState::from_bits(self.locks.load(Ordering::Acquire)).unwrap_or_default()
    }

    fn record_locks(&self) {
        self.locks.store(read_locks().to_bits(), Ordering::Release);
    }
}

pub(super) struct AppSubclass {
    window: Window,
    gate: Arc<CursorGate>,
    attached: bool,
}

impl AppSubclass {
    pub(super) fn attach(window: Window) -> Result<Self, ClientError> {
        let gate = Arc::new(CursorGate {
            hidden: AtomicBool::new(false),
            locks: AtomicU8::new(read_locks().to_bits()),
            refresh_message: register_message(REFRESH_MESSAGE)?,
            detach_message: register_message(DETACH_MESSAGE)?,
        });

        let shared = Arc::into_raw(Arc::clone(&gate));
        let id = shared as usize;

        if unsafe { SetWindowSubclass(window.raw(), Some(subclass_procedure), id, id) } == 0 {
            drop(unsafe { Arc::from_raw(shared) });
            return Err(ClientError::WindowSubclass);
        }

        Ok(Self {
            window,
            gate,
            attached: true,
        })
    }

    pub(super) fn gate(&self) -> Arc<CursorGate> {
        Arc::clone(&self.gate)
    }

    pub(super) fn detach(&mut self) {
        if std::mem::take(&mut self.attached) {
            let id = Arc::as_ptr(&self.gate) as usize;

            unsafe { SendMessageW(self.window.raw(), self.gate.detach_message, id, 0) };
        }
    }
}

impl Drop for AppSubclass {
    fn drop(&mut self) {
        self.detach();
    }
}

enum Step {
    HideCursor,
    Refresh,
    Detach,
    Destroyed,
    Pass,
}

unsafe extern "system" fn subclass_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    shared: usize,
) -> LRESULT {
    let step = {
        let gate = unsafe { &*(shared as *const CursorGate) };

        match message {
            WM_SETCURSOR
                if gate.hidden.load(Ordering::Acquire) && hit_test_of(lparam) == HTCLIENT =>
            {
                Step::HideCursor
            }

            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SETFOCUS | WM_ACTIVATE => {
                gate.record_locks();
                Step::Pass
            }

            WM_NCDESTROY => Step::Destroyed,

            _ if message == gate.refresh_message => {
                gate.record_locks();
                Step::Refresh
            }

            _ if message == gate.detach_message && wparam == id => Step::Detach,
            _ => Step::Pass,
        }
    };

    match step {
        Step::HideCursor => {
            unsafe { SetCursor(ptr::null_mut()) };
            CURSOR_SET
        }

        Step::Refresh => {
            refresh_cursor(window);
            HANDLED
        }

        Step::Detach => {
            unsafe { remove(window, id, shared) };
            refresh_cursor(window);
            HANDLED
        }

        Step::Destroyed => {
            unsafe { remove(window, id, shared) };
            unsafe { DefSubclassProc(window, message, wparam, lparam) }
        }

        Step::Pass => unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
}

unsafe fn remove(window: HWND, id: usize, shared: usize) {
    if unsafe { RemoveWindowSubclass(window, Some(subclass_procedure), id) } != 0 {
        drop(unsafe { Arc::from_raw(shared as *const CursorGate) });
    }
}

fn refresh_cursor(raw: HWND) {
    let Some(window) = Window::from_raw(raw) else {
        return;
    };

    if window.cursor_in_client().is_some_and(|spot| spot.inside) {
        unsafe { SendMessageW(raw, WM_SETCURSOR, raw as WPARAM, cursor_lparam()) };
    }
}

fn cursor_lparam() -> LPARAM {
    let hit = LPARAM::try_from(HTCLIENT).unwrap_or_default();
    let trigger = LPARAM::try_from(WM_MOUSEMOVE).unwrap_or_default();

    (trigger << 16) | hit
}

fn hit_test_of(lparam: LPARAM) -> u32 {
    u32::try_from(lparam & 0xffff).unwrap_or_default()
}

fn read_locks() -> LockState {
    let toggled = |key| unsafe { GetKeyState(i32::from(key)) } & TOGGLED != 0;

    LockState {
        caps: toggled(VK_CAPITAL),
        num: toggled(VK_NUMLOCK),
    }
}
