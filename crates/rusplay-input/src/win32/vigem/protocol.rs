use std::mem;

use windows_sys::core::GUID;

pub(super) const BUS_INTERFACE: GUID = GUID {
    data1: 0x96e4_2b22,
    data2: 0xf5e9,
    data3: 0x42f8,
    data4: [0xb0, 0x43, 0xed, 0x0f, 0x93, 0x2f, 0x01, 0x4f],
};

pub(super) const COMMON_VERSION: u32 = 0x0001;

const FILE_DEVICE_BUS_EXTENDER: u32 = 0x2a;
const METHOD_BUFFERED: u32 = 0;
const FILE_READ_DATA: u32 = 1;
const FILE_WRITE_DATA: u32 = 2;
const IOCTL_BASE: u32 = 0x801;

pub(super) const IOCTL_PLUGIN_TARGET: u32 = write_ioctl(IOCTL_BASE);
pub(super) const IOCTL_UNPLUG_TARGET: u32 = write_ioctl(IOCTL_BASE + 0x001);
pub(super) const IOCTL_CHECK_VERSION: u32 = write_ioctl(IOCTL_BASE + 0x002);
pub(super) const IOCTL_WAIT_DEVICE_READY: u32 = write_ioctl(IOCTL_BASE + 0x003);
pub(super) const IOCTL_XUSB_REQUEST_NOTIFICATION: u32 = read_write_ioctl(IOCTL_BASE + 0x200);
pub(super) const IOCTL_XUSB_SUBMIT_REPORT: u32 = write_ioctl(IOCTL_BASE + 0x201);
pub(super) const IOCTL_DS4_SUBMIT_REPORT: u32 = write_ioctl(IOCTL_BASE + 0x202);
pub(super) const IOCTL_DS4_REQUEST_NOTIFICATION: u32 = write_ioctl(IOCTL_BASE + 0x203);

pub(super) const TARGET_XBOX360_WIRED: u32 = 0;
pub(super) const TARGET_DUALSHOCK4_WIRED: u32 = 2;

pub(super) const XBOX360_VENDOR: u16 = 0x045e;
pub(super) const XBOX360_PRODUCT: u16 = 0x028e;
pub(super) const DUALSHOCK4_VENDOR: u16 = 0x054c;
pub(super) const DUALSHOCK4_PRODUCT: u16 = 0x05c4;

#[cfg(test)]
pub(super) const DS4_REPORT_LEN: usize = 9;
pub(super) const DS4_REPORT_EX_LEN: usize = 63;

pub(super) const XUSB_DPAD_UP: u16 = 0x0001;
pub(super) const XUSB_DPAD_DOWN: u16 = 0x0002;
pub(super) const XUSB_DPAD_LEFT: u16 = 0x0004;
pub(super) const XUSB_DPAD_RIGHT: u16 = 0x0008;
pub(super) const XUSB_START: u16 = 0x0010;
pub(super) const XUSB_BACK: u16 = 0x0020;
pub(super) const XUSB_LEFT_THUMB: u16 = 0x0040;
pub(super) const XUSB_RIGHT_THUMB: u16 = 0x0080;
pub(super) const XUSB_LEFT_SHOULDER: u16 = 0x0100;
pub(super) const XUSB_RIGHT_SHOULDER: u16 = 0x0200;
pub(super) const XUSB_GUIDE: u16 = 0x0400;
pub(super) const XUSB_A: u16 = 0x1000;
pub(super) const XUSB_B: u16 = 0x2000;
pub(super) const XUSB_X: u16 = 0x4000;
pub(super) const XUSB_Y: u16 = 0x8000;

const fn ctl_code(function: u32, access: u32) -> u32 {
    (FILE_DEVICE_BUS_EXTENDER << 16) | (access << 14) | (function << 2) | METHOD_BUFFERED
}

const fn write_ioctl(function: u32) -> u32 {
    ctl_code(function, FILE_WRITE_DATA)
}

const fn read_write_ioctl(function: u32) -> u32 {
    ctl_code(function, FILE_WRITE_DATA | FILE_READ_DATA)
}

#[allow(clippy::cast_possible_truncation)]
pub(super) const fn wire_size<T>() -> u32 {
    mem::size_of::<T>() as u32
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PlugInTarget {
    pub size: u32,
    pub serial: u32,
    pub target_type: u32,
    pub vendor_id: u16,
    pub product_id: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SerialRequest {
    pub size: u32,
    pub serial: u32,
}

impl SerialRequest {
    pub const fn new(serial: u32) -> Self {
        Self {
            size: wire_size::<Self>(),
            serial,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CheckVersion {
    pub size: u32,
    pub version: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct XusbReport {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct XusbSubmitReport {
    pub size: u32,
    pub serial: u32,
    pub report: XusbReport,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct XusbNotification {
    pub size: u32,
    pub serial: u32,
    pub large_motor: u8,
    pub small_motor: u8,
    pub led_number: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Ds4Notification {
    pub size: u32,
    pub serial: u32,
    pub small_motor: u8,
    pub large_motor: u8,
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ds4Report {
    pub thumbs: [u8; 4],
    pub buttons: u16,
    pub special: u8,
    pub trigger_left: u8,
    pub trigger_right: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ds4SubmitReport {
    pub size: u32,
    pub serial: u32,
    pub report: Ds4Report,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(super) struct Ds4SubmitReportEx {
    pub size: u32,
    pub serial: u32,
    pub report: [u8; DS4_REPORT_EX_LEN],
}

pub(super) trait Notification: Copy + Default {
    const IOCTL: u32;

    fn for_serial(serial: u32) -> Self;
}

impl Notification for XusbNotification {
    const IOCTL: u32 = IOCTL_XUSB_REQUEST_NOTIFICATION;

    fn for_serial(serial: u32) -> Self {
        Self {
            size: wire_size::<Self>(),
            serial,
            ..Self::default()
        }
    }
}

impl Notification for Ds4Notification {
    const IOCTL: u32 = IOCTL_DS4_REQUEST_NOTIFICATION;

    fn for_serial(serial: u32) -> Self {
        Self {
            size: wire_size::<Self>(),
            serial,
            ..Self::default()
        }
    }
}

impl Ds4SubmitReport {
    pub fn new(serial: u32, report: &[u8; DS4_REPORT_EX_LEN]) -> Self {
        Self {
            size: wire_size::<Self>(),
            serial,
            report: Ds4Report {
                thumbs: [report[0], report[1], report[2], report[3]],
                buttons: u16::from_le_bytes([report[4], report[5]]),
                special: report[6],
                trigger_left: report[7],
                trigger_right: report[8],
            },
        }
    }
}

impl Ds4SubmitReportEx {
    pub const fn new(serial: u32, report: [u8; DS4_REPORT_EX_LEN]) -> Self {
        Self {
            size: wire_size::<Self>(),
            serial,
            report,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    #[test]
    fn control_codes_match_the_bus_header() {
        assert_eq!(IOCTL_PLUGIN_TARGET, 0x002a_a004);
        assert_eq!(IOCTL_UNPLUG_TARGET, 0x002a_a008);
        assert_eq!(IOCTL_CHECK_VERSION, 0x002a_a00c);
        assert_eq!(IOCTL_WAIT_DEVICE_READY, 0x002a_a010);
        assert_eq!(IOCTL_XUSB_REQUEST_NOTIFICATION, 0x002a_e804);
        assert_eq!(IOCTL_XUSB_SUBMIT_REPORT, 0x002a_a808);
        assert_eq!(IOCTL_DS4_SUBMIT_REPORT, 0x002a_a80c);
        assert_eq!(IOCTL_DS4_REQUEST_NOTIFICATION, 0x002a_a810);
    }

    #[test]
    fn request_structures_have_the_header_sizes() {
        assert_eq!(wire_size::<PlugInTarget>(), 16);
        assert_eq!(wire_size::<SerialRequest>(), 8);
        assert_eq!(wire_size::<CheckVersion>(), 8);
        assert_eq!(wire_size::<XusbReport>(), 12);
        assert_eq!(wire_size::<XusbSubmitReport>(), 20);
        assert_eq!(wire_size::<XusbNotification>(), 12);
        assert_eq!(wire_size::<Ds4Notification>(), 16);
        assert_eq!(wire_size::<Ds4Report>(), 10);
        assert_eq!(wire_size::<Ds4SubmitReport>(), 20);
        assert_eq!(wire_size::<Ds4SubmitReportEx>(), 71);
    }

    #[test]
    fn fields_sit_at_the_header_offsets() {
        assert_eq!(offset_of!(PlugInTarget, vendor_id), 12);
        assert_eq!(offset_of!(PlugInTarget, product_id), 14);
        assert_eq!(offset_of!(XusbReport, thumb_lx), 4);
        assert_eq!(offset_of!(XusbReport, thumb_ry), 10);
        assert_eq!(offset_of!(XusbSubmitReport, report), 8);
        assert_eq!(offset_of!(XusbNotification, large_motor), 8);
        assert_eq!(offset_of!(XusbNotification, led_number), 10);
        assert_eq!(offset_of!(Ds4Notification, small_motor), 8);
        assert_eq!(offset_of!(Ds4Notification, blue), 12);
        assert_eq!(offset_of!(Ds4Report, buttons), 4);
        assert_eq!(offset_of!(Ds4Report, trigger_right), 8);
        assert_eq!(offset_of!(Ds4SubmitReport, report), 8);
        assert_eq!(offset_of!(Ds4SubmitReportEx, report), 8);
    }

    #[test]
    fn the_basic_ds4_report_is_the_head_of_the_extended_one() {
        let mut extended = [0; DS4_REPORT_EX_LEN];

        extended[..DS4_REPORT_LEN].copy_from_slice(&[1, 2, 3, 4, 0x28, 0x81, 0x03, 9, 10]);

        let basic = Ds4SubmitReport::new(7, &extended);

        assert_eq!(basic.serial, 7);
        assert_eq!(
            basic.report,
            Ds4Report {
                thumbs: [1, 2, 3, 4],
                buttons: 0x8128,
                special: 0x03,
                trigger_left: 9,
                trigger_right: 10,
            }
        );
    }

    #[test]
    fn notification_requests_name_their_size_and_serial() {
        let xusb = XusbNotification::for_serial(3);
        let ds4 = Ds4Notification::for_serial(4);

        assert_eq!((xusb.size, xusb.serial), (12, 3));
        assert_eq!((ds4.size, ds4.serial), (16, 4));
    }
}
