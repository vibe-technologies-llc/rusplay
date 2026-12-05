use rusplay_input::{KEY_NUM_LOCK, capture::StreamRegion};

pub(crate) const KEY_BREAK: u16 = 0x01;
pub(crate) const KEY_E0: u16 = 0x02;
pub(crate) const KEY_E1: u16 = 0x04;

pub(crate) const MOUSE_WHEEL: u16 = 0x0400;
pub(crate) const MOUSE_HWHEEL: u16 = 0x0800;

pub(crate) const BTN_LEFT: u32 = 0x110;
pub(crate) const BTN_RIGHT: u32 = 0x111;
pub(crate) const BTN_MIDDLE: u32 = 0x112;
pub(crate) const BTN_SIDE: u32 = 0x113;
pub(crate) const BTN_EXTRA: u32 = 0x114;

const VK_TAB: u32 = 0x09;
const VK_ESCAPE: u32 = 0x1b;
const VK_SPACE: u32 = 0x20;
const VK_LWIN: u32 = 0x5b;
const VK_RWIN: u32 = 0x5c;
const VK_F4: u32 = 0x73;

const PAUSE_PREFIX: u16 = 0x1d;
const PAUSE_TAIL: u16 = 0x45;
const LAST_IDENTITY_SCAN: u16 = 0x53;

const KEY_PAUSE: u32 = 119;
const KEY_SYSRQ: u32 = 99;

const WHEEL_DELTA: f64 = 120.0;
const DEFAULT_DPI: f64 = 96.0;

const BUTTON_TRANSITIONS: [(u16, u32, bool); 10] = [
    (0x0001, BTN_LEFT, true),
    (0x0002, BTN_LEFT, false),
    (0x0004, BTN_RIGHT, true),
    (0x0008, BTN_RIGHT, false),
    (0x0010, BTN_MIDDLE, true),
    (0x0020, BTN_MIDDLE, false),
    (0x0040, BTN_SIDE, true),
    (0x0080, BTN_SIDE, false),
    (0x0100, BTN_EXTRA, true),
    (0x0200, BTN_EXTRA, false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeyChange {
    pub(crate) keycode: u32,
    pub(crate) pressed: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyDecoder {
    pause_tail_due: bool,
}

impl KeyDecoder {
    pub(crate) fn decode(&mut self, make_code: u16, flags: u16) -> Option<KeyChange> {
        let pressed = flags & KEY_BREAK == 0;

        if flags & KEY_E1 != 0 {
            self.pause_tail_due = make_code == PAUSE_PREFIX;
            return self.pause_tail_due.then_some(KeyChange {
                keycode: KEY_PAUSE,
                pressed,
            });
        }

        let extended = flags & KEY_E0 != 0;
        let pause_tail = std::mem::take(&mut self.pause_tail_due);

        if pause_tail && make_code == PAUSE_TAIL && !extended {
            return None;
        }

        evdev_code(make_code, extended).map(|keycode| KeyChange { keycode, pressed })
    }
}

pub(crate) fn evdev_code(make_code: u16, extended: bool) -> Option<u32> {
    if extended {
        extended_code(make_code)
    } else {
        plain_code(make_code)
    }
}

fn plain_code(make_code: u16) -> Option<u32> {
    let keycode = match make_code {
        0x01..=LAST_IDENTITY_SCAN => u32::from(make_code),
        0x54 => KEY_SYSRQ,
        0x56 => 86,
        0x57 => 87,
        0x58 => 88,
        0x59 => 117,
        0x5c => 95,
        0x64..=0x6e => 183 + u32::from(make_code - 0x64),
        0x70 => 93,
        0x71 | 0xf1 => 123,
        0x72 | 0xf2 => 122,
        0x73 => 89,
        0x76 => 194,
        0x79 => 92,
        0x7b => 94,
        0x7d => 124,
        0x7e => 121,
        _ => return None,
    };

    Some(keycode)
}

fn extended_code(make_code: u16) -> Option<u32> {
    let keycode = match make_code {
        0x10 => 165,
        0x19 => 163,
        0x1c => 96,
        0x1d => 97,
        0x20 => 113,
        0x21 => 140,
        0x22 => 164,
        0x24 => 166,
        0x2e => 114,
        0x30 => 115,
        0x32 => 172,
        0x35 => 98,
        0x37 => KEY_SYSRQ,
        0x38 => 100,
        0x45 => KEY_NUM_LOCK,
        0x46 => KEY_PAUSE,
        0x47 => 102,
        0x48 => 103,
        0x49 => 104,
        0x4b => 105,
        0x4d => 106,
        0x4f => 107,
        0x50 => 108,
        0x51 => 109,
        0x52 => 110,
        0x53 => 111,
        0x5b => 125,
        0x5c => 126,
        0x5d => 127,
        0x5e => 116,
        0x5f => 142,
        0x63 => 143,
        0x65 => 217,
        0x66 => 156,
        0x67 => 173,
        0x68 => 128,
        0x69 => 159,
        0x6a => 158,
        0x6b => 157,
        0x6c => 155,
        0x6d => 226,
        _ => return None,
    };

    Some(keycode)
}

pub(crate) fn system_shortcut(virtual_key: u32, alt: bool, ctrl: bool) -> bool {
    match virtual_key {
        VK_LWIN | VK_RWIN => true,
        VK_TAB | VK_F4 | VK_SPACE => alt,
        VK_ESCAPE => alt || ctrl,
        _ => false,
    }
}

pub(crate) fn is_windows_key(virtual_key: u32) -> bool {
    matches!(virtual_key, VK_LWIN | VK_RWIN)
}

pub(crate) fn button_changes(flags: u16) -> impl Iterator<Item = (u32, bool)> {
    BUTTON_TRANSITIONS
        .into_iter()
        .filter(move |(bit, ..)| flags & bit != 0)
        .map(|(_, button, pressed)| (button, pressed))
}

pub(crate) fn scroll(flags: u16, data: u16) -> Option<(f64, f64)> {
    let notches = f64::from(i16::from_ne_bytes(data.to_ne_bytes())) / WHEEL_DELTA;

    if notches == 0.0 {
        None
    } else if flags & MOUSE_HWHEEL != 0 {
        Some((notches, 0.0))
    } else if flags & MOUSE_WHEEL != 0 {
        Some((0.0, -notches))
    } else {
        None
    }
}

pub(crate) fn dpi_scale(dpi: u32) -> f64 {
    if dpi == 0 {
        1.0
    } else {
        f64::from(dpi) / DEFAULT_DPI
    }
}

#[allow(clippy::cast_possible_truncation)]
pub(crate) fn to_device(logical: f64, scale: f64) -> i32 {
    (logical * scale)
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

pub(crate) fn to_device_size(logical: u32, scale: f64) -> i32 {
    to_device(f64::from(logical), scale).max(1)
}

pub(crate) fn to_logical(device: i32, scale: f64) -> f64 {
    f64::from(device) / scale
}

pub(crate) fn region_contains(region: StreamRegion, x: f64, y: f64) -> bool {
    (region.x..region.x + region.width).contains(&x)
        && (region.y..region.y + region.height).contains(&y)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeviceRect {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

impl DeviceRect {
    pub(crate) fn of_region(region: StreamRegion, scale: f64) -> Option<Self> {
        let rect = Self {
            left: to_device(region.x, scale),
            top: to_device(region.y, scale),
            right: to_device(region.x + region.width, scale),
            bottom: to_device(region.y + region.height, scale),
        };

        (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
    }

    pub(crate) fn offset(self, x: i32, y: i32) -> Self {
        Self {
            left: self.left.saturating_add(x),
            top: self.top.saturating_add(y),
            right: self.right.saturating_add(x),
            bottom: self.bottom.saturating_add(y),
        }
    }

    pub(crate) fn centre(self) -> (i32, i32) {
        (
            self.left + (self.right - self.left) / 2,
            self.top + (self.bottom - self.top) / 2,
        )
    }

    pub(crate) fn contains(self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

#[cfg(test)]
mod tests {
    use rusplay_input::KEY_CAPS_LOCK;

    use super::*;

    const KEY_1: u32 = 2;
    const KEY_0: u32 = 11;
    const KEY_Q: u32 = 16;
    const KEY_A: u32 = 30;
    const KEY_L: u32 = 38;
    const KEY_Z: u32 = 44;
    const KEY_M: u32 = 50;
    const KEY_ESC: u32 = 1;
    const KEY_LEFT_CTRL: u32 = 29;
    const KEY_LEFT_SHIFT: u32 = 42;
    const KEY_LEFT_ALT: u32 = 56;
    const KEY_F1: u32 = 59;
    const KEY_F10: u32 = 68;
    const KEY_F11: u32 = 87;
    const KEY_F12: u32 = 88;
    const KEY_F13: u32 = 183;
    const KEY_F23: u32 = 193;
    const KEY_F24: u32 = 194;
    const KEY_KP7: u32 = 71;
    const KEY_KP8: u32 = 72;
    const KEY_KP0: u32 = 82;
    const KEY_KPDOT: u32 = 83;
    const KEY_KPMINUS: u32 = 74;
    const KEY_KPPLUS: u32 = 78;
    const KEY_KPASTERISK: u32 = 55;
    const KEY_KPENTER: u32 = 96;
    const KEY_KPSLASH: u32 = 98;
    const KEY_RIGHT_CTRL: u32 = 97;
    const KEY_RIGHT_ALT: u32 = 100;
    const KEY_HOME: u32 = 102;
    const KEY_UP: u32 = 103;
    const KEY_LEFT: u32 = 105;
    const KEY_RIGHT: u32 = 106;
    const KEY_DOWN: u32 = 108;
    const KEY_INSERT: u32 = 110;
    const KEY_DELETE: u32 = 111;
    const KEY_LEFT_META: u32 = 125;
    const KEY_RIGHT_META: u32 = 126;
    const KEY_COMPOSE: u32 = 127;

    fn press(keycode: u32) -> KeyChange {
        KeyChange {
            keycode,
            pressed: true,
        }
    }

    fn release(keycode: u32) -> KeyChange {
        KeyChange {
            keycode,
            pressed: false,
        }
    }

    fn plain(make_code: u16) -> Option<u32> {
        evdev_code(make_code, false)
    }

    fn extended(make_code: u16) -> Option<u32> {
        evdev_code(make_code, true)
    }

    #[test]
    fn letters_digits_and_modifiers_keep_their_set_one_codes() {
        assert_eq!(plain(0x10), Some(KEY_Q));
        assert_eq!(plain(0x1e), Some(KEY_A));
        assert_eq!(plain(0x26), Some(KEY_L));
        assert_eq!(plain(0x2c), Some(KEY_Z));
        assert_eq!(plain(0x32), Some(KEY_M));
        assert_eq!(plain(0x02), Some(KEY_1));
        assert_eq!(plain(0x0b), Some(KEY_0));
        assert_eq!(plain(0x01), Some(KEY_ESC));
        assert_eq!(plain(0x1d), Some(KEY_LEFT_CTRL));
        assert_eq!(plain(0x2a), Some(KEY_LEFT_SHIFT));
        assert_eq!(plain(0x38), Some(KEY_LEFT_ALT));
        assert_eq!(plain(0x3a), Some(KEY_CAPS_LOCK));
    }

    #[test]
    fn every_function_key_maps_from_f1_to_f24() {
        let low = (0x3b..=0x44).map(plain).collect::<Vec<_>>();
        let high = (0x64..=0x6e).map(plain).collect::<Vec<_>>();

        assert_eq!(low, (KEY_F1..=KEY_F10).map(Some).collect::<Vec<_>>());
        assert_eq!(plain(0x57), Some(KEY_F11));
        assert_eq!(plain(0x58), Some(KEY_F12));
        assert_eq!(high, (KEY_F13..=KEY_F23).map(Some).collect::<Vec<_>>());
        assert_eq!(plain(0x76), Some(KEY_F24));
    }

    #[test]
    fn arrows_and_the_navigation_block_need_the_e0_prefix() {
        assert_eq!(extended(0x48), Some(KEY_UP));
        assert_eq!(extended(0x50), Some(KEY_DOWN));
        assert_eq!(extended(0x4b), Some(KEY_LEFT));
        assert_eq!(extended(0x4d), Some(KEY_RIGHT));
        assert_eq!(extended(0x47), Some(KEY_HOME));
        assert_eq!(extended(0x52), Some(KEY_INSERT));
        assert_eq!(extended(0x53), Some(KEY_DELETE));
        assert_eq!(plain(0x48), Some(KEY_KP8));
        assert_eq!(plain(0x47), Some(KEY_KP7));
    }

    #[test]
    fn the_numpad_maps_with_its_lock_enter_and_divide() {
        assert_eq!(plain(0x45), Some(KEY_NUM_LOCK));
        assert_eq!(extended(0x45), Some(KEY_NUM_LOCK));
        assert_eq!(extended(0x1c), Some(KEY_KPENTER));
        assert_eq!(extended(0x35), Some(KEY_KPSLASH));
        assert_eq!(plain(0x37), Some(KEY_KPASTERISK));
        assert_eq!(plain(0x4a), Some(KEY_KPMINUS));
        assert_eq!(plain(0x4e), Some(KEY_KPPLUS));
        assert_eq!(plain(0x52), Some(KEY_KP0));
        assert_eq!(plain(0x53), Some(KEY_KPDOT));
    }

    #[test]
    fn right_modifiers_windows_keys_and_menu_are_extended() {
        assert_eq!(extended(0x1d), Some(KEY_RIGHT_CTRL));
        assert_eq!(extended(0x38), Some(KEY_RIGHT_ALT));
        assert_eq!(extended(0x5b), Some(KEY_LEFT_META));
        assert_eq!(extended(0x5c), Some(KEY_RIGHT_META));
        assert_eq!(extended(0x5d), Some(KEY_COMPOSE));
    }

    #[test]
    fn unknown_codes_and_fake_shifts_map_to_nothing() {
        assert_eq!(plain(0x00), None);
        assert_eq!(plain(0xff), None);
        assert_eq!(extended(0x01), None);
        assert_eq!(extended(0x2a), None);
        assert_eq!(extended(0x36), None);
    }

    #[test]
    fn pause_is_one_key_and_its_numlock_tail_is_dropped() {
        let mut decoder = KeyDecoder::default();

        let sequence = [
            decoder.decode(0x1d, KEY_E1),
            decoder.decode(0x45, 0),
            decoder.decode(0x1d, KEY_E1 | KEY_BREAK),
            decoder.decode(0x45, KEY_BREAK),
            decoder.decode(0x45, 0),
        ];

        assert_eq!(
            sequence,
            [
                Some(press(KEY_PAUSE)),
                None,
                Some(release(KEY_PAUSE)),
                None,
                Some(press(KEY_NUM_LOCK))
            ]
        );
    }

    #[test]
    fn ctrl_break_is_pause() {
        let mut decoder = KeyDecoder::default();

        assert_eq!(decoder.decode(0x46, KEY_E0), Some(press(KEY_PAUSE)));
        assert_eq!(decoder.decode(0x46, 0), Some(press(70)));
    }

    #[test]
    fn print_screen_drops_its_fake_shifts_and_alt_print_screen_is_sysrq() {
        let mut decoder = KeyDecoder::default();

        let sequence = [
            decoder.decode(0x2a, KEY_E0),
            decoder.decode(0x37, KEY_E0),
            decoder.decode(0x37, KEY_E0 | KEY_BREAK),
            decoder.decode(0x2a, KEY_E0 | KEY_BREAK),
            decoder.decode(0x54, 0),
        ];

        assert_eq!(
            sequence,
            [
                None,
                Some(press(KEY_SYSRQ)),
                Some(release(KEY_SYSRQ)),
                None,
                Some(press(KEY_SYSRQ))
            ]
        );
    }

    #[test]
    fn breaks_release_the_key_they_name() {
        let mut decoder = KeyDecoder::default();

        assert_eq!(decoder.decode(0x1e, 0), Some(press(KEY_A)));
        assert_eq!(decoder.decode(0x1e, KEY_BREAK), Some(release(KEY_A)));
        assert_eq!(
            decoder.decode(0x1d, KEY_E0 | KEY_BREAK),
            Some(release(KEY_RIGHT_CTRL))
        );
    }

    #[test]
    fn system_shortcuts_are_the_windows_keys_and_alt_or_ctrl_combinations() {
        assert!(system_shortcut(VK_LWIN, false, false));
        assert!(system_shortcut(VK_RWIN, false, false));
        assert!(system_shortcut(VK_TAB, true, false));
        assert!(system_shortcut(VK_ESCAPE, true, false));
        assert!(system_shortcut(VK_ESCAPE, false, true));
        assert!(system_shortcut(VK_F4, true, false));
        assert!(system_shortcut(VK_SPACE, true, false));

        assert!(!system_shortcut(VK_TAB, false, true));
        assert!(!system_shortcut(VK_ESCAPE, false, false));
        assert!(!system_shortcut(VK_F4, false, false));
        assert!(!system_shortcut(u32::from(b'A'), true, true));
        assert!(is_windows_key(VK_LWIN));
        assert!(!is_windows_key(VK_TAB));
    }

    #[test]
    fn button_flags_become_evdev_buttons_presses_first() {
        let left_click = button_changes(0x0003).collect::<Vec<_>>();
        let side_buttons = button_changes(0x0140).collect::<Vec<_>>();
        let releases = button_changes(0x02a8).collect::<Vec<_>>();

        assert_eq!(left_click, [(BTN_LEFT, true), (BTN_LEFT, false)]);
        assert_eq!(side_buttons, [(BTN_SIDE, true), (BTN_EXTRA, true)]);
        assert_eq!(
            releases,
            [
                (BTN_RIGHT, false),
                (BTN_MIDDLE, false),
                (BTN_SIDE, false),
                (BTN_EXTRA, false)
            ]
        );
        assert_eq!(button_changes(MOUSE_WHEEL).count(), 0);
    }

    #[test]
    fn wheels_scroll_positive_down_and_right_in_notches() {
        let forward = 120u16;
        let backward = u16::from_ne_bytes((-240i16).to_ne_bytes());

        assert_eq!(scroll(MOUSE_WHEEL, forward), Some((0.0, -1.0)));
        assert_eq!(scroll(MOUSE_WHEEL, backward), Some((0.0, 2.0)));
        assert_eq!(scroll(MOUSE_HWHEEL, forward), Some((1.0, 0.0)));
        assert_eq!(scroll(MOUSE_WHEEL, 60), Some((0.0, -0.5)));
        assert_eq!(scroll(MOUSE_WHEEL, 0), None);
        assert_eq!(scroll(0, forward), None);
    }

    #[test]
    fn logical_pixels_scale_with_the_window_dpi() {
        let scale = dpi_scale(144);

        assert!((dpi_scale(0) - 1.0).abs() < f64::EPSILON);
        assert!((scale - 1.5).abs() < f64::EPSILON);
        assert_eq!(to_device(101.0, scale), 152);
        assert_eq!(to_device_size(0, scale), 1);
        assert_eq!(to_device_size(1280, scale), 1920);
        assert!((to_logical(150, scale) - 100.0).abs() < f64::EPSILON);
    }

    #[test]
    fn the_picture_rectangle_scales_offsets_and_centres() {
        let region = StreamRegion {
            x: 10.0,
            y: 20.0,
            width: 640.0,
            height: 360.0,
        };

        let rect = DeviceRect::of_region(region, 2.0).unwrap();
        let screen = rect.offset(100, 50);

        assert_eq!(
            rect,
            DeviceRect {
                left: 20,
                top: 40,
                right: 1300,
                bottom: 760
            }
        );
        assert_eq!(screen.centre(), (760, 450));
        assert!(screen.contains(120, 90));
        assert!(!screen.contains(1400, 90));
        assert!(region_contains(region, 10.0, 20.0));
        assert!(!region_contains(region, 650.0, 20.0));
        assert_eq!(
            DeviceRect::of_region(
                StreamRegion {
                    width: 0.0,
                    ..region
                },
                2.0
            ),
            None
        );
    }
}
