use crate::{KEY_NUM_LOCK, KeySet};

pub const KEY_PAUSE: u32 = 119;
pub const KEY_SYSRQ: u32 = 99;

const KEY_HANGEUL: u32 = 122;
const KEY_HANJA: u32 = 123;

const LAST_IDENTITY_SCAN: u16 = 0x53;
const LAST_SCAN: u16 = 0xff;
const KEYCODES: usize = KeySet::CAPACITY as usize;

const PREFERRED: [(u32, Scancode); 4] = [
    (KEY_SYSRQ, Scancode::extended(0x37)),
    (KEY_NUM_LOCK, Scancode::extended(0x45)),
    (KEY_HANGEUL, Scancode::plain(0xf2)),
    (KEY_HANJA, Scancode::plain(0xf1)),
];

const STROKES: [Option<Scancode>; KEYCODES] = invert();

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Scancode {
    pub code: u16,
    pub extended: bool,
}

impl Scancode {
    pub const fn plain(code: u16) -> Self {
        Self {
            code,
            extended: false,
        }
    }

    pub const fn extended(code: u16) -> Self {
        Self {
            code,
            extended: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum KeyStroke {
    Scancode(Scancode),
    Pause,
}

pub const fn evdev_code(scancode: Scancode) -> Option<u32> {
    if scancode.extended {
        extended_code(scancode.code)
    } else {
        plain_code(scancode.code)
    }
}

pub fn key_stroke(keycode: u32) -> Option<KeyStroke> {
    if keycode == KEY_PAUSE {
        return Some(KeyStroke::Pause);
    }

    let index = usize::try_from(keycode).ok()?;

    STROKES
        .get(index)
        .copied()
        .flatten()
        .map(KeyStroke::Scancode)
}

const fn invert() -> [Option<Scancode>; KEYCODES] {
    let mut table = [None; KEYCODES];

    fill(&mut table, true);
    fill(&mut table, false);

    let mut index = 0;

    while index < PREFERRED.len() {
        let (keycode, scancode) = PREFERRED[index];

        table[keycode as usize] = Some(scancode);
        index += 1;
    }

    table
}

const fn fill(table: &mut [Option<Scancode>; KEYCODES], extended: bool) {
    let mut code = LAST_SCAN;

    loop {
        let scancode = Scancode { code, extended };

        if let Some(keycode) = evdev_code(scancode)
            && (keycode as usize) < KEYCODES
        {
            table[keycode as usize] = Some(scancode);
        }

        if code == 0 {
            break;
        }

        code -= 1;
    }
}

const fn plain_code(make_code: u16) -> Option<u32> {
    let keycode = match make_code {
        0x01..=LAST_IDENTITY_SCAN => make_code as u32,
        0x54 => KEY_SYSRQ,
        0x56 => 86,
        0x57 => 87,
        0x58 => 88,
        0x59 => 117,
        0x5c => 95,
        0x64..=0x6e => 183 + (make_code - 0x64) as u32,
        0x70 => 93,
        0x71 | 0xf1 => KEY_HANJA,
        0x72 | 0xf2 => KEY_HANGEUL,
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

const fn extended_code(make_code: u16) -> Option<u32> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KEY_CAPS_LOCK;

    const KEY_A: u32 = 30;
    const KEY_KP8: u32 = 72;
    const KEY_UP: u32 = 103;
    const KEY_RIGHT_CTRL: u32 = 97;
    const KEY_F24: u32 = 194;

    fn every_scancode() -> impl Iterator<Item = Scancode> {
        (0..=LAST_SCAN).flat_map(|code| [Scancode::plain(code), Scancode::extended(code)])
    }

    #[test]
    fn every_mapped_keycode_round_trips_through_its_scancode() {
        let strokes = (0..KeySet::CAPACITY)
            .filter_map(|keycode| key_stroke(keycode).map(|stroke| (keycode, stroke)))
            .collect::<Vec<_>>();

        assert!(strokes.len() > 100);

        for (keycode, stroke) in strokes {
            match stroke {
                KeyStroke::Scancode(scancode) => {
                    assert_eq!(evdev_code(scancode), Some(keycode), "{scancode:?}");
                }

                KeyStroke::Pause => assert_eq!(keycode, KEY_PAUSE),
            }
        }
    }

    #[test]
    fn every_scancode_the_client_reads_has_a_way_back() {
        for scancode in every_scancode() {
            if let Some(keycode) = evdev_code(scancode) {
                assert!(key_stroke(keycode).is_some(), "{scancode:?} -> {keycode}");
            }
        }
    }

    #[test]
    fn plain_keys_prefer_the_unprefixed_code() {
        assert_eq!(
            key_stroke(KEY_A),
            Some(KeyStroke::Scancode(Scancode::plain(0x1e)))
        );
        assert_eq!(
            key_stroke(KEY_CAPS_LOCK),
            Some(KeyStroke::Scancode(Scancode::plain(0x3a)))
        );
        assert_eq!(
            key_stroke(KEY_KP8),
            Some(KeyStroke::Scancode(Scancode::plain(0x48)))
        );
        assert_eq!(
            key_stroke(KEY_F24),
            Some(KeyStroke::Scancode(Scancode::plain(0x76)))
        );
    }

    #[test]
    fn navigation_keys_and_right_modifiers_carry_the_e0_prefix() {
        assert_eq!(
            key_stroke(KEY_UP),
            Some(KeyStroke::Scancode(Scancode::extended(0x48)))
        );
        assert_eq!(
            key_stroke(KEY_RIGHT_CTRL),
            Some(KeyStroke::Scancode(Scancode::extended(0x1d)))
        );
    }

    #[test]
    fn keys_with_two_scancodes_use_the_one_windows_expects() {
        assert_eq!(
            key_stroke(KEY_SYSRQ),
            Some(KeyStroke::Scancode(Scancode::extended(0x37)))
        );
        assert_eq!(
            key_stroke(KEY_NUM_LOCK),
            Some(KeyStroke::Scancode(Scancode::extended(0x45)))
        );
        assert_eq!(
            key_stroke(KEY_HANGEUL),
            Some(KeyStroke::Scancode(Scancode::plain(0xf2)))
        );
        assert_eq!(
            key_stroke(KEY_HANJA),
            Some(KeyStroke::Scancode(Scancode::plain(0xf1)))
        );
        assert_eq!(key_stroke(KEY_PAUSE), Some(KeyStroke::Pause));
    }

    #[test]
    fn keycodes_without_a_scancode_have_no_stroke() {
        assert_eq!(key_stroke(0), None);
        assert_eq!(key_stroke(84), None);
        assert_eq!(key_stroke(0x110), None);
        assert_eq!(key_stroke(KeySet::CAPACITY), None);
        assert_eq!(key_stroke(u32::MAX), None);
    }
}
