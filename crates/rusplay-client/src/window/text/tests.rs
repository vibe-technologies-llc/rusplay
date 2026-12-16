use super::*;

const SIZE: u32 = 15;

fn style(face: Face) -> TextStyle {
    TextStyle {
        face,
        size: SIZE,
        line_height: 21,
        padding: [10, 8],
    }
}

fn ink_at(mask: &Mask, x: u32, y: u32) -> u8 {
    mask.coverage[(y * mask.width + x) as usize]
}

#[test]
fn both_embedded_faces_load() {
    assert!(Face::Sans.font().is_some());
    assert!(Face::Mono.font().is_some());
}

#[test]
fn glyphs_are_antialiased_and_stay_inside_the_padding() {
    let mask = typeset(&["Esc 12.5 ms"], style(Face::Mono)).unwrap();

    let ink: Vec<u8> = mask.coverage.iter().copied().filter(|v| *v > 0).collect();

    assert_eq!(mask.height, 21 + 2 * 8);
    assert!(ink.contains(&u8::MAX));
    assert!(ink.iter().any(|value| *value < u8::MAX / 2));

    for x in 0..mask.width {
        for y in (0..4).chain(mask.height - 4..mask.height) {
            assert_eq!(ink_at(&mask, x, y), 0, "({x}, {y})");
        }
    }

    for y in 0..mask.height {
        for x in (0..10).chain(mask.width - 10..mask.width) {
            assert_eq!(ink_at(&mask, x, y), 0, "({x}, {y})");
        }
    }
}

#[test]
fn the_mono_face_keeps_columns_and_the_sans_face_is_proportional() {
    let mono_narrow = typeset(&["iiii"], style(Face::Mono)).unwrap();
    let mono_wide = typeset(&["WWWW"], style(Face::Mono)).unwrap();
    let sans_narrow = typeset(&["iiii"], style(Face::Sans)).unwrap();
    let sans_wide = typeset(&["WWWW"], style(Face::Sans)).unwrap();

    assert_eq!(mono_narrow.width, mono_wide.width);
    assert!(sans_narrow.width < sans_wide.width);
}

#[test]
fn case_and_lines_change_the_mask() {
    let lower = typeset(&["ms"], style(Face::Mono)).unwrap();
    let upper = typeset(&["MS"], style(Face::Mono)).unwrap();
    let two = typeset(&["ms", "MS"], style(Face::Mono)).unwrap();

    assert_ne!(lower, upper);
    assert_eq!(two.height, 2 * 21 + 2 * 8);
}

#[test]
fn blank_text_and_a_zero_size_have_no_mask() {
    let zero = TextStyle {
        size: 0,
        ..style(Face::Sans)
    };

    assert!(typeset::<&str>(&[], style(Face::Mono)).is_none());
    assert!(typeset(&["", "  "], style(Face::Mono)).is_none());
    assert!(typeset(&["Esc"], zero).is_none());
}
