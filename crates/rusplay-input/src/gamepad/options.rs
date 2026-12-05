use rusplay_config::InputConfig;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalOptions {
    pub max_gamepads: u8,
    pub deadzone: f32,
    pub rumble_max_ms: u16,
}

impl From<&InputConfig> for PhysicalOptions {
    fn from(config: &InputConfig) -> Self {
        Self {
            max_gamepads: config.max_gamepads,
            deadzone: config.gamepad_deadzone,
            rumble_max_ms: config.rumble_max_ms,
        }
    }
}
