use std::{
    ptr::{self, NonNull},
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::{
    MainThreadMarker,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_app_kit::{
    NSCursor, NSEvent, NSEventMask, NSEventType, NSScreen, NSView, NSWindow,
    NSWindowDidResignKeyNotification,
};
use objc2_core_graphics::{CGAssociateMouseAndMouseCursorPosition, CGWarpMouseCursorPosition};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint};
use parking_lot::{Condvar, Mutex};
use rusplay_config::PointerMode;
use rusplay_input::{
    InputEvent, KEY_CAPS_LOCK, LockState,
    capture::{
        ActivePointer, CaptureCore, CaptureOptions, ClientAction, EscapeHold, StreamRegion,
        Transition,
    },
};

use super::{
    geometry::{global_display_point, region_centre, region_contains, top_left_point, view_point},
    keys::{FlagsChange, ModifierKeys, caps_locked, evdev_button, evdev_key, scroll_notches},
    main_thread::{MainOnly, on_main},
    surface::{bounds_of, parent_view},
};
use crate::{ClientError, window::WindowTarget};

const TICK_INTERVAL: Duration = Duration::from_millis(10);
const THREAD_NAME: &str = "rusplay-appkit-input";

type Sink = Box<dyn FnMut(InputEvent) + Send>;

fn monitored_events() -> NSEventMask {
    NSEventMask::KeyDown
        | NSEventMask::KeyUp
        | NSEventMask::FlagsChanged
        | NSEventMask::LeftMouseDown
        | NSEventMask::LeftMouseUp
        | NSEventMask::RightMouseDown
        | NSEventMask::RightMouseUp
        | NSEventMask::OtherMouseDown
        | NSEventMask::OtherMouseUp
        | NSEventMask::MouseMoved
        | NSEventMask::LeftMouseDragged
        | NSEventMask::RightMouseDragged
        | NSEventMask::OtherMouseDragged
        | NSEventMask::ScrollWheel
}

fn locks_of(flags: usize) -> LockState {
    LockState {
        caps: caps_locked(flags),
        num: false,
    }
}

fn first_change(first: Transition, second: Transition) -> Transition {
    if first == Transition::Unchanged {
        second
    } else {
        first
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PointerState {
    hidden: bool,
    dissociated: bool,
}

struct Shared {
    core: Arc<Mutex<CaptureCore>>,
    sink: Mutex<Sink>,
    region: Mutex<Option<StreamRegion>>,
    pointer: Mutex<PointerState>,
    modifiers: Mutex<ModifierKeys>,
    parent: MainOnly<Retained<NSView>>,
    window: MainOnly<Retained<NSWindow>>,
}

impl Shared {
    fn run<R>(&self, act: impl FnOnce(&mut CaptureCore, &mut Vec<InputEvent>) -> R) -> R {
        let mut out = Vec::new();
        let mut core = self.core.lock();

        let result = act(&mut core, &mut out);

        if out.is_empty() {
            return result;
        }

        let mut sink = self.sink.lock();

        drop(core);

        for event in out {
            sink(event);
        }

        result
    }

    fn settle(self: &Arc<Self>, transition: Transition, switched: bool) {
        if transition == Transition::Engaged {
            self.run(CaptureCore::publish_locks);
        }

        if transition != Transition::Unchanged || switched {
            on_main(self, Self::sync_pointer);
        }
    }

    fn sync_pointer(&self, main: MainThreadMarker) {
        let (engaged, locked) = {
            let core = self.core.lock();
            (core.is_engaged(), core.wants_pointer_lock())
        };
        let mut pointer = self.pointer.lock();

        if locked != pointer.dissociated {
            if locked {
                self.bring_cursor_into_region(main);
            }

            let _ = CGAssociateMouseAndMouseCursorPosition(!locked);

            pointer.dissociated = locked;
        }

        if engaged != pointer.hidden {
            if engaged {
                NSCursor::hide();
            } else {
                NSCursor::unhide();
            }

            pointer.hidden = engaged;
        }
    }

    fn bring_cursor_into_region(&self, main: MainThreadMarker) {
        let Some(region) = *self.region.lock() else {
            return;
        };
        let parent = self.parent.get(main);
        let window = self.window.get(main);
        let bounds = bounds_of(parent);
        let flipped = parent.isFlipped();

        let cursor = parent.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
        let (cursor_x, cursor_y) = top_left_point(cursor.x, cursor.y, bounds, flipped);

        if region_contains(region, cursor_x, cursor_y) {
            return;
        }

        let (centre_x, centre_y) = region_centre(region);

        let (view_x, view_y) = view_point(centre_x, centre_y, bounds, flipped);

        let in_window = parent.convertPoint_toView(NSPoint::new(view_x, view_y), None);
        let on_screen = window.convertPointToScreen(in_window);
        let Some(primary) = NSScreen::screens(main).firstObject() else {
            return;
        };

        let (global_x, global_y) =
            global_display_point(on_screen.x, on_screen.y, primary.frame().size.height);

        let _ = CGWarpMouseCursorPosition(NSPoint::new(global_x, global_y));
    }

    fn position(&self, event: &NSEvent, main: MainThreadMarker) -> (f64, f64) {
        let parent = self.parent.get(main);

        let point = parent.convertPoint_fromView(event.locationInWindow(), None);

        top_left_point(point.x, point.y, bounds_of(parent), parent.isFlipped())
    }

    fn handle(&self, event: &NSEvent, main: MainThreadMarker) -> bool {
        let window = self.window.get(main);
        let ours = event
            .window(main)
            .is_some_and(|target| Retained::as_ptr(&target) == Retained::as_ptr(window));

        if !ours || !window.isKeyWindow() {
            return false;
        }

        let engaged_before = self.core.lock().is_engaged();

        let transition = match event.r#type() {
            NSEventType::KeyDown => self.key(event, true),
            NSEventType::KeyUp => self.key(event, false),
            NSEventType::FlagsChanged => self.flags_changed(event),
            NSEventType::LeftMouseDown
            | NSEventType::RightMouseDown
            | NSEventType::OtherMouseDown => self.button(event, true, main),

            NSEventType::LeftMouseUp | NSEventType::RightMouseUp | NSEventType::OtherMouseUp => {
                self.button(event, false, main)
            }

            NSEventType::MouseMoved
            | NSEventType::LeftMouseDragged
            | NSEventType::RightMouseDragged
            | NSEventType::OtherMouseDragged => self.motion(event, main),
            NSEventType::ScrollWheel => self.scroll(event),
            _ => Transition::Unchanged,
        };

        if transition == Transition::Engaged {
            self.run(CaptureCore::publish_locks);
        }

        self.sync_pointer(main);

        engaged_before || self.core.lock().is_engaged()
    }

    fn key(&self, event: &NSEvent, pressed: bool) -> Transition {
        let repeated = pressed && event.isARepeat();

        let transition = match evdev_key(event.keyCode()).filter(|_| !repeated) {
            Some(key) => self.run(|core, out| core.key(key, pressed, out)),
            None => Transition::Unchanged,
        };

        self.sync_locks(event);

        transition
    }

    fn flags_changed(&self, event: &NSEvent) -> Transition {
        let flags = event.modifierFlags().0;
        let change = self.modifiers.lock().flags_changed(event.keyCode(), flags);

        let transition = match change {
            FlagsChange::Key { key, pressed } => self.run(|core, out| core.key(key, pressed, out)),
            FlagsChange::CapsLockTap => self.run(|core, out| {
                let pressed = core.key(KEY_CAPS_LOCK, true, out);
                let released = core.key(KEY_CAPS_LOCK, false, out);

                first_change(pressed, released)
            }),
            FlagsChange::Ignored => Transition::Unchanged,
        };

        self.sync_locks(event);

        transition
    }

    fn sync_locks(&self, event: &NSEvent) {
        let locks = locks_of(event.modifierFlags().0);

        self.run(|core, out| core.set_locks(locks, out));
    }

    fn button(&self, event: &NSEvent, pressed: bool, main: MainThreadMarker) -> Transition {
        let Some(button) = evdev_button(event.buttonNumber()) else {
            return Transition::Unchanged;
        };
        let (x, y) = self.position(event, main);

        let engaging = pressed && !self.core.lock().is_engaged();
        let inside = self
            .region
            .lock()
            .is_some_and(|region| region_contains(region, x, y));

        if engaging && !inside {
            return Transition::Unchanged;
        }

        self.run(|core, out| {
            core.pointer_position(x, y, out);
            core.pointer_button(button, pressed, out)
        })
    }

    fn motion(&self, event: &NSEvent, main: MainThreadMarker) -> Transition {
        let (x, y) = self.position(event, main);
        let (dx, dy) = (event.deltaX(), event.deltaY());

        self.run(|core, out| {
            core.pointer_position(x, y, out);
            core.pointer_motion(dx, dy, out);
        });

        Transition::Unchanged
    }

    fn scroll(&self, event: &NSEvent) -> Transition {
        let (dx, dy) = scroll_notches(
            event.scrollingDeltaX(),
            event.scrollingDeltaY(),
            event.hasPreciseScrollingDeltas(),
            event.isDirectionInvertedFromDevice(),
        );

        if dx != 0.0 || dy != 0.0 {
            self.run(|core, out| core.scroll(dx, dy, out));
        }

        Transition::Unchanged
    }

    fn focus_lost(&self, main: MainThreadMarker) {
        self.modifiers.lock().clear();
        self.run(CaptureCore::focus_lost);
        self.sync_pointer(main);
    }
}

struct Hooks {
    monitor: Retained<AnyObject>,
    resign_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Hooks {
    fn install(
        shared: &Arc<Shared>,
        main: MainThreadMarker,
    ) -> Result<MainOnly<Self>, ClientError> {
        let handler_shared = Arc::clone(shared);
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let Some(main) = MainThreadMarker::new() else {
                return event.as_ptr();
            };

            if handler_shared.handle(unsafe { event.as_ref() }, main) {
                ptr::null_mut()
            } else {
                event.as_ptr()
            }
        });
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(monitored_events(), &handler)
        }
        .ok_or(ClientError::EventMonitorRefused)?;

        let focus_shared = Arc::clone(shared);
        let on_resign = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(main) = MainThreadMarker::new() {
                focus_shared.focus_lost(main);
            }
        });
        let window: &AnyObject = shared.window.get(main).as_ref();

        let resign_observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidResignKeyNotification),
                Some(window),
                None,
                &on_resign,
            )
        };

        Ok(MainOnly::new(
            Self {
                monitor,
                resign_observer,
            },
            main,
        ))
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        unsafe {
            NSEvent::removeMonitor(&self.monitor);
            NSNotificationCenter::defaultCenter().removeObserver(self.resign_observer.as_ref());
        }
    }
}

#[derive(Debug, Default)]
struct StopSignal {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl StopSignal {
    fn stop(&self) {
        *self.stopped.lock() = true;
        self.wake.notify_all();
    }

    fn wait(&self, timeout: Duration) -> bool {
        let mut stopped = self.stopped.lock();

        if !*stopped {
            self.wake.wait_for(&mut stopped, timeout);
        }

        *stopped
    }
}

fn tick(shared: &Arc<Shared>, stop: &StopSignal) {
    while !stop.wait(TICK_INTERVAL) {
        let advance = shared.run(|core, out| core.advance(Instant::now(), out));

        shared.settle(advance.transition, advance.switched);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CursorObserver {
    core: Arc<Mutex<CaptureCore>>,
}

impl CursorObserver {
    pub(crate) fn observe(&self, visible: bool) {
        self.core
            .lock()
            .observe_host_cursor(visible, Instant::now());
    }
}

pub(crate) struct Capture {
    shared: Arc<Shared>,
    hooks: Option<MainOnly<Hooks>>,
    stop: Arc<StopSignal>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    fn start(
        shared: Arc<Shared>,
        main: MainThreadMarker,
        on_thread_start: impl FnOnce() + Send + 'static,
    ) -> Result<Self, ClientError> {
        let hooks = Hooks::install(&shared, main)?;
        let stop = Arc::new(StopSignal::default());
        let worker = Arc::clone(&shared);
        let worker_stop = Arc::clone(&stop);

        let thread = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                on_thread_start();
                tick(&worker, &worker_stop);
            })
            .map_err(ClientError::InputCaptureSpawn)?;

        Ok(Self {
            shared,
            hooks: Some(hooks),
            stop,
            thread: Some(thread),
        })
    }

    pub(crate) fn set_region(&self, region: Option<StreamRegion>) {
        *self.shared.region.lock() = region;
        self.shared.core.lock().set_region(region);
    }

    pub(crate) fn is_engaged(&self) -> bool {
        self.shared.core.lock().is_engaged()
    }

    pub(crate) fn take_actions(&self) -> Vec<ClientAction> {
        self.shared.core.lock().take_actions()
    }

    pub(crate) fn escape_hold(&self) -> Option<EscapeHold> {
        self.shared.core.lock().escape_hold(Instant::now())
    }

    pub(crate) fn release(&self) {
        let transition = self.shared.run(CaptureCore::release);

        self.shared.settle(transition, false);
    }

    pub(crate) fn set_pointer_mode(&self, mode: PointerMode) {
        let switched = self.shared.core.lock().set_mode(mode);

        self.shared.settle(Transition::Unchanged, switched);
    }

    pub(crate) fn cycle_pointer_mode(&self) {
        self.shared.core.lock().cycle_mode();

        self.shared.settle(Transition::Unchanged, true);
    }

    pub(crate) fn pointer_mode(&self) -> PointerMode {
        self.shared.core.lock().mode()
    }

    pub(crate) fn active_pointer(&self) -> ActivePointer {
        self.shared.core.lock().active_pointer()
    }

    pub(crate) fn host_cursor_observer(&self) -> CursorObserver {
        CursorObserver {
            core: Arc::clone(&self.shared.core),
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn shut_down(&mut self) -> Result<(), ClientError> {
        drop(self.hooks.take());
        self.stop.stop();

        let joined = match self.thread.take() {
            Some(thread) => thread.join().map_err(|_| ClientError::InputCapturePanicked),
            None => Ok(()),
        };

        let transition = self.shared.run(CaptureCore::release);

        self.shared.settle(transition, true);

        joined
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shut_down().ok();
    }
}

pub(crate) fn stop_capture(mut capture: Capture) -> Result<(), ClientError> {
    capture.shut_down()
}

pub(crate) unsafe fn attach_capture(
    target: &WindowTarget,
    options: CaptureOptions,
    on_thread_start: impl FnOnce() + Send + 'static,
    sink: impl FnMut(InputEvent) + Send + 'static,
) -> Result<Capture, ClientError> {
    let main = MainThreadMarker::new().ok_or(ClientError::NotOnMainThread {
        call: "attach_capture",
    })?;
    let parent = unsafe { parent_view(target) }?;
    let window = parent
        .window()
        .ok_or(ClientError::ParentViewWithoutWindow)?;

    let mut core = CaptureCore::new(options);

    core.set_locks(locks_of(NSEvent::modifierFlags_class().0), &mut Vec::new());

    let shared = Arc::new(Shared {
        core: Arc::new(Mutex::new(core)),
        sink: Mutex::new(Box::new(sink)),
        region: Mutex::new(None),
        pointer: Mutex::new(PointerState::default()),
        modifiers: Mutex::new(ModifierKeys::default()),
        parent: MainOnly::new(parent, main),
        window: MainOnly::new(window, main),
    });

    Capture::start(shared, main, on_thread_start)
}
