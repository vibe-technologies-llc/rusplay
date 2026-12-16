use std::{
    cell::Cell,
    io, iter, ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{ERROR_CLASS_ALREADY_EXISTS, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, WPARAM},
    System::{
        DataExchange::{
            AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
            GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
        },
        LibraryLoader::GetModuleHandleW,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG,
        MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW,
        WM_CLIPBOARDUPDATE, WNDCLASSW,
    },
};

use crate::{
    BackendKind, ClipboardBackend, ClipboardError,
    win32_text::{clipboard_units, read_units},
};

const THREAD_NAME: &str = "rusplay-clipboard";
const CLASS_NAME: &str = "rusplay-clipboard";
const POLL_INTERVAL_MS: u32 = 10;
const OPEN_ATTEMPTS: u32 = 20;
const OPEN_RETRY: Duration = Duration::from_millis(5);
const PRIVATE_FORMATS: [&str; 2] = [
    "ExcludeClipboardContentFromMonitorProcessing",
    "Clipboard Viewer Ignore",
];

thread_local! {
    static CLIPBOARD_UPDATED: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Win32ClipboardOptions {
    pub max_bytes: usize,
    pub watch: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(iter::once(0)).collect()
}

fn win32_failure(call: &'static str) -> ClipboardError {
    ClipboardError::Win32Call {
        call,
        source: io::Error::last_os_error(),
    }
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_CLIPBOARDUPDATE {
        CLIPBOARD_UPDATED.set(true);
        return 0;
    }

    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn register_class(name: &[u16]) -> Result<(), ClipboardError> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_procedure),
        hInstance: unsafe { GetModuleHandleW(ptr::null()) },
        lpszClassName: name.as_ptr(),
        ..WNDCLASSW::default()
    };

    if unsafe { RegisterClassW(&raw const class) } == 0 {
        let source = io::Error::last_os_error();
        let already_registered = source
            .raw_os_error()
            .is_some_and(|code| u32::try_from(code) == Ok(ERROR_CLASS_ALREADY_EXISTS));

        if !already_registered {
            return Err(ClipboardError::Win32Call {
                call: "RegisterClassW",
                source,
            });
        }
    }

    Ok(())
}

struct ListenerWindow(HWND);

impl ListenerWindow {
    fn create() -> Result<Self, ClipboardError> {
        let class = wide(CLASS_NAME);

        register_class(&class)?;

        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };

        if window.is_null() {
            return Err(win32_failure("CreateWindowExW"));
        }

        let created = Self(window);

        if unsafe { AddClipboardFormatListener(window) } == 0 {
            return Err(win32_failure("AddClipboardFormatListener"));
        }

        Ok(created)
    }
}

impl Drop for ListenerWindow {
    fn drop(&mut self) {
        unsafe {
            RemoveClipboardFormatListener(self.0);
            DestroyWindow(self.0);
        }
    }
}

fn pump_messages() {
    unsafe { MsgWaitForMultipleObjects(0, ptr::null(), 0, POLL_INTERVAL_MS, QS_ALLINPUT) };

    let mut message = MSG::default();

    while unsafe { PeekMessageW(&raw mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
        unsafe { DispatchMessageW(&raw const message) };
    }
}

struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open(window: HWND) -> Option<Self> {
        for _ in 0..OPEN_ATTEMPTS {
            if unsafe { OpenClipboard(window) } != 0 {
                return Some(Self);
            }

            thread::sleep(OPEN_RETRY);
        }

        None
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

struct LockedMemory {
    handle: HANDLE,
    data: *mut u16,
}

impl LockedMemory {
    fn lock(handle: HANDLE) -> Option<Self> {
        let data = unsafe { GlobalLock(handle) }.cast::<u16>();

        (!data.is_null()).then_some(Self { handle, data })
    }
}

impl Drop for LockedMemory {
    fn drop(&mut self) {
        unsafe { GlobalUnlock(self.handle) };
    }
}

struct Session {
    window: ListenerWindow,
    options: Win32ClipboardOptions,
    private_formats: Vec<u32>,
    written_sequence: Option<u32>,
}

impl Session {
    fn new(window: ListenerWindow, options: Win32ClipboardOptions) -> Self {
        let private_formats = PRIVATE_FORMATS
            .iter()
            .map(|name| unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) })
            .filter(|format| *format != 0)
            .collect();

        Self {
            window,
            options,
            private_formats,
            written_sequence: None,
        }
    }

    fn changed_text(&self) -> Option<String> {
        if !self.options.watch {
            return None;
        }

        if self.written_sequence == Some(unsafe { GetClipboardSequenceNumber() }) {
            return None;
        }

        let _open = OpenClipboardGuard::open(self.window.0)?;
        let private = self
            .private_formats
            .iter()
            .any(|format| unsafe { IsClipboardFormatAvailable(*format) } != 0);

        if private || unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) } == 0 {
            return None;
        }

        let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };

        if handle.is_null() {
            return None;
        }

        let units = unsafe { GlobalSize(handle) } / size_of::<u16>();
        let locked = LockedMemory::lock(handle)?;

        let contents = unsafe { slice::from_raw_parts(locked.data, units) };

        read_units(contents, self.options.max_bytes)
    }

    fn write(&mut self, text: &str) {
        let units = clipboard_units(text);
        let Some(open) = OpenClipboardGuard::open(self.window.0) else {
            return;
        };

        if unsafe { EmptyClipboard() } == 0 {
            return;
        }

        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, units.len() * size_of::<u16>()) };

        if memory.is_null() {
            return;
        }

        let Some(locked) = LockedMemory::lock(memory) else {
            unsafe { GlobalFree(memory) };
            return;
        };

        unsafe { ptr::copy_nonoverlapping(units.as_ptr(), locked.data, units.len()) };
        drop(locked);

        if unsafe { SetClipboardData(u32::from(CF_UNICODETEXT), memory) }.is_null() {
            unsafe { GlobalFree(memory) };
            return;
        }

        drop(open);
        self.written_sequence = Some(unsafe { GetClipboardSequenceNumber() });
    }
}

fn serve(
    options: Win32ClipboardOptions,
    commands: &Receiver<String>,
    changes: &Sender<String>,
    stop: &AtomicBool,
    started: &Sender<Result<(), ClipboardError>>,
) {
    let window = match ListenerWindow::create() {
        Ok(window) => window,

        Err(error) => {
            started.send(Err(error)).ok();
            return;
        }
    };
    let mut session = Session::new(window, options);

    started.send(Ok(())).ok();

    while !stop.load(Ordering::Relaxed) {
        pump_messages();

        while let Ok(text) = commands.try_recv() {
            session.write(&text);
        }

        if CLIPBOARD_UPDATED.replace(false)
            && let Some(text) = session.changed_text()
            && changes.send(text).is_err()
        {
            return;
        }
    }
}

#[derive(Debug)]
pub struct Win32Clipboard {
    commands: Sender<String>,
    changes: Receiver<String>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Win32Clipboard {
    pub fn open(options: Win32ClipboardOptions) -> Result<Self, ClipboardError> {
        let (commands, queued) = mpsc::channel();
        let (changes_sender, changes) = mpsc::channel();
        let (started_sender, started) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);

        let thread = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                serve(
                    options,
                    &queued,
                    &changes_sender,
                    &worker_stop,
                    &started_sender,
                );
            })
            .map_err(ClipboardError::ThreadSpawn)?;

        let mut clipboard = Self {
            commands,
            changes,
            stop,
            thread: Some(thread),
        };

        match started.recv() {
            Ok(Ok(())) => Ok(clipboard),

            Ok(Err(error)) => {
                clipboard.shut_down();
                Err(error)
            }

            Err(_) => {
                clipboard.shut_down();
                Err(ClipboardError::BackendStopped)
            }
        }
    }

    fn running(&self) -> Result<(), ClipboardError> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(ClipboardError::BackendStopped);
        }

        Ok(())
    }

    fn shut_down(&mut self) {
        self.stop.store(true, Ordering::Relaxed);

        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

impl ClipboardBackend for Win32Clipboard {
    fn kind(&self) -> BackendKind {
        BackendKind::Win32
    }

    fn poll_change(&mut self) -> Result<Option<String>, ClipboardError> {
        if let Ok(text) = self.changes.try_recv() {
            return Ok(Some(text));
        }

        self.running()?;
        Ok(None)
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.running()?;
        self.commands
            .send(text.to_owned())
            .map_err(|_| ClipboardError::BackendStopped)
    }
}

impl Drop for Win32Clipboard {
    fn drop(&mut self) {
        self.shut_down();
    }
}
