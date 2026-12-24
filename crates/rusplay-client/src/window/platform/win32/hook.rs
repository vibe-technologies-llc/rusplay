use std::{cell::RefCell, ptr, rc::Rc};

use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    UI::WindowsAndMessaging::{
        CallNextHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx,
        WH_KEYBOARD_LL,
    },
};

use super::{
    handle::{module, win32_failure},
    worker::Worker,
};
use crate::ClientError;

const SWALLOWED: LRESULT = 1;

thread_local! {
    static HOOKED_WORKER: RefCell<Option<Rc<RefCell<Worker>>>> = const { RefCell::new(None) };
}

pub(super) struct KeyboardHook(HHOOK);

impl KeyboardHook {
    pub(super) fn install() -> Result<Self, ClientError> {
        let hook =
            unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_procedure), module(), 0) };

        if hook.is_null() {
            return Err(win32_failure("SetWindowsHookExW"));
        }

        Ok(Self(hook))
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        unsafe { UnhookWindowsHookEx(self.0) };
    }
}

pub(super) fn bind(worker: &Rc<RefCell<Worker>>) {
    HOOKED_WORKER.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            *slot = Some(Rc::clone(worker));
        }
    });
}

pub(super) fn unbind() {
    HOOKED_WORKER.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            *slot = None;
        }
    });
}

unsafe extern "system" fn keyboard_procedure(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if u32::try_from(code) == Ok(HC_ACTION) && lparam != 0 {
        let event = unsafe { *(lparam as *const KBDLLHOOKSTRUCT) };

        if swallows(&event) {
            return SWALLOWED;
        }
    }

    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}

fn swallows(event: &KBDLLHOOKSTRUCT) -> bool {
    HOOKED_WORKER.with(|slot| {
        let Ok(slot) = slot.try_borrow() else {
            return false;
        };
        let Some(worker) = slot.as_ref() else {
            return false;
        };
        let Ok(mut worker) = worker.try_borrow_mut() else {
            return false;
        };

        let swallowed = worker.hooked_key(event);

        worker.deliver();

        swallowed
    })
}
