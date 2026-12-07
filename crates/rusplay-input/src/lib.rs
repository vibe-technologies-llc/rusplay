#[cfg(any(
    all(feature = "libei", target_os = "linux"),
    all(feature = "win32", windows)
))]
mod capability;
pub mod capture;
mod error;
mod event;
mod feedback;
#[cfg(feature = "gamepad")]
pub mod gamepad;
#[cfg(all(
    test,
    any(
        all(feature = "gamepad", target_os = "linux"),
        all(feature = "win32", windows)
    )
))]
mod hardware;
mod held;
#[cfg(all(feature = "libei", target_os = "linux"))]
pub mod libei;
mod locks;
#[cfg(any(
    all(feature = "gamepad", target_os = "linux"),
    all(feature = "win32", windows)
))]
mod pad_report;
#[cfg(any(
    all(feature = "gamepad", target_os = "linux"),
    all(feature = "win32", windows)
))]
mod pool;
mod record;
mod rumble;
pub mod scancode;
mod sink;
#[cfg(all(feature = "wayland", target_os = "linux"))]
pub mod wayland;
#[cfg(all(feature = "win32", windows))]
pub mod win32;
mod wire;

#[cfg(any(
    all(feature = "libei", target_os = "linux"),
    all(feature = "win32", windows)
))]
pub use crate::capability::Capability;
#[cfg(any(
    all(feature = "gamepad", target_os = "linux"),
    all(feature = "win32", windows)
))]
pub use crate::pool::{GamepadDevice, GamepadFactory, GamepadPool};
pub use crate::{
    error::InputError,
    event::{GamepadAxis, GamepadButton, GamepadEvent, InputEvent, SensorKind, TouchEvent},
    feedback::{FeedbackOutcome, PadFeedback, TRIGGER_EFFECT_LEN},
    held::{
        HeldInput, KeySet, MAX_PAD_FINGERS, MAX_PADS, MAX_TOUCHES, PAD_AXES, PadFingers, PadState,
        TouchSet,
    },
    locks::{KEY_CAPS_LOCK, KEY_NUM_LOCK, LOCK_SETTLE, LockMasks, LockState, LockSync, LockTaps},
    record::{InputRecord, StateRecord},
    rumble::{MAX_RUMBLE_EFFECTS, RumbleCommand, RumbleEffect, RumbleTracker},
    sink::SplitSink,
};

pub trait InputSink {
    fn inject(&mut self, event: InputEvent) -> Result<(), InputError>;

    fn inject_batch(&mut self, events: &[InputEvent], results: &mut Vec<Result<(), InputError>>) {
        results.clear();
        results.extend(events.iter().map(|event| self.inject(*event)));
    }
}

pub trait InputSource {
    fn poll(&mut self) -> Option<InputEvent>;
}
