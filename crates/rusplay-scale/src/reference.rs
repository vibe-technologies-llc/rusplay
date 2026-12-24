use rusplay_core::{HdrLevels, TransferFunction};

use crate::{
    ConvertSettings, DebandSettings, FrameLayout, InputLight, Kernel, LineariseSettings,
    OutputLight, PlaneContent, PlaneLayout, Quantization, RgbConvertSettings, ScaleSettings,
    TapTable,
    deband::{DebandPlane, NEIGHBOUR_STEPS, PlaneTolerance, chroma_shift, pair_weight},
    guide::{ChromaSites, FIT_CHANCE_AGREEMENT, FIT_NOISE_VARIANCE, FIT_RADIUS},
    polar::{PolarGeometry, polar_footprint},
    scaler::{Axis, resolution_pair},
    shaping::Shaping,
    stacked::StackedPicture,
    testing::{Image, quantize_f16},
};

const STACKED_GAIN: f64 = 0.25;

pub(crate) fn resample_separable(
    source: &Image,
    table: &TapTable,
    axis: Axis,
    shaping: &Shaping,
) -> Image {
    let target_len = u32::try_from(table.firsts.len()).expect("table length fits u32");
    let (width, height) = match axis {
        Axis::Horizontal => (target_len, source.height),
        Axis::Vertical => (source.width, target_len),
    };

    Image::from_fn(width, height, |x, y| {
        let output_index = match axis {
            Axis::Horizontal => x,
            Axis::Vertical => y,
        } as usize;
        let taps = table.taps_per_pixel as usize;
        let first = i64::from(table.firsts[output_index]);
        let anchor = i64::from(table.anchors[output_index]);

        let weights = &table.weights[output_index * taps..(output_index + 1) * taps];

        let mut sum = [0.0_f32; 4];
        let mut nearest_low = [f32::MAX; 4];
        let mut nearest_high = [f32::MIN; 4];

        for (offset, weight) in (0_i64..).zip(weights) {
            let position = first + offset;
            let texel = shaping.input(match axis {
                Axis::Horizontal => source.texel(position, i64::from(y)),
                Axis::Vertical => source.texel(i64::from(x), position),
            });

            for (total, value) in sum.iter_mut().zip(texel) {
                *total += weight * value;
            }

            if (0..=1).contains(&(position - anchor)) {
                for channel in 0..4 {
                    nearest_low[channel] = nearest_low[channel].min(texel[channel]);
                    nearest_high[channel] = nearest_high[channel].max(texel[channel]);
                }
            }
        }

        shaping.output(shaping.antiring(sum, nearest_low, nearest_high))
    })
}

pub(crate) fn resample_polar(source: &Image, settings: &ScaleSettings) -> Image {
    let geometry = PolarGeometry::new(settings);
    let kernel = Kernel::new(settings.filter);
    let shaping = settings.polar_shaping();

    Image::from_fn(geometry.target.0, geometry.target.1, |x, y| {
        let footprint = polar_footprint(&geometry, kernel, x, y);

        let mut sum = [0.0_f64; 4];
        let mut total = 0.0_f64;
        let mut nearest_low = [f32::MAX; 4];
        let mut nearest_high = [f32::MIN; 4];

        for &(column, row, weight) in &footprint.taps {
            let texel = shaping.input(source.texel(column, row));

            for (accumulated, value) in sum.iter_mut().zip(texel) {
                *accumulated += weight * f64::from(value);
            }

            total += weight;

            if (0..=1).contains(&(column - footprint.anchor.0))
                && (0..=1).contains(&(row - footprint.anchor.1))
            {
                for channel in 0..4 {
                    nearest_low[channel] = nearest_low[channel].min(texel[channel]);
                    nearest_high[channel] = nearest_high[channel].max(texel[channel]);
                }
            }
        }

        #[allow(clippy::cast_possible_truncation)]
        let color = sum.map(|value| (value / total) as f32);
        shaping.output(shaping.antiring(color, nearest_low, nearest_high))
    })
}

pub(crate) type SamplePlanes = Vec<Vec<Vec<u32>>>;

const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;
const HLG_A: f64 = 0.178_832_77;
const HLG_B: f64 = 1.0 - 4.0 * HLG_A;

fn pq_oetf(display: f64) -> f64 {
    let power = display.powf(PQ_M1);

    ((PQ_C1 + PQ_C2 * power) / (1.0 + PQ_C3 * power)).powf(PQ_M2)
}

fn hlg_oetf(scene: f64) -> f64 {
    if scene <= 1.0 / 12.0 {
        (3.0 * scene).sqrt()
    } else {
        HLG_A * (12.0 * scene - HLG_B).ln() + (0.5 - HLG_A * (4.0 * HLG_A).ln())
    }
}

fn hlg_scene_light(settings: &ConvertSettings, display: [f64; 3]) -> [f64; 3] {
    let luminance = dot(settings.matrix.rows()[0], display);

    if luminance <= 0.0 {
        return [0.0; 3];
    }

    let gain = luminance.powf(settings.hlg_exponent());
    display.map(|component| (component * gain).clamp(0.0, 1.0))
}

fn hlg_inverse_oetf(code: f64) -> f64 {
    if code <= 0.5 {
        code * code / 3.0
    } else {
        (((code - (0.5 - HLG_A * (4.0 * HLG_A).ln())) / HLG_A).exp() + HLG_B) / 12.0
    }
}

fn srgb_eotf(code: f64) -> f64 {
    if code <= 0.040_45 {
        code / 12.92
    } else {
        ((code + 0.055) / 1.055).powf(2.4)
    }
}

fn bt709_inverse_oetf(code: f64) -> f64 {
    if code < 0.081 {
        code / 4.5
    } else {
        ((code + 0.099) / 1.099).powf(1.0 / 0.45)
    }
}

pub(crate) fn linearise_texel(settings: &LineariseSettings, rgb: [f64; 3]) -> [f64; 3] {
    let code = rgb.map(|value| value.clamp(0.0, 1.0));
    let scale = settings.hdr_scale();

    match (settings.output, settings.transfer) {
        (OutputLight::Encoded, _) | (OutputLight::Linear, TransferFunction::Linear) => rgb,
        (OutputLight::Linear, TransferFunction::Srgb) => code.map(srgb_eotf),
        (OutputLight::Linear, TransferFunction::Bt709) => code.map(bt709_inverse_oetf),
        (OutputLight::Linear, TransferFunction::Gamma22) => code.map(|value| value.powf(2.2)),
        (OutputLight::Linear, TransferFunction::Pq) => code
            .map(|value| rusplay_core::pq_to_nits(value) / f64::from(HdrLevels::MAX_NITS) * scale),

        (OutputLight::Linear, TransferFunction::Hlg) => {
            let scene = code.map(hlg_inverse_oetf);
            let luminance = dot(settings.matrix.rows()[0], scene);

            if luminance <= 0.0 {
                return [0.0; 3];
            }

            let gain = luminance.powf(settings.hlg_exponent());
            scene.map(|value| value * gain * scale)
        }
    }
}

pub(crate) fn linearise(source: &Image, settings: &LineariseSettings) -> Image {
    let lanes = settings.channels.order.lanes().map(|lane| lane as usize);

    Image::from_fn(source.width, source.height, |x, y| {
        let texel = source.texel(i64::from(x), i64::from(y));
        let rgb = [0, 1, 2].map(|channel| f64::from(texel[lanes[channel]]));
        let alpha = if settings.channels.opaque {
            1.0
        } else {
            texel[lanes[3]]
        };
        let [red, green, blue] = linearise_texel(settings, rgb);

        #[allow(clippy::cast_possible_truncation)]
        let narrowed = [red as f32, green as f32, blue as f32, alpha];
        narrowed
    })
}

pub(crate) fn encode_linear(settings: &ConvertSettings, linear: [f64; 3]) -> [f64; 3] {
    #[allow(clippy::cast_possible_truncation)]
    let texel = [linear[0] as f32, linear[1] as f32, linear[2] as f32, 1.0];

    encode_texel(settings, texel)
}

fn encode_texel(settings: &ConvertSettings, texel: [f32; 4]) -> [f64; 3] {
    let linear = [0, 1, 2].map(|channel| f64::from(texel[channel]));
    let display = linear.map(|value| (value * settings.hdr_scale()).clamp(0.0, 1.0));
    let hlg_scene = hlg_scene_light(settings, display);

    std::array::from_fn(|channel| {
        let linear = linear[channel].clamp(0.0, 1.0);
        match (settings.input, settings.transfer) {
            (InputLight::Linear, TransferFunction::Srgb) if linear > 0.003_130_8 => {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            }

            (InputLight::Linear, TransferFunction::Srgb) => 12.92 * linear,

            (InputLight::Linear, TransferFunction::Bt709) if linear >= 0.018 => {
                1.099 * linear.powf(0.45) - 0.099
            }

            (InputLight::Linear, TransferFunction::Bt709) => 4.5 * linear,
            (InputLight::Linear, TransferFunction::Pq) => pq_oetf(display[channel]),
            (InputLight::Linear, TransferFunction::Hlg) => hlg_oetf(hlg_scene[channel]),
            (InputLight::Linear, TransferFunction::Gamma22) => linear.powf(1.0 / 2.2),
            (InputLight::Linear, TransferFunction::Linear) | (InputLight::Encoded, _) => linear,
        }
    })
}

fn dot(row: [f64; 3], rgb: [f64; 3]) -> f64 {
    row.iter().zip(rgb).map(|(a, b)| a * b).sum()
}

fn quantize(settings: &ConvertSettings, value: f64, (scale, offset): (f64, f64)) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let code = (value * scale + offset)
        .round()
        .clamp(0.0, f64::from(settings.quantization().max_code)) as u32;
    code
}

fn filter_taps(table: &TapTable, index: u32, sample: &dyn Fn(i64) -> [f64; 2]) -> [f64; 2] {
    let taps = table.taps_per_pixel as usize;
    let start = index as usize * taps;
    (0_i64..)
        .zip(&table.weights[start..start + taps])
        .fold([0.0; 2], |sum, (offset, weight)| {
            let value = sample(i64::from(table.firsts[index as usize]) + offset);
            [
                sum[0] + f64::from(*weight) * value[0],
                sum[1] + f64::from(*weight) * value[1],
            ]
        })
}

fn polar_chroma_plane(
    settings: &ConvertSettings,
    chroma_at: &dyn Fn(i64, i64) -> [f64; 2],
) -> Vec<Vec<[f64; 2]>> {
    let geometry = settings.polar_chroma_geometry();
    let kernel = Kernel::new(settings.chroma_filter);
    let (chroma_width, chroma_height) = settings.chroma_size();

    (0..chroma_height)
        .map(|y| {
            (0..chroma_width)
                .map(|x| {
                    let footprint = polar_footprint(&geometry, kernel, x, y);
                    let total: f64 = footprint.taps.iter().map(|tap| tap.2).sum();

                    footprint
                        .taps
                        .iter()
                        .fold([0.0; 2], |sum, &(column, row, weight)| {
                            let value = chroma_at(column, row);
                            [
                                sum[0] + weight * value[0] / total,
                                sum[1] + weight * value[1] / total,
                            ]
                        })
                })
                .collect()
        })
        .collect()
}

fn separable_chroma_plane(
    settings: &ConvertSettings,
    height: u32,
    chroma_at: &dyn Fn(i64, i64) -> [f64; 2],
) -> Vec<Vec<[f64; 2]>> {
    let (horizontal, vertical) = settings.chroma_tables();
    let (chroma_width, chroma_height) = settings.chroma_size();

    let rows_filtered: Vec<Vec<[f64; 2]>> = (0..height)
        .map(|y| {
            (0..chroma_width)
                .map(|x| filter_taps(&horizontal, x, &|column| chroma_at(column, i64::from(y))))
                .collect()
        })
        .collect();
    let last_row = i64::from(height) - 1;

    (0..chroma_height)
        .map(|y| {
            (0..chroma_width)
                .map(|x| {
                    filter_taps(&vertical, y, &|row| {
                        rows_filtered[usize::try_from(row.clamp(0, last_row)).unwrap_or_default()]
                            [x as usize]
                    })
                })
                .collect()
        })
        .collect()
}

pub(crate) fn convert(source: &Image, settings: &ConvertSettings) -> SamplePlanes {
    let rows = settings.matrix.rows();
    let quantization = settings.quantization();

    let luma: Vec<Vec<u32>> = (0..source.height)
        .map(|y| {
            (0..source.width)
                .map(|x| {
                    let rgb = encode_texel(settings, source.texel(i64::from(x), i64::from(y)));
                    quantize(settings, dot(rows[0], rgb), quantization.luma)
                })
                .collect()
        })
        .collect();
    let chroma_at = |x: i64, y: i64| {
        let rgb = encode_texel(settings, source.texel(x, y));
        [dot(rows[1], rgb), dot(rows[2], rgb)]
    };

    if let Some(stacked) = settings.layout.stacked(settings.resolution) {
        return stacked_planes(settings, stacked, &luma, &chroma_at);
    }

    let filtered = if settings.polar_chroma() {
        polar_chroma_plane(settings, &chroma_at)
    } else {
        separable_chroma_plane(settings, source.height, &chroma_at)
    };
    let chroma: Vec<Vec<[u32; 2]>> = filtered
        .iter()
        .map(|row| {
            row.iter()
                .map(|pair| pair.map(|value| quantize(settings, value, quantization.chroma)))
                .collect()
        })
        .collect();

    let component = |index: usize| -> Vec<Vec<u32>> {
        chroma
            .iter()
            .map(|row| row.iter().map(|pair| pair[index]).collect())
            .collect()
    };
    match settings.layout {
        PlaneLayout::Planar | PlaneLayout::PlanarHigh => vec![luma, component(0), component(1)],

        PlaneLayout::SemiPlanar | PlaneLayout::Stacked => {
            vec![
                luma,
                chroma
                    .iter()
                    .map(|row| row.iter().flatten().copied().collect())
                    .collect(),
            ]
        }
    }
}

fn stacked_planes(
    settings: &ConvertSettings,
    stacked: StackedPicture,
    luma: &[Vec<u32>],
    chroma_at: &dyn Fn(i64, i64) -> [f64; 2],
) -> SamplePlanes {
    let (width, height) = (stacked.coded.width as usize, stacked.coded.height as usize);
    let (tile_width, lower_row) = (stacked.tile_width as usize, stacked.lower_row as usize);
    let code = |value: f64| quantize(settings, value, settings.quantization().chroma);
    let quad_at = |column: usize, row: usize| {
        let (x, y) = (
            i64::try_from(2 * column).unwrap_or_default(),
            i64::try_from(2 * row).unwrap_or_default(),
        );
        [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)].map(|(x, y)| chroma_at(x, y))
    };
    let vertical = |quad: [[f64; 2]; 4], component: usize, lower: bool| {
        let [top_left, top_right, bottom_left, bottom_right] = quad.map(|pair| pair[component]);

        let (top, bottom) = (top_left + top_right, bottom_left + bottom_right);

        if lower {
            (top - bottom) / 2.0 * STACKED_GAIN
        } else {
            (top + bottom) / 4.0
        }
    };
    let horizontal = |quad: [[f64; 2]; 4], component: usize, row: usize| {
        (quad[2 * row][component] - quad[2 * row + 1][component]) * STACKED_GAIN
    };

    let coded_luma = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| {
                    if y < lower_row {
                        return luma[y.min(luma.len() - 1)][x.min(luma[0].len() - 1)];
                    }

                    let row = y - lower_row;
                    let quad = quad_at(x % tile_width, row / 2);
                    code(horizontal(quad, x / tile_width, row % 2))
                })
                .collect()
        })
        .collect();
    let coded_chroma = (0..height / 2)
        .map(|y| {
            (0..width)
                .map(|sample| {
                    let lower = y >= lower_row / 2;
                    let row = if lower { y - lower_row / 2 } else { y };
                    code(vertical(quad_at(sample / 2, row), sample % 2, lower))
                })
                .collect()
        })
        .collect();

    vec![coded_luma, coded_chroma]
}

fn unstacked_chroma(
    planes: &SamplePlanes,
    stacked: StackedPicture,
    (x, y): (usize, usize),
    dequantize: &dyn Fn(u32) -> f64,
) -> [f64; 2] {
    let (tile_width, lower_row) = (stacked.tile_width as usize, stacked.lower_row as usize);
    let (column, row) = (x / 2, y / 2);

    [0, 1].map(|component| {
        let tile = dequantize(planes[0][lower_row + y][component * tile_width + column]);
        let upper = dequantize(planes[1][row][2 * column + component]);
        let lower = dequantize(planes[1][lower_row / 2 + row][2 * column + component]);

        let across = if x % 2 == 0 { tile } else { -tile };
        let down = if y % 2 == 0 { lower } else { -lower };
        upper + (across + down) / (2.0 * STACKED_GAIN)
    })
}

pub(crate) fn unpack(bytes: &[u8], layout: &FrameLayout) -> SamplePlanes {
    let sample_bytes = layout.bytes_per_sample as usize;
    let shift = layout.sample_shift();

    layout
        .planes
        .iter()
        .map(|plane| {
            let samples = (plane.width * plane.content.samples_per_pixel()) as usize;
            (0..plane.height as usize)
                .map(|row| {
                    let start = usize::try_from(plane.offset).unwrap_or_default()
                        + row * plane.stride as usize;
                    bytes[start..start + samples * sample_bytes]
                        .chunks_exact(sample_bytes)
                        .map(|sample| {
                            let raw = sample
                                .iter()
                                .rev()
                                .fold(0_u32, |value, byte| value << 8 | u32::from(*byte));
                            raw >> shift
                        })
                        .collect()
                })
                .collect()
        })
        .collect()
}

pub(crate) fn unpack_rgb(bytes: &[u8], settings: &RgbConvertSettings) -> Image {
    let layout = settings.frame_layout().unwrap();
    let planes = unpack(bytes, &layout);
    let rows = settings.matrix.inverse_rows();

    let (luma_plane, chroma_plane) = dequantized_planes(&planes, &layout, settings);

    let chroma = guided_chroma(settings, &luma_plane, &chroma_plane)
        .unwrap_or_else(|| upsampled_chroma(settings, &chroma_plane));
    let decode = |encoded: f64| {
        let x = encoded.clamp(0.0, 1.0);
        match (settings.output, settings.transfer) {
            (OutputLight::Linear, TransferFunction::Srgb) if x <= 0.040_45 => x / 12.92,
            (OutputLight::Linear, TransferFunction::Srgb) => ((x + 0.055) / 1.055).powf(2.4),
            (OutputLight::Linear, TransferFunction::Bt709) if x < 0.081 => x / 4.5,

            (OutputLight::Linear, TransferFunction::Bt709) => {
                ((x + 0.099) / 1.099).powf(1.0 / 0.45)
            }

            (OutputLight::Linear, TransferFunction::Gamma22) => x.powf(2.2),
            _ => x,
        }
    };

    Image::from_fn(
        settings.resolution.width,
        settings.resolution.height,
        |x, y| {
            let (x, y) = (x as usize, y as usize);

            let ycbcr = [luma_plane[y][x][0], chroma[y][x][0], chroma[y][x][1]];
            let channel = |row: [f64; 3]| {
                let encoded = row.iter().zip(ycbcr).map(|(a, b)| a * b).sum::<f64>();
                #[allow(clippy::cast_possible_truncation)]
                let linear = decode(encoded) as f32;
                quantize_f16(linear)
            };

            [channel(rows[0]), channel(rows[1]), channel(rows[2]), 1.0]
        },
    )
}

type DequantizedPlanes = (Vec<Vec<[f64; 1]>>, Vec<Vec<[f64; 2]>>);

fn dequantized_planes(
    planes: &SamplePlanes,
    layout: &FrameLayout,
    settings: &RgbConvertSettings,
) -> DequantizedPlanes {
    let quantization = Quantization::new(settings.format.depth, settings.range);
    let (chroma_width, chroma_height) = settings.chroma_size();
    let interleaved = layout.planes[1].content == PlaneContent::CbCr;
    let dequantize = |code: u32, (scale, offset): (f64, f64)| (f64::from(code) - offset) / scale;

    let (width, height) = resolution_pair(settings.resolution);

    let luma_plane: Vec<Vec<[f64; 1]>> = planes[0]
        .iter()
        .take(height as usize)
        .map(|row| {
            row.iter()
                .take(width as usize)
                .map(|&code| [dequantize(code, quantization.luma)])
                .collect()
        })
        .collect();
    let chroma_plane: Vec<Vec<[f64; 2]>> = (0..chroma_height as usize)
        .map(|y| {
            (0..chroma_width as usize)
                .map(|x| {
                    if let Some(stacked) = settings.layout.stacked(settings.resolution) {
                        return unstacked_chroma(planes, stacked, (x, y), &|code| {
                            dequantize(code, quantization.chroma)
                        });
                    }

                    let (cb, cr) = if interleaved {
                        (planes[1][y][2 * x], planes[1][y][2 * x + 1])
                    } else {
                        (planes[1][y][x], planes[2][y][x])
                    };
                    [
                        dequantize(cb, quantization.chroma),
                        dequantize(cr, quantization.chroma),
                    ]
                })
                .collect()
        })
        .collect();
    match &settings.deband {
        Some(deband) => {
            let (luma_tolerance, chroma_tolerance) = deband.plane_tolerances(settings.range);
            (
                deband_plane(
                    &luma_plane,
                    deband,
                    (DebandPlane::Luma, (0, 0)),
                    luma_tolerance,
                ),
                deband_plane(
                    &chroma_plane,
                    deband,
                    (DebandPlane::Chroma, chroma_shift(settings.format.chroma)),
                    chroma_tolerance,
                ),
            )
        }

        None => (luma_plane, chroma_plane),
    }
}

fn taps(table: &TapTable, index: u32) -> impl Iterator<Item = (i64, f32)> + '_ {
    let count = table.taps_per_pixel as usize;
    let start = index as usize * count;
    let first = i64::from(table.firsts[index as usize]);

    (first..).zip(table.weights[start..start + count].iter().copied())
}

fn clamped<const CHANNELS: usize>(
    plane: &[Vec<[f64; CHANNELS]>],
    x: i64,
    y: i64,
) -> [f64; CHANNELS] {
    let last = |length: usize| i64::try_from(length).unwrap_or(i64::MAX) - 1;

    let row = &plane[usize::try_from(y.clamp(0, last(plane.len()))).unwrap_or_default()];
    row[usize::try_from(x.clamp(0, last(row.len()))).unwrap_or_default()]
}

fn guided_chroma(
    settings: &RgbConvertSettings,
    luma: &[Vec<[f64; 1]>],
    chroma: &[Vec<[f64; 2]>],
) -> Option<Vec<Vec<[f64; 2]>>> {
    let sites = ChromaSites::of(settings)?;
    let fitted = upsampled_chroma(settings, &fitted_plane(&sites, luma, chroma));

    let guided = fitted
        .iter()
        .zip(luma)
        .map(|(row, luma)| {
            row.iter()
                .zip(luma)
                .map(|(&[cb, cr, cb_slope, cr_slope], [luma])| {
                    [cb + luma * cb_slope, cr + luma * cr_slope]
                })
                .collect()
        })
        .collect();
    Some(guided)
}

fn fitted_plane(
    sites: &ChromaSites,
    luma: &[Vec<[f64; 1]>],
    chroma: &[Vec<[f64; 2]>],
) -> Vec<Vec<[f64; 4]>> {
    let (width, height) = (chroma[0].len(), chroma.len());
    let row_step = if luma.len() == height { 1 } else { 2 };
    let position = |index: usize| i64::try_from(index).unwrap_or(i64::MAX);

    let site_luma: Vec<Vec<[f64; 1]>> = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| {
                    let across = |row: i64| -> f64 {
                        (2 * position(x) + sites.across.first..)
                            .zip(&sites.across.weights)
                            .map(|(column, weight)| {
                                f64::from(*weight) * clamped(luma, column, row)[0]
                            })
                            .sum()
                    };

                    let sum = (row_step * position(y) + sites.down.first..)
                        .zip(&sites.down.weights)
                        .map(|(row, weight)| f64::from(*weight) * across(row))
                        .sum();
                    [sum]
                })
                .collect()
        })
        .collect();

    let window = i64::from(FIT_RADIUS);

    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| {
                    let samples: Vec<(f64, f64, [f64; 2])> = (-window..=window)
                        .flat_map(|down| (-window..=window).map(move |across| (across, down)))
                        .map(|(across, down)| {
                            let (column, row) = (position(x) + across, position(y) + down);
                            (
                                binomial(across) * binomial(down),
                                clamped(&site_luma, column, row)[0],
                                clamped(chroma, column, row),
                            )
                        })
                        .collect();
                    let centre = (site_luma[y][x][0], chroma[y][x]);

                    let [cb, cr] = [0, 1].map(|component| {
                        let slope = fitted_slope(&samples, component);
                        (centre.1[component] - centre.0 * slope, slope)
                    });
                    [cb.0, cr.0, cb.1, cr.1]
                })
                .collect()
        })
        .collect()
}

fn binomial(offset: i64) -> f64 {
    match offset.abs() {
        0 => 6.0 / 16.0,
        1 => 4.0 / 16.0,
        _ => 1.0 / 16.0,
    }
}

fn fitted_slope(samples: &[(f64, f64, [f64; 2])], component: usize) -> f64 {
    let mean = |value: &dyn Fn(f64, f64) -> f64| -> f64 {
        samples
            .iter()
            .map(|&(weight, luma, chroma)| weight * value(luma, chroma[component]))
            .sum()
    };

    let luma_mean = mean(&|luma, _| luma);
    let chroma_mean = mean(&|_, chroma| chroma);

    let covariance = mean(&|luma, chroma| (luma - luma_mean) * (chroma - chroma_mean));

    let luma_variance = mean(&|luma, _| (luma - luma_mean).powi(2)) + FIT_NOISE_VARIANCE;
    let chroma_variance = mean(&|_, chroma| (chroma - chroma_mean).powi(2)) + FIT_NOISE_VARIANCE;

    let agreement = covariance.powi(2) / (luma_variance * chroma_variance);
    let confidence = ((agreement - FIT_CHANCE_AGREEMENT) / (1.0 - FIT_CHANCE_AGREEMENT))
        .clamp(0.0, 1.0)
        .sqrt();
    confidence * covariance / luma_variance
}

fn upsampled_chroma<const CHANNELS: usize>(
    settings: &RgbConvertSettings,
    plane: &[Vec<[f64; CHANNELS]>],
) -> Vec<Vec<[f64; CHANNELS]>> {
    let (horizontal, vertical) = settings.chroma_tables();
    let chroma_at = |x: i64, y: i64| clamped(plane, x, y);
    let strength = settings.chroma_antiringing;

    if settings.polar_chroma() {
        return polar_upsampled_chroma(settings, &chroma_at);
    }

    let rows: Vec<Vec<[f64; CHANNELS]>> = (0..settings.chroma_size().1)
        .map(|y| {
            (0..settings.resolution.width)
                .map(|x| {
                    filter_antiringed(&horizontal, x, strength, |column| {
                        chroma_at(column, i64::from(y))
                    })
                })
                .collect()
        })
        .collect();

    (0..settings.resolution.height)
        .map(|y| {
            (0..settings.resolution.width)
                .map(|x| {
                    filter_antiringed(&vertical, y, strength, |row| {
                        clamped(&rows, i64::from(x), row)
                    })
                })
                .collect()
        })
        .collect()
}

fn filter_antiringed<const CHANNELS: usize>(
    table: &TapTable,
    index: u32,
    strength: f32,
    sample: impl Fn(i64) -> [f64; CHANNELS],
) -> [f64; CHANNELS] {
    let anchor = i64::from(table.anchors[index as usize]);

    let mut sum = [0.0; CHANNELS];
    let mut nearest_low = [f64::MAX; CHANNELS];
    let mut nearest_high = [f64::MIN; CHANNELS];

    for (position, weight) in taps(table, index) {
        let value = sample(position);

        for (total, component) in sum.iter_mut().zip(value) {
            *total += f64::from(weight) * component;
        }

        if (0..=1).contains(&(position - anchor)) {
            for channel in 0..CHANNELS {
                nearest_low[channel] = nearest_low[channel].min(value[channel]);
                nearest_high[channel] = nearest_high[channel].max(value[channel]);
            }
        }
    }

    antiring_chroma(sum, nearest_low, nearest_high, strength)
}

fn antiring_chroma<const CHANNELS: usize>(
    sum: [f64; CHANNELS],
    low: [f64; CHANNELS],
    high: [f64; CHANNELS],
    strength: f32,
) -> [f64; CHANNELS] {
    if strength <= 0.0 || low[0] > high[0] {
        return sum;
    }

    std::array::from_fn(|channel| {
        let clamped = sum[channel].clamp(low[channel], high[channel]);
        sum[channel] + (clamped - sum[channel]) * f64::from(strength)
    })
}

fn polar_upsampled_chroma<const CHANNELS: usize>(
    settings: &RgbConvertSettings,
    chroma_at: &dyn Fn(i64, i64) -> [f64; CHANNELS],
) -> Vec<Vec<[f64; CHANNELS]>> {
    let geometry = settings.polar_chroma_geometry();
    let kernel = Kernel::new(settings.chroma_filter);

    (0..settings.resolution.height)
        .map(|y| {
            (0..settings.resolution.width)
                .map(|x| {
                    let footprint = polar_footprint(&geometry, kernel, x, y);
                    let total: f64 = footprint.taps.iter().map(|tap| tap.2).sum();

                    let mut sum = [0.0; CHANNELS];
                    let mut nearest_low = [f64::MAX; CHANNELS];
                    let mut nearest_high = [f64::MIN; CHANNELS];

                    for &(column, row, weight) in &footprint.taps {
                        let value = chroma_at(column, row);

                        for (accumulated, component) in sum.iter_mut().zip(value) {
                            *accumulated += weight * component / total;
                        }

                        if (0..=1).contains(&(column - footprint.anchor.0))
                            && (0..=1).contains(&(row - footprint.anchor.1))
                        {
                            for channel in 0..CHANNELS {
                                nearest_low[channel] = nearest_low[channel].min(value[channel]);
                                nearest_high[channel] = nearest_high[channel].max(value[channel]);
                            }
                        }
                    }

                    antiring_chroma(sum, nearest_low, nearest_high, settings.chroma_antiringing)
                })
                .collect()
        })
        .collect()
}

pub(crate) fn deband_plane<const CHANNELS: usize>(
    plane: &[Vec<[f64; CHANNELS]>],
    settings: &DebandSettings,
    (kind, shift): (DebandPlane, (u32, u32)),
    tolerance: PlaneTolerance,
) -> Vec<Vec<[f64; CHANNELS]>> {
    let PlaneTolerance { threshold, limit } = tolerance;
    let height = i64::try_from(plane.len()).unwrap_or(i64::MAX);
    let width = i64::try_from(plane.first().map_or(0, Vec::len)).unwrap_or(i64::MAX);

    let at = |x: i64, y: i64| {
        let column = usize::try_from(x.clamp(0, width - 1)).unwrap_or_default();
        let row = usize::try_from(y.clamp(0, height - 1)).unwrap_or_default();
        plane[row][column]
    };
    let weigh = |x: i64, y: i64, offset: (i64, i64)| {
        let ahead = at(x + offset.0, y + offset.1);
        let behind = at(x - offset.0, y - offset.1);

        (
            pair_weight(ahead, behind, at(x, y), threshold),
            ahead,
            behind,
        )
    };

    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| {
                    let centre = at(x, y);

                    if threshold <= 0.0 {
                        return centre;
                    }

                    let flatness = NEIGHBOUR_STEPS
                        .into_iter()
                        .map(|step| weigh(x, y, step).0)
                        .fold(1.0, f64::min);

                    if flatness <= 0.0 {
                        return centre;
                    }

                    let pixel = (
                        u32::try_from(x).unwrap_or_default(),
                        u32::try_from(y).unwrap_or_default(),
                    );
                    let mut sum = centre;
                    let mut total = 1.0;

                    for iteration in 1..=settings.iterations {
                        for offset in settings.pair_offsets(pixel, kind, iteration, shift) {
                            let (weight, ahead, behind) = weigh(x, y, offset);

                            for channel in 0..CHANNELS {
                                sum[channel] += weight * (ahead[channel] + behind[channel]);
                            }

                            total += 2.0 * weight;
                        }
                    }

                    std::array::from_fn(|channel| {
                        let correction =
                            (sum[channel] / total - centre[channel]).clamp(-limit, limit);
                        centre[channel] + flatness * correction
                    })
                })
                .collect()
        })
        .collect()
}
