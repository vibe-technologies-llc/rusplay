use crate::{
    GamepadAxis, GamepadButton, GamepadEvent, InputError,
    pad_report::trigger_byte,
    win32::vigem::protocol::{
        XUSB_A, XUSB_B, XUSB_BACK, XUSB_DPAD_DOWN, XUSB_DPAD_LEFT, XUSB_DPAD_RIGHT, XUSB_DPAD_UP,
        XUSB_GUIDE, XUSB_LEFT_SHOULDER, XUSB_LEFT_THUMB, XUSB_RIGHT_SHOULDER, XUSB_RIGHT_THUMB,
        XUSB_START, XUSB_X, XUSB_Y, XusbReport,
    },
};

const THUMB_NEGATIVE_SCALE: f32 = 32768.0;
const THUMB_POSITIVE_SCALE: f32 = 32767.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct XusbState {
    report: XusbReport,
}

impl XusbState {
    pub fn report(&self) -> XusbReport {
        self.report
    }

    pub fn apply(&mut self, event: GamepadEvent) -> Result<bool, InputError> {
        let before = self.report;

        match event {
            GamepadEvent::Connected
            | GamepadEvent::Disconnected
            | GamepadEvent::Button {
                button: GamepadButton::TOUCHPAD,
                ..
            }
            | GamepadEvent::Sensor { .. }
            | GamepadEvent::TouchpadDown { .. }
            | GamepadEvent::TouchpadMotion { .. }
            | GamepadEvent::TouchpadUp { .. } => {}

            GamepadEvent::Button { button, pressed } => {
                let bit = button_bit(button)?;

                if pressed {
                    self.report.buttons |= bit;
                } else {
                    self.report.buttons &= !bit;
                }
            }

            GamepadEvent::Axis { axis, value } => self.set_axis(axis, value)?,
        }

        Ok(self.report != before)
    }

    fn set_axis(&mut self, axis: GamepadAxis, value: f32) -> Result<(), InputError> {
        if !value.is_finite() {
            return Err(InputError::NonFiniteValue);
        }

        let report = &mut self.report;

        match axis {
            GamepadAxis::LEFT_X => report.thumb_lx = thumb(value),
            GamepadAxis::LEFT_Y => report.thumb_ly = thumb(-value),
            GamepadAxis::RIGHT_X => report.thumb_rx = thumb(value),
            GamepadAxis::RIGHT_Y => report.thumb_ry = thumb(-value),
            GamepadAxis::LEFT_TRIGGER => report.left_trigger = trigger_byte(value),
            GamepadAxis::RIGHT_TRIGGER => report.right_trigger = trigger_byte(value),
            GamepadAxis(unknown) => return Err(InputError::GamepadAxisUnknown(unknown)),
        }

        Ok(())
    }
}

fn button_bit(button: GamepadButton) -> Result<u16, InputError> {
    match button {
        GamepadButton::SOUTH => Ok(XUSB_A),
        GamepadButton::EAST => Ok(XUSB_B),
        GamepadButton::WEST => Ok(XUSB_X),
        GamepadButton::NORTH => Ok(XUSB_Y),
        GamepadButton::BACK => Ok(XUSB_BACK),
        GamepadButton::GUIDE => Ok(XUSB_GUIDE),
        GamepadButton::START => Ok(XUSB_START),
        GamepadButton::LEFT_STICK => Ok(XUSB_LEFT_THUMB),
        GamepadButton::RIGHT_STICK => Ok(XUSB_RIGHT_THUMB),
        GamepadButton::LEFT_SHOULDER => Ok(XUSB_LEFT_SHOULDER),
        GamepadButton::RIGHT_SHOULDER => Ok(XUSB_RIGHT_SHOULDER),
        GamepadButton::DPAD_UP => Ok(XUSB_DPAD_UP),
        GamepadButton::DPAD_DOWN => Ok(XUSB_DPAD_DOWN),
        GamepadButton::DPAD_LEFT => Ok(XUSB_DPAD_LEFT),
        GamepadButton::DPAD_RIGHT => Ok(XUSB_DPAD_RIGHT),
        GamepadButton(unknown) => Err(InputError::GamepadButtonUnknown(unknown)),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn thumb(value: f32) -> i16 {
    let clamped = value.clamp(-1.0, 1.0);
    let scale = if clamped < 0.0 {
        THUMB_NEGATIVE_SCALE
    } else {
        THUMB_POSITIVE_SCALE
    };

    (clamped * scale).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SensorKind;

    fn press(state: &mut XusbState, button: GamepadButton, pressed: bool) -> bool {
        state
            .apply(GamepadEvent::Button { button, pressed })
            .unwrap()
    }

    fn axis(state: &mut XusbState, axis: GamepadAxis, value: f32) -> bool {
        state.apply(GamepadEvent::Axis { axis, value }).unwrap()
    }

    #[test]
    fn every_pad_button_lands_on_its_xusb_bit() {
        let expected = [
            (GamepadButton::SOUTH, XUSB_A),
            (GamepadButton::EAST, XUSB_B),
            (GamepadButton::WEST, XUSB_X),
            (GamepadButton::NORTH, XUSB_Y),
            (GamepadButton::BACK, XUSB_BACK),
            (GamepadButton::GUIDE, XUSB_GUIDE),
            (GamepadButton::START, XUSB_START),
            (GamepadButton::LEFT_STICK, XUSB_LEFT_THUMB),
            (GamepadButton::RIGHT_STICK, XUSB_RIGHT_THUMB),
            (GamepadButton::LEFT_SHOULDER, XUSB_LEFT_SHOULDER),
            (GamepadButton::RIGHT_SHOULDER, XUSB_RIGHT_SHOULDER),
            (GamepadButton::DPAD_UP, XUSB_DPAD_UP),
            (GamepadButton::DPAD_DOWN, XUSB_DPAD_DOWN),
            (GamepadButton::DPAD_LEFT, XUSB_DPAD_LEFT),
            (GamepadButton::DPAD_RIGHT, XUSB_DPAD_RIGHT),
        ];

        for (button, bit) in expected {
            let mut state = XusbState::default();

            assert!(press(&mut state, button, true));
            assert_eq!(state.report().buttons, bit, "{button:?}");
            assert!(press(&mut state, button, false));
            assert_eq!(state.report().buttons, 0);
        }
    }

    #[test]
    fn sticks_are_signed_with_up_positive_and_triggers_a_byte() {
        let mut state = XusbState::default();

        axis(&mut state, GamepadAxis::LEFT_X, -1.0);
        axis(&mut state, GamepadAxis::LEFT_Y, 1.0);
        axis(&mut state, GamepadAxis::RIGHT_X, 1.0);
        axis(&mut state, GamepadAxis::RIGHT_Y, -0.5);
        axis(&mut state, GamepadAxis::LEFT_TRIGGER, 1.0);
        axis(&mut state, GamepadAxis::RIGHT_TRIGGER, 2.0);

        let report = state.report();

        assert_eq!(report.thumb_lx, -32768);
        assert_eq!(report.thumb_ly, -32768);
        assert_eq!(report.thumb_rx, 32767);
        assert_eq!(report.thumb_ry, 16384);
        assert_eq!(report.left_trigger, 255);
        assert_eq!(report.right_trigger, 255);
    }

    #[test]
    fn unchanged_values_ask_for_no_report() {
        let mut state = XusbState::default();

        assert!(press(&mut state, GamepadButton::SOUTH, true));
        assert!(!press(&mut state, GamepadButton::SOUTH, true));
        assert!(axis(&mut state, GamepadAxis::LEFT_X, 0.25));
        assert!(!axis(&mut state, GamepadAxis::LEFT_X, 0.25));
    }

    #[test]
    fn motion_touchpad_and_its_click_are_accepted_and_ignored() {
        let mut state = XusbState::default();

        let ignored = [
            GamepadEvent::Sensor {
                sensor: SensorKind::Gyro,
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
            GamepadEvent::TouchpadDown {
                finger: 0,
                x: 0.5,
                y: 0.5,
            },
            GamepadEvent::TouchpadUp { finger: 0 },
            GamepadEvent::Button {
                button: GamepadButton::TOUCHPAD,
                pressed: true,
            },
        ];

        for event in ignored {
            assert!(!state.apply(event).unwrap());
        }

        assert_eq!(state.report(), XusbReport::default());
    }

    #[test]
    fn unknown_ids_and_non_finite_values_are_errors() {
        let mut state = XusbState::default();

        assert!(matches!(
            state.apply(GamepadEvent::Button {
                button: GamepadButton(16),
                pressed: true
            }),
            Err(InputError::GamepadButtonUnknown(16))
        ));
        assert!(matches!(
            state.apply(GamepadEvent::Axis {
                axis: GamepadAxis(6),
                value: 0.0
            }),
            Err(InputError::GamepadAxisUnknown(6))
        ));
        assert!(matches!(
            state.apply(GamepadEvent::Axis {
                axis: GamepadAxis::LEFT_X,
                value: f32::NAN
            }),
            Err(InputError::NonFiniteValue)
        ));
    }
}
