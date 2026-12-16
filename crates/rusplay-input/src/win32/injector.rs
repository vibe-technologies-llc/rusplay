use std::{mem, time::Instant};

use rusplay_config::InputConfig;
use windows_sys::Win32::UI::{
    Input::KeyboardAndMouse::{
        GetKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSE_EVENT_FLAGS,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_MOVE_NOCOALESCE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
        SendInput, VIRTUAL_KEY, VK_CAPITAL, VK_NUMLOCK, VK_PAUSE,
    },
    WindowsAndMessaging::{XBUTTON1, XBUTTON2},
};

use crate::{
    Capability, InputError, InputEvent, InputSink, LockState, LockSync, TouchEvent,
    scancode::{KeyStroke, Scancode},
    win32::{
        area::{AbsoluteArea, DesktopMap, DesktopRect},
        desktop::{PhysicalPixels, Screens, last_error},
        mapping::{self, Accumulator, MouseButton, Synthetic},
        touch::{TouchChange, TouchInjector},
    },
};

const PAUSE_SCANCODE: u16 = 0x45;
const TOGGLED: i16 = 1;
const LOCK_TAP_INPUTS: usize = 4;

#[derive(Clone, Copy, Debug)]
struct Owner {
    event: usize,
    end: usize,
    keycode: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Classes {
    keyboard: bool,
    pointer: bool,
    touch: bool,
}

impl Classes {
    fn require(self, capability: Capability) -> Result<(), InputError> {
        let enabled = match capability {
            Capability::Keyboard => self.keyboard,
            Capability::Pointer
            | Capability::PointerAbsolute
            | Capability::Button
            | Capability::Scroll => self.pointer,
            Capability::Touch => self.touch,
        };

        if enabled {
            Ok(())
        } else {
            Err(InputError::DeviceUnavailable { capability })
        }
    }
}

pub struct SendInputInjector {
    classes: Classes,
    sync_locks: bool,
    lock_sync: LockSync,
    accumulator: Accumulator,
    area: AbsoluteArea,
    area_seen: Option<(u64, Option<DesktopRect>)>,
    touch: TouchInjector,
    pending: Vec<INPUT>,
    owners: Vec<Owner>,
    synthetic: Vec<Synthetic>,
}

impl SendInputInjector {
    pub fn new(config: &InputConfig) -> Self {
        Self {
            classes: Classes {
                keyboard: config.keyboard,
                pointer: config.pointer,
                touch: config.touch,
            },
            sync_locks: config.sync_locks && config.keyboard,
            lock_sync: LockSync::new(),
            accumulator: Accumulator::default(),
            area: AbsoluteArea::default(),
            area_seen: None,
            touch: TouchInjector::new(),
            pending: Vec::new(),
            owners: Vec::new(),
            synthetic: Vec::new(),
        }
    }

    pub fn follow_area(&mut self, area: AbsoluteArea) {
        self.area = area;
        self.area_seen = None;
    }

    pub fn area(&self) -> AbsoluteArea {
        self.area.clone()
    }

    pub fn service(&mut self) -> Result<(), InputError> {
        let locks = self.sync_locks();
        let touch = self.touch.refresh(Instant::now());

        locks.and(touch)
    }

    fn stage(&mut self, index: usize, event: InputEvent, results: &mut [Result<(), InputError>]) {
        let outcome = match event {
            InputEvent::Locks(locks) => {
                self.flush(results);
                self.desire_locks(locks)
            }

            InputEvent::Touch { slot, event } => {
                self.flush(results);
                self.touch(slot, event)
            }

            other => self.translate(other).map(|keycode| {
                let end = self.pending.len();

                self.owners.push(Owner {
                    event: index,
                    end,
                    keycode,
                });
            }),
        };

        if let Err(error) = outcome {
            results[index] = Err(error);
        }
    }

    fn translate(&mut self, event: InputEvent) -> Result<Option<u32>, InputError> {
        self.synthetic.clear();

        let keycode = match event {
            InputEvent::Key { keycode, pressed } => {
                let key = mapping::key(keycode, pressed)?;

                self.classes.require(Capability::Keyboard)?;
                self.synthetic.push(key);
                Some(keycode)
            }

            InputEvent::PointerMotion { dx, dy } => {
                mapping::finite(&[dx, dy])?;
                self.classes.require(Capability::Pointer)?;
                self.synthetic.extend(self.accumulator.motion(dx, dy)?);
                None
            }

            InputEvent::PointerAbsolute { x, y } => {
                mapping::finite(&[x, y])?;
                self.classes.require(Capability::PointerAbsolute)?;

                let (x, y) = self.desktop_map()?.normalised(x, y);

                self.synthetic.push(Synthetic::MoveTo { x, y });
                None
            }

            InputEvent::PointerButton { button, pressed } => {
                let button = mapping::button(button, pressed)?;

                self.classes.require(Capability::Button)?;
                self.synthetic.push(button);
                None
            }

            InputEvent::Scroll { dx, dy } => {
                mapping::finite(&[dx, dy])?;
                self.classes.require(Capability::Scroll)?;
                self.accumulator.scroll(dx, dy, &mut self.synthetic)?;
                None
            }

            InputEvent::Gamepad { .. } => return Err(InputError::GamepadUnsupported),
            InputEvent::Locks(_) | InputEvent::Touch { .. } => None,
        };

        self.pending
            .extend(self.synthetic.iter().map(|synthetic| input(*synthetic)));

        Ok(keycode)
    }

    fn touch(&mut self, slot: u8, event: TouchEvent) -> Result<(), InputError> {
        if let TouchEvent::Down { x, y } | TouchEvent::Motion { x, y } = event {
            mapping::finite(&[x, y])?;
        }

        let probe = TouchChange::of(event, |_, _| (0, 0));

        if !self.touch.admits(slot, probe) {
            return Ok(());
        }

        self.classes.require(Capability::Touch)?;

        let change = match event {
            TouchEvent::Down { .. } | TouchEvent::Motion { .. } => {
                let map = self.desktop_map()?;

                TouchChange::of(event, |x, y| map.pixel(x, y))
            }

            TouchEvent::Up | TouchEvent::Cancel => probe,
        };

        self.touch.inject(slot, change)
    }

    fn desktop_map(&mut self) -> Result<DesktopMap, InputError> {
        let generation = self.area.generation();
        let area = match self.area_seen {
            Some((seen, bounds)) if seen == generation => bounds,

            _ => {
                let bounds = self.area.bounds();

                self.area_seen = Some((generation, bounds));
                bounds
            }
        };
        let physical = PhysicalPixels::enter();
        let screens = Screens::query(&physical);

        DesktopMap::new(area, screens.desktop, screens.primary).ok_or(
            InputError::DeviceUnavailable {
                capability: Capability::PointerAbsolute,
            },
        )
    }

    fn desire_locks(&mut self, locks: LockState) -> Result<(), InputError> {
        if self.sync_locks {
            self.lock_sync.desire(locks);
        }

        self.sync_locks()
    }

    fn sync_locks(&mut self) -> Result<(), InputError> {
        if !self.sync_locks {
            return Ok(());
        }

        let now = Instant::now();

        self.lock_sync.report(host_locks());

        let taps = self.lock_sync.due(now);

        if taps.is_empty() {
            return Ok(());
        }

        self.lock_sync.tapped(now);

        let mut inputs = Vec::with_capacity(LOCK_TAP_INPUTS);

        for keycode in taps.keycodes() {
            for pressed in [true, false] {
                inputs.push(input(mapping::key(keycode, pressed)?));
            }
        }

        send(&inputs).map_err(|_| InputError::InjectionBlocked { code: last_error() })
    }

    fn flush(&mut self, results: &mut [Result<(), InputError>]) {
        if self.owners.is_empty() {
            self.pending.clear();
            return;
        }

        let injected = match send(&self.pending) {
            Ok(()) => self.pending.len(),
            Err(injected) => injected,
        };
        let code = last_error();
        let now = Instant::now();

        let mut start = 0;

        for owner in self.owners.drain(..) {
            let end = owner.end.max(start);

            if end == start || end <= injected {
                if let Some(keycode) = owner.keycode {
                    self.lock_sync.key_injected(keycode, now);
                }
            } else {
                results[owner.event] = Err(InputError::InjectionBlocked { code });
            }

            start = end;
        }

        self.pending.clear();
    }

    fn run(&mut self, events: &[InputEvent], results: &mut [Result<(), InputError>]) {
        for (index, event) in events.iter().enumerate() {
            self.stage(index, *event, results);
        }

        self.flush(results);
    }
}

impl InputSink for SendInputInjector {
    fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
        let mut results = [Ok(())];

        self.run(&[event], &mut results);

        let [result] = results;
        result
    }

    fn inject_batch(&mut self, events: &[InputEvent], results: &mut Vec<Result<(), InputError>>) {
        results.clear();
        results.extend(events.iter().map(|_| Ok(())));

        self.run(events, results);
    }
}

fn host_locks() -> LockState {
    let toggled = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key)) } & TOGGLED != 0;

    LockState {
        caps: toggled(VK_CAPITAL),
        num: toggled(VK_NUMLOCK),
    }
}

fn send(inputs: &[INPUT]) -> Result<(), usize> {
    if inputs.is_empty() {
        return Ok(());
    }

    let count = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
    let size = i32::try_from(mem::size_of::<INPUT>()).unwrap_or(i32::MAX);

    let injected = unsafe { SendInput(count, inputs.as_ptr(), size) };

    if injected == count {
        Ok(())
    } else {
        Err(usize::try_from(injected).unwrap_or_default())
    }
}

fn input(synthetic: Synthetic) -> INPUT {
    match synthetic {
        Synthetic::Key { stroke, pressed } => keyboard(stroke, pressed),

        Synthetic::Move { dx, dy } => {
            mouse(dx, dy, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE)
        }

        Synthetic::MoveTo { x, y } => mouse(
            x,
            y,
            0,
            MOUSEEVENTF_MOVE
                | MOUSEEVENTF_MOVE_NOCOALESCE
                | MOUSEEVENTF_ABSOLUTE
                | MOUSEEVENTF_VIRTUALDESK,
        ),

        Synthetic::Button { button, pressed } => {
            let (flags, data) = button_flags(button, pressed);

            mouse(0, 0, data, flags)
        }

        Synthetic::Wheel { delta } => mouse(0, 0, wheel_data(delta), MOUSEEVENTF_WHEEL),
        Synthetic::HorizontalWheel { delta } => mouse(0, 0, wheel_data(delta), MOUSEEVENTF_HWHEEL),
    }
}

fn keyboard(stroke: KeyStroke, pressed: bool) -> INPUT {
    let release = if pressed { 0 } else { KEYEVENTF_KEYUP };
    let (virtual_key, scan, flags) = match stroke {
        KeyStroke::Scancode(Scancode { code, extended }) => (
            0,
            code,
            KEYEVENTF_SCANCODE | if extended { KEYEVENTF_EXTENDEDKEY } else { 0 },
        ),
        KeyStroke::Pause => (VK_PAUSE, PAUSE_SCANCODE, 0),
    };

    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: virtual_key,
                wScan: scan,
                dwFlags: flags | release,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn button_flags(button: MouseButton, pressed: bool) -> (MOUSE_EVENT_FLAGS, u32) {
    let pick = |down, up| if pressed { down } else { up };

    match button {
        MouseButton::Left => (pick(MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP), 0),
        MouseButton::Right => (pick(MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP), 0),
        MouseButton::Middle => (pick(MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP), 0),
        MouseButton::Back => (
            pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP),
            u32::from(XBUTTON1),
        ),
        MouseButton::Forward => (
            pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP),
            u32::from(XBUTTON2),
        ),
    }
}

fn wheel_data(delta: i32) -> u32 {
    u32::from_ne_bytes(delta.to_ne_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyboard_input(input: &INPUT) -> KEYBDINPUT {
        assert_eq!(input.r#type, INPUT_KEYBOARD);

        unsafe { input.Anonymous.ki }
    }

    fn mouse_input(input: &INPUT) -> MOUSEINPUT {
        assert_eq!(input.r#type, INPUT_MOUSE);

        unsafe { input.Anonymous.mi }
    }

    fn disabled() -> InputConfig {
        InputConfig {
            keyboard: false,
            pointer: false,
            touch: false,
            ..InputConfig::default()
        }
    }

    #[test]
    fn scancode_keys_carry_the_extended_and_release_flags() {
        let plain = keyboard_input(&input(Synthetic::Key {
            stroke: KeyStroke::Scancode(Scancode::plain(0x1e)),
            pressed: true,
        }));
        let extended = keyboard_input(&input(Synthetic::Key {
            stroke: KeyStroke::Scancode(Scancode::extended(0x48)),
            pressed: false,
        }));

        assert_eq!(
            (plain.wVk, plain.wScan, plain.dwFlags),
            (0, 0x1e, KEYEVENTF_SCANCODE)
        );
        assert_eq!(
            (extended.wScan, extended.dwFlags),
            (
                0x48,
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
            )
        );
    }

    #[test]
    fn pause_goes_out_as_its_virtual_key() {
        let pause = keyboard_input(&input(Synthetic::Key {
            stroke: KeyStroke::Pause,
            pressed: true,
        }));

        assert_eq!(
            (pause.wVk, pause.wScan, pause.dwFlags),
            (VK_PAUSE, PAUSE_SCANCODE, 0)
        );
    }

    #[test]
    fn motion_is_relative_and_uncoalesced_and_positions_span_the_virtual_desk() {
        let relative = mouse_input(&input(Synthetic::Move { dx: -3, dy: 4 }));
        let absolute = mouse_input(&input(Synthetic::MoveTo { x: 100, y: 65_535 }));

        assert_eq!((relative.dx, relative.dy), (-3, 4));
        assert_eq!(
            relative.dwFlags,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE
        );
        assert_eq!((absolute.dx, absolute.dy), (100, 65_535));
        assert_ne!(absolute.dwFlags & MOUSEEVENTF_ABSOLUTE, 0);
        assert_ne!(absolute.dwFlags & MOUSEEVENTF_VIRTUALDESK, 0);
    }

    #[test]
    fn side_buttons_are_x_buttons_and_wheels_carry_signed_deltas() {
        let back = mouse_input(&input(Synthetic::Button {
            button: MouseButton::Back,
            pressed: true,
        }));
        let forward = mouse_input(&input(Synthetic::Button {
            button: MouseButton::Forward,
            pressed: false,
        }));
        let left = mouse_input(&input(Synthetic::Button {
            button: MouseButton::Left,
            pressed: false,
        }));
        let wheel = mouse_input(&input(Synthetic::Wheel { delta: -120 }));
        let horizontal = mouse_input(&input(Synthetic::HorizontalWheel { delta: 60 }));

        assert_eq!(
            (back.dwFlags, back.mouseData),
            (MOUSEEVENTF_XDOWN, u32::from(XBUTTON1))
        );
        assert_eq!(
            (forward.dwFlags, forward.mouseData),
            (MOUSEEVENTF_XUP, u32::from(XBUTTON2))
        );
        assert_eq!(left.dwFlags, MOUSEEVENTF_LEFTUP);
        assert_eq!(wheel.dwFlags, MOUSEEVENTF_WHEEL);
        assert_eq!(i32::from_ne_bytes(wheel.mouseData.to_ne_bytes()), -120);
        assert_eq!(
            (horizontal.dwFlags, horizontal.mouseData),
            (MOUSEEVENTF_HWHEEL, 60)
        );
    }

    #[test]
    fn disabled_classes_answer_like_the_libei_injector() {
        let mut injector = SendInputInjector::new(&disabled());

        let key = injector.inject(InputEvent::Key {
            keycode: 30,
            pressed: true,
        });
        let motion = injector.inject(InputEvent::PointerMotion { dx: 1.0, dy: 0.0 });
        let absolute = injector.inject(InputEvent::PointerAbsolute { x: 0.5, y: 0.5 });
        let button = injector.inject(InputEvent::PointerButton {
            button: 0x110,
            pressed: true,
        });
        let scroll = injector.inject(InputEvent::Scroll { dx: 0.0, dy: 1.0 });
        let touch = injector.inject(InputEvent::Touch {
            slot: 0,
            event: TouchEvent::Down { x: 0.5, y: 0.5 },
        });
        let stray_lift = injector.inject(InputEvent::Touch {
            slot: 0,
            event: TouchEvent::Up,
        });
        let locks = injector.inject(InputEvent::Locks(LockState {
            caps: true,
            num: false,
        }));

        let capability = |result: Result<(), InputError>| match result {
            Err(InputError::DeviceUnavailable { capability }) => Some(capability),
            _ => None,
        };

        assert_eq!(capability(key), Some(Capability::Keyboard));
        assert_eq!(capability(motion), Some(Capability::Pointer));
        assert_eq!(capability(absolute), Some(Capability::PointerAbsolute));
        assert_eq!(capability(button), Some(Capability::Button));
        assert_eq!(capability(scroll), Some(Capability::Scroll));
        assert_eq!(capability(touch), Some(Capability::Touch));
        assert!(stray_lift.is_ok());
        assert!(locks.is_ok());
        assert!(injector.service().is_ok());
    }

    #[test]
    fn invalid_events_fail_before_anything_is_sent() {
        let mut injector = SendInputInjector::new(&disabled());
        let mut results = Vec::new();

        injector.inject_batch(
            &[
                InputEvent::Key {
                    keycode: 84,
                    pressed: true,
                },
                InputEvent::Key {
                    keycode: 1000,
                    pressed: true,
                },
                InputEvent::PointerButton {
                    button: 0x115,
                    pressed: true,
                },
                InputEvent::PointerMotion {
                    dx: f64::NAN,
                    dy: 0.0,
                },
                InputEvent::Gamepad {
                    slot: 0,
                    event: crate::GamepadEvent::Connected,
                },
            ],
            &mut results,
        );

        assert!(matches!(results[0], Err(InputError::KeycodeUnmapped(84))));
        assert!(matches!(
            results[1],
            Err(InputError::KeycodeOutOfRange(1000))
        ));
        assert!(matches!(
            results[2],
            Err(InputError::ButtonOutOfRange(0x115))
        ));
        assert!(matches!(results[3], Err(InputError::NonFiniteValue)));
        assert!(matches!(results[4], Err(InputError::GamepadUnsupported)));
    }
}
