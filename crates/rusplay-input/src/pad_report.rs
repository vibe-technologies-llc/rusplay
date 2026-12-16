pub(crate) mod dualshock4;

use crate::{GamepadAxis, GamepadButton, GamepadEvent, InputError, SensorKind};

pub(crate) const TOUCHPAD_WIDTH: u16 = 1920;
pub(crate) const TOUCH_POINTS: usize = 2;
pub(crate) const TOUCH_INACTIVE: u8 = 0x80;
pub(crate) const TOUCH_ID_MASK: u8 = 0x7f;
const ACCEL_RAW_PER_G: f32 = 8192.0;
const GYRO_RAW_PER_DEGREE_PER_SECOND: f32 = 16.0;
pub(crate) const STANDARD_GRAVITY: f32 = 9.806_65;
pub(crate) const TRIGGER_BUTTON_THRESHOLD: u8 = 32;
pub(crate) const HAT_NEUTRAL: u8 = 8;

pub(crate) const BUTTONS0_SQUARE: u8 = 0x10;
pub(crate) const BUTTONS0_CROSS: u8 = 0x20;
pub(crate) const BUTTONS0_CIRCLE: u8 = 0x40;
pub(crate) const BUTTONS0_TRIANGLE: u8 = 0x80;
pub(crate) const BUTTONS1_L1: u8 = 0x01;
pub(crate) const BUTTONS1_R1: u8 = 0x02;
pub(crate) const BUTTONS1_L2: u8 = 0x04;
pub(crate) const BUTTONS1_R2: u8 = 0x08;
pub(crate) const BUTTONS1_CREATE: u8 = 0x10;
pub(crate) const BUTTONS1_OPTIONS: u8 = 0x20;
pub(crate) const BUTTONS1_L3: u8 = 0x40;
pub(crate) const BUTTONS1_R3: u8 = 0x80;
pub(crate) const BUTTONS2_HOME: u8 = 0x01;
pub(crate) const BUTTONS2_TOUCHPAD: u8 = 0x02;

pub(crate) fn put_i16(report: &mut [u8], offset: usize, value: i16) {
    report[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Contact {
    id: u8,
    x: u16,
    y: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PadReportState {
    sticks: [u8; 4],
    triggers: [u8; 2],
    held: u16,
    gyro: [i16; 3],
    accel: [i16; 3],
    contacts: [Option<Contact>; TOUCH_POINTS],
    next_contact_id: u8,
    touchpad_height: u16,
}

impl PadReportState {
    pub(crate) fn with_touchpad_height(touchpad_height: u16) -> Self {
        Self {
            sticks: [stick_byte(0.0); 4],
            triggers: [0; 2],
            held: 0,
            gyro: [0; 3],
            accel: [0; 3],
            contacts: [None; TOUCH_POINTS],
            next_contact_id: 0,
            touchpad_height,
        }
    }

    pub(crate) fn sticks(&self) -> [u8; 4] {
        self.sticks
    }

    pub(crate) fn triggers(&self) -> [u8; 2] {
        self.triggers
    }

    pub(crate) fn gyro(&self) -> [i16; 3] {
        self.gyro
    }

    pub(crate) fn accel(&self) -> [i16; 3] {
        self.accel
    }

    pub(crate) fn contacts(&self) -> [Option<Contact>; TOUCH_POINTS] {
        self.contacts
    }

    pub(crate) fn apply(&mut self, event: GamepadEvent) -> Result<bool, InputError> {
        match event {
            GamepadEvent::Connected | GamepadEvent::Disconnected => Ok(false),
            GamepadEvent::Button { button, pressed } => self.set_button(button, pressed),
            GamepadEvent::Axis { axis, value } => self.set_axis(axis, value),
            GamepadEvent::Sensor { sensor, x, y, z } => self.set_sensor(sensor, [x, y, z]),
            GamepadEvent::TouchpadDown { finger, x, y }
            | GamepadEvent::TouchpadMotion { finger, x, y } => self.touch(finger, x, y),
            GamepadEvent::TouchpadUp { finger } => Ok(self.lift(finger)),
        }
    }

    fn set_button(&mut self, button: GamepadButton, pressed: bool) -> Result<bool, InputError> {
        if button.0 > GamepadButton::TOUCHPAD.0 {
            return Err(InputError::GamepadButtonUnknown(button.0));
        }

        let bit = 1u16 << button.0;
        let before = self.held;

        if pressed {
            self.held |= bit;
        } else {
            self.held &= !bit;
        }

        Ok(self.held != before)
    }

    fn set_axis(&mut self, axis: GamepadAxis, value: f32) -> Result<bool, InputError> {
        if !value.is_finite() {
            return Err(InputError::NonFiniteValue);
        }

        let (target, byte) = match axis {
            GamepadAxis::LEFT_X => (&mut self.sticks[0], stick_byte(value)),
            GamepadAxis::LEFT_Y => (&mut self.sticks[1], stick_byte(value)),
            GamepadAxis::RIGHT_X => (&mut self.sticks[2], stick_byte(value)),
            GamepadAxis::RIGHT_Y => (&mut self.sticks[3], stick_byte(value)),
            GamepadAxis::LEFT_TRIGGER => (&mut self.triggers[0], trigger_byte(value)),
            GamepadAxis::RIGHT_TRIGGER => (&mut self.triggers[1], trigger_byte(value)),
            GamepadAxis(unknown) => return Err(InputError::GamepadAxisUnknown(unknown)),
        };

        let changed = *target != byte;

        *target = byte;

        Ok(changed)
    }

    fn set_sensor(&mut self, sensor: SensorKind, values: [f32; 3]) -> Result<bool, InputError> {
        if values.iter().any(|value| !value.is_finite()) {
            return Err(InputError::NonFiniteValue);
        }

        let (target, raw) = match sensor {
            SensorKind::Gyro => (&mut self.gyro, values.map(gyro_raw)),
            SensorKind::Accel => (&mut self.accel, values.map(accel_raw)),
        };

        *target = raw;

        Ok(true)
    }

    fn touch(&mut self, finger: u8, x: f32, y: f32) -> Result<bool, InputError> {
        if !x.is_finite() || !y.is_finite() {
            return Err(InputError::NonFiniteValue);
        }

        let Some(slot) = self.contacts.get_mut(usize::from(finger)) else {
            return Ok(false);
        };
        let id = if let Some(contact) = slot {
            contact.id
        } else {
            let id = self.next_contact_id;

            self.next_contact_id = (id + 1) & TOUCH_ID_MASK;
            id
        };

        *slot = Some(Contact {
            id,
            x: touch_coordinate(x, TOUCHPAD_WIDTH),
            y: touch_coordinate(y, self.touchpad_height),
        });

        Ok(true)
    }

    fn lift(&mut self, finger: u8) -> bool {
        self.contacts
            .get_mut(usize::from(finger))
            .is_some_and(|slot| slot.take().is_some())
    }

    fn is_held(&self, button: GamepadButton) -> bool {
        self.held & (1 << button.0) != 0
    }

    fn hat(&self) -> u8 {
        let axis = |positive, negative| {
            i8::from(self.is_held(positive)) - i8::from(self.is_held(negative))
        };

        match (
            axis(GamepadButton::DPAD_RIGHT, GamepadButton::DPAD_LEFT),
            axis(GamepadButton::DPAD_DOWN, GamepadButton::DPAD_UP),
        ) {
            (0, -1) => 0,
            (1, -1) => 1,
            (1, 0) => 2,
            (1, 1) => 3,
            (0, 1) => 4,
            (-1, 1) => 5,
            (-1, 0) => 6,
            (-1, -1) => 7,
            _ => HAT_NEUTRAL,
        }
    }

    pub(crate) fn button_bytes(&self) -> [u8; 3] {
        let face = [
            (GamepadButton::WEST, BUTTONS0_SQUARE),
            (GamepadButton::SOUTH, BUTTONS0_CROSS),
            (GamepadButton::EAST, BUTTONS0_CIRCLE),
            (GamepadButton::NORTH, BUTTONS0_TRIANGLE),
        ];
        let middle = [
            (GamepadButton::LEFT_SHOULDER, BUTTONS1_L1),
            (GamepadButton::RIGHT_SHOULDER, BUTTONS1_R1),
            (GamepadButton::BACK, BUTTONS1_CREATE),
            (GamepadButton::START, BUTTONS1_OPTIONS),
            (GamepadButton::LEFT_STICK, BUTTONS1_L3),
            (GamepadButton::RIGHT_STICK, BUTTONS1_R3),
        ];
        let system = [
            (GamepadButton::GUIDE, BUTTONS2_HOME),
            (GamepadButton::TOUCHPAD, BUTTONS2_TOUCHPAD),
        ];
        let collect = |table: &[(GamepadButton, u8)]| {
            table
                .iter()
                .filter(|(button, _)| self.is_held(*button))
                .fold(0, |bits, (_, bit)| bits | bit)
        };

        let mut buttons1 = collect(&middle);

        for (trigger, bit) in [(0, BUTTONS1_L2), (1, BUTTONS1_R2)] {
            if self.triggers[trigger] >= TRIGGER_BUTTON_THRESHOLD {
                buttons1 |= bit;
            }
        }

        [self.hat() | collect(&face), buttons1, collect(&system)]
    }
}

pub(crate) fn touch_point(contact: Option<Contact>) -> [u8; 4] {
    match contact {
        Some(Contact { id, x, y }) => {
            let [x_low, x_high] = x.to_le_bytes();
            let [y_low, y_high] = y.to_le_bytes();

            [
                id & TOUCH_ID_MASK,
                x_low,
                (x_high & 0x0f) | ((y_low & 0x0f) << 4),
                (y_low >> 4) | ((y_high & 0x0f) << 4),
            ]
        }

        None => [TOUCH_INACTIVE, 0, 0, 0],
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn stick_byte(value: f32) -> u8 {
    ((value.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn trigger_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn touch_coordinate(value: f32, extent: u16) -> u16 {
    (value.clamp(0.0, 1.0) * f32::from(extent - 1)).round() as u16
}

#[allow(clippy::cast_possible_truncation)]
fn saturate_i16(value: f32) -> i16 {
    value
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

fn gyro_raw(radians_per_second: f32) -> i16 {
    saturate_i16(radians_per_second.to_degrees() * GYRO_RAW_PER_DEGREE_PER_SECOND)
}

fn accel_raw(metres_per_second_squared: f32) -> i16 {
    saturate_i16(metres_per_second_squared / STANDARD_GRAVITY * ACCEL_RAW_PER_G)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEIGHT: u16 = 942;

    #[test]
    fn contact_id_wraps_inside_seven_bits() {
        let mut state = PadReportState {
            next_contact_id: 127,
            ..PadReportState::with_touchpad_height(HEIGHT)
        };
        let down = GamepadEvent::TouchpadDown {
            finger: 0,
            x: 0.0,
            y: 0.0,
        };

        state.apply(down).unwrap();

        let first = touch_point(state.contacts()[0])[0];

        state.apply(GamepadEvent::TouchpadUp { finger: 0 }).unwrap();
        state.apply(down).unwrap();

        let second = touch_point(state.contacts()[0])[0];

        assert_eq!((first, second), (127, 0));
    }
}
