use std::{
    cell::RefCell,
    collections::BTreeSet,
    ptr,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_input::{
    InputEvent,
    capture::{CaptureCore, StreamRegion, Transition},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, RECT, WAIT_FAILED},
    UI::{
        Input::{
            GetRawInputData, HRAWINPUT,
            KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL},
            MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RAWMOUSE, RID_INPUT,
            RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
            RegisterRawInputDevices,
        },
        WindowsAndMessaging::{
            ClipCursor, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            GetClipCursor, GetForegroundWindow, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN,
            LLKHF_EXTENDED, LLKHF_UP, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
            PM_REMOVE, PeekMessageW, QS_ALLINPUT, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1,
            RI_MOUSE_HWHEEL, RI_MOUSE_WHEEL, SetCursorPos, WM_INPUT,
        },
    },
};

use super::{
    capture::Command,
    handle::{CursorSpot, Window, module, register_class, struct_size, win32_failure},
    hook::{self, KeyboardHook},
    subclass::CursorGate,
};
use crate::{
    ClientError,
    window::platform::win32_mapping::{
        DeviceRect, KEY_BREAK, KEY_E0, KEY_E1, KeyDecoder, MOUSE_HWHEEL, MOUSE_WHEEL,
        button_changes, evdev_code, is_windows_key, region_contains, scroll, system_shortcut,
        to_logical,
    },
};

const INPUT_CLASS: &str = "rusplay-input-sink";
const TICK: Duration = Duration::from_millis(10);
const GENERIC_DESKTOP_PAGE: u16 = 0x01;
const MOUSE_USAGE: u16 = 0x02;
const KEYBOARD_USAGE: u16 = 0x06;
const RAW_INPUT_FAILED: u32 = u32::MAX;

const _: () = assert!(
    RI_KEY_BREAK == KEY_BREAK as u32
        && RI_KEY_E0 == KEY_E0 as u32
        && RI_KEY_E1 == KEY_E1 as u32
        && RI_MOUSE_WHEEL == MOUSE_WHEEL as u32
        && RI_MOUSE_HWHEEL == MOUSE_HWHEEL as u32
);

type Sink = Box<dyn FnMut(&[InputEvent]) + Send>;

pub(super) struct WorkerLink {
    pub(super) core: Arc<Mutex<CaptureCore>>,
    pub(super) region: Arc<Mutex<Option<StreamRegion>>>,
    pub(super) gate: Arc<CursorGate>,
    pub(super) app: Window,
    pub(super) sink: Sink,
    pub(super) commands: Receiver<Command>,
    pub(super) stop: Arc<AtomicBool>,
}

pub(super) fn run(
    link: WorkerLink,
    ready: &SyncSender<Result<(), ClientError>>,
) -> Result<(), ClientError> {
    let WorkerLink {
        core,
        region,
        gate,
        app,
        sink,
        commands,
        stop,
    } = link;

    let worker = match Worker::create(core, region, gate, app, sink) {
        Ok(worker) => Rc::new(RefCell::new(worker)),

        Err(error) => {
            ready.send(Err(error)).ok();
            return Ok(());
        }
    };

    ready.send(Ok(())).ok();
    hook::bind(&worker);

    let served = serve(&worker, &commands, &stop);

    hook::unbind();

    if let Ok(mut worker) = worker.try_borrow_mut() {
        worker.shut_down();
    }

    served
}

fn serve(
    worker: &RefCell<Worker>,
    commands: &Receiver<Command>,
    stop: &AtomicBool,
) -> Result<(), ClientError> {
    let mut next_tick = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        wait_for_messages(next_tick.saturating_duration_since(Instant::now()))?;
        pump(worker);

        let Ok(mut worker) = worker.try_borrow_mut() else {
            continue;
        };

        worker.deliver();

        while let Ok(command) = commands.try_recv() {
            worker.command(command);
        }

        let now = Instant::now();

        if now >= next_tick {
            worker.tick(now);
            next_tick = now + TICK;
        }

        worker.sync();
        worker.deliver();
    }

    Ok(())
}

fn wait_for_messages(timeout: Duration) -> Result<(), ClientError> {
    let milliseconds = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);

    let woke = unsafe {
        MsgWaitForMultipleObjectsEx(
            0,
            ptr::null(),
            milliseconds,
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        )
    };

    if woke == WAIT_FAILED {
        return Err(win32_failure("MsgWaitForMultipleObjectsEx"));
    }

    Ok(())
}

fn pump(worker: &RefCell<Worker>) {
    let mut message = MSG::default();

    while unsafe { PeekMessageW(&raw mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
        if message.message == WM_INPUT
            && let Ok(mut worker) = worker.try_borrow_mut()
        {
            worker.raw_input(message.lParam);
        }

        unsafe { DispatchMessageW(&raw const message) };
    }
}

struct MessageWindow(Window);

impl MessageWindow {
    fn create() -> Result<Self, ClientError> {
        let class = register_class(INPUT_CLASS, Some(DefWindowProcW))?;

        let raw = unsafe {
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
                module(),
                ptr::null(),
            )
        };

        Window::from_raw(raw)
            .map(Self)
            .ok_or_else(|| win32_failure("CreateWindowExW"))
    }

    fn register_raw_input(&self) -> Result<(), ClientError> {
        let devices = [MOUSE_USAGE, KEYBOARD_USAGE].map(|usage| RAWINPUTDEVICE {
            usUsagePage: GENERIC_DESKTOP_PAGE,
            usUsage: usage,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: self.0.raw(),
        });

        if unsafe {
            RegisterRawInputDevices(
                devices.as_ptr(),
                struct_count(&devices),
                struct_size::<RAWINPUTDEVICE>(),
            )
        } == 0
        {
            return Err(win32_failure("RegisterRawInputDevices"));
        }

        Ok(())
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        let devices = [MOUSE_USAGE, KEYBOARD_USAGE].map(|usage| RAWINPUTDEVICE {
            usUsagePage: GENERIC_DESKTOP_PAGE,
            usUsage: usage,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: ptr::null_mut(),
        });

        unsafe {
            RegisterRawInputDevices(
                devices.as_ptr(),
                struct_count(&devices),
                struct_size::<RAWINPUTDEVICE>(),
            );
            DestroyWindow(self.0.raw());
        }
    }
}

fn struct_count<T>(items: &[T]) -> u32 {
    u32::try_from(items.len()).unwrap_or(u32::MAX)
}

pub(super) struct Worker {
    core: Arc<Mutex<CaptureCore>>,
    region: Arc<Mutex<Option<StreamRegion>>>,
    gate: Arc<CursorGate>,
    sink: Sink,
    captured: Vec<InputEvent>,
    app: Window,
    root: Window,
    input: MessageWindow,
    keys: KeyDecoder,
    foreground: bool,
    hook: Option<KeyboardHook>,
    hook_refused: bool,
    swallowed: BTreeSet<u32>,
    clip: Option<DeviceRect>,
    moved: bool,
    last_position: Option<(i32, i32)>,
}

impl Worker {
    fn create(
        core: Arc<Mutex<CaptureCore>>,
        region: Arc<Mutex<Option<StreamRegion>>>,
        gate: Arc<CursorGate>,
        app: Window,
        sink: Sink,
    ) -> Result<Self, ClientError> {
        let input = MessageWindow::create()?;

        input.register_raw_input()?;

        Ok(Self {
            core,
            region,
            gate,
            sink,
            captured: Vec::new(),
            app,
            root: app.root(),
            input,
            keys: KeyDecoder::default(),
            foreground: false,
            hook: None,
            hook_refused: false,
            swallowed: BTreeSet::new(),
            clip: None,
            moved: false,
            last_position: None,
        })
    }

    fn command(&mut self, command: Command) {
        let transition = self.with_core(|core, out| match command {
            Command::Release => core.release(out),

            Command::SetMode(mode) => {
                core.set_mode(mode);
                Transition::Unchanged
            }

            Command::CycleMode => {
                core.cycle_mode();
                Transition::Unchanged
            }

            Command::HostCursor { visible } => {
                core.observe_host_cursor(visible, Instant::now());
                Transition::Unchanged
            }
        });

        self.apply(transition);
    }

    fn tick(&mut self, now: Instant) {
        self.follow_focus();

        let locks = self.gate.locks();
        let advance = self.with_core(|core, out| {
            core.set_locks(locks, out);
            core.advance(now, out)
        });

        self.apply(advance.transition);
    }

    fn sync(&mut self) {
        self.follow_focus();

        let (engaged, wants_lock, options) = {
            let core = self.core.lock();
            (
                core.is_engaged() && self.foreground,
                core.wants_pointer_lock() && self.foreground,
                core.options(),
            )
        };

        self.gate.set_hidden(self.app, engaged);
        self.sync_hook(engaged && options.keyboard && options.inhibit_shortcuts);
        self.sync_clip(wants_lock);
    }

    fn shut_down(&mut self) {
        let transition = self.with_core(CaptureCore::release);

        self.apply(transition);
        self.deliver();
        self.hook = None;
        self.swallowed.clear();

        if self.clip.take().is_some() {
            unsafe { ClipCursor(ptr::null()) };
        }

        self.gate.set_hidden(self.app, false);
    }

    fn with_core<R>(&mut self, act: impl FnOnce(&mut CaptureCore, &mut Vec<InputEvent>) -> R) -> R {
        act(&mut self.core.lock(), &mut self.captured)
    }

    pub(super) fn deliver(&mut self) {
        if !self.captured.is_empty() {
            (self.sink)(&self.captured);
            self.captured.clear();
        }
    }

    fn apply(&mut self, transition: Transition) {
        if transition == Transition::Engaged {
            let locks = self.gate.locks();

            self.last_position = None;
            self.with_core(|core, out| core.set_locks(locks, out));
        }
    }

    fn follow_focus(&mut self) -> bool {
        let foreground = unsafe { GetForegroundWindow() } == self.root.raw();

        if self.foreground && !foreground {
            let transition = self.with_core(CaptureCore::focus_lost);

            self.apply(transition);
        }

        self.foreground = foreground;

        foreground
    }

    fn raw_input(&mut self, handle: LPARAM) {
        let mut data = RAWINPUT::default();
        let mut size = struct_size::<RAWINPUT>();

        let read = unsafe {
            GetRawInputData(
                handle as HRAWINPUT,
                RID_INPUT,
                (&raw mut data).cast(),
                &raw mut size,
                struct_size::<RAWINPUTHEADER>(),
            )
        };

        if read == 0 || read == RAW_INPUT_FAILED || !self.follow_focus() {
            return;
        }

        match data.header.dwType {
            RIM_TYPEKEYBOARD => {
                let keyboard = unsafe { data.data.keyboard };

                self.key(keyboard.MakeCode, keyboard.Flags);
            }

            RIM_TYPEMOUSE => {
                let mouse = unsafe { data.data.mouse };

                self.mouse(&mouse);
            }

            _ => {}
        }
    }

    fn key(&mut self, make_code: u16, flags: u16) {
        let Some(change) = self.keys.decode(make_code, flags) else {
            return;
        };

        let transition = self.with_core(|core, out| core.key(change.keycode, change.pressed, out));

        self.apply(transition);
    }

    fn mouse(&mut self, mouse: &RAWMOUSE) {
        let buttons = unsafe { mouse.Anonymous.Anonymous };
        let locked = self.clip.is_some();
        let spot = if locked {
            None
        } else {
            self.app.cursor_in_client()
        };
        let over_app = locked || spot.is_some_and(|spot| spot.inside);
        let relative = mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0;

        if relative && (mouse.lLastX != 0 || mouse.lLastY != 0) {
            let (dx, dy) = (f64::from(mouse.lLastX), f64::from(mouse.lLastY));

            self.moved = true;
            self.with_core(|core, out| core.pointer_motion(dx, dy, out));
        }

        if let Some(spot) = spot.filter(|spot| spot.inside) {
            self.follow_position(spot);
        }

        for (button, pressed) in button_changes(buttons.usButtonFlags) {
            let engaged = self.core.lock().is_engaged();
            let admitted = if engaged {
                !pressed || over_app
            } else {
                pressed && self.in_picture(spot)
            };

            if admitted {
                let transition =
                    self.with_core(|core, out| core.pointer_button(button, pressed, out));

                self.apply(transition);
            }
        }

        if over_app && let Some((dx, dy)) = scroll(buttons.usButtonFlags, buttons.usButtonData) {
            self.with_core(|core, out| core.scroll(dx, dy, out));
        }
    }

    fn follow_position(&mut self, spot: CursorSpot) {
        if self.last_position == Some((spot.x, spot.y)) {
            return;
        }

        let scale = self.app.scale();
        let (x, y) = (to_logical(spot.x, scale), to_logical(spot.y, scale));

        self.last_position = Some((spot.x, spot.y));
        self.with_core(|core, out| core.pointer_position(x, y, out));
    }

    fn in_picture(&self, spot: Option<CursorSpot>) -> bool {
        let Some(spot) = spot.filter(|spot| spot.inside) else {
            return false;
        };
        let Some(region) = *self.region.lock() else {
            return false;
        };
        let scale = self.app.scale();

        region_contains(region, to_logical(spot.x, scale), to_logical(spot.y, scale))
    }

    pub(super) fn hooked_key(&mut self, event: &KBDLLHOOKSTRUCT) -> bool {
        if self.hook.is_none() || !self.follow_focus() {
            return false;
        }

        let virtual_key = event.vkCode;
        let pressed = event.flags & LLKHF_UP == 0;
        let alt = event.flags & LLKHF_ALTDOWN != 0;
        let ctrl = unsafe { GetAsyncKeyState(i32::from(VK_CONTROL)) } < 0;

        let swallowed = if pressed {
            system_shortcut(virtual_key, alt, ctrl)
        } else {
            self.swallowed.remove(&virtual_key) || is_windows_key(virtual_key)
        };

        if !swallowed {
            return false;
        }

        if pressed {
            self.swallowed.insert(virtual_key);
        }

        self.drain_raw_input();

        let extended = event.flags & LLKHF_EXTENDED != 0;
        let keycode = u16::try_from(event.scanCode)
            .ok()
            .and_then(|scan_code| evdev_code(scan_code, extended));

        if let Some(keycode) = keycode {
            let transition = self.with_core(|core, out| core.key(keycode, pressed, out));

            self.apply(transition);
        }

        true
    }

    fn drain_raw_input(&mut self) {
        let mut message = MSG::default();

        while unsafe {
            PeekMessageW(
                &raw mut message,
                self.input.0.raw(),
                WM_INPUT,
                WM_INPUT,
                PM_REMOVE,
            )
        } != 0
        {
            self.raw_input(message.lParam);
            unsafe { DispatchMessageW(&raw const message) };
        }
    }

    fn sync_hook(&mut self, wanted: bool) {
        if !wanted {
            self.hook_refused = false;

            if self.hook.take().is_some() {
                self.swallowed.clear();
            }

            return;
        }

        if self.hook.is_none() && !self.hook_refused {
            match KeyboardHook::install() {
                Ok(hook) => self.hook = Some(hook),
                Err(_) => self.hook_refused = true,
            }
        }
    }

    fn sync_clip(&mut self, wanted: bool) {
        if !wanted {
            self.moved = false;

            if self.clip.take().is_some() {
                unsafe { ClipCursor(ptr::null()) };
            }

            return;
        }

        let Some(picture) = self.picture_on_screen() else {
            return;
        };
        let applied = current_clip();
        let fresh = self.clip.is_none();

        if self.clip != Some(picture) || applied != Some(picture) {
            let rect = to_rect(picture);

            unsafe { ClipCursor(&raw const rect) };
            self.clip = Some(picture);
        }

        if std::mem::take(&mut self.moved) || fresh {
            let (x, y) = picture.centre();

            unsafe { SetCursorPos(x, y) };
        }
    }

    fn picture_on_screen(&self) -> Option<DeviceRect> {
        let scale = self.app.scale();
        let region = *self.region.lock();

        let local = region
            .and_then(|region| DeviceRect::of_region(region, scale))
            .or_else(|| self.app.client_rect())?;
        let (x, y) = self.app.client_origin_on_screen()?;

        Some(local.offset(x, y))
    }
}

fn current_clip() -> Option<DeviceRect> {
    let mut rect = RECT::default();

    (unsafe { GetClipCursor(&raw mut rect) } != 0).then_some(DeviceRect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    })
}

fn to_rect(rect: DeviceRect) -> RECT {
    RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}
