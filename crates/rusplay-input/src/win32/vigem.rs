mod bus;
mod pad;
mod protocol;
mod xusb;

use rusplay_config::{GamepadPersonality, InputConfig};

use crate::{
    InputError, InputEvent, InputSink, PadFeedback, pool::GamepadPool,
    win32::vigem::pad::ViGEmFactory,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViGEmTarget {
    Xbox360,
    DualShock4,
}

impl ViGEmTarget {
    pub const fn for_personality(personality: GamepadPersonality) -> Self {
        match personality {
            GamepadPersonality::Xbox360 => Self::Xbox360,
            GamepadPersonality::DualSense | GamepadPersonality::DualShock4 => Self::DualShock4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViGEmRequest {
    PlugIn,
    WaitReady,
    SubmitReport,
    Notification,
}

pub struct ViGEmGamepads {
    pool: GamepadPool<ViGEmFactory>,
    personality: GamepadPersonality,
    target: ViGEmTarget,
}

impl ViGEmGamepads {
    pub fn new(config: &InputConfig) -> Self {
        let target = ViGEmTarget::for_personality(config.gamepad_personality);

        Self {
            pool: GamepadPool::new(ViGEmFactory::new(target), config.max_gamepads),
            personality: config.gamepad_personality,
            target,
        }
    }

    pub const fn target(&self) -> ViGEmTarget {
        self.target
    }

    pub const fn substituted(&self) -> Option<GamepadPersonality> {
        match (self.personality, self.target) {
            (GamepadPersonality::DualSense, ViGEmTarget::DualShock4) => Some(self.personality),
            _ => None,
        }
    }

    pub fn is_connected(&self, slot: u8) -> bool {
        self.pool.is_connected(slot)
    }

    pub fn poll_feedback(&mut self, out: &mut Vec<PadFeedback>) -> Result<(), InputError> {
        self.pool.poll_feedback(out)
    }
}

impl InputSink for ViGEmGamepads {
    fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
        self.pool.inject(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GamepadButton, GamepadEvent, hardware};

    fn config(personality: GamepadPersonality) -> InputConfig {
        InputConfig {
            gamepad_personality: personality,
            ..InputConfig::default()
        }
    }

    fn pad(slot: u8, event: GamepadEvent) -> InputEvent {
        InputEvent::Gamepad { slot, event }
    }

    #[test]
    fn each_personality_picks_a_bus_target_and_dualsense_is_substituted() {
        let xbox = ViGEmGamepads::new(&config(GamepadPersonality::Xbox360));
        let dualshock = ViGEmGamepads::new(&config(GamepadPersonality::DualShock4));
        let dualsense = ViGEmGamepads::new(&config(GamepadPersonality::DualSense));

        assert_eq!(xbox.target(), ViGEmTarget::Xbox360);
        assert_eq!(xbox.substituted(), None);
        assert_eq!(dualshock.target(), ViGEmTarget::DualShock4);
        assert_eq!(dualshock.substituted(), None);
        assert_eq!(dualsense.target(), ViGEmTarget::DualShock4);
        assert_eq!(dualsense.substituted(), Some(GamepadPersonality::DualSense));
    }

    #[test]
    fn pads_follow_the_pool_rules_without_touching_the_bus() {
        let mut pads = ViGEmGamepads::new(&InputConfig::default());

        let beyond = pads.inject(pad(16, GamepadEvent::Connected));
        let unconnected = pads.inject(pad(
            0,
            GamepadEvent::Button {
                button: GamepadButton::SOUTH,
                pressed: true,
            },
        ));
        let desktop = pads.inject(InputEvent::Scroll { dx: 0.0, dy: 1.0 });
        let mut feedback = Vec::new();

        assert!(matches!(beyond, Err(InputError::GamepadSlotOutOfRange(16))));
        assert!(matches!(
            unconnected,
            Err(InputError::GamepadNotConnected(0))
        ));
        assert!(matches!(desktop, Err(InputError::NonGamepadEvent)));
        assert!(pads.poll_feedback(&mut feedback).is_ok());
        assert_eq!(feedback, Vec::new());
    }

    #[test]
    fn a_pad_plugs_into_the_bus_takes_reports_and_unplugs() {
        for personality in [GamepadPersonality::Xbox360, GamepadPersonality::DualShock4] {
            let mut pads = ViGEmGamepads::new(&config(personality));

            match pads.inject(pad(0, GamepadEvent::Connected)) {
                Err(InputError::ViGEmBusMissing) => {
                    hardware::missing("the ViGEmBus driver is not installed");
                    return;
                }

                other => other.unwrap(),
            }

            let mut feedback = Vec::new();

            pads.inject(pad(
                0,
                GamepadEvent::Button {
                    button: GamepadButton::SOUTH,
                    pressed: true,
                },
            ))
            .unwrap();
            pads.poll_feedback(&mut feedback).unwrap();
            pads.inject(pad(0, GamepadEvent::Disconnected)).unwrap();

            assert!(!pads.is_connected(0));
        }
    }
}
