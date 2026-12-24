use rusplay_core::{
    BitDepth, ColorRange, HdrLevels, MatrixCoefficients, ScaleFilter, TransferFunction,
};

use super::*;
use crate::{
    ChromaSiting, ColorConverter, ConvertSettings, DebandSettings, FrameLayout, InputLight,
    OutputLight, PlaneLayout, RgbConvertSettings, RgbConverter, ScalePipelines,
    reference::{self, SamplePlanes},
    testing::{self, Gpu, Image, RGBA16F_TOLERANCE},
};

const SIZES: [(u32, u32); 6] = [
    (1, 1),
    (37, 23),
    (64, 64),
    (130, 66),
    (402, 226),
    (401, 225),
];
const DEBAND: DebandSettings = DebandSettings {
    iterations: 2,
    radius: 16,
    threshold: 2.0,
    chroma_threshold: 2.0,
    limit: 0.5,
};
const CODE_TOLERANCE: u32 = 1;
const ROUND_TRIP_TOLERANCE: f32 = 0.007;
const UNSTACKED_TOLERANCE: u16 = 3;

const fn full_chroma(depth: BitDepth) -> PixelFormat {
    PixelFormat {
        chroma: ChromaSubsampling::Yuv444,
        depth,
    }
}

fn pack_settings((width, height): (u32, u32)) -> ConvertSettings {
    ConvertSettings {
        resolution: Resolution::new(width, height),
        format: full_chroma(BitDepth::Ten),
        layout: PlaneLayout::Stacked,
        matrix: MatrixCoefficients::Bt709,
        range: ColorRange::Limited,
        transfer: TransferFunction::Srgb,
        hdr: HdrLevels::default(),
        input: InputLight::Encoded,
        chroma_filter: ScaleFilter::Hermite,
        chroma_siting: ChromaSiting::Left,
        row_alignment: 256,
        extent_alignment: 1,
    }
}

fn unpack_settings(pack: &ConvertSettings) -> RgbConvertSettings {
    RgbConvertSettings {
        resolution: pack.resolution,
        format: pack.format,
        layout: pack.layout,
        matrix: pack.matrix,
        range: pack.range,
        transfer: pack.transfer,
        output: match pack.input {
            InputLight::Linear => OutputLight::Linear,
            InputLight::Encoded => OutputLight::Encoded,
        },
        chroma_filter: ScaleFilter::Lanczos3,
        chroma_siting: pack.chroma_siting,
        chroma_antiringing: 0.0,
        chroma_from_luma: false,
        deband: None,
        row_alignment: pack.row_alignment,
    }
}

fn pack(gpu: &Gpu, image: &Image, settings: ConvertSettings) -> (Vec<u8>, FrameLayout) {
    let pipelines = ScalePipelines::new(&gpu.device);
    let mut converter = ColorConverter::new(&pipelines, &gpu.device, settings).unwrap();

    let frame = converter.create_frame(&gpu.device);
    let source = testing::view(&testing::upload(gpu, image));

    testing::submit(gpu, |encoder| {
        converter
            .encode(&gpu.device, encoder, &source, &frame)
            .unwrap();
    });

    (
        testing::download_buffer(gpu, frame.buffer()),
        frame.layout().clone(),
    )
}

fn unpack(gpu: &Gpu, bytes: &[u8], settings: RgbConvertSettings) -> Image {
    let pipelines = ScalePipelines::new(&gpu.device);
    let mut converter = RgbConverter::new(&pipelines, &gpu.device, settings).unwrap();

    let frame = converter.create_frame(&gpu.device);
    let target =
        testing::storage_target(gpu, settings.resolution.width, settings.resolution.height);

    gpu.queue.write_buffer(frame.buffer(), 0, bytes);
    testing::submit(gpu, |encoder| {
        converter
            .encode(&gpu.device, encoder, &frame, &testing::view(&target))
            .unwrap();
    });
    testing::download(gpu, &target)
}

fn assert_codes_match(actual: &SamplePlanes, expected: &SamplePlanes, what: &str) {
    assert_eq!(actual.len(), expected.len(), "{what}");

    for (plane, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(actual.len(), expected.len(), "{what} plane {plane}");

        for (row, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(actual.len(), expected.len(), "{what} plane {plane}");

            for (column, (code, wanted)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    code.abs_diff(*wanted) <= CODE_TOLERANCE,
                    "{what} plane {plane} ({column}, {row}): {code}, expected {wanted}"
                );
            }
        }
    }
}

fn cases() -> impl Iterator<Item = ConvertSettings> {
    SIZES.into_iter().map(pack_settings)
}

#[test]
fn packing_matches_the_reference() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    for settings in cases() {
        let image = Image::pattern(settings.resolution.width, settings.resolution.height, 3);

        for settings in [
            settings,
            ConvertSettings {
                format: full_chroma(BitDepth::Eight),
                range: ColorRange::Full,
                ..settings
            },
            ConvertSettings {
                input: InputLight::Linear,
                matrix: MatrixCoefficients::Bt2020Ncl,
                transfer: TransferFunction::Pq,
                ..settings
            },
        ] {
            let (bytes, layout) = pack(gpu, &image, settings);

            assert_codes_match(
                &reference::unpack(&bytes, &layout),
                &reference::convert(&image, &settings),
                &format!("{settings:?}"),
            );
        }
    }
}

#[test]
fn unpacking_matches_the_reference() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    for settings in cases() {
        let image = Image::pattern(settings.resolution.width, settings.resolution.height, 5);
        let (bytes, _) = pack(gpu, &image, settings);

        for deband in [None, Some(DEBAND)] {
            let settings = RgbConvertSettings {
                deband,
                ..unpack_settings(&settings)
            };

            let difference = unpack(gpu, &bytes, settings)
                .max_difference(&reference::unpack_rgb(&bytes, &settings));

            assert!(
                difference <= RGBA16F_TOLERANCE,
                "{settings:?}: max difference {difference}"
            );
        }
    }
}

#[test]
fn every_chroma_sample_survives_the_round_trip() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    for settings in cases() {
        let image = Image::pattern(settings.resolution.width, settings.resolution.height, 9);

        let (bytes, _) = pack(gpu, &image, settings);
        let unpacked = unpack(gpu, &bytes, unpack_settings(&settings));

        let difference = unpacked.max_difference(&image);

        assert!(
            difference <= ROUND_TRIP_TOLERANCE,
            "{settings:?}: max difference {difference}"
        );
    }
}

fn sample_picture(planes: &SamplePlanes, format: PixelFormat) -> SamplePicture {
    let plane = |rows: &[Vec<u32>], first: usize, step: usize| {
        let samples = rows
            .iter()
            .flat_map(|row| row.iter().skip(first).step_by(step))
            .map(|code| u16::try_from(*code).unwrap())
            .collect();

        SamplePlane::new(rows[0].len() / step, rows.len(), samples).unwrap()
    };

    let samples = match planes.as_slice() {
        [luma, chroma] => [plane(luma, 0, 1), plane(chroma, 0, 2), plane(chroma, 1, 2)],
        [luma, cb, cr] => [plane(luma, 0, 1), plane(cb, 0, 1), plane(cr, 0, 1)],
        _ => unreachable!("a picture has two or three planes"),
    };

    SamplePicture::new(format, samples).unwrap()
}

#[test]
fn unstacking_on_the_processor_gives_the_full_chroma_picture() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    for settings in cases() {
        let image = Image::pattern(settings.resolution.width, settings.resolution.height, 7);
        let planar = ConvertSettings {
            layout: PlaneLayout::Planar,
            ..settings
        };

        let (bytes, layout) = pack(gpu, &image, settings);

        let coded = sample_picture(&reference::unpack(&bytes, &layout), settings.coded_format());
        let expected = sample_picture(&reference::convert(&image, &planar), planar.format);

        let picture = unstack(&coded, settings.resolution).unwrap();

        assert_eq!(picture.format(), expected.format());
        assert_eq!(picture.resolution(), settings.resolution);

        for (plane, wanted) in picture.planes().iter().zip(expected.planes()) {
            let furthest = plane
                .samples()
                .iter()
                .zip(wanted.samples())
                .map(|(code, wanted)| code.abs_diff(*wanted))
                .max();

            assert!(
                furthest <= Some(UNSTACKED_TOLERANCE),
                "{}: {furthest:?} codes apart",
                settings.resolution
            );
        }
    }
}

#[test]
fn only_a_picture_of_the_stacked_size_is_taken_apart() {
    let picture = Resolution::new(40, 20);
    let blank = |width: usize, height: usize, chroma: ChromaSubsampling| {
        let (chroma_width, chroma_height) = rusplay_core::chroma_size((width, height), chroma);
        let plane = |width: usize, height: usize| {
            SamplePlane::new(width, height, vec![512; width * height]).unwrap()
        };

        SamplePicture::new(
            PixelFormat {
                chroma,
                depth: BitDepth::Ten,
            },
            [
                plane(width, height),
                plane(chroma_width, chroma_height),
                plane(chroma_width, chroma_height),
            ],
        )
        .unwrap()
    };

    assert!(unstack(&blank(128, 84, ChromaSubsampling::Yuv420), picture).is_ok());
    assert_eq!(
        unstack(&blank(40, 20, ChromaSubsampling::Yuv420), picture),
        Err(ScaleError::StackedCodedSize {
            coded: Resolution::new(40, 20),
            expected: Resolution::new(128, 84),
        })
    );
    assert_eq!(
        unstack(&blank(128, 84, ChromaSubsampling::Yuv444), picture),
        Err(ScaleError::StackedCodedChroma(ChromaSubsampling::Yuv444))
    );
}

#[test]
fn the_halves_and_tiles_start_on_coding_tree_blocks() {
    let sizes = [
        ((2560, 1440), (2560, 2912)),
        ((3840, 2160), (3840, 4336)),
        ((1920, 1080), (1920, 2168)),
        ((1366, 768), (1408, 1536)),
        ((401, 225), (512, 482)),
    ];

    for ((width, height), (coded_width, coded_height)) in sizes {
        let picture = Resolution::new(width, height);
        let stacked = StackedPicture::new(picture);

        assert_eq!(stacked.coded, Resolution::new(coded_width, coded_height));
        assert!(stacked.tile_width.is_multiple_of(STACKED_BLOCK));
        assert!(stacked.lower_row.is_multiple_of(STACKED_BLOCK));
        assert!(2 * stacked.tile_width >= width);
        assert!(stacked.lower_row >= height);
    }
}

#[test]
fn the_coded_extent_is_padded_for_the_encoder() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    let tight = pack_settings((402, 226));
    let padded = ConvertSettings {
        extent_alignment: 16,
        ..tight
    };
    let image = Image::pattern(402, 226, 13);

    let (tight_bytes, tight_layout) = pack(gpu, &image, tight);
    let (padded_bytes, padded_layout) = pack(gpu, &image, padded);

    let planes = reference::unpack(&padded_bytes, &padded_layout);

    assert_eq!(planes, reference::unpack(&tight_bytes, &tight_layout));
    assert_eq!(padded.extent(), Resolution::new(512, 496));
    assert_eq!(padded_layout.planes[0].rows, 496);
    assert_eq!(padded_layout.planes[1].rows, 248);
}

#[test]
fn only_full_chroma_at_a_block_alignment_can_be_stacked() {
    let settings = pack_settings((64, 32));
    let subsampled = ConvertSettings {
        format: PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth: BitDepth::Ten,
        },
        ..settings
    };
    let coarse = ConvertSettings {
        extent_alignment: 128,
        ..settings
    };

    assert_eq!(
        FrameLayout::new(&subsampled),
        Err(ScaleError::StackedChroma(ChromaSubsampling::Yuv420))
    );
    assert_eq!(
        FrameLayout::new(&coarse),
        Err(ScaleError::StackedExtentAlignment(128))
    );
    assert_eq!(
        settings.coded_format(),
        PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth: BitDepth::Ten,
        }
    );
}
