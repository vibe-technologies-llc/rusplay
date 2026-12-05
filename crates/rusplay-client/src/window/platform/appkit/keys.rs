use rusplay_input::{KEY_CAPS_LOCK, KEY_NUM_LOCK};

const VK_ANSI_A: u16 = 0x00;
const VK_ANSI_S: u16 = 0x01;
const VK_ANSI_D: u16 = 0x02;
const VK_ANSI_F: u16 = 0x03;
const VK_ANSI_H: u16 = 0x04;
const VK_ANSI_G: u16 = 0x05;
const VK_ANSI_Z: u16 = 0x06;
const VK_ANSI_X: u16 = 0x07;
const VK_ANSI_C: u16 = 0x08;
const VK_ANSI_V: u16 = 0x09;
const VK_ISO_SECTION: u16 = 0x0A;
const VK_ANSI_B: u16 = 0x0B;
const VK_ANSI_Q: u16 = 0x0C;
const VK_ANSI_W: u16 = 0x0D;
const VK_ANSI_E: u16 = 0x0E;
const VK_ANSI_R: u16 = 0x0F;
const VK_ANSI_Y: u16 = 0x10;
const VK_ANSI_T: u16 = 0x11;
const VK_ANSI_1: u16 = 0x12;
const VK_ANSI_2: u16 = 0x13;
const VK_ANSI_3: u16 = 0x14;
const VK_ANSI_4: u16 = 0x15;
const VK_ANSI_6: u16 = 0x16;
const VK_ANSI_5: u16 = 0x17;
const VK_ANSI_EQUAL: u16 = 0x18;
const VK_ANSI_9: u16 = 0x19;
const VK_ANSI_7: u16 = 0x1A;
const VK_ANSI_MINUS: u16 = 0x1B;
const VK_ANSI_8: u16 = 0x1C;
const VK_ANSI_0: u16 = 0x1D;
const VK_ANSI_RIGHT_BRACKET: u16 = 0x1E;
const VK_ANSI_O: u16 = 0x1F;
const VK_ANSI_U: u16 = 0x20;
const VK_ANSI_LEFT_BRACKET: u16 = 0x21;
const VK_ANSI_I: u16 = 0x22;
const VK_ANSI_P: u16 = 0x23;
const VK_RETURN: u16 = 0x24;
const VK_ANSI_L: u16 = 0x25;
const VK_ANSI_J: u16 = 0x26;
const VK_ANSI_QUOTE: u16 = 0x27;
const VK_ANSI_K: u16 = 0x28;
const VK_ANSI_SEMICOLON: u16 = 0x29;
const VK_ANSI_BACKSLASH: u16 = 0x2A;
const VK_ANSI_COMMA: u16 = 0x2B;
const VK_ANSI_SLASH: u16 = 0x2C;
const VK_ANSI_N: u16 = 0x2D;
const VK_ANSI_M: u16 = 0x2E;
const VK_ANSI_PERIOD: u16 = 0x2F;
const VK_TAB: u16 = 0x30;
const VK_SPACE: u16 = 0x31;
const VK_ANSI_GRAVE: u16 = 0x32;
const VK_DELETE: u16 = 0x33;
const VK_ESCAPE: u16 = 0x35;
const VK_RIGHT_COMMAND: u16 = 0x36;
const VK_COMMAND: u16 = 0x37;
const VK_SHIFT: u16 = 0x38;
const VK_CAPS_LOCK: u16 = 0x39;
const VK_OPTION: u16 = 0x3A;
const VK_CONTROL: u16 = 0x3B;
const VK_RIGHT_SHIFT: u16 = 0x3C;
const VK_RIGHT_OPTION: u16 = 0x3D;
const VK_RIGHT_CONTROL: u16 = 0x3E;
const VK_F17: u16 = 0x40;
const VK_ANSI_KEYPAD_DECIMAL: u16 = 0x41;
const VK_ANSI_KEYPAD_MULTIPLY: u16 = 0x43;
const VK_ANSI_KEYPAD_PLUS: u16 = 0x45;
const VK_ANSI_KEYPAD_CLEAR: u16 = 0x47;
const VK_VOLUME_UP: u16 = 0x48;
const VK_VOLUME_DOWN: u16 = 0x49;
const VK_MUTE: u16 = 0x4A;
const VK_ANSI_KEYPAD_DIVIDE: u16 = 0x4B;
const VK_ANSI_KEYPAD_ENTER: u16 = 0x4C;
const VK_ANSI_KEYPAD_MINUS: u16 = 0x4E;
const VK_F18: u16 = 0x4F;
const VK_F19: u16 = 0x50;
const VK_ANSI_KEYPAD_EQUALS: u16 = 0x51;
const VK_ANSI_KEYPAD_0: u16 = 0x52;
const VK_ANSI_KEYPAD_1: u16 = 0x53;
const VK_ANSI_KEYPAD_2: u16 = 0x54;
const VK_ANSI_KEYPAD_3: u16 = 0x55;
const VK_ANSI_KEYPAD_4: u16 = 0x56;
const VK_ANSI_KEYPAD_5: u16 = 0x57;
const VK_ANSI_KEYPAD_6: u16 = 0x58;
const VK_ANSI_KEYPAD_7: u16 = 0x59;
const VK_F20: u16 = 0x5A;
const VK_ANSI_KEYPAD_8: u16 = 0x5B;
const VK_ANSI_KEYPAD_9: u16 = 0x5C;
const VK_JIS_YEN: u16 = 0x5D;
const VK_JIS_UNDERSCORE: u16 = 0x5E;
const VK_JIS_KEYPAD_COMMA: u16 = 0x5F;
const VK_F5: u16 = 0x60;
const VK_F6: u16 = 0x61;
const VK_F7: u16 = 0x62;
const VK_F3: u16 = 0x63;
const VK_F8: u16 = 0x64;
const VK_F9: u16 = 0x65;
const VK_JIS_EISU: u16 = 0x66;
const VK_F11: u16 = 0x67;
const VK_JIS_KANA: u16 = 0x68;
const VK_F13: u16 = 0x69;
const VK_F16: u16 = 0x6A;
const VK_F14: u16 = 0x6B;
const VK_F10: u16 = 0x6D;
const VK_CONTEXTUAL_MENU: u16 = 0x6E;
const VK_F12: u16 = 0x6F;
const VK_F15: u16 = 0x71;
const VK_HELP: u16 = 0x72;
const VK_HOME: u16 = 0x73;
const VK_PAGE_UP: u16 = 0x74;
const VK_FORWARD_DELETE: u16 = 0x75;
const VK_F4: u16 = 0x76;
const VK_END: u16 = 0x77;
const VK_F2: u16 = 0x78;
const VK_PAGE_DOWN: u16 = 0x79;
const VK_F1: u16 = 0x7A;
const VK_LEFT_ARROW: u16 = 0x7B;
const VK_RIGHT_ARROW: u16 = 0x7C;
const VK_DOWN_ARROW: u16 = 0x7D;
const VK_UP_ARROW: u16 = 0x7E;

const KEY_ESC: u32 = 1;
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;
const KEY_3: u32 = 4;
const KEY_4: u32 = 5;
const KEY_5: u32 = 6;
const KEY_6: u32 = 7;
const KEY_7: u32 = 8;
const KEY_8: u32 = 9;
const KEY_9: u32 = 10;
const KEY_0: u32 = 11;
const KEY_MINUS: u32 = 12;
const KEY_EQUAL: u32 = 13;
const KEY_BACKSPACE: u32 = 14;
const KEY_TAB: u32 = 15;
const KEY_Q: u32 = 16;
const KEY_W: u32 = 17;
const KEY_E: u32 = 18;
const KEY_R: u32 = 19;
const KEY_T: u32 = 20;
const KEY_Y: u32 = 21;
const KEY_U: u32 = 22;
const KEY_I: u32 = 23;
const KEY_O: u32 = 24;
const KEY_P: u32 = 25;
const KEY_LEFTBRACE: u32 = 26;
const KEY_RIGHTBRACE: u32 = 27;
const KEY_ENTER: u32 = 28;
const KEY_LEFTCTRL: u32 = 29;
const KEY_A: u32 = 30;
const KEY_S: u32 = 31;
const KEY_D: u32 = 32;
const KEY_F: u32 = 33;
const KEY_G: u32 = 34;
const KEY_H: u32 = 35;
const KEY_J: u32 = 36;
const KEY_K: u32 = 37;
const KEY_L: u32 = 38;
const KEY_SEMICOLON: u32 = 39;
const KEY_APOSTROPHE: u32 = 40;
const KEY_GRAVE: u32 = 41;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_BACKSLASH: u32 = 43;
const KEY_Z: u32 = 44;
const KEY_X: u32 = 45;
const KEY_C: u32 = 46;
const KEY_V: u32 = 47;
const KEY_B: u32 = 48;
const KEY_N: u32 = 49;
const KEY_M: u32 = 50;
const KEY_COMMA: u32 = 51;
const KEY_DOT: u32 = 52;
const KEY_SLASH: u32 = 53;
const KEY_RIGHTSHIFT: u32 = 54;
const KEY_KPASTERISK: u32 = 55;
const KEY_LEFTALT: u32 = 56;
const KEY_SPACE: u32 = 57;
const KEY_F1: u32 = 59;
const KEY_F2: u32 = 60;
const KEY_F3: u32 = 61;
const KEY_F4: u32 = 62;
const KEY_F5: u32 = 63;
const KEY_F6: u32 = 64;
const KEY_F7: u32 = 65;
const KEY_F8: u32 = 66;
const KEY_F9: u32 = 67;
const KEY_F10: u32 = 68;
const KEY_KP7: u32 = 71;
const KEY_KP8: u32 = 72;
const KEY_KP9: u32 = 73;
const KEY_KPMINUS: u32 = 74;
const KEY_KP4: u32 = 75;
const KEY_KP5: u32 = 76;
const KEY_KP6: u32 = 77;
const KEY_KPPLUS: u32 = 78;
const KEY_KP1: u32 = 79;
const KEY_KP2: u32 = 80;
const KEY_KP3: u32 = 81;
const KEY_KP0: u32 = 82;
const KEY_KPDOT: u32 = 83;
const KEY_102ND: u32 = 86;
const KEY_F11: u32 = 87;
const KEY_F12: u32 = 88;
const KEY_RO: u32 = 89;
const KEY_KPJPCOMMA: u32 = 95;
const KEY_KPENTER: u32 = 96;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_KPSLASH: u32 = 98;
const KEY_RIGHTALT: u32 = 100;
const KEY_HOME: u32 = 102;
const KEY_UP: u32 = 103;
const KEY_PAGEUP: u32 = 104;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
const KEY_END: u32 = 107;
const KEY_DOWN: u32 = 108;
const KEY_PAGEDOWN: u32 = 109;
const KEY_INSERT: u32 = 110;
const KEY_DELETE: u32 = 111;
const KEY_MUTE: u32 = 113;
const KEY_VOLUMEDOWN: u32 = 114;
const KEY_VOLUMEUP: u32 = 115;
const KEY_KPEQUAL: u32 = 117;
const KEY_HANGEUL: u32 = 122;
const KEY_HANJA: u32 = 123;
const KEY_YEN: u32 = 124;
const KEY_LEFTMETA: u32 = 125;
const KEY_RIGHTMETA: u32 = 126;
const KEY_COMPOSE: u32 = 127;
const KEY_F13: u32 = 183;
const KEY_F14: u32 = 184;
const KEY_F15: u32 = 185;
const KEY_F16: u32 = 186;
const KEY_F17: u32 = 187;
const KEY_F18: u32 = 188;
const KEY_F19: u32 = 189;
const KEY_F20: u32 = 190;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

const DEVICE_LEFT_CONTROL: usize = 0x0001;
const DEVICE_LEFT_SHIFT: usize = 0x0002;
const DEVICE_RIGHT_SHIFT: usize = 0x0004;
const DEVICE_LEFT_COMMAND: usize = 0x0008;
const DEVICE_RIGHT_COMMAND: usize = 0x0010;
const DEVICE_LEFT_OPTION: usize = 0x0020;
const DEVICE_RIGHT_OPTION: usize = 0x0040;
const DEVICE_RIGHT_CONTROL: usize = 0x2000;

const FLAG_CAPS_LOCK: usize = 1 << 16;
const FLAG_SHIFT: usize = 1 << 17;
const FLAG_CONTROL: usize = 1 << 18;
const FLAG_OPTION: usize = 1 << 19;
const FLAG_COMMAND: usize = 1 << 20;

const POINTS_PER_NOTCH: f64 = 10.0;

const KEYS: [(u16, u32); 119] = [
    (VK_ANSI_A, KEY_A),
    (VK_ANSI_S, KEY_S),
    (VK_ANSI_D, KEY_D),
    (VK_ANSI_F, KEY_F),
    (VK_ANSI_H, KEY_H),
    (VK_ANSI_G, KEY_G),
    (VK_ANSI_Z, KEY_Z),
    (VK_ANSI_X, KEY_X),
    (VK_ANSI_C, KEY_C),
    (VK_ANSI_V, KEY_V),
    (VK_ISO_SECTION, KEY_102ND),
    (VK_ANSI_B, KEY_B),
    (VK_ANSI_Q, KEY_Q),
    (VK_ANSI_W, KEY_W),
    (VK_ANSI_E, KEY_E),
    (VK_ANSI_R, KEY_R),
    (VK_ANSI_Y, KEY_Y),
    (VK_ANSI_T, KEY_T),
    (VK_ANSI_1, KEY_1),
    (VK_ANSI_2, KEY_2),
    (VK_ANSI_3, KEY_3),
    (VK_ANSI_4, KEY_4),
    (VK_ANSI_6, KEY_6),
    (VK_ANSI_5, KEY_5),
    (VK_ANSI_EQUAL, KEY_EQUAL),
    (VK_ANSI_9, KEY_9),
    (VK_ANSI_7, KEY_7),
    (VK_ANSI_MINUS, KEY_MINUS),
    (VK_ANSI_8, KEY_8),
    (VK_ANSI_0, KEY_0),
    (VK_ANSI_RIGHT_BRACKET, KEY_RIGHTBRACE),
    (VK_ANSI_O, KEY_O),
    (VK_ANSI_U, KEY_U),
    (VK_ANSI_LEFT_BRACKET, KEY_LEFTBRACE),
    (VK_ANSI_I, KEY_I),
    (VK_ANSI_P, KEY_P),
    (VK_RETURN, KEY_ENTER),
    (VK_ANSI_L, KEY_L),
    (VK_ANSI_J, KEY_J),
    (VK_ANSI_QUOTE, KEY_APOSTROPHE),
    (VK_ANSI_K, KEY_K),
    (VK_ANSI_SEMICOLON, KEY_SEMICOLON),
    (VK_ANSI_BACKSLASH, KEY_BACKSLASH),
    (VK_ANSI_COMMA, KEY_COMMA),
    (VK_ANSI_SLASH, KEY_SLASH),
    (VK_ANSI_N, KEY_N),
    (VK_ANSI_M, KEY_M),
    (VK_ANSI_PERIOD, KEY_DOT),
    (VK_TAB, KEY_TAB),
    (VK_SPACE, KEY_SPACE),
    (VK_ANSI_GRAVE, KEY_GRAVE),
    (VK_DELETE, KEY_BACKSPACE),
    (VK_ESCAPE, KEY_ESC),
    (VK_RIGHT_COMMAND, KEY_RIGHTMETA),
    (VK_COMMAND, KEY_LEFTMETA),
    (VK_SHIFT, KEY_LEFTSHIFT),
    (VK_CAPS_LOCK, KEY_CAPS_LOCK),
    (VK_OPTION, KEY_LEFTALT),
    (VK_CONTROL, KEY_LEFTCTRL),
    (VK_RIGHT_SHIFT, KEY_RIGHTSHIFT),
    (VK_RIGHT_OPTION, KEY_RIGHTALT),
    (VK_RIGHT_CONTROL, KEY_RIGHTCTRL),
    (VK_F17, KEY_F17),
    (VK_ANSI_KEYPAD_DECIMAL, KEY_KPDOT),
    (VK_ANSI_KEYPAD_MULTIPLY, KEY_KPASTERISK),
    (VK_ANSI_KEYPAD_PLUS, KEY_KPPLUS),
    (VK_ANSI_KEYPAD_CLEAR, KEY_NUM_LOCK),
    (VK_VOLUME_UP, KEY_VOLUMEUP),
    (VK_VOLUME_DOWN, KEY_VOLUMEDOWN),
    (VK_MUTE, KEY_MUTE),
    (VK_ANSI_KEYPAD_DIVIDE, KEY_KPSLASH),
    (VK_ANSI_KEYPAD_ENTER, KEY_KPENTER),
    (VK_ANSI_KEYPAD_MINUS, KEY_KPMINUS),
    (VK_F18, KEY_F18),
    (VK_F19, KEY_F19),
    (VK_ANSI_KEYPAD_EQUALS, KEY_KPEQUAL),
    (VK_ANSI_KEYPAD_0, KEY_KP0),
    (VK_ANSI_KEYPAD_1, KEY_KP1),
    (VK_ANSI_KEYPAD_2, KEY_KP2),
    (VK_ANSI_KEYPAD_3, KEY_KP3),
    (VK_ANSI_KEYPAD_4, KEY_KP4),
    (VK_ANSI_KEYPAD_5, KEY_KP5),
    (VK_ANSI_KEYPAD_6, KEY_KP6),
    (VK_ANSI_KEYPAD_7, KEY_KP7),
    (VK_F20, KEY_F20),
    (VK_ANSI_KEYPAD_8, KEY_KP8),
    (VK_ANSI_KEYPAD_9, KEY_KP9),
    (VK_JIS_YEN, KEY_YEN),
    (VK_JIS_UNDERSCORE, KEY_RO),
    (VK_JIS_KEYPAD_COMMA, KEY_KPJPCOMMA),
    (VK_F5, KEY_F5),
    (VK_F6, KEY_F6),
    (VK_F7, KEY_F7),
    (VK_F3, KEY_F3),
    (VK_F8, KEY_F8),
    (VK_F9, KEY_F9),
    (VK_JIS_EISU, KEY_HANJA),
    (VK_F11, KEY_F11),
    (VK_JIS_KANA, KEY_HANGEUL),
    (VK_F13, KEY_F13),
    (VK_F16, KEY_F16),
    (VK_F14, KEY_F14),
    (VK_F10, KEY_F10),
    (VK_CONTEXTUAL_MENU, KEY_COMPOSE),
    (VK_F12, KEY_F12),
    (VK_F15, KEY_F15),
    (VK_HELP, KEY_INSERT),
    (VK_HOME, KEY_HOME),
    (VK_PAGE_UP, KEY_PAGEUP),
    (VK_FORWARD_DELETE, KEY_DELETE),
    (VK_F4, KEY_F4),
    (VK_END, KEY_END),
    (VK_F2, KEY_F2),
    (VK_PAGE_DOWN, KEY_PAGEDOWN),
    (VK_F1, KEY_F1),
    (VK_LEFT_ARROW, KEY_LEFT),
    (VK_RIGHT_ARROW, KEY_RIGHT),
    (VK_DOWN_ARROW, KEY_DOWN),
    (VK_UP_ARROW, KEY_UP),
];

pub(super) fn evdev_key(virtual_key: u16) -> Option<u32> {
    KEYS.iter()
        .find(|(candidate, _)| *candidate == virtual_key)
        .map(|&(_, key)| key)
}

pub(super) const fn evdev_button(button_number: isize) -> Option<u32> {
    match button_number {
        0 => Some(BTN_LEFT),
        1 => Some(BTN_RIGHT),
        2 => Some(BTN_MIDDLE),
        3 => Some(BTN_SIDE),
        4 => Some(BTN_EXTRA),
        _ => None,
    }
}

pub(super) fn scroll_notches(
    delta_x: f64,
    delta_y: f64,
    precise: bool,
    inverted_from_device: bool,
) -> (f64, f64) {
    let toward_down_and_right = if inverted_from_device { 1.0 } else { -1.0 };
    let per_notch = if precise { POINTS_PER_NOTCH } else { 1.0 };

    (
        delta_x * toward_down_and_right / per_notch,
        delta_y * toward_down_and_right / per_notch,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Modifier {
    virtual_key: u16,
    key: u32,
    side: usize,
    other_side: usize,
    class: usize,
}

const MODIFIERS: [Modifier; 8] = [
    Modifier {
        virtual_key: VK_SHIFT,
        key: KEY_LEFTSHIFT,
        side: DEVICE_LEFT_SHIFT,
        other_side: DEVICE_RIGHT_SHIFT,
        class: FLAG_SHIFT,
    },
    Modifier {
        virtual_key: VK_RIGHT_SHIFT,
        key: KEY_RIGHTSHIFT,
        side: DEVICE_RIGHT_SHIFT,
        other_side: DEVICE_LEFT_SHIFT,
        class: FLAG_SHIFT,
    },
    Modifier {
        virtual_key: VK_CONTROL,
        key: KEY_LEFTCTRL,
        side: DEVICE_LEFT_CONTROL,
        other_side: DEVICE_RIGHT_CONTROL,
        class: FLAG_CONTROL,
    },
    Modifier {
        virtual_key: VK_RIGHT_CONTROL,
        key: KEY_RIGHTCTRL,
        side: DEVICE_RIGHT_CONTROL,
        other_side: DEVICE_LEFT_CONTROL,
        class: FLAG_CONTROL,
    },
    Modifier {
        virtual_key: VK_OPTION,
        key: KEY_LEFTALT,
        side: DEVICE_LEFT_OPTION,
        other_side: DEVICE_RIGHT_OPTION,
        class: FLAG_OPTION,
    },
    Modifier {
        virtual_key: VK_RIGHT_OPTION,
        key: KEY_RIGHTALT,
        side: DEVICE_RIGHT_OPTION,
        other_side: DEVICE_LEFT_OPTION,
        class: FLAG_OPTION,
    },
    Modifier {
        virtual_key: VK_COMMAND,
        key: KEY_LEFTMETA,
        side: DEVICE_LEFT_COMMAND,
        other_side: DEVICE_RIGHT_COMMAND,
        class: FLAG_COMMAND,
    },
    Modifier {
        virtual_key: VK_RIGHT_COMMAND,
        key: KEY_RIGHTMETA,
        side: DEVICE_RIGHT_COMMAND,
        other_side: DEVICE_LEFT_COMMAND,
        class: FLAG_COMMAND,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FlagsChange {
    Key { key: u32, pressed: bool },
    CapsLockTap,
    Ignored,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ModifierKeys {
    down: u8,
}

impl ModifierKeys {
    pub(super) fn flags_changed(&mut self, virtual_key: u16, flags: usize) -> FlagsChange {
        if virtual_key == VK_CAPS_LOCK {
            return FlagsChange::CapsLockTap;
        }

        let Some(index) = MODIFIERS
            .iter()
            .position(|modifier| modifier.virtual_key == virtual_key)
        else {
            return FlagsChange::Ignored;
        };
        let modifier = MODIFIERS[index];
        let bit = 1 << index;
        let was_down = self.down & bit != 0;

        let pressed = if flags & modifier.side != 0 {
            true
        } else if flags & modifier.class == 0 || flags & modifier.other_side != 0 {
            false
        } else {
            !was_down
        };

        if pressed == was_down {
            return FlagsChange::Ignored;
        }

        self.down ^= bit;

        FlagsChange::Key {
            key: modifier.key,
            pressed,
        }
    }

    pub(super) fn clear(&mut self) {
        self.down = 0;
    }
}

pub(super) const fn caps_locked(flags: usize) -> bool {
    flags & FLAG_CAPS_LOCK != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_FUNCTION: u16 = 0x3F;

    #[test]
    fn letters_map_to_their_evdev_keys() {
        let letters = [
            (VK_ANSI_A, KEY_A),
            (VK_ANSI_B, KEY_B),
            (VK_ANSI_C, KEY_C),
            (VK_ANSI_D, KEY_D),
            (VK_ANSI_E, KEY_E),
            (VK_ANSI_F, KEY_F),
            (VK_ANSI_G, KEY_G),
            (VK_ANSI_H, KEY_H),
            (VK_ANSI_I, KEY_I),
            (VK_ANSI_J, KEY_J),
            (VK_ANSI_K, KEY_K),
            (VK_ANSI_L, KEY_L),
            (VK_ANSI_M, KEY_M),
            (VK_ANSI_N, KEY_N),
            (VK_ANSI_O, KEY_O),
            (VK_ANSI_P, KEY_P),
            (VK_ANSI_Q, KEY_Q),
            (VK_ANSI_R, KEY_R),
            (VK_ANSI_S, KEY_S),
            (VK_ANSI_T, KEY_T),
            (VK_ANSI_U, KEY_U),
            (VK_ANSI_V, KEY_V),
            (VK_ANSI_W, KEY_W),
            (VK_ANSI_X, KEY_X),
            (VK_ANSI_Y, KEY_Y),
            (VK_ANSI_Z, KEY_Z),
        ];

        for (virtual_key, key) in letters {
            assert_eq!(evdev_key(virtual_key), Some(key), "{virtual_key:#04x}");
        }

        assert_eq!(evdev_key(0x00), Some(30));
        assert_eq!(evdev_key(0x06), Some(44));
    }

    #[test]
    fn digits_follow_the_number_row() {
        let digits = [
            VK_ANSI_1, VK_ANSI_2, VK_ANSI_3, VK_ANSI_4, VK_ANSI_5, VK_ANSI_6, VK_ANSI_7, VK_ANSI_8,
            VK_ANSI_9, VK_ANSI_0,
        ];

        let keys: Vec<_> = digits.into_iter().map(evdev_key).collect();

        assert_eq!(keys, (2..=11).map(Some).collect::<Vec<_>>());
    }

    #[test]
    fn function_keys_one_to_twenty_map_to_evdev() {
        let keys = [
            VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10, VK_F11, VK_F12,
            VK_F13, VK_F14, VK_F15, VK_F16, VK_F17, VK_F18, VK_F19, VK_F20,
        ];
        let expected = (59..=68).chain([87, 88]).chain(183..=190).map(Some);

        let mapped: Vec<_> = keys.into_iter().map(evdev_key).collect();

        assert_eq!(mapped, expected.collect::<Vec<_>>());
        assert_eq!(evdev_key(0x7A), Some(59));
        assert_eq!(evdev_key(0x5A), Some(190));
    }

    #[test]
    fn arrows_and_navigation_keys_map_to_evdev() {
        assert_eq!(evdev_key(VK_LEFT_ARROW), Some(105));
        assert_eq!(evdev_key(VK_RIGHT_ARROW), Some(106));
        assert_eq!(evdev_key(VK_UP_ARROW), Some(103));
        assert_eq!(evdev_key(VK_DOWN_ARROW), Some(108));
        assert_eq!(evdev_key(VK_HOME), Some(102));
        assert_eq!(evdev_key(VK_END), Some(107));
        assert_eq!(evdev_key(VK_PAGE_UP), Some(104));
        assert_eq!(evdev_key(VK_PAGE_DOWN), Some(109));
        assert_eq!(evdev_key(VK_FORWARD_DELETE), Some(111));
        assert_eq!(evdev_key(VK_HELP), Some(110));
        assert_eq!(evdev_key(VK_DELETE), Some(14));
        assert_eq!(evdev_key(VK_RETURN), Some(28));
        assert_eq!(evdev_key(VK_ESCAPE), Some(1));
    }

    #[test]
    fn keypad_maps_clear_to_num_lock_and_enter_to_keypad_enter() {
        let digits = [
            (VK_ANSI_KEYPAD_0, 82),
            (VK_ANSI_KEYPAD_1, 79),
            (VK_ANSI_KEYPAD_2, 80),
            (VK_ANSI_KEYPAD_3, 81),
            (VK_ANSI_KEYPAD_4, 75),
            (VK_ANSI_KEYPAD_5, 76),
            (VK_ANSI_KEYPAD_6, 77),
            (VK_ANSI_KEYPAD_7, 71),
            (VK_ANSI_KEYPAD_8, 72),
            (VK_ANSI_KEYPAD_9, 73),
        ];

        for (virtual_key, key) in digits {
            assert_eq!(evdev_key(virtual_key), Some(key), "{virtual_key:#04x}");
        }

        assert_eq!(evdev_key(VK_ANSI_KEYPAD_CLEAR), Some(KEY_NUM_LOCK));
        assert_eq!(evdev_key(VK_ANSI_KEYPAD_ENTER), Some(96));
        assert_eq!(evdev_key(VK_ANSI_KEYPAD_EQUALS), Some(117));
        assert_eq!(evdev_key(VK_ANSI_KEYPAD_DECIMAL), Some(83));
        assert_eq!(evdev_key(VK_ANSI_KEYPAD_MULTIPLY), Some(55));
        assert_eq!(evdev_key(VK_ANSI_KEYPAD_PLUS), Some(78));
        assert_eq!(evdev_key(VK_ANSI_KEYPAD_MINUS), Some(74));
        assert_eq!(evdev_key(VK_ANSI_KEYPAD_DIVIDE), Some(98));
    }

    #[test]
    fn iso_and_jis_keys_map_to_their_evdev_keys() {
        assert_eq!(evdev_key(VK_ISO_SECTION), Some(KEY_102ND));
        assert_eq!(evdev_key(VK_JIS_YEN), Some(124));
        assert_eq!(evdev_key(VK_JIS_UNDERSCORE), Some(89));
        assert_eq!(evdev_key(VK_JIS_KEYPAD_COMMA), Some(95));
        assert_eq!(evdev_key(VK_JIS_KANA), Some(122));
        assert_eq!(evdev_key(VK_JIS_EISU), Some(123));
    }

    #[test]
    fn modifiers_keep_their_side_and_command_is_meta() {
        assert_eq!(evdev_key(VK_SHIFT), Some(42));
        assert_eq!(evdev_key(VK_RIGHT_SHIFT), Some(54));
        assert_eq!(evdev_key(VK_CONTROL), Some(29));
        assert_eq!(evdev_key(VK_RIGHT_CONTROL), Some(97));
        assert_eq!(evdev_key(VK_OPTION), Some(56));
        assert_eq!(evdev_key(VK_RIGHT_OPTION), Some(100));
        assert_eq!(evdev_key(VK_COMMAND), Some(125));
        assert_eq!(evdev_key(VK_RIGHT_COMMAND), Some(126));
        assert_eq!(evdev_key(VK_CAPS_LOCK), Some(KEY_CAPS_LOCK));
    }

    #[test]
    fn the_function_key_and_unknown_codes_are_ignored() {
        assert_eq!(evdev_key(VK_FUNCTION), None);
        assert_eq!(evdev_key(0x34), None);
        assert_eq!(evdev_key(0x7F), None);
        assert_eq!(evdev_key(u16::MAX), None);
    }

    #[test]
    fn mouse_buttons_zero_to_four_map_to_evdev_buttons() {
        let mapped: Vec<_> = (0..6).map(evdev_button).collect();

        assert_eq!(
            mapped,
            vec![
                Some(BTN_LEFT),
                Some(BTN_RIGHT),
                Some(BTN_MIDDLE),
                Some(BTN_SIDE),
                Some(BTN_EXTRA),
                None,
            ]
        );
        assert_eq!(evdev_button(-1), None);
    }

    #[test]
    fn scroll_is_positive_down_and_right_in_the_device_direction() {
        assert_eq!(scroll_notches(0.0, -1.0, false, false), (0.0, 1.0));
        assert_eq!(scroll_notches(0.0, 1.0, false, true), (0.0, 1.0));
        assert_eq!(scroll_notches(-2.0, 0.0, false, false), (2.0, 0.0));
        assert_eq!(scroll_notches(2.0, 0.0, false, true), (2.0, 0.0));
    }

    #[test]
    fn precise_scroll_counts_points_per_notch() {
        let (dx, dy) = scroll_notches(-5.0, -20.0, true, false);

        assert!((dx - 5.0 / POINTS_PER_NOTCH).abs() < f64::EPSILON);
        assert!((dy - 20.0 / POINTS_PER_NOTCH).abs() < f64::EPSILON);
    }

    #[test]
    fn modifier_presses_and_releases_follow_the_device_bits() {
        let mut keys = ModifierKeys::default();

        let left_down = keys.flags_changed(VK_SHIFT, FLAG_SHIFT | DEVICE_LEFT_SHIFT);
        let right_down = keys.flags_changed(
            VK_RIGHT_SHIFT,
            FLAG_SHIFT | DEVICE_LEFT_SHIFT | DEVICE_RIGHT_SHIFT,
        );
        let left_up = keys.flags_changed(VK_SHIFT, FLAG_SHIFT | DEVICE_RIGHT_SHIFT);
        let right_up = keys.flags_changed(VK_RIGHT_SHIFT, 0);

        assert_eq!(
            left_down,
            FlagsChange::Key {
                key: KEY_LEFTSHIFT,
                pressed: true
            }
        );
        assert_eq!(
            right_down,
            FlagsChange::Key {
                key: KEY_RIGHTSHIFT,
                pressed: true
            }
        );
        assert_eq!(
            left_up,
            FlagsChange::Key {
                key: KEY_LEFTSHIFT,
                pressed: false
            }
        );
        assert_eq!(
            right_up,
            FlagsChange::Key {
                key: KEY_RIGHTSHIFT,
                pressed: false
            }
        );
    }

    #[test]
    fn command_and_option_sides_map_to_meta_and_alt() {
        let mut keys = ModifierKeys::default();

        let command = keys.flags_changed(VK_RIGHT_COMMAND, FLAG_COMMAND | DEVICE_RIGHT_COMMAND);
        let option = keys.flags_changed(
            VK_OPTION,
            FLAG_COMMAND | DEVICE_RIGHT_COMMAND | FLAG_OPTION | DEVICE_LEFT_OPTION,
        );
        let control = keys.flags_changed(VK_RIGHT_CONTROL, FLAG_CONTROL | DEVICE_RIGHT_CONTROL);

        assert_eq!(
            command,
            FlagsChange::Key {
                key: KEY_RIGHTMETA,
                pressed: true
            }
        );
        assert_eq!(
            option,
            FlagsChange::Key {
                key: KEY_LEFTALT,
                pressed: true
            }
        );
        assert_eq!(
            control,
            FlagsChange::Key {
                key: KEY_RIGHTCTRL,
                pressed: true
            }
        );
    }

    #[test]
    fn modifiers_without_device_bits_toggle() {
        let mut keys = ModifierKeys::default();

        let down = keys.flags_changed(VK_CONTROL, FLAG_CONTROL);
        let up = keys.flags_changed(VK_CONTROL, FLAG_CONTROL);

        assert_eq!(
            down,
            FlagsChange::Key {
                key: KEY_LEFTCTRL,
                pressed: true
            }
        );
        assert_eq!(
            up,
            FlagsChange::Key {
                key: KEY_LEFTCTRL,
                pressed: false
            }
        );
    }

    #[test]
    fn repeated_flags_and_other_keys_are_ignored() {
        let mut keys = ModifierKeys::default();

        keys.flags_changed(VK_OPTION, FLAG_OPTION | DEVICE_LEFT_OPTION);

        assert_eq!(
            keys.flags_changed(VK_OPTION, FLAG_OPTION | DEVICE_LEFT_OPTION),
            FlagsChange::Ignored
        );
        assert_eq!(
            keys.flags_changed(VK_FUNCTION, FLAG_OPTION),
            FlagsChange::Ignored
        );
        assert_eq!(keys.flags_changed(VK_ANSI_A, 0), FlagsChange::Ignored);
    }

    #[test]
    fn caps_lock_is_a_tap_and_its_lock_comes_from_the_flags() {
        let mut keys = ModifierKeys::default();

        assert_eq!(
            keys.flags_changed(VK_CAPS_LOCK, FLAG_CAPS_LOCK),
            FlagsChange::CapsLockTap
        );
        assert_eq!(
            keys.flags_changed(VK_CAPS_LOCK, 0),
            FlagsChange::CapsLockTap
        );
        assert!(caps_locked(FLAG_CAPS_LOCK | FLAG_SHIFT));
        assert!(!caps_locked(FLAG_SHIFT | DEVICE_LEFT_SHIFT));
    }

    #[test]
    fn clearing_forgets_held_modifiers() {
        let mut keys = ModifierKeys::default();

        keys.flags_changed(VK_SHIFT, FLAG_SHIFT | DEVICE_LEFT_SHIFT);
        keys.clear();

        assert_eq!(keys, ModifierKeys::default());
        assert_eq!(
            keys.flags_changed(VK_SHIFT, FLAG_SHIFT | DEVICE_LEFT_SHIFT),
            FlagsChange::Key {
                key: KEY_LEFTSHIFT,
                pressed: true
            }
        );
    }
}
