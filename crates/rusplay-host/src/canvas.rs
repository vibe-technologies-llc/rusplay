use rusplay_core::{ColorPrimaries, ColorSpace, HdrLevels, Matrix3, TransferFunction};
use rusplay_scale::{
    ColorMapSettings, ColorPlan, ColorVolume, GamutMapping, MappingPath, ScaleError, ToneMapping,
};

const SHARED_GAMUTS: [ColorPrimaries; 2] = [ColorPrimaries::DisplayP3, ColorPrimaries::Bt2020];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DisplayConversion {
    Unchanged,
    Matrix(Matrix3),
    GamutMapped(ColorMapSettings),
}

impl DisplayConversion {
    pub(crate) fn plan(
        display: ColorPrimaries,
        canvas: &ColorSpace,
        knee: f64,
    ) -> Result<Self, ScaleError> {
        if display == canvas.primaries {
            return Ok(Self::Unchanged);
        }

        let target = representable_volume(canvas);
        let settings = ColorMapSettings {
            source: ColorVolume {
                primaries: display,
                ..target
            },
            target,
            tone: ToneMapping::default(),
            gamut: GamutMapping {
                knee,
                ..GamutMapping::default()
            },
        };
        let plan = ColorPlan::new(&settings)?;

        Ok(match plan.path() {
            MappingPath::Matrix => Self::Matrix(plan.source_to_target()),
            _ => Self::GamutMapped(settings),
        })
    }
}

fn representable_volume(canvas: &ColorSpace) -> ColorVolume {
    let white = canvas.hdr.reference_white_nits;
    let peak = match canvas.transfer {
        TransferFunction::Pq => HdrLevels::MAX_NITS,
        TransferFunction::Hlg => canvas.hdr.peak_nits,
        _ => white,
    };

    ColorVolume {
        primaries: canvas.primaries,
        transfer: canvas.transfer,
        reference_white_nits: f64::from(white),
        peak_nits: f64::from(peak),
        black_nits: 0.0,
    }
}

pub(crate) fn canvas_color(
    held: Option<ColorSpace>,
    displays: impl IntoIterator<Item = ColorSpace>,
) -> Option<ColorSpace> {
    let colors: Vec<ColorSpace> = held.into_iter().chain(displays).collect();
    let first = *colors.first()?;

    if colors.iter().all(|color| *color == first) {
        return Some(first);
    }

    let primaries = shared_primaries(&colors);
    let base = colors
        .iter()
        .find(|color| color.primaries == primaries)
        .copied()
        .unwrap_or(ColorSpace {
            primaries,
            matrix: None,
            ..first
        });

    Some(match brightest_hdr(&colors) {
        Some(brightest) => ColorSpace {
            transfer: hdr_transfer(&colors, &brightest),
            hdr: brightest.hdr,
            ..base
        },
        None => base,
    })
}

fn shared_primaries(colors: &[ColorSpace]) -> ColorPrimaries {
    let first = colors[0].primaries;

    if colors.iter().all(|color| color.primaries == first) {
        return first;
    }

    colors
        .iter()
        .map(|color| color.primaries)
        .filter(|primaries| !matches!(primaries, ColorPrimaries::Custom(_)))
        .chain(SHARED_GAMUTS)
        .find(|candidate| {
            colors
                .iter()
                .all(|color| color.primaries.fits_within(*candidate))
        })
        .unwrap_or(ColorPrimaries::Bt2020)
}

fn brightest_hdr(colors: &[ColorSpace]) -> Option<ColorSpace> {
    colors
        .iter()
        .filter(|color| color.transfer.is_hdr())
        .copied()
        .reduce(|brightest, color| {
            if headroom(&color.hdr) > headroom(&brightest.hdr) {
                color
            } else {
                brightest
            }
        })
}

fn headroom(levels: &HdrLevels) -> f64 {
    levels.content_peak_nits() / f64::from(levels.reference_white_nits)
}

fn hdr_transfer(colors: &[ColorSpace], brightest: &ColorSpace) -> TransferFunction {
    let agreed = colors
        .iter()
        .filter(|color| color.transfer.is_hdr())
        .all(|color| color.transfer == brightest.transfer && color.hdr == brightest.hdr);

    if agreed {
        brightest.transfer
    } else {
        TransferFunction::Pq
    }
}

#[cfg(test)]
mod tests {
    use rusplay_core::{Chromaticities, MatrixCoefficients, WhiteAdaptation};

    use super::*;

    const KNEE: f64 = GamutMapping::DEFAULT_KNEE;

    fn sdr(primaries: ColorPrimaries) -> ColorSpace {
        ColorSpace {
            primaries,
            transfer: TransferFunction::Srgb,
            ..ColorSpace::default()
        }
    }

    fn hdr(transfer: TransferFunction, white: u32, peak: u32) -> ColorSpace {
        ColorSpace {
            primaries: ColorPrimaries::Bt2020,
            transfer,
            hdr: HdrLevels {
                reference_white_nits: white,
                peak_nits: peak,
                ..HdrLevels::default()
            },
            ..ColorSpace::default()
        }
    }

    fn describe(displays: &[ColorSpace]) -> ColorSpace {
        canvas_color(None, displays.iter().copied()).unwrap()
    }

    #[test]
    fn displays_that_agree_describe_the_canvas_exactly() {
        let custom = ColorSpace {
            matrix: Some(MatrixCoefficients::Bt601),
            ..sdr(ColorPrimaries::Custom(Chromaticities::ADOBE_RGB))
        };

        assert_eq!(describe(&[custom, custom]), custom);
        assert_eq!(canvas_color(None, []), None);
    }

    #[test]
    fn one_hdr_display_makes_the_canvas_hdr_in_either_order() {
        let srgb = sdr(ColorPrimaries::Bt709);

        for display in [
            hdr(TransferFunction::Pq, 240, 1500),
            hdr(TransferFunction::Hlg, 203, 1000),
        ] {
            assert_eq!(describe(&[srgb, display]), display);
            assert_eq!(describe(&[display, srgb]), display);
        }
    }

    #[test]
    fn the_canvas_takes_the_gamut_that_holds_every_display() {
        let srgb = sdr(ColorPrimaries::Bt709);
        let p3 = sdr(ColorPrimaries::DisplayP3);
        let adobe = sdr(ColorPrimaries::Custom(Chromaticities::ADOBE_RGB));
        let ntsc = sdr(ColorPrimaries::Bt601_525);
        let wide = sdr(ColorPrimaries::Bt2020);

        assert_eq!(describe(&[srgb, p3]), p3);
        assert_eq!(describe(&[p3, srgb]), p3);
        assert_eq!(describe(&[srgb, ntsc]).primaries, ColorPrimaries::DisplayP3);
        assert_eq!(describe(&[p3, adobe]).primaries, ColorPrimaries::Bt2020);
        assert_eq!(describe(&[p3, wide]).primaries, ColorPrimaries::Bt2020);
    }

    #[test]
    fn a_widened_gamut_drops_the_matrix_of_the_display_it_replaces() {
        let ntsc = ColorSpace {
            matrix: Some(MatrixCoefficients::Bt601),
            ..sdr(ColorPrimaries::Bt601_525)
        };

        let canvas = describe(&[ntsc, sdr(ColorPrimaries::Bt709)]);

        assert_eq!(canvas.matrix, None);
    }

    #[test]
    fn the_levels_with_the_most_headroom_describe_an_hdr_canvas() {
        let dim = hdr(TransferFunction::Pq, 400, 1000);
        let bright = hdr(TransferFunction::Pq, 200, 800);
        let broadcast = hdr(TransferFunction::Hlg, 203, 1000);

        let mixed = describe(&[dim, broadcast]);

        assert_eq!(describe(&[dim, bright]), bright);
        assert_eq!(mixed.transfer, TransferFunction::Pq);
        assert_eq!(mixed.hdr, broadcast.hdr);
    }

    #[test]
    fn a_held_canvas_widens_and_never_narrows() {
        let srgb = sdr(ColorPrimaries::Bt709);
        let p3 = sdr(ColorPrimaries::DisplayP3);
        let pq = hdr(TransferFunction::Pq, 203, 1000);
        let brighter = hdr(TransferFunction::Pq, 203, 4000);

        let widened = canvas_color(Some(srgb), [srgb, pq]).unwrap();
        let after = canvas_color(Some(widened), [srgb, srgb]).unwrap();
        let brightened = canvas_color(Some(after), [brighter, srgb]).unwrap();
        let dimmed = canvas_color(Some(brightened), [pq, p3]).unwrap();

        assert_eq!(widened, pq);
        assert_eq!(after, pq);
        assert_eq!(brightened, brighter);
        assert_eq!(dimmed, brighter);
    }

    #[test]
    fn the_description_is_its_own_fixed_point() {
        let displays = [
            sdr(ColorPrimaries::Bt601_525),
            sdr(ColorPrimaries::DciP3),
            sdr(ColorPrimaries::Custom(Chromaticities::ADOBE_RGB)),
            hdr(TransferFunction::Hlg, 203, 1000),
            hdr(TransferFunction::Pq, 300, 1200),
            sdr(ColorPrimaries::Bt709),
        ];

        for first in displays {
            for second in displays {
                let canvas = describe(&[first, second]);

                assert_eq!(canvas_color(Some(canvas), [first, second]), Some(canvas));
                assert_eq!(canvas_color(Some(canvas), [second, first]), Some(canvas));
            }
        }
    }

    #[test]
    fn a_display_inside_the_canvas_gamut_is_a_plain_matrix() {
        let p3 = sdr(ColorPrimaries::DisplayP3);
        let pq = hdr(TransferFunction::Pq, 480, 1000);

        for canvas in [p3, pq] {
            let conversion = DisplayConversion::plan(ColorPrimaries::Bt709, &canvas, KNEE).unwrap();

            assert_eq!(
                conversion,
                DisplayConversion::Matrix(
                    ColorPrimaries::Bt709.rgb_to_rgb(canvas.primaries, WhiteAdaptation::Bradford)
                )
            );
            assert_eq!(
                DisplayConversion::plan(canvas.primaries, &canvas, KNEE).unwrap(),
                DisplayConversion::Unchanged
            );
        }
    }

    #[test]
    fn a_display_reaching_past_the_canvas_gamut_is_mapped_without_gain_or_tone() {
        for canvas in [
            hdr(TransferFunction::Pq, 480, 1000),
            hdr(TransferFunction::Hlg, 203, 1000),
            sdr(ColorPrimaries::Bt2020),
        ] {
            let conversion =
                DisplayConversion::plan(ColorPrimaries::DisplayP3, &canvas, KNEE).unwrap();
            let DisplayConversion::GamutMapped(settings) = conversion else {
                panic!("display p3 leaves bt.2020 at its red corner: {conversion:?}");
            };

            let plan = ColorPlan::new(&settings).unwrap();

            assert_eq!(plan.path(), MappingPath::Perceptual);
            assert_eq!(plan.tone(), None);
            assert_eq!(
                settings.source.reference_white_nits.to_bits(),
                settings.target.reference_white_nits.to_bits()
            );
        }
    }
}
