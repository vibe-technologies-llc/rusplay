use std::{
    io, thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{ERROR_NOT_READY, POINT},
    UI::{
        Input::Pointer::{
            InitializeTouchInjection, InjectTouchInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
            POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
            POINTER_FLAGS, POINTER_INFO, POINTER_TOUCH_INFO, TOUCH_FEEDBACK_DEFAULT,
        },
        WindowsAndMessaging::PT_TOUCH,
    },
};

use crate::{
    InputError, MAX_TOUCHES, TouchEvent,
    win32::desktop::{PhysicalPixels, last_error},
};

pub(super) const TOUCH_REFRESH: Duration = Duration::from_millis(50);

const NOT_READY_RETRIES: u32 = 4;
const NOT_READY_PAUSE: Duration = Duration::from_micros(200);

const HELD: POINTER_FLAGS = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE;
const PRESSED: POINTER_FLAGS = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN;
const LIFTED: POINTER_FLAGS = POINTER_FLAG_UP;
const CANCELLED: POINTER_FLAGS = POINTER_FLAG_UP | POINTER_FLAG_CANCELED;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Contact {
    pub id: u8,
    pub x: i32,
    pub y: i32,
    pub flags: POINTER_FLAGS,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TouchChange {
    Down { x: i32, y: i32 },
    Motion { x: i32, y: i32 },
    Up,
    Cancel,
}

impl TouchChange {
    pub fn of(event: TouchEvent, position: impl FnOnce(f64, f64) -> (i32, i32)) -> Self {
        match event {
            TouchEvent::Down { x, y } => {
                let (x, y) = position(x, y);

                Self::Down { x, y }
            }

            TouchEvent::Motion { x, y } => {
                let (x, y) = position(x, y);

                Self::Motion { x, y }
            }

            TouchEvent::Up => Self::Up,
            TouchEvent::Cancel => Self::Cancel,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Contacts {
    held: [Option<(i32, i32)>; MAX_TOUCHES],
}

impl Contacts {
    pub fn is_empty(&self) -> bool {
        self.held.iter().all(Option::is_none)
    }

    pub fn clear(&mut self) {
        self.held = [None; MAX_TOUCHES];
    }

    pub fn admits(&self, slot: u8, change: TouchChange) -> bool {
        let held = self
            .held
            .get(usize::from(slot))
            .is_some_and(Option::is_some);

        match change {
            TouchChange::Down { .. } => usize::from(slot) < MAX_TOUCHES && !held,
            TouchChange::Motion { .. } | TouchChange::Up | TouchChange::Cancel => held,
        }
    }

    pub fn frame(&self, slot: u8, change: TouchChange, out: &mut Vec<Contact>) {
        out.clear();
        out.extend(self.others(slot));

        let last = self.held.get(usize::from(slot)).copied().flatten();
        let changed = match (change, last) {
            (TouchChange::Down { x, y }, _) => Some((x, y, PRESSED)),
            (TouchChange::Motion { x, y }, _) => Some((x, y, HELD)),
            (TouchChange::Up, Some((x, y))) => Some((x, y, LIFTED)),
            (TouchChange::Cancel, Some((x, y))) => Some((x, y, CANCELLED)),
            (TouchChange::Up | TouchChange::Cancel, None) => None,
        };

        if let Some((x, y, flags)) = changed {
            out.push(Contact {
                id: slot,
                x,
                y,
                flags,
            });
        }
    }

    pub fn refresh(&self, out: &mut Vec<Contact>) {
        out.clear();
        out.extend(self.others(u8::MAX));
    }

    pub fn apply(&mut self, slot: u8, change: TouchChange) {
        let Some(entry) = self.held.get_mut(usize::from(slot)) else {
            return;
        };

        *entry = match change {
            TouchChange::Down { x, y } | TouchChange::Motion { x, y } => Some((x, y)),
            TouchChange::Up | TouchChange::Cancel => None,
        };
    }

    fn others(&self, slot: u8) -> impl Iterator<Item = Contact> + '_ {
        self.held
            .iter()
            .zip(0u8..)
            .filter(move |(_, id)| *id != slot)
            .filter_map(|(held, id)| {
                held.map(|(x, y)| Contact {
                    id,
                    x,
                    y,
                    flags: HELD,
                })
            })
    }
}

#[derive(Debug)]
enum Injection {
    Uninitialised,
    Ready,
    Unavailable(i32),
}

pub(super) struct TouchInjector {
    injection: Injection,
    contacts: Contacts,
    frame: Vec<Contact>,
    infos: Vec<POINTER_TOUCH_INFO>,
    last_frame: Option<Instant>,
}

impl TouchInjector {
    pub fn new() -> Self {
        Self {
            injection: Injection::Uninitialised,
            contacts: Contacts::default(),
            frame: Vec::with_capacity(MAX_TOUCHES),
            infos: Vec::with_capacity(MAX_TOUCHES),
            last_frame: None,
        }
    }

    pub fn admits(&self, slot: u8, change: TouchChange) -> bool {
        self.contacts.admits(slot, change)
    }

    pub fn inject(&mut self, slot: u8, change: TouchChange) -> Result<(), InputError> {
        self.ready()?;
        self.contacts.frame(slot, change, &mut self.frame);
        self.send()?;
        self.contacts.apply(slot, change);

        Ok(())
    }

    pub fn refresh(&mut self, now: Instant) -> Result<(), InputError> {
        let due = self
            .last_frame
            .is_none_or(|last| now.duration_since(last) >= TOUCH_REFRESH);

        if self.contacts.is_empty() || !due {
            return Ok(());
        }

        self.contacts.refresh(&mut self.frame);
        self.send()
    }

    fn ready(&mut self) -> Result<(), InputError> {
        match self.injection {
            Injection::Ready => Ok(()),
            Injection::Unavailable(code) => Err(InputError::TouchInjectionUnavailable(
                io::Error::from_raw_os_error(code),
            )),

            Injection::Uninitialised => {
                let max_count = u32::try_from(MAX_TOUCHES).unwrap_or(u32::MAX);

                if unsafe { InitializeTouchInjection(max_count, TOUCH_FEEDBACK_DEFAULT) } != 0 {
                    self.injection = Injection::Ready;
                    return Ok(());
                }

                let code = os_code(last_error());

                self.injection = Injection::Unavailable(code);
                Err(InputError::TouchInjectionUnavailable(
                    io::Error::from_raw_os_error(code),
                ))
            }
        }
    }

    fn send(&mut self) -> Result<(), InputError> {
        self.infos.clear();
        self.infos
            .extend(self.frame.iter().map(|contact| touch_info(*contact)));

        let count = u32::try_from(self.infos.len()).unwrap_or(u32::MAX);
        let _physical = PhysicalPixels::enter();
        let mut retries = 0;

        loop {
            if unsafe { InjectTouchInput(count, self.infos.as_ptr()) } != 0 {
                self.last_frame = Some(Instant::now());
                return Ok(());
            }

            let code = last_error();

            if code == ERROR_NOT_READY && retries < NOT_READY_RETRIES {
                retries += 1;
                thread::sleep(NOT_READY_PAUSE);
                continue;
            }

            self.contacts.clear();
            return Err(InputError::TouchInjection(io::Error::from_raw_os_error(
                os_code(code),
            )));
        }
    }
}

fn touch_info(contact: Contact) -> POINTER_TOUCH_INFO {
    POINTER_TOUCH_INFO {
        pointerInfo: POINTER_INFO {
            pointerType: PT_TOUCH,
            pointerId: u32::from(contact.id),
            pointerFlags: contact.flags,
            ptPixelLocation: POINT {
                x: contact.x,
                y: contact.y,
            },
            ..POINTER_INFO::default()
        },
        ..POINTER_TOUCH_INFO::default()
    }
}

fn os_code(code: u32) -> i32 {
    i32::from_ne_bytes(code.to_ne_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(x: i32, y: i32) -> TouchChange {
        TouchChange::Down { x, y }
    }

    fn contact(id: u8, x: i32, y: i32, flags: POINTER_FLAGS) -> Contact {
        Contact { id, x, y, flags }
    }

    #[test]
    fn a_down_presses_the_new_contact_and_holds_the_others() {
        let mut contacts = Contacts::default();
        let mut frame = Vec::new();

        contacts.apply(3, down(10, 20));
        contacts.frame(5, down(30, 40), &mut frame);

        assert_eq!(
            frame,
            [contact(3, 10, 20, HELD), contact(5, 30, 40, PRESSED)]
        );
    }

    #[test]
    fn up_and_cancel_lift_at_the_last_position() {
        let mut contacts = Contacts::default();
        let mut lifted = Vec::new();
        let mut cancelled = Vec::new();

        contacts.apply(0, down(1, 2));
        contacts.apply(0, TouchChange::Motion { x: 7, y: 8 });
        contacts.frame(0, TouchChange::Up, &mut lifted);
        contacts.frame(0, TouchChange::Cancel, &mut cancelled);

        assert_eq!(lifted, [contact(0, 7, 8, LIFTED)]);
        assert_eq!(cancelled, [contact(0, 7, 8, CANCELLED)]);

        contacts.apply(0, TouchChange::Up);

        assert!(contacts.is_empty());
    }

    #[test]
    fn invalid_transitions_are_not_admitted() {
        let mut contacts = Contacts::default();

        assert!(contacts.admits(0, down(0, 0)));
        assert!(!contacts.admits(0, TouchChange::Up));
        assert!(!contacts.admits(0, TouchChange::Cancel));
        assert!(!contacts.admits(0, TouchChange::Motion { x: 0, y: 0 }));
        assert!(!contacts.admits(16, down(0, 0)));

        contacts.apply(0, down(0, 0));

        assert!(!contacts.admits(0, down(0, 0)));
        assert!(contacts.admits(0, TouchChange::Up));
    }

    #[test]
    fn a_refresh_repeats_every_held_contact_in_place() {
        let mut contacts = Contacts::default();
        let mut frame = Vec::new();

        contacts.apply(1, down(5, 6));
        contacts.apply(2, down(7, 8));
        contacts.refresh(&mut frame);

        assert_eq!(frame, [contact(1, 5, 6, HELD), contact(2, 7, 8, HELD)]);
    }

    #[test]
    fn positions_are_mapped_for_downs_and_motion_only() {
        let place = |x: f64, y: f64| (if x > y { 3 } else { 4 }, 5);

        let pressed = TouchChange::of(TouchEvent::Down { x: 1.0, y: 0.5 }, place);
        let moved = TouchChange::of(TouchEvent::Motion { x: 0.5, y: 1.0 }, place);
        let lifted = TouchChange::of(TouchEvent::Up, place);
        let cancelled = TouchChange::of(TouchEvent::Cancel, place);

        assert_eq!(pressed, TouchChange::Down { x: 3, y: 5 });
        assert_eq!(moved, TouchChange::Motion { x: 4, y: 5 });
        assert_eq!(lifted, TouchChange::Up);
        assert_eq!(cancelled, TouchChange::Cancel);
    }
}
