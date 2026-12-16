use crate::{GamepadEvent, InputError, InputEvent, InputSink, PadFeedback};

pub trait GamepadDevice {
    fn handle(&mut self, event: GamepadEvent) -> Result<(), InputError>;

    fn poll_feedback(&mut self, _out: &mut Vec<PadFeedback>) -> Result<(), InputError> {
        Ok(())
    }
}

pub trait GamepadFactory {
    type Device: GamepadDevice;

    fn create(&mut self, slot: u8) -> Result<Self::Device, InputError>;
}

pub struct GamepadPool<F: GamepadFactory> {
    factory: F,
    slots: Vec<Option<F::Device>>,
}

impl<F: GamepadFactory> GamepadPool<F> {
    pub fn new(factory: F, max_slots: u8) -> Self {
        Self {
            factory,
            slots: (0..max_slots).map(|_| None).collect(),
        }
    }

    pub fn max_slots(&self) -> u8 {
        u8::try_from(self.slots.len()).unwrap_or(u8::MAX)
    }

    pub fn is_connected(&self, slot: u8) -> bool {
        self.slots
            .get(usize::from(slot))
            .is_some_and(Option::is_some)
    }

    pub fn poll_feedback(&mut self, out: &mut Vec<PadFeedback>) -> Result<(), InputError> {
        self.slots
            .iter_mut()
            .flatten()
            .try_for_each(|device| device.poll_feedback(out))
    }

    pub fn handle(&mut self, slot: u8, event: GamepadEvent) -> Result<(), InputError> {
        let entry = self
            .slots
            .get_mut(usize::from(slot))
            .ok_or(InputError::GamepadSlotOutOfRange(slot))?;

        match event {
            GamepadEvent::Connected if entry.is_some() => Ok(()),

            GamepadEvent::Connected => {
                *entry = Some(self.factory.create(slot)?);
                Ok(())
            }

            GamepadEvent::Disconnected => {
                *entry = None;
                Ok(())
            }

            other => entry
                .as_mut()
                .ok_or(InputError::GamepadNotConnected(slot))?
                .handle(other),
        }
    }
}

impl<F: GamepadFactory> InputSink for GamepadPool<F> {
    fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
        match event {
            InputEvent::Gamepad { slot, event } => self.handle(slot, event),
            _ => Err(InputError::NonGamepadEvent),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;
    use crate::{GamepadAxis, GamepadButton, RumbleCommand};

    type Log = Rc<RefCell<Vec<(u8, GamepadEvent)>>>;

    struct FakeDevice {
        slot: u8,
        log: Log,
    }

    impl GamepadDevice for FakeDevice {
        fn handle(&mut self, event: GamepadEvent) -> Result<(), InputError> {
            self.log.borrow_mut().push((self.slot, event));
            Ok(())
        }

        fn poll_feedback(&mut self, out: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            out.push(PadFeedback::Rumble(RumbleCommand {
                strong: 1,
                ..RumbleCommand::stop(self.slot)
            }));
            Ok(())
        }
    }

    struct FakeFactory {
        log: Log,
        created: Vec<u8>,
    }

    impl GamepadFactory for FakeFactory {
        type Device = FakeDevice;

        fn create(&mut self, slot: u8) -> Result<FakeDevice, InputError> {
            self.created.push(slot);
            Ok(FakeDevice {
                slot,
                log: Rc::clone(&self.log),
            })
        }
    }

    fn pool(max_slots: u8) -> (GamepadPool<FakeFactory>, Log) {
        let log = Log::default();
        let factory = FakeFactory {
            log: Rc::clone(&log),
            created: Vec::new(),
        };

        (GamepadPool::new(factory, max_slots), log)
    }

    fn button(pressed: bool) -> GamepadEvent {
        GamepadEvent::Button {
            button: GamepadButton::SOUTH,
            pressed,
        }
    }

    #[test]
    fn events_before_connect_are_rejected() {
        let (mut pool, _) = pool(4);

        let result = pool.handle(1, button(true));

        assert!(matches!(result, Err(InputError::GamepadNotConnected(1))));
    }

    #[test]
    fn slots_beyond_the_configured_maximum_are_rejected() {
        let (mut pool, _) = pool(2);

        let connect = pool.handle(2, GamepadEvent::Connected);
        let press = pool.handle(200, button(true));

        assert!(matches!(connect, Err(InputError::GamepadSlotOutOfRange(2))));
        assert!(matches!(press, Err(InputError::GamepadSlotOutOfRange(200))));
        assert_eq!(pool.max_slots(), 2);
    }

    #[test]
    fn connected_slot_forwards_reports_to_its_own_device() {
        let (mut pool, log) = pool(4);

        pool.handle(0, GamepadEvent::Connected).unwrap();
        pool.handle(3, GamepadEvent::Connected).unwrap();
        pool.handle(3, button(true)).unwrap();
        pool.handle(
            0,
            GamepadEvent::Axis {
                axis: GamepadAxis::LEFT_X,
                value: 1.0,
            },
        )
        .unwrap();

        let log = log.borrow();

        assert_eq!(log.len(), 2);
        assert_eq!(log[0].0, 3);
        assert_eq!(log[1].0, 0);
        assert!(pool.is_connected(0) && pool.is_connected(3));
        assert!(!pool.is_connected(1));
    }

    #[test]
    fn disconnect_drops_the_device_and_later_events_fail() {
        let (mut pool, _) = pool(4);

        pool.handle(2, GamepadEvent::Connected).unwrap();

        pool.handle(2, GamepadEvent::Disconnected).unwrap();

        let result = pool.handle(2, button(true));

        assert!(!pool.is_connected(2));
        assert!(matches!(result, Err(InputError::GamepadNotConnected(2))));
    }

    #[test]
    fn disconnecting_an_empty_slot_is_fine() {
        let (mut pool, _) = pool(4);

        assert!(pool.handle(1, GamepadEvent::Disconnected).is_ok());
    }

    #[test]
    fn connecting_an_occupied_slot_keeps_its_device() {
        let (mut pool, log) = pool(4);

        pool.handle(0, GamepadEvent::Connected).unwrap();
        pool.handle(0, button(true)).unwrap();
        pool.handle(0, GamepadEvent::Connected).unwrap();
        pool.handle(0, button(false)).unwrap();

        assert_eq!(pool.factory.created, vec![0]);
        assert!(pool.is_connected(0));
        assert_eq!(log.borrow().len(), 2);
    }

    #[test]
    fn disconnecting_then_connecting_creates_a_fresh_device() {
        let (mut pool, _) = pool(4);

        pool.handle(0, GamepadEvent::Connected).unwrap();
        pool.handle(0, GamepadEvent::Disconnected).unwrap();
        pool.handle(0, GamepadEvent::Connected).unwrap();

        assert_eq!(pool.factory.created, vec![0, 0]);
    }

    #[test]
    fn rumble_is_collected_from_connected_slots_only() {
        let (mut pool, _) = pool(4);

        pool.handle(1, GamepadEvent::Connected).unwrap();
        pool.handle(3, GamepadEvent::Connected).unwrap();
        pool.handle(1, GamepadEvent::Disconnected).unwrap();

        let mut out = Vec::new();

        pool.poll_feedback(&mut out).unwrap();

        assert_eq!(
            out.iter().map(PadFeedback::slot).collect::<Vec<_>>(),
            vec![3]
        );
    }

    #[test]
    fn sink_routes_gamepad_events_and_refuses_the_rest() {
        let (mut pool, log) = pool(4);

        pool.inject(InputEvent::Gamepad {
            slot: 0,
            event: GamepadEvent::Connected,
        })
        .unwrap();
        pool.inject(InputEvent::Gamepad {
            slot: 0,
            event: button(true),
        })
        .unwrap();

        let other = pool.inject(InputEvent::Key {
            keycode: 30,
            pressed: true,
        });

        assert_eq!(log.borrow().len(), 1);
        assert!(matches!(other, Err(InputError::NonGamepadEvent)));
    }
}
