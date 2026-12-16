use crate::{
    InputError, KeySet,
    scancode::{KeyStroke, key_stroke},
};

const WHEEL_DELTA: f64 = 120.0;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Synthetic {
    Key { stroke: KeyStroke, pressed: bool },
    Move { dx: i32, dy: i32 },
    MoveTo { x: i32, y: i32 },
    Button { button: MouseButton, pressed: bool },
    Wheel { delta: i32 },
    HorizontalWheel { delta: i32 },
}

pub(super) fn key(keycode: u32, pressed: bool) -> Result<Synthetic, InputError> {
    if keycode >= KeySet::CAPACITY {
        return Err(InputError::KeycodeOutOfRange(keycode));
    }

    let stroke = key_stroke(keycode).ok_or(InputError::KeycodeUnmapped(keycode))?;

    Ok(Synthetic::Key { stroke, pressed })
}

pub(super) fn button(code: u32, pressed: bool) -> Result<Synthetic, InputError> {
    let button = match code {
        BTN_LEFT => MouseButton::Left,
        BTN_RIGHT => MouseButton::Right,
        BTN_MIDDLE => MouseButton::Middle,
        BTN_SIDE => MouseButton::Back,
        BTN_EXTRA => MouseButton::Forward,
        other => return Err(InputError::ButtonOutOfRange(other)),
    };

    Ok(Synthetic::Button { button, pressed })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Carry(f64);

impl Carry {
    #[allow(clippy::cast_possible_truncation)]
    fn take(&mut self, value: f64) -> i32 {
        let total = value + self.0;
        let whole = total
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX));

        self.0 = total - whole;
        whole as i32
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Accumulator {
    motion_x: Carry,
    motion_y: Carry,
    wheel: Carry,
    horizontal_wheel: Carry,
}

impl Accumulator {
    pub fn motion(&mut self, dx: f64, dy: f64) -> Result<Option<Synthetic>, InputError> {
        finite(&[dx, dy])?;

        let dx = self.motion_x.take(dx);
        let dy = self.motion_y.take(dy);

        Ok((dx != 0 || dy != 0).then_some(Synthetic::Move { dx, dy }))
    }

    pub fn scroll(&mut self, dx: f64, dy: f64, out: &mut Vec<Synthetic>) -> Result<(), InputError> {
        finite(&[dx, dy])?;

        let delta = self.wheel.take(-dy * WHEEL_DELTA);
        let horizontal = self.horizontal_wheel.take(dx * WHEEL_DELTA);

        if delta != 0 {
            out.push(Synthetic::Wheel { delta });
        }

        if horizontal != 0 {
            out.push(Synthetic::HorizontalWheel { delta: horizontal });
        }

        Ok(())
    }
}

pub(super) fn finite(values: &[f64]) -> Result<(), InputError> {
    if values.iter().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err(InputError::NonFiniteValue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scancode::Scancode;

    #[test]
    fn keys_become_scancode_strokes_and_unknown_codes_are_refused() {
        assert_eq!(
            key(30, true).unwrap(),
            Synthetic::Key {
                stroke: KeyStroke::Scancode(Scancode::plain(0x1e)),
                pressed: true
            }
        );
        assert_eq!(
            key(119, false).unwrap(),
            Synthetic::Key {
                stroke: KeyStroke::Pause,
                pressed: false
            }
        );
        assert!(matches!(
            key(84, true),
            Err(InputError::KeycodeUnmapped(84))
        ));
        assert!(matches!(
            key(KeySet::CAPACITY, true),
            Err(InputError::KeycodeOutOfRange(code)) if code == KeySet::CAPACITY
        ));
    }

    #[test]
    fn the_five_mouse_buttons_map_and_the_rest_are_out_of_range() {
        let mapped = (BTN_LEFT..=BTN_EXTRA)
            .map(|code| match button(code, true).unwrap() {
                Synthetic::Button { button, .. } => button,
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>();

        assert_eq!(
            mapped,
            [
                MouseButton::Left,
                MouseButton::Right,
                MouseButton::Middle,
                MouseButton::Back,
                MouseButton::Forward
            ]
        );
        assert!(matches!(
            button(0x115, true),
            Err(InputError::ButtonOutOfRange(0x115))
        ));
        assert!(matches!(
            button(30, true),
            Err(InputError::ButtonOutOfRange(30))
        ));
    }

    #[test]
    fn sub_pixel_motion_accumulates_instead_of_vanishing() {
        let mut accumulator = Accumulator::default();

        let mut whole = Accumulator::default();

        let moves = (0..5)
            .map(|_| accumulator.motion(0.375, -0.375).unwrap())
            .collect::<Vec<_>>();

        assert_eq!(
            moves,
            [
                None,
                Some(Synthetic::Move { dx: 1, dy: -1 }),
                None,
                Some(Synthetic::Move { dx: 1, dy: -1 }),
                None
            ]
        );
        assert_eq!(
            whole.motion(12.0, 3.0).unwrap(),
            Some(Synthetic::Move { dx: 12, dy: 3 })
        );
    }

    #[test]
    fn scroll_goes_out_in_wheel_units_with_down_negated() {
        let mut accumulator = Accumulator::default();
        let mut out = Vec::new();

        accumulator.scroll(1.0, 2.0, &mut out).unwrap();

        assert_eq!(
            out,
            [
                Synthetic::Wheel { delta: -240 },
                Synthetic::HorizontalWheel { delta: 120 }
            ]
        );
    }

    #[test]
    fn fractional_notches_stay_high_resolution_and_carry_the_remainder() {
        let mut accumulator = Accumulator::default();
        let mut out = Vec::new();

        accumulator.scroll(0.0, -0.001, &mut out).unwrap();
        accumulator.scroll(0.0, -0.004, &mut out).unwrap();
        accumulator.scroll(0.0, -0.25, &mut out).unwrap();

        assert_eq!(
            out,
            [
                Synthetic::Wheel { delta: 1 },
                Synthetic::Wheel { delta: 30 }
            ]
        );
    }

    #[test]
    fn non_finite_deltas_are_refused() {
        let mut accumulator = Accumulator::default();
        let mut out = Vec::new();

        assert!(matches!(
            accumulator.motion(f64::NAN, 0.0),
            Err(InputError::NonFiniteValue)
        ));
        assert!(matches!(
            accumulator.scroll(0.0, f64::INFINITY, &mut out),
            Err(InputError::NonFiniteValue)
        ));
        assert_eq!(out, Vec::new());
    }
}
