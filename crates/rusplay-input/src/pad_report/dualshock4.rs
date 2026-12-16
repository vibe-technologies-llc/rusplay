use std::time::Duration;

use crate::pad_report::{PadReportState, put_i16, touch_point};

pub(crate) const INPUT_REPORT_ID: u8 = 0x01;
pub(crate) const INPUT_REPORT_LEN: usize = 64;
pub(crate) const TOUCHPAD_HEIGHT: u16 = 942;
const SENSOR_MICROSECONDS_PER_16_UNITS: u128 = 3;
const SENSOR_UNIT_DENOMINATOR: u128 = 16;
const COUNTER_MASK: u8 = 0x3f;
const COUNTER_SHIFT: u8 = 2;
const STATUS_CABLE_AND_FULL: u8 = 0x1b;
const OFFSET_STICKS: usize = 1;
const OFFSET_BUTTONS: usize = 5;
const OFFSET_TRIGGERS: usize = 8;
const OFFSET_TIMESTAMP: usize = 10;
const OFFSET_GYRO: usize = 13;
const OFFSET_ACCEL: usize = 19;
const OFFSET_STATUS: usize = 30;
const OFFSET_TOUCH_COUNT: usize = 33;
const OFFSET_TOUCH_REPORT: usize = 34;

pub(crate) fn sensor_timestamp(elapsed: Duration) -> u16 {
    let units = elapsed.as_micros() * SENSOR_MICROSECONDS_PER_16_UNITS / SENSOR_UNIT_DENOMINATOR;

    u16::try_from(units % (1 << 16)).unwrap_or(0)
}

pub(crate) fn input_report(
    state: &PadReportState,
    sequence: u8,
    timestamp: u16,
) -> [u8; INPUT_REPORT_LEN] {
    let mut report = [0; INPUT_REPORT_LEN];

    report[0] = INPUT_REPORT_ID;
    report[OFFSET_STICKS..OFFSET_STICKS + 4].copy_from_slice(&state.sticks());

    let [face, shoulders, system] = state.button_bytes();
    let counter = (sequence & COUNTER_MASK) << COUNTER_SHIFT;

    report[OFFSET_BUTTONS..OFFSET_BUTTONS + 3].copy_from_slice(&[
        face,
        shoulders,
        system | counter,
    ]);
    report[OFFSET_TRIGGERS..OFFSET_TRIGGERS + 2].copy_from_slice(&state.triggers());
    report[OFFSET_TIMESTAMP..OFFSET_TIMESTAMP + 2].copy_from_slice(&timestamp.to_le_bytes());

    for (index, value) in state.gyro().iter().enumerate() {
        put_i16(&mut report, OFFSET_GYRO + index * 2, *value);
    }

    for (index, value) in state.accel().iter().enumerate() {
        put_i16(&mut report, OFFSET_ACCEL + index * 2, *value);
    }

    report[OFFSET_STATUS] = STATUS_CABLE_AND_FULL;
    report[OFFSET_TOUCH_COUNT] = 1;
    report[OFFSET_TOUCH_REPORT] = sequence;

    let contacts = state.contacts();

    for (index, contact) in contacts.into_iter().enumerate() {
        let offset = OFFSET_TOUCH_REPORT + 1 + index * 4;

        report[offset..offset + 4].copy_from_slice(&touch_point(contact));
    }

    report
}
