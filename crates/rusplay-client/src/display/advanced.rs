use std::ops::RangeInclusive;

use rusplay_core::{Chromaticities, Chromaticity, ColorPrimaries, HdrLevels, TransferFunction};

use crate::display::{DisplayImage, LuminanceRange, Luminances};

pub(crate) const SDR_WHITE_LEVEL_UNIT_NITS: f64 = 80.0;
const SDR_WHITE_LEVEL_UNITS: f64 = 1000.0;
const EDID_CHROMATICITY_STEP: f64 = 1.0 / 1024.0;
const NITS_RANGE: RangeInclusive<f64> = 1.0..=HdrLevels::MAX_NITS as f64;

const DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709: i32 = 0;
const DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020: i32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputMode {
    Sdr,
    Hdr,
    Unknown,
}

impl OutputMode {
    pub(crate) const fn of_color_space(color_space: i32) -> Self {
        match color_space {
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 => Self::Sdr,
            DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => Self::Hdr,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AdvancedColor {
    pub mode: OutputMode,
    pub red: [f32; 2],
    pub green: [f32; 2],
    pub blue: [f32; 2],
    pub white: [f32; 2],
    pub min_nits: f32,
    pub max_nits: f32,
    pub max_full_frame_nits: f32,
    pub sdr_white_nits: Option<f64>,
}

pub(crate) fn sdr_white_nits(level: u32) -> Option<f64> {
    let nits = f64::from(level) / SDR_WHITE_LEVEL_UNITS * SDR_WHITE_LEVEL_UNIT_NITS;

    NITS_RANGE.contains(&nits).then_some(nits)
}

pub(crate) fn display_image(color: &AdvancedColor) -> DisplayImage {
    match color.mode {
        OutputMode::Unknown => DisplayImage::default(),
        OutputMode::Sdr => DisplayImage {
            primaries: Some(ColorPrimaries::Bt709),
            transfer: Some(TransferFunction::Srgb),
            ..DisplayImage::default()
        },

        OutputMode::Hdr => {
            let range = panel_range(color);

            DisplayImage {
                primaries: Some(ColorPrimaries::Bt2020),
                target_primaries: panel_primaries(color),
                transfer: Some(TransferFunction::Pq),
                luminances: range.map(|range| Luminances {
                    min_nits: range.min_nits,
                    max_nits: range.max_nits,
                    reference_nits: color.sdr_white_nits.unwrap_or(SDR_WHITE_LEVEL_UNIT_NITS),
                }),
                target_luminance: range,
            }
        }
    }
}

fn panel_range(color: &AdvancedColor) -> Option<LuminanceRange> {
    let max_nits = [color.max_nits, color.max_full_frame_nits]
        .into_iter()
        .map(f64::from)
        .find(|nits| NITS_RANGE.contains(nits))?;
    let min_nits = f64::from(color.min_nits);

    (min_nits >= 0.0 && min_nits < max_nits).then_some(LuminanceRange { min_nits, max_nits })
}

fn panel_primaries(color: &AdvancedColor) -> Option<ColorPrimaries> {
    let point = |[x, y]: [f32; 2]| Chromaticity::from_xy(f64::from(x), f64::from(y)).ok();
    let reported = Chromaticities::new(
        point(color.red)?,
        point(color.green)?,
        point(color.blue)?,
        point(color.white)?,
    )
    .ok()?;

    Some(
        ColorPrimaries::NAMED
            .into_iter()
            .find(|named| within_edid_precision(&named.chromaticities(), &reported))
            .unwrap_or(ColorPrimaries::Custom(reported)),
    )
}

fn within_edid_precision(named: &Chromaticities, reported: &Chromaticities) -> bool {
    let close = |a: Chromaticity, b: Chromaticity| {
        let (ax, ay) = a.xy();
        let (bx, by) = b.xy();

        (ax - bx).abs() <= EDID_CHROMATICITY_STEP && (ay - by).abs() <= EDID_CHROMATICITY_STEP
    };

    close(named.red(), reported.red())
        && close(named.green(), reported.green())
        && close(named.blue(), reported.blue())
        && close(named.white(), reported.white())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr_panel() -> AdvancedColor {
        AdvancedColor {
            mode: OutputMode::Hdr,
            red: [0.679_687_5, 0.320_312_5],
            green: [0.264_648_4, 0.690_429_7],
            blue: [0.150_390_6, 0.059_570_3],
            white: [0.3125, 0.329_101_6],
            min_nits: 0.05,
            max_nits: 1015.0,
            max_full_frame_nits: 600.0,
            sdr_white_nits: Some(240.0),
        }
    }

    #[test]
    fn the_color_space_decides_the_mode() {
        assert_eq!(OutputMode::of_color_space(0), OutputMode::Sdr);
        assert_eq!(OutputMode::of_color_space(12), OutputMode::Hdr);
        assert_eq!(OutputMode::of_color_space(1), OutputMode::Unknown);
    }

    #[test]
    fn an_hdr_output_reports_pq_bt2020_and_the_panel_volume() {
        let image = display_image(&hdr_panel());

        assert_eq!(image.primaries, Some(ColorPrimaries::Bt2020));
        assert_eq!(image.target_primaries, Some(ColorPrimaries::DisplayP3));
        assert_eq!(image.transfer, Some(TransferFunction::Pq));
        assert_eq!(
            image.luminances,
            Some(Luminances {
                min_nits: f64::from(0.05_f32),
                max_nits: 1015.0,
                reference_nits: 240.0,
            })
        );
        assert_eq!(
            image.target_luminance,
            Some(LuminanceRange {
                min_nits: f64::from(0.05_f32),
                max_nits: 1015.0,
            })
        );
    }

    #[test]
    fn a_panel_gamut_off_every_named_set_stays_custom() {
        let image = display_image(&AdvancedColor {
            red: [0.66, 0.33],
            ..hdr_panel()
        });

        assert!(matches!(
            image.target_primaries,
            Some(ColorPrimaries::Custom(_))
        ));
    }

    #[test]
    fn a_missing_peak_falls_back_to_full_frame_and_then_to_nothing() {
        let full_frame = display_image(&AdvancedColor {
            max_nits: 0.0,
            ..hdr_panel()
        });
        let nothing = display_image(&AdvancedColor {
            max_nits: 0.0,
            max_full_frame_nits: 0.0,
            ..hdr_panel()
        });

        assert_eq!(
            full_frame.target_luminance.map(|range| range.max_nits),
            Some(600.0)
        );
        assert_eq!(nothing.target_luminance, None);
        assert_eq!(nothing.luminances, None);
        assert_eq!(nothing.transfer, Some(TransferFunction::Pq));
    }

    #[test]
    fn an_unknown_sdr_white_is_the_windows_default_of_80_nits() {
        let image = display_image(&AdvancedColor {
            sdr_white_nits: None,
            ..hdr_panel()
        });

        assert_eq!(
            image.luminances.map(|levels| levels.reference_nits),
            Some(SDR_WHITE_LEVEL_UNIT_NITS)
        );
    }

    #[test]
    fn an_sdr_output_is_srgb_and_says_nothing_else() {
        let image = display_image(&AdvancedColor {
            mode: OutputMode::Sdr,
            ..hdr_panel()
        });

        assert_eq!(
            image,
            DisplayImage {
                primaries: Some(ColorPrimaries::Bt709),
                transfer: Some(TransferFunction::Srgb),
                ..DisplayImage::default()
            }
        );
        assert_eq!(
            display_image(&AdvancedColor {
                mode: OutputMode::Unknown,
                ..hdr_panel()
            }),
            DisplayImage::default()
        );
    }

    #[test]
    fn sdr_white_levels_are_thousandths_of_80_nits() {
        assert_eq!(sdr_white_nits(1000), Some(80.0));
        assert_eq!(sdr_white_nits(2500), Some(200.0));
        assert_eq!(sdr_white_nits(0), None);
    }
}
