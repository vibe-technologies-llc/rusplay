use std::{borrow::Cow, sync::Arc};

use gpui::{App, BoxShadow, FontFeatures, Pixels, Rgba, point, px};

pub const FONT_FAMILY: &str = "Rusplay UI";
pub const RADIUS_CONTROL: f32 = 6.0;
pub const RADIUS_PANEL: f32 = 8.0;
pub const SELECTION_BAR: f32 = 2.0;

const FONTS: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/RusplayUI-Regular.ttf"),
    include_bytes!("../assets/fonts/RusplayUI-Medium.ttf"),
    include_bytes!("../assets/fonts/RusplayUI-SemiBold.ttf"),
];
const QUIET_ALPHA: u8 = 0x24;
const SELECTION_ALPHA: u8 = 0x59;

pub fn load_fonts(cx: &App) {
    if let Err(error) = cx
        .text_system()
        .add_fonts(FONTS.into_iter().map(Cow::Borrowed).collect())
    {
        eprintln!("rusplay: could not load the bundled font: {error:#}");
    }
}

fn rgb8(red: u8, green: u8, blue: u8) -> Rgba {
    rgba8(red, green, blue, 0xff)
}

fn rgba8(red: u8, green: u8, blue: u8, alpha: u8) -> Rgba {
    Rgba {
        r: f32::from(red) / 255.0,
        g: f32::from(green) / 255.0,
        b: f32::from(blue) / 255.0,
        a: f32::from(alpha) / 255.0,
    }
}

fn quiet(color: Rgba, alpha: u8) -> Rgba {
    Rgba {
        a: f32::from(alpha) / 255.0,
        ..color
    }
}

pub fn radius_control() -> Pixels {
    px(RADIUS_CONTROL)
}

pub fn radius_panel() -> Pixels {
    px(RADIUS_PANEL)
}

pub fn canvas() -> Rgba {
    rgb8(0x13, 0x13, 0x16)
}

pub fn backdrop() -> Rgba {
    rgb8(0x00, 0x00, 0x00)
}

pub fn chrome() -> Rgba {
    rgb8(0x0e, 0x0e, 0x10)
}

pub fn surface() -> Rgba {
    rgb8(0x1a, 0x1a, 0x1e)
}

pub fn raised() -> Rgba {
    rgb8(0x25, 0x25, 0x2a)
}

pub fn raised_hover() -> Rgba {
    rgb8(0x2f, 0x2f, 0x35)
}

pub fn inset() -> Rgba {
    rgb8(0x0c, 0x0c, 0x0e)
}

pub fn rule() -> Rgba {
    rgb8(0x26, 0x26, 0x2b)
}

pub fn rule_strong() -> Rgba {
    rgb8(0x3a, 0x3a, 0x41)
}

pub fn meter() -> Rgba {
    rgb8(0x4c, 0x4c, 0x52)
}

pub fn meter_ramp() -> [Rgba; 4] {
    [
        text_muted(),
        rgb8(0x7a, 0x7a, 0x80),
        rgb8(0x58, 0x58, 0x5e),
        rgb8(0x40, 0x40, 0x46),
    ]
}

pub fn text() -> Rgba {
    rgb8(0xf0, 0xf0, 0xf2)
}

pub fn text_muted() -> Rgba {
    rgb8(0xa6, 0xa6, 0xad)
}

pub fn text_faint() -> Rgba {
    rgb8(0x85, 0x85, 0x8c)
}

pub fn accent() -> Rgba {
    rgb8(0x5b, 0x9b, 0xf0)
}

pub fn accent_hover() -> Rgba {
    rgb8(0x72, 0xaa, 0xf5)
}

pub fn accent_ink() -> Rgba {
    rgb8(0x0a, 0x14, 0x24)
}

pub fn accent_quiet() -> Rgba {
    quiet(accent(), QUIET_ALPHA)
}

pub fn selection() -> Rgba {
    quiet(accent(), SELECTION_ALPHA)
}

pub fn live() -> Rgba {
    rgb8(0x5f, 0xb3, 0x7a)
}

pub fn warning() -> Rgba {
    rgb8(0xd6, 0xa9, 0x3c)
}

pub fn danger() -> Rgba {
    rgb8(0xe6, 0x5e, 0x5e)
}

pub fn danger_quiet() -> Rgba {
    quiet(danger(), QUIET_ALPHA)
}

pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]))
}

pub fn floating_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba8(0x00, 0x00, 0x00, 0x73).into(),
        offset: point(px(0.0), px(6.0)),
        blur_radius: px(20.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

pub fn window_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba8(0x00, 0x00, 0x00, 0x80).into(),
        offset: point(px(0.0), px(2.0)),
        blur_radius: px(8.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMUM_CONTRAST: f32 = 4.5;

    fn channel(value: f32) -> f32 {
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(color: Rgba) -> f32 {
        0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
    }

    fn contrast(foreground: Rgba, background: Rgba) -> f32 {
        let (first, second) = (luminance(foreground), luminance(background));

        let (light, dark) = if first > second {
            (first, second)
        } else {
            (second, first)
        };

        (light + 0.05) / (dark + 0.05)
    }

    fn assert_readable(name: &str, foreground: Rgba, backgrounds: &[(&str, Rgba)]) {
        for (background_name, background) in backgrounds {
            let ratio = contrast(foreground, *background);

            assert!(
                ratio >= MINIMUM_CONTRAST,
                "{name} on {background_name} is {ratio:.2}:1"
            );
        }
    }

    #[test]
    fn every_text_colour_reads_at_four_and_a_half_to_one_where_it_is_used() {
        let panels = [
            ("canvas", canvas()),
            ("chrome", chrome()),
            ("surface", surface()),
            ("raised", raised()),
        ];
        let pages = [("canvas", canvas()), ("chrome", chrome())];

        assert_readable("text", text(), &panels);
        assert_readable("text_muted", text_muted(), &panels);
        assert_readable("text_faint", text_faint(), &pages);
        assert_readable("accent", accent(), &panels[..3]);
        assert_readable("live", live(), &panels[..3]);
        assert_readable("warning", warning(), &panels[..3]);
        assert_readable("danger", danger(), &panels[..3]);
        assert_readable("accent_ink", accent_ink(), &[("accent", accent())]);
        assert_readable(
            "accent_ink",
            accent_ink(),
            &[("accent_hover", accent_hover())],
        );
    }
}
