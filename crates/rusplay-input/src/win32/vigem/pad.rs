use std::{io, rc::Rc, time::Instant};

use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;

use crate::{
    GamepadEvent, InputError, PadFeedback, RumbleCommand,
    pad_report::{
        PadReportState,
        dualshock4::{TOUCHPAD_HEIGHT, input_report, sensor_timestamp},
    },
    pool::{GamepadDevice, GamepadFactory},
    win32::vigem::{
        ViGEmRequest, ViGEmTarget,
        bus::{Bus, NotificationRequest, os_code},
        protocol::{
            DS4_REPORT_EX_LEN, DUALSHOCK4_PRODUCT, DUALSHOCK4_VENDOR, Ds4Notification,
            Ds4SubmitReport, Ds4SubmitReportEx, IOCTL_DS4_SUBMIT_REPORT, IOCTL_PLUGIN_TARGET,
            IOCTL_UNPLUG_TARGET, IOCTL_WAIT_DEVICE_READY, IOCTL_XUSB_SUBMIT_REPORT, PlugInTarget,
            SerialRequest, TARGET_DUALSHOCK4_WIRED, TARGET_XBOX360_WIRED, XBOX360_PRODUCT,
            XBOX360_VENDOR, XusbNotification, XusbSubmitReport, wire_size,
        },
        xusb::XusbState,
    },
};

const SERIAL_ATTEMPTS: u32 = 256;
const MOTOR_SCALE: u16 = 257;

pub(super) fn xusb_feedback(slot: u8, answer: XusbNotification) -> PadFeedback {
    PadFeedback::Rumble(rumble(slot, answer.large_motor, answer.small_motor))
}

pub(super) fn ds4_feedback(
    slot: u8,
    answer: Ds4Notification,
    lightbar: &mut Option<[u8; 3]>,
    out: &mut Vec<PadFeedback>,
) {
    out.push(PadFeedback::Rumble(rumble(
        slot,
        answer.large_motor,
        answer.small_motor,
    )));

    let colour = [answer.red, answer.green, answer.blue];

    if *lightbar != Some(colour) {
        *lightbar = Some(colour);
        out.push(PadFeedback::Lightbar {
            slot,
            red: answer.red,
            green: answer.green,
            blue: answer.blue,
        });
    }
}

fn rumble(slot: u8, strong: u8, weak: u8) -> RumbleCommand {
    RumbleCommand {
        slot,
        strong: u16::from(strong) * MOTOR_SCALE,
        weak: u16::from(weak) * MOTOR_SCALE,
        delay_ms: 0,
        duration_ms: RumbleCommand::UNTIL_REPLACED,
    }
}

pub(super) fn ds4_report(
    state: &PadReportState,
    sequence: u8,
    timestamp: u16,
) -> [u8; DS4_REPORT_EX_LEN] {
    let full = input_report(state, sequence, timestamp);
    let mut report = [0; DS4_REPORT_EX_LEN];

    report.copy_from_slice(&full[1..]);
    report
}

struct Ds4 {
    state: PadReportState,
    sequence: u8,
    started: Instant,
    extended: bool,
    lightbar: Option<[u8; 3]>,
    notification: NotificationRequest<Ds4Notification>,
}

enum Kind {
    Xbox360 {
        state: XusbState,
        notification: NotificationRequest<XusbNotification>,
    },
    DualShock4(Box<Ds4>),
}

pub(super) struct ViGEmPad {
    slot: u8,
    serial: u32,
    kind: Kind,
    bus: Rc<Bus>,
}

impl ViGEmPad {
    fn plug(
        bus: Rc<Bus>,
        slot: u8,
        target: ViGEmTarget,
        first_serial: u32,
    ) -> Result<Self, InputError> {
        let failure = |request, source| InputError::ViGEm {
            slot,
            request,
            source,
        };
        let serial = plug_in(&bus, target, first_serial)
            .map_err(|source| failure(ViGEmRequest::PlugIn, source))?;
        let unplug = |bus: &Bus| {
            let _ = bus.call(IOCTL_UNPLUG_TARGET, &SerialRequest::new(serial));
        };

        if let Err(source) = bus.call(IOCTL_WAIT_DEVICE_READY, &SerialRequest::new(serial))
            && source.raw_os_error() != Some(os_code(ERROR_INVALID_PARAMETER))
        {
            unplug(&bus);
            return Err(failure(ViGEmRequest::WaitReady, source));
        }

        let kind = match target {
            ViGEmTarget::Xbox360 => {
                NotificationRequest::start(Rc::clone(&bus), serial).map(|notification| {
                    Kind::Xbox360 {
                        state: XusbState::default(),
                        notification,
                    }
                })
            }

            ViGEmTarget::DualShock4 => {
                NotificationRequest::start(Rc::clone(&bus), serial).map(|notification| {
                    Kind::DualShock4(Box::new(Ds4 {
                        state: PadReportState::with_touchpad_height(TOUCHPAD_HEIGHT),
                        sequence: 0,
                        started: Instant::now(),
                        extended: true,
                        lightbar: None,
                        notification,
                    }))
                })
            }
        };

        match kind {
            Ok(kind) => Ok(Self {
                slot,
                serial,
                kind,
                bus,
            }),

            Err(source) => {
                unplug(&bus);
                Err(failure(ViGEmRequest::Notification, source))
            }
        }
    }

    pub const fn serial(&self) -> u32 {
        self.serial
    }

    fn submit(&mut self) -> io::Result<()> {
        match &mut self.kind {
            Kind::Xbox360 { state, .. } => self.bus.call(
                IOCTL_XUSB_SUBMIT_REPORT,
                &XusbSubmitReport {
                    size: wire_size::<XusbSubmitReport>(),
                    serial: self.serial,
                    report: state.report(),
                },
            ),

            Kind::DualShock4(ds4) => {
                ds4.sequence = ds4.sequence.wrapping_add(1);

                let timestamp = sensor_timestamp(ds4.started.elapsed());
                let report = ds4_report(&ds4.state, ds4.sequence, timestamp);

                if ds4.extended {
                    let sent = self.bus.call(
                        IOCTL_DS4_SUBMIT_REPORT,
                        &Ds4SubmitReportEx::new(self.serial, report),
                    );

                    match sent {
                        Err(error)
                            if error.raw_os_error() == Some(os_code(ERROR_INVALID_PARAMETER)) =>
                        {
                            ds4.extended = false;
                        }

                        other => return other,
                    }
                }

                self.bus.call(
                    IOCTL_DS4_SUBMIT_REPORT,
                    &Ds4SubmitReport::new(self.serial, &report),
                )
            }
        }
    }
}

impl GamepadDevice for ViGEmPad {
    fn handle(&mut self, event: GamepadEvent) -> Result<(), InputError> {
        let changed = match &mut self.kind {
            Kind::Xbox360 { state, .. } => state.apply(event)?,
            Kind::DualShock4(ds4) => ds4.state.apply(event)?,
        };

        if !changed {
            return Ok(());
        }

        self.submit().map_err(|source| InputError::ViGEm {
            slot: self.slot,
            request: ViGEmRequest::SubmitReport,
            source,
        })
    }

    fn poll_feedback(&mut self, out: &mut Vec<PadFeedback>) -> Result<(), InputError> {
        let slot = self.slot;
        let failure = |source| InputError::ViGEm {
            slot,
            request: ViGEmRequest::Notification,
            source,
        };

        match &mut self.kind {
            Kind::Xbox360 { notification, .. } => {
                while let Some(answer) = notification.poll().map_err(failure)? {
                    out.push(xusb_feedback(slot, answer));
                }
            }

            Kind::DualShock4(ds4) => {
                while let Some(answer) = ds4.notification.poll().map_err(failure)? {
                    ds4_feedback(slot, answer, &mut ds4.lightbar, out);
                }
            }
        }

        Ok(())
    }
}

impl Drop for ViGEmPad {
    fn drop(&mut self) {
        let _ = self
            .bus
            .call(IOCTL_UNPLUG_TARGET, &SerialRequest::new(self.serial));
    }
}

fn plug_in(bus: &Bus, target: ViGEmTarget, first_serial: u32) -> io::Result<u32> {
    let (target_type, vendor_id, product_id) = match target {
        ViGEmTarget::Xbox360 => (TARGET_XBOX360_WIRED, XBOX360_VENDOR, XBOX360_PRODUCT),
        ViGEmTarget::DualShock4 => (
            TARGET_DUALSHOCK4_WIRED,
            DUALSHOCK4_VENDOR,
            DUALSHOCK4_PRODUCT,
        ),
    };
    let mut last = io::Error::from(io::ErrorKind::AddrInUse);

    for serial in (0..SERIAL_ATTEMPTS).map(|step| first_serial.wrapping_add(step).max(1)) {
        let request = PlugInTarget {
            size: wire_size::<PlugInTarget>(),
            serial,
            target_type,
            vendor_id,
            product_id,
        };

        match bus.call(IOCTL_PLUGIN_TARGET, &request) {
            Ok(()) => return Ok(serial),
            Err(error) => last = error,
        }
    }

    Err(last)
}

pub(super) struct ViGEmFactory {
    target: ViGEmTarget,
    bus: Option<Rc<Bus>>,
    next_serial: u32,
}

impl ViGEmFactory {
    pub const fn new(target: ViGEmTarget) -> Self {
        Self {
            target,
            bus: None,
            next_serial: 1,
        }
    }

    fn bus(&mut self) -> Result<Rc<Bus>, InputError> {
        if let Some(bus) = &self.bus {
            return Ok(Rc::clone(bus));
        }

        let bus = Rc::new(Bus::open()?);

        self.bus = Some(Rc::clone(&bus));
        Ok(bus)
    }
}

impl GamepadFactory for ViGEmFactory {
    type Device = ViGEmPad;

    fn create(&mut self, slot: u8) -> Result<ViGEmPad, InputError> {
        let bus = self.bus()?;
        let pad = ViGEmPad::plug(bus, slot, self.target, self.next_serial)?;

        self.next_serial = pad.serial().wrapping_add(1).max(1);
        Ok(pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GamepadButton, pad_report::dualshock4::INPUT_REPORT_LEN};

    #[test]
    fn xusb_rumble_widens_both_motors_with_the_large_one_strong() {
        let answer = XusbNotification {
            large_motor: 255,
            small_motor: 128,
            ..XusbNotification::default()
        };

        assert_eq!(
            xusb_feedback(2, answer),
            PadFeedback::Rumble(RumbleCommand {
                slot: 2,
                strong: 0xffff,
                weak: 0x8080,
                delay_ms: 0,
                duration_ms: 0,
            })
        );
    }

    #[test]
    fn ds4_feedback_sends_the_lightbar_only_when_it_changes() {
        let answer = Ds4Notification {
            small_motor: 1,
            large_motor: 2,
            red: 10,
            green: 20,
            blue: 30,
            ..Ds4Notification::default()
        };
        let mut lightbar = None;
        let mut first = Vec::new();
        let mut second = Vec::new();

        ds4_feedback(1, answer, &mut lightbar, &mut first);
        ds4_feedback(1, answer, &mut lightbar, &mut second);

        assert_eq!(
            first,
            [
                PadFeedback::Rumble(RumbleCommand {
                    slot: 1,
                    strong: 2 * 257,
                    weak: 257,
                    delay_ms: 0,
                    duration_ms: 0,
                }),
                PadFeedback::Lightbar {
                    slot: 1,
                    red: 10,
                    green: 20,
                    blue: 30
                }
            ]
        );
        assert_eq!(second, first[..1]);
    }

    #[test]
    fn the_ds4_bus_report_is_the_usb_input_report_without_its_id() {
        let mut state = PadReportState::with_touchpad_height(TOUCHPAD_HEIGHT);

        state
            .apply(GamepadEvent::Button {
                button: GamepadButton::SOUTH,
                pressed: true,
            })
            .unwrap();

        let full = input_report(&state, 5, 77);
        let report = ds4_report(&state, 5, 77);

        assert_eq!(INPUT_REPORT_LEN, DS4_REPORT_EX_LEN + 1);
        assert_eq!(report[..], full[1..]);
        assert_eq!(report[4], 0x20 | 0x08);
        assert_eq!(report[29], 0x1b);
        assert_eq!(report[32], 1);
    }
}
