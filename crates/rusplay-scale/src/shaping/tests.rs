use rusplay_core::{Resolution, ScaleFilter, pq_from_nits, pq_to_nits};

use crate::{
    Geometry, Kernel, LightCurve, PqCurve, Reconfigured, ScaleError, ScalePipelines, ScaleSettings,
    Scaler, Sigmoid, TapTable,
    reference::{resample_polar, resample_separable},
    scaler::Axis,
    testing::{self, Gpu, Image, scale},
};

const REFERENCE_WHITE_NITS: f64 = 203.0;
const DARK_NITS: f64 = 2.0;
const BRIGHT_NITS: f64 = 1000.0;
const TEN_BIT_CODES: u32 = 1023;
const TEN_BIT_STEP: f64 = 1.0 / TEN_BIT_CODES as f64;
const FILTERS: [ScaleFilter; 4] = [
    ScaleFilter::Lanczos3,
    ScaleFilter::Mitchell,
    ScaleFilter::EwaLanczos,
    ScaleFilter::EwaLanczosSharp,
];
const RINGING_FILTERS: [ScaleFilter; 2] = [ScaleFilter::Lanczos3, ScaleFilter::EwaLanczos];
const EDGE_SOURCE: (u32, u32) = (48, 48);
const EDGE_TARGET: (u32, u32) = (96, 96);

fn pq() -> LightCurve {
    LightCurve::Pq(PqCurve {
        reference_white_nits: REFERENCE_WHITE_NITS,
    })
}

fn settings(filter: ScaleFilter, source: (u32, u32), target: (u32, u32)) -> ScaleSettings {
    ScaleSettings {
        filter,
        source: Resolution::new(source.0, source.1),
        target: Resolution::new(target.0, target.1),
        antiringing: 0.0,
        curve: Some(pq()),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn light(nits: f64) -> f32 {
    (nits / REFERENCE_WHITE_NITS) as f32
}

fn nits(light: f32) -> f64 {
    f64::from(light) * REFERENCE_WHITE_NITS
}

fn code(light: f32) -> f64 {
    pq_from_nits(nits(light))
}

fn grey(nits: f64) -> [f32; 4] {
    let light = light(nits);

    [light, light, light, 1.0]
}

fn upscale(gpu: &Gpu, settings: ScaleSettings, image: &Image) -> Image {
    let pipelines = ScalePipelines::new(&gpu.device);
    let mut scaler = Scaler::new(&pipelines, &gpu.device, settings).unwrap();

    scale(gpu, &mut scaler, image)
}

fn reference(settings: &ScaleSettings, image: &Image) -> Image {
    let kernel = Kernel::new(settings.filter);

    match kernel.geometry() {
        Geometry::Polar => resample_polar(image, settings),

        Geometry::Separable => {
            let (source, target) = (settings.source, settings.target);

            let horizontal = TapTable::for_axis(kernel, source.width, target.width);
            let vertical = TapTable::for_axis(kernel, source.height, target.height);

            let widened = resample_separable(
                image,
                &horizontal,
                Axis::Horizontal,
                &settings.horizontal_shaping(),
            );
            resample_separable(
                &widened,
                &vertical,
                Axis::Vertical,
                &settings.vertical_shaping(),
            )
        }
    }
}

fn max_code_difference(left: &Image, right: &Image) -> f64 {
    assert_eq!((left.width, left.height), (right.width, right.height));

    left.pixels
        .iter()
        .zip(&right.pixels)
        .flat_map(|(left, right)| (0..3).map(|lane| (code(left[lane]) - code(right[lane])).abs()))
        .fold(0.0, f64::max)
}

#[derive(Clone, Copy, Debug)]
enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    fn is_bright(self, (x, y): (u32, u32), (width, height): (u32, u32)) -> bool {
        match self {
            Self::Left => x < width / 2,
            Self::Right => x >= width / 2,
            Self::Top => y < height / 2,
            Self::Bottom => y >= height / 2,
        }
    }

    fn image(self) -> Image {
        Image::from_fn(EDGE_SOURCE.0, EDGE_SOURCE.1, |x, y| {
            grey(if self.is_bright((x, y), EDGE_SOURCE) {
                BRIGHT_NITS
            } else {
                DARK_NITS
            })
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Swing {
    dark: (f64, f64),
    bright: (f64, f64),
}

impl Swing {
    fn of(edge: Edge, image: &Image) -> Self {
        let range = |bright: bool| {
            (0..image.height)
                .flat_map(|y| (0..image.width).map(move |x| (x, y)))
                .filter(|&at| edge.is_bright(at, EDGE_TARGET) == bright)
                .map(|(x, y)| nits(image.texel(i64::from(x), i64::from(y))[0]))
                .fold((f64::MAX, f64::MIN), |(low, high), value| {
                    (low.min(value), high.max(value))
                })
        };

        Self {
            dark: range(false),
            bright: range(true),
        }
    }
}

fn edge_swing(gpu: &Gpu, edge: Edge, settings: ScaleSettings) -> Swing {
    Swing::of(edge, &upscale(gpu, settings, &edge.image()))
}

#[test]
fn pq_shaped_upscale_matches_reference() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let base = Image::pattern(31, 27, 7);
    let image = Image::from_fn(31, 27, |x, y| {
        let [red, green, blue, alpha] = base.texel(i64::from(x), i64::from(y));
        let peak = light(BRIGHT_NITS);

        [red * peak, green * peak, blue * peak, alpha]
    });

    for filter in FILTERS {
        for antiringing in [0.0, 0.5, 1.0] {
            let settings = ScaleSettings {
                antiringing,
                ..settings(filter, (31, 27), (77, 64))
            };

            let difference = max_code_difference(
                &upscale(gpu, settings, &image),
                &reference(&settings, &image),
            );

            assert!(
                difference <= TEN_BIT_STEP,
                "{filter} at {antiringing}: {} codes",
                difference / TEN_BIT_STEP
            );
        }
    }
}

#[test]
fn a_bright_edge_rings_in_linear_light() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    for filter in RINGING_FILTERS {
        for edge in Edge::ALL {
            let linear = ScaleSettings {
                curve: None,
                ..settings(filter, EDGE_SOURCE, EDGE_TARGET)
            };

            let swing = edge_swing(gpu, edge, linear);

            assert!(swing.dark.0 < -20.0, "{filter} {edge:?}: {swing:?}");
        }
    }
}

#[test]
fn pq_shaping_holds_the_dark_side_of_a_bright_edge() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    for filter in RINGING_FILTERS {
        for edge in Edge::ALL {
            let swing = edge_swing(gpu, edge, settings(filter, EDGE_SOURCE, EDGE_TARGET));

            assert!(swing.dark.0 > 0.0, "{filter} {edge:?}: {swing:?}");
            assert!(swing.bright.1 > 1.1 * BRIGHT_NITS, "{filter} {edge:?}");
        }
    }
}

#[test]
fn antiringed_pq_shaping_holds_both_sides_of_a_bright_edge() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let allowed = pq_from_nits(DARK_NITS) - 0.5 * TEN_BIT_STEP
        ..=pq_from_nits(BRIGHT_NITS) + 0.5 * TEN_BIT_STEP;

    for filter in RINGING_FILTERS {
        for edge in Edge::ALL {
            let held = ScaleSettings {
                antiringing: 1.0,
                ..settings(filter, EDGE_SOURCE, EDGE_TARGET)
            };

            let swing = edge_swing(gpu, edge, held);

            for level in [swing.dark.0, swing.dark.1, swing.bright.0, swing.bright.1] {
                assert!(
                    allowed.contains(&pq_from_nits(level)),
                    "{filter} {edge:?}: {swing:?}"
                );
            }

            assert!(swing.dark.0 < 1.01 * DARK_NITS && swing.bright.1 > 0.99 * BRIGHT_NITS);
            assert!(swing.dark.1 < swing.bright.0, "{filter} {edge:?}");
        }
    }
}

#[test]
fn a_flat_field_keeps_every_ten_bit_code() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let pipelines = ScalePipelines::new(&gpu.device);

    for filter in FILTERS {
        for antiringing in [0.0, 1.0] {
            let settings = ScaleSettings {
                antiringing,
                ..settings(filter, (4, 4), (9, 7))
            };
            let mut scaler = Scaler::new(&pipelines, &gpu.device, settings).unwrap();

            for first in (0..=TEN_BIT_CODES).step_by(3) {
                let codes = [0, 1, 2].map(|lane| (first + lane).min(TEN_BIT_CODES));
                let [red, green, blue] =
                    codes.map(|code| light(pq_to_nits(f64::from(code) * TEN_BIT_STEP)));

                let field = Image::from_fn(4, 4, |_, _| [red, green, blue, 1.0]);

                for texel in &scale(gpu, &mut scaler, &field).pixels {
                    for (lane, expected) in codes.into_iter().enumerate() {
                        let shown = code(texel[lane]) / TEN_BIT_STEP;

                        assert!(
                            (shown - f64::from(expected)).abs() < 0.5,
                            "{filter} at {antiringing}: code {expected} shown as {shown}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_gradient_keeps_its_level() {
    const SPAN: f64 = 64.0;
    const MARGIN: u32 = 12;
    const SOURCE_STEP: f64 = 0.5;

    let Some(gpu) = testing::gpu() else {
        return;
    };
    let ramp = |position: f64| 0.2 + 0.5 * position / SPAN;
    let image = Image::from_fn(64, 8, |x, _| grey(pq_to_nits(ramp(f64::from(x) + 0.5))));

    for filter in FILTERS {
        let settings = ScaleSettings {
            antiringing: 1.0,
            ..settings(filter, (64, 8), (128, 16))
        };

        let shown = upscale(gpu, settings, &image);
        let errors: Vec<f64> = (MARGIN..128 - MARGIN)
            .map(|x| {
                let expected = ramp((f64::from(x) + 0.5) * SOURCE_STEP);

                (code(shown.texel(i64::from(x), 8)[0]) - expected) / TEN_BIT_STEP
            })
            .collect();
        let count = f64::from(128 - 2 * MARGIN);

        let shift = errors.iter().sum::<f64>() / count;
        let worst = errors
            .iter()
            .fold(0.0, |worst: f64, error| worst.max(error.abs()));

        assert!(shift.abs() < 0.1, "{filter}: mean shift {shift} codes");
        assert!(worst < 1.0, "{filter}: worst error {worst} codes");
    }
}

#[test]
fn changing_the_curve_only_replaces_parameters() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let pipelines = ScalePipelines::new(&gpu.device);

    for filter in RINGING_FILTERS {
        let shaped = settings(filter, (20, 16), (48, 40));
        let sigmoidal = ScaleSettings {
            curve: Some(LightCurve::Sigmoid(Sigmoid::default())),
            ..shaped
        };
        let image = Image::pattern(20, 16, 5);

        let mut scaler = Scaler::new(&pipelines, &gpu.device, sigmoidal).unwrap();

        let reconfigured = scaler.configure(&gpu.device, shaped).unwrap();
        let difference = max_code_difference(
            &scale(gpu, &mut scaler, &image),
            &reference(&shaped, &image),
        );

        assert_eq!(reconfigured, Reconfigured::Parameters);
        assert!(difference <= TEN_BIT_STEP);
    }
}

#[test]
fn the_reference_white_of_the_pq_curve_is_validated() {
    let curve = |reference_white_nits| {
        LightCurve::Pq(PqCurve {
            reference_white_nits,
        })
    };

    assert_eq!(curve(203.0).validate(), Ok(()));
    assert_eq!(curve(10_000.0).validate(), Ok(()));

    for white in [0.0, -1.0, 10_001.0] {
        assert_eq!(
            curve(white).validate(),
            Err(ScaleError::ReferenceWhiteNitsOutOfRange(white))
        );
    }

    assert!(curve(f64::NAN).validate().is_err());
}
