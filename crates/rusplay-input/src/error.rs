#[cfg(any(
    all(feature = "libei", target_os = "linux"),
    all(feature = "gamepad", target_os = "linux"),
    all(feature = "wayland", target_os = "linux"),
    all(feature = "win32", windows)
))]
use std::io;

use thiserror::Error;

#[cfg(any(
    all(feature = "libei", target_os = "linux"),
    all(feature = "win32", windows)
))]
use crate::Capability;
#[cfg(all(feature = "libei", target_os = "linux"))]
use crate::libei::{AbsoluteTarget, PortalStep};
#[cfg(all(feature = "win32", windows))]
use crate::win32::ViGEmRequest;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("the input sink was closed by the compositor")]
    SinkClosed,
    #[error("gamepad slot {0} is outside the supported range")]
    GamepadSlotOutOfRange(u8),
    #[error("touch slot {0} is outside the supported range")]
    TouchSlotOutOfRange(u8),
    #[error("keycode {0} is outside the supported range")]
    KeycodeOutOfRange(u32),
    #[error("pointer button {0} is outside the supported range")]
    ButtonOutOfRange(u32),
    #[error("gamepad slot {slot} has no rumble effect {id}")]
    RumbleEffectUnknown { slot: u8, id: i64 },
    #[error("a gamepad touchpad finger {0} is outside the supported range")]
    PadFingerOutOfRange(u8),
    #[error("a value is not a finite number")]
    NonFiniteValue,
    #[error("an encoded input event is missing {missing} bytes")]
    WireTruncated { missing: usize },
    #[error("an encoded input event has {0} trailing bytes")]
    WireTrailingBytes(usize),
    #[error("an encoded input event has the unknown tag {0}")]
    WireUnknownTag(u8),
    #[error("an encoded gamepad event has the unknown tag {0}")]
    WireUnknownGamepadTag(u8),
    #[error("an encoded gamepad sensor has the unknown kind {0}")]
    WireUnknownSensorKind(u8),
    #[error("an encoded boolean is {0}, not 0 or 1")]
    WireInvalidBool(u8),
    #[error("an encoded lock state has the unknown bits {0:#04x}")]
    WireInvalidLockBits(u8),
    #[cfg(all(feature = "libei", target_os = "linux"))]
    #[error("the {step:?} portal call failed")]
    Portal {
        step: PortalStep,
        #[source]
        source: Box<ashpd::Error>,
    },
    #[cfg(all(feature = "libei", target_os = "linux"))]
    #[error("reading or writing the libei socket failed")]
    EiIo(#[source] io::Error),
    #[cfg(all(feature = "libei", target_os = "linux"))]
    #[error("the libei connection broke the protocol")]
    EiProtocol(#[source] Box<reis::Error>),
    #[cfg(any(
        all(feature = "libei", target_os = "linux"),
        all(feature = "win32", windows)
    ))]
    #[error("no available input device offers the {capability:?} capability")]
    DeviceUnavailable { capability: Capability },
    #[cfg(all(feature = "libei", target_os = "linux"))]
    #[error("the compositor did not resume any input device in time")]
    DevicesNotResumed,
    #[cfg(all(feature = "libei", target_os = "linux"))]
    #[error("no device region matches the absolute pointer target {target:?}")]
    NoRegion { target: AbsoluteTarget },
    #[cfg(any(
        all(feature = "libei", target_os = "linux"),
        all(feature = "win32", windows)
    ))]
    #[error("gamepad events are not handled by the desktop input sink")]
    GamepadUnsupported,
    #[cfg(all(feature = "libei", target_os = "linux"))]
    #[error("a lock state is applied by the injector, not translated to a request")]
    LocksNotARequest,
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("the {object} handle does not name a live wayland object")]
    WaylandObjectInvalid { object: &'static str },
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("listing the wayland globals failed")]
    WaylandGlobals(#[source] Box<wayland_client::globals::GlobalError>),
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("the compositor does not offer {interface}")]
    WaylandGlobalMissing {
        interface: &'static str,
        #[source]
        source: Box<wayland_client::globals::BindError>,
    },
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("dispatching wayland events failed")]
    WaylandDispatch(#[source] Box<wayland_client::DispatchError>),
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("reading from or flushing to the wayland socket failed")]
    WaylandRead(#[source] Box<wayland_client::backend::WaylandError>),
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("waiting on the wayland socket failed")]
    WaylandPoll(#[source] io::Error),
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("starting the wayland input thread failed")]
    WaylandSpawn(#[source] io::Error),
    #[cfg(all(feature = "wayland", target_os = "linux"))]
    #[error("the wayland input thread panicked")]
    WaylandThreadPanicked,
    #[cfg(any(
        all(feature = "gamepad", target_os = "linux"),
        all(feature = "win32", windows)
    ))]
    #[error("gamepad slot {0} has no connected device")]
    GamepadNotConnected(u8),
    #[cfg(any(
        all(feature = "gamepad", target_os = "linux"),
        all(feature = "win32", windows)
    ))]
    #[error("gamepad button {0} is not part of the virtual layout")]
    GamepadButtonUnknown(u16),
    #[cfg(any(
        all(feature = "gamepad", target_os = "linux"),
        all(feature = "win32", windows)
    ))]
    #[error("gamepad axis {0} is not part of the virtual layout")]
    GamepadAxisUnknown(u8),
    #[cfg(any(
        all(feature = "gamepad", target_os = "linux"),
        all(feature = "win32", windows)
    ))]
    #[error("the gamepad sink only handles gamepad events")]
    NonGamepadEvent,
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("creating the uinput device for gamepad slot {slot} failed")]
    UinputCreate {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("reading force feedback requests from the uinput device of gamepad slot {slot} failed")]
    UinputFeedback {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("waiting for physical gamepad events failed")]
    PhysicalGamepadPoll(#[source] io::Error),
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("playing rumble on the physical gamepad in slot {slot} failed")]
    PhysicalGamepadRumble {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("setting an led of the physical gamepad in slot {slot} failed")]
    PhysicalGamepadLed {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error(
        "writing a trigger effect to the hidraw node of the physical gamepad in slot {slot} failed"
    )]
    PhysicalGamepadTrigger {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("writing to the uinput device of gamepad slot {slot} failed")]
    UinputEmit {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error(
        "opening /dev/uhid for gamepad slot {slot} was denied, grant the desktop user write access to it with a udev rule"
    )]
    UhidPermissionDenied {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("opening /dev/uhid for gamepad slot {slot} failed")]
    UhidOpen {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("writing to the uhid device of gamepad slot {slot} failed")]
    UhidWrite {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("reading from the uhid device of gamepad slot {slot} failed")]
    UhidRead {
        slot: u8,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", target_os = "linux"))]
    #[error("the uhid device of gamepad slot {slot} returned an event of only {len} bytes")]
    UhidEventTruncated { slot: u8, len: usize },
    #[cfg(all(feature = "win32", windows))]
    #[error("keycode {0} has no windows scancode")]
    KeycodeUnmapped(u32),
    #[cfg(all(feature = "win32", windows))]
    #[error(
        "windows did not inject the input (win32 error {code}), an elevated window or the secure desktop may have the focus"
    )]
    InjectionBlocked { code: u32 },
    #[cfg(all(feature = "win32", windows))]
    #[error("touch injection is unavailable on this system")]
    TouchInjectionUnavailable(#[source] io::Error),
    #[cfg(all(feature = "win32", windows))]
    #[error("injecting a touch frame failed")]
    TouchInjection(#[source] io::Error),
    #[cfg(all(feature = "win32", windows))]
    #[error("the ViGEmBus driver is not installed, virtual gamepads need it")]
    ViGEmBusMissing,
    #[cfg(all(feature = "win32", windows))]
    #[error("listing the ViGEmBus device interfaces failed")]
    ViGEmBusEnumerate(#[source] io::Error),
    #[cfg(all(feature = "win32", windows))]
    #[error("opening the ViGEmBus device failed")]
    ViGEmBusOpen(#[source] io::Error),
    #[cfg(all(feature = "win32", windows))]
    #[error("the installed ViGEmBus driver does not accept interface version {version}")]
    ViGEmBusVersion {
        version: u32,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "win32", windows))]
    #[error("the ViGEmBus {request:?} request for gamepad slot {slot} failed")]
    ViGEm {
        slot: u8,
        request: ViGEmRequest,
        #[source]
        source: io::Error,
    },
    #[cfg(all(feature = "gamepad", not(target_os = "linux")))]
    #[error("the gamepad backend failed to start")]
    GamepadBackend(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[cfg(all(feature = "gamepad", not(target_os = "linux")))]
    #[error("the gamepad backend rejected its settings")]
    GamepadBackendSettings,
    #[cfg(all(feature = "gamepad", not(target_os = "linux")))]
    #[error("the gamepad backend is unavailable")]
    GamepadBackendUnavailable,
    #[cfg(all(feature = "gamepad", not(target_os = "linux")))]
    #[error("playing a force feedback effect on the gamepad in slot {slot} failed")]
    GamepadEffect {
        slot: u8,
        #[source]
        source: gilrs::ff::Error,
    },
}

impl InputError {
    pub fn is_device_access_denied(&self) -> bool {
        match self {
            #[cfg(all(feature = "gamepad", target_os = "linux"))]
            Self::UhidPermissionDenied { .. } => true,
            #[cfg(all(feature = "gamepad", target_os = "linux"))]
            Self::UinputCreate { source, .. } => source.kind() == io::ErrorKind::PermissionDenied,
            #[cfg(all(feature = "win32", windows))]
            Self::ViGEmBusMissing => true,
            #[cfg(all(feature = "win32", windows))]
            Self::ViGEmBusOpen(source) => source.kind() == io::ErrorKind::PermissionDenied,
            _ => false,
        }
    }

    pub fn denies_input_permission(&self) -> bool {
        match self {
            #[cfg(all(feature = "libei", target_os = "linux"))]
            Self::Portal { source, .. } => portal_denies_input(source),
            _ => false,
        }
    }
}

#[cfg(all(feature = "libei", target_os = "linux"))]
fn portal_denies_input(error: &ashpd::Error) -> bool {
    match error {
        ashpd::Error::Portal(ashpd::PortalError::NotAllowed(_)) => true,
        ashpd::Error::Portal(ashpd::PortalError::Failed(message)) => mentions_permission(message),
        other => mentions_permission(&other.to_string()),
    }
}

#[cfg(all(feature = "libei", target_os = "linux"))]
fn mentions_permission(message: &str) -> bool {
    message.to_ascii_lowercase().contains("permission")
}

#[cfg(all(test, all(feature = "gamepad", target_os = "linux")))]
mod tests {
    use super::*;

    fn denied() -> io::Error {
        io::ErrorKind::PermissionDenied.into()
    }

    #[test]
    fn only_denied_device_access_is_reported_as_such() {
        let uhid = InputError::UhidPermissionDenied {
            slot: 0,
            source: denied(),
        };
        let uinput = InputError::UinputCreate {
            slot: 0,
            source: denied(),
        };
        let missing = InputError::UhidOpen {
            slot: 0,
            source: io::ErrorKind::NotFound.into(),
        };
        let other_uinput = InputError::UinputCreate {
            slot: 0,
            source: io::ErrorKind::NotFound.into(),
        };

        assert!(uhid.is_device_access_denied());
        assert!(uinput.is_device_access_denied());
        assert!(!missing.is_device_access_denied());
        assert!(!other_uinput.is_device_access_denied());
        assert!(!InputError::SinkClosed.is_device_access_denied());
        assert!(!InputError::SinkClosed.denies_input_permission());
    }
}

#[cfg(all(test, all(feature = "libei", target_os = "linux")))]
mod portal_permission {
    use ashpd::{Error, PortalError};

    use super::InputError;
    use crate::libei::PortalStep;

    #[test]
    fn a_portal_refusal_denies_input_permission() {
        let denied = InputError::Portal {
            step: PortalStep::ConnectToEis,
            source: Box::new(Error::Portal(PortalError::NotAllowed(
                "No permission to create input devices".to_owned(),
            ))),
        };
        let described = InputError::Portal {
            step: PortalStep::SelectDevices,
            source: Box::new(Error::Portal(PortalError::Failed(
                "No permissions for input".to_owned(),
            ))),
        };
        let other = InputError::Portal {
            step: PortalStep::Start,
            source: Box::new(Error::Portal(PortalError::Failed(
                "something else".to_owned(),
            ))),
        };

        assert!(denied.denies_input_permission());
        assert!(described.denies_input_permission());
        assert!(!other.denies_input_permission());
    }
}
