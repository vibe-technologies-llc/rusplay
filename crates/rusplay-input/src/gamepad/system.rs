use std::time::Duration;

use gilrs::{
    Axis, Button, EventType, GamepadId, Gilrs, GilrsBuilder,
    ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Repeat, Replay, Ticks},
};

use crate::{
    FeedbackOutcome, GamepadAxis, GamepadButton, GamepadEvent, InputError, InputEvent, PadFeedback,
    RumbleCommand, capture::PadSlots, gamepad::PhysicalOptions,
};

const STICK_AXES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Button(GamepadButton),
    Trigger(GamepadAxis),
}

fn control_for(button: Button) -> Option<Control> {
    let button = match button {
        Button::South => GamepadButton::SOUTH,
        Button::East => GamepadButton::EAST,
        Button::North => GamepadButton::NORTH,
        Button::West => GamepadButton::WEST,
        Button::LeftTrigger => GamepadButton::LEFT_SHOULDER,
        Button::RightTrigger => GamepadButton::RIGHT_SHOULDER,
        Button::Select => GamepadButton::BACK,
        Button::Start => GamepadButton::START,
        Button::Mode => GamepadButton::GUIDE,
        Button::LeftThumb => GamepadButton::LEFT_STICK,
        Button::RightThumb => GamepadButton::RIGHT_STICK,
        Button::DPadUp => GamepadButton::DPAD_UP,
        Button::DPadDown => GamepadButton::DPAD_DOWN,
        Button::DPadLeft => GamepadButton::DPAD_LEFT,
        Button::DPadRight => GamepadButton::DPAD_RIGHT,
        Button::LeftTrigger2 => return Some(Control::Trigger(GamepadAxis::LEFT_TRIGGER)),
        Button::RightTrigger2 => return Some(Control::Trigger(GamepadAxis::RIGHT_TRIGGER)),
        _ => return None,
    };

    Some(Control::Button(button))
}

fn stick_for(axis: Axis) -> Option<(GamepadAxis, f32)> {
    match axis {
        Axis::LeftStickX => Some((GamepadAxis::LEFT_X, 1.0)),
        Axis::LeftStickY => Some((GamepadAxis::LEFT_Y, -1.0)),
        Axis::RightStickX => Some((GamepadAxis::RIGHT_X, 1.0)),
        Axis::RightStickY => Some((GamepadAxis::RIGHT_Y, -1.0)),
        _ => None,
    }
}

fn dead(value: f32, deadzone: f32) -> f32 {
    let magnitude = value.abs();

    if magnitude <= deadzone {
        0.0
    } else {
        value.signum() * (magnitude - deadzone) / (1.0 - deadzone)
    }
}

fn hat_direction(value: f32) -> i8 {
    if value > 0.5 {
        1
    } else if value < -0.5 {
        -1
    } else {
        0
    }
}

fn rumble_length(command: &RumbleCommand, limit_ms: u16) -> u16 {
    match command.duration_ms {
        RumbleCommand::UNTIL_REPLACED => limit_ms,
        duration => duration.min(limit_ms),
    }
}

#[derive(Clone, Debug)]
struct PadState {
    deadzone: f32,
    axes: [Option<f32>; STICK_AXES],
    hat: (i8, i8),
}

impl PadState {
    fn new(deadzone: f32) -> Self {
        Self {
            deadzone: deadzone.clamp(0.0, 0.99),
            axes: [None; STICK_AXES],
            hat: (0, 0),
        }
    }

    fn axis(&mut self, axis: GamepadAxis, value: f32, out: &mut Vec<GamepadEvent>) {
        let Some(last) = self.axes.get_mut(usize::from(axis.0)) else {
            return;
        };

        if *last != Some(value) {
            *last = Some(value);
            out.push(GamepadEvent::Axis { axis, value });
        }
    }

    fn translate(&mut self, event: &EventType, out: &mut Vec<GamepadEvent>) {
        match *event {
            EventType::ButtonPressed(button, _) => Self::button(button, true, out),
            EventType::ButtonReleased(button, _) => Self::button(button, false, out),
            EventType::ButtonChanged(button, value, _) => self.trigger(button, value, out),
            EventType::AxisChanged(axis, value, _) => self.stick(axis, value, out),
            _ => {}
        }
    }

    fn button(button: Button, pressed: bool, out: &mut Vec<GamepadEvent>) {
        if let Some(Control::Button(button)) = control_for(button) {
            out.push(GamepadEvent::Button { button, pressed });
        }
    }

    fn trigger(&mut self, button: Button, value: f32, out: &mut Vec<GamepadEvent>) {
        if let Some(Control::Trigger(axis)) = control_for(button) {
            self.axis(axis, value.clamp(0.0, 1.0), out);
        }
    }

    fn stick(&mut self, axis: Axis, value: f32, out: &mut Vec<GamepadEvent>) {
        match axis {
            Axis::DPadX => {
                let x = hat_direction(value);

                Self::hat_axis(
                    self.hat.0,
                    x,
                    GamepadButton::DPAD_LEFT,
                    GamepadButton::DPAD_RIGHT,
                    out,
                );
                self.hat.0 = x;
            }

            Axis::DPadY => {
                let y = hat_direction(value);

                Self::hat_axis(
                    self.hat.1,
                    y,
                    GamepadButton::DPAD_DOWN,
                    GamepadButton::DPAD_UP,
                    out,
                );
                self.hat.1 = y;
            }

            _ => {
                if let Some((target, sign)) = stick_for(axis) {
                    let value = dead(value.clamp(-1.0, 1.0), self.deadzone) * sign;

                    self.axis(target, value, out);
                }
            }
        }
    }

    fn hat_axis(
        previous: i8,
        current: i8,
        negative: GamepadButton,
        positive: GamepadButton,
        out: &mut Vec<GamepadEvent>,
    ) {
        if previous == current {
            return;
        }

        let button_of = |direction: i8| match direction {
            1 => Some(positive),
            -1 => Some(negative),
            _ => None,
        };

        if let Some(button) = button_of(previous) {
            out.push(GamepadEvent::Button {
                button,
                pressed: false,
            });
        }

        if let Some(button) = button_of(current) {
            out.push(GamepadEvent::Button {
                button,
                pressed: true,
            });
        }
    }
}

struct Pad {
    id: GamepadId,
    slot: u8,
    state: PadState,
    effect: Option<Effect>,
}

impl Pad {
    fn stop_rumble(&mut self) -> Result<(), gilrs::ff::Error> {
        self.effect.take().map_or(Ok(()), |effect| effect.stop())
    }
}

pub struct PhysicalGamepads {
    options: PhysicalOptions,
    gilrs: Option<Gilrs>,
    failure: Option<InputError>,
    pads: Vec<Pad>,
    slots: PadSlots<GamepadId>,
    pending: Vec<GamepadId>,
}

fn backend_failure(error: gilrs::Error) -> (Option<Gilrs>, Option<InputError>) {
    match error {
        gilrs::Error::NotImplemented(dummy) => (Some(dummy), None),
        gilrs::Error::InvalidAxisToBtn => (None, Some(InputError::GamepadBackendSettings)),
        gilrs::Error::Other(source) => (None, Some(InputError::GamepadBackend(source))),
        _ => (None, Some(InputError::GamepadBackendUnavailable)),
    }
}

impl PhysicalGamepads {
    pub fn new(options: PhysicalOptions) -> Self {
        let (gilrs, failure) = match GilrsBuilder::new().with_default_filters(false).build() {
            Ok(gilrs) => (Some(gilrs), None),
            Err(error) => backend_failure(error),
        };
        let pending = gilrs.as_ref().map_or_else(Vec::new, |gilrs| {
            gilrs.gamepads().map(|(id, _)| id).collect()
        });

        Self {
            options,
            gilrs,
            failure,
            pads: Vec::new(),
            slots: PadSlots::new(options.max_gamepads),
            pending,
        }
    }

    pub fn connected(&self) -> usize {
        self.pads.len()
    }

    pub fn poll(&mut self, timeout: Duration, out: &mut Vec<InputEvent>) -> Result<(), InputError> {
        for id in std::mem::take(&mut self.pending) {
            self.connect(id, out);
        }

        let Some(gilrs) = self.gilrs.as_mut() else {
            return Err(self
                .failure
                .take()
                .unwrap_or(InputError::GamepadBackendUnavailable));
        };

        let mut events = Vec::new();
        let mut next = gilrs.next_event_blocking(Some(timeout));

        while let Some(event) = next {
            events.push((event.id, event.event));
            next = gilrs.next_event();
        }

        for (id, event) in events {
            self.handle(id, &event, out);
        }

        Ok(())
    }

    fn handle(&mut self, id: GamepadId, event: &EventType, out: &mut Vec<InputEvent>) {
        match event {
            EventType::Connected => self.connect(id, out),
            EventType::Disconnected => self.disconnect(id, out),

            _ => {
                let Some(pad) = self.pads.iter_mut().find(|pad| pad.id == id) else {
                    return;
                };
                let mut translated = Vec::new();

                pad.state.translate(event, &mut translated);
                out.extend(translated.into_iter().map(|event| InputEvent::Gamepad {
                    slot: pad.slot,
                    event,
                }));
            }
        }
    }

    fn connect(&mut self, id: GamepadId, out: &mut Vec<InputEvent>) {
        if self.pads.iter().any(|pad| pad.id == id) {
            return;
        }

        let Some(slot) = self.slots.assign(id) else {
            return;
        };

        self.pads.push(Pad {
            id,
            slot,
            state: PadState::new(self.options.deadzone),
            effect: None,
        });
        out.push(InputEvent::Gamepad {
            slot,
            event: GamepadEvent::Connected,
        });
    }

    fn disconnect(&mut self, id: GamepadId, out: &mut Vec<InputEvent>) {
        let Some(index) = self.pads.iter().position(|pad| pad.id == id) else {
            return;
        };

        let mut pad = self.pads.remove(index);

        let _ = pad.stop_rumble();

        self.slots.release(&id);
        out.push(InputEvent::Gamepad {
            slot: pad.slot,
            event: GamepadEvent::Disconnected,
        });
    }

    pub fn rumble(&mut self, command: &RumbleCommand) -> Result<(), InputError> {
        if self.options.rumble_max_ms == 0 {
            return Ok(());
        }

        let Some(gilrs) = self.gilrs.as_mut() else {
            return Ok(());
        };
        let Some(pad) = self.pads.iter_mut().find(|pad| pad.slot == command.slot) else {
            return Ok(());
        };

        let supported = gilrs
            .connected_gamepad(pad.id)
            .is_some_and(|gamepad| gamepad.is_ff_supported());

        if !supported {
            return Ok(());
        }

        let slot = command.slot;
        let failed = |source| InputError::GamepadEffect { slot, source };

        pad.stop_rumble().map_err(failed)?;

        if command.is_stop() {
            return Ok(());
        }

        let after = Ticks::from_ms(u32::from(command.delay_ms));
        let play_for = Ticks::from_ms(u32::from(rumble_length(
            command,
            self.options.rumble_max_ms,
        )));

        let scheduling = Replay {
            after,
            play_for,
            with_delay: Ticks::from_ms(0),
        };
        let total = Ticks::from_ms(
            u32::from(command.delay_ms)
                + u32::from(rumble_length(command, self.options.rumble_max_ms)),
        );

        let effect = EffectBuilder::new()
            .add_effect(BaseEffect {
                kind: BaseEffectType::Strong {
                    magnitude: command.strong,
                },
                scheduling,
                ..BaseEffect::default()
            })
            .add_effect(BaseEffect {
                kind: BaseEffectType::Weak {
                    magnitude: command.weak,
                },
                scheduling,
                ..BaseEffect::default()
            })
            .gamepads(&[pad.id])
            .repeat(Repeat::For(total))
            .finish(gilrs)
            .map_err(failed)?;

        effect.play().map_err(failed)?;
        pad.effect = Some(effect);

        Ok(())
    }

    pub fn apply(&mut self, feedback: &PadFeedback) -> Result<FeedbackOutcome, InputError> {
        match feedback {
            PadFeedback::Rumble(command) => self.rumble(command).map(|()| FeedbackOutcome::Applied),
            PadFeedback::Lightbar { .. }
            | PadFeedback::PlayerLeds { .. }
            | PadFeedback::TriggerEffect { .. } => Ok(FeedbackOutcome::Dropped),
        }
    }

    pub fn disconnect_all(&mut self, out: &mut Vec<InputEvent>) {
        while let Some(pad) = self.pads.last() {
            let id = pad.id;

            self.disconnect(id, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_shoulder_and_menu_buttons_follow_the_xpad_layout() {
        assert_eq!(
            control_for(Button::South),
            Some(Control::Button(GamepadButton::SOUTH))
        );
        assert_eq!(
            control_for(Button::LeftTrigger),
            Some(Control::Button(GamepadButton::LEFT_SHOULDER))
        );
        assert_eq!(
            control_for(Button::Mode),
            Some(Control::Button(GamepadButton::GUIDE))
        );
        assert_eq!(
            control_for(Button::RightTrigger2),
            Some(Control::Trigger(GamepadAxis::RIGHT_TRIGGER))
        );
        assert_eq!(control_for(Button::C), None);
    }

    #[test]
    fn stick_y_points_down_like_evdev() {
        let mut state = PadState::new(0.0);
        let mut out = Vec::new();

        state.stick(Axis::LeftStickY, 1.0, &mut out);

        assert_eq!(
            out,
            [GamepadEvent::Axis {
                axis: GamepadAxis::LEFT_Y,
                value: -1.0
            }]
        );
    }

    #[test]
    fn the_deadzone_is_removed_and_the_rest_rescaled() {
        assert_eq!(dead(0.1, 0.2), 0.0);
        assert!((dead(0.6, 0.2) - 0.5).abs() < 1e-6);
        assert!((dead(-1.0, 0.2) + 1.0).abs() < 1e-6);
    }

    #[test]
    fn an_unchanged_axis_value_is_not_repeated() {
        let mut state = PadState::new(0.0);
        let mut out = Vec::new();

        state.trigger(Button::LeftTrigger2, 0.5, &mut out);
        state.trigger(Button::LeftTrigger2, 0.5, &mut out);
        PadState::button(Button::LeftTrigger2, true, &mut out);

        assert_eq!(
            out,
            [GamepadEvent::Axis {
                axis: GamepadAxis::LEFT_TRIGGER,
                value: 0.5
            }]
        );
    }

    #[test]
    fn a_dpad_axis_presses_and_releases_its_buttons() {
        let mut state = PadState::new(0.0);
        let mut out = Vec::new();

        state.stick(Axis::DPadX, 1.0, &mut out);
        state.stick(Axis::DPadX, -1.0, &mut out);
        state.stick(Axis::DPadX, 0.0, &mut out);

        assert_eq!(
            out,
            [
                GamepadEvent::Button {
                    button: GamepadButton::DPAD_RIGHT,
                    pressed: true
                },
                GamepadEvent::Button {
                    button: GamepadButton::DPAD_RIGHT,
                    pressed: false
                },
                GamepadEvent::Button {
                    button: GamepadButton::DPAD_LEFT,
                    pressed: true
                },
                GamepadEvent::Button {
                    button: GamepadButton::DPAD_LEFT,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn rumble_lengths_are_capped_and_until_replaced_takes_the_cap() {
        let command = |duration_ms| RumbleCommand {
            slot: 0,
            strong: 1,
            weak: 1,
            delay_ms: 0,
            duration_ms,
        };

        assert_eq!(rumble_length(&command(100), 500), 100);
        assert_eq!(rumble_length(&command(900), 500), 500);
        assert_eq!(
            rumble_length(&command(RumbleCommand::UNTIL_REPLACED), 500),
            500
        );
    }
}
