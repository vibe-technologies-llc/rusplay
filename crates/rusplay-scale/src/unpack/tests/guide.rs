use super::{deband::DEBAND, *};

fn guided(settings: RgbConvertSettings) -> RgbConvertSettings {
    RgbConvertSettings {
        chroma_from_luma: true,
        ..settings
    }
}

fn strokes(width: u32, height: u32) -> Image {
    Image::from_fn(width, height, |x, y| {
        let inked = matches!((x % 7, y % 9), (2 | 5, 1..=7) | (3..=5, 4));

        match (inked, (x / 7) % 3) {
            (false, _) => [0.02, 0.02, 0.04, 1.0],
            (true, 0) => [0.8, 0.1, 0.1, 1.0],
            (true, 1) => [0.1, 0.7, 0.2, 1.0],
            (true, _) => [0.2, 0.3, 0.9, 1.0],
        }
    })
}

#[test]
fn guided_chroma_matches_reference_for_every_filter_kind_siting_and_layout() {
    let filters = [
        ScaleFilter::Lanczos3,
        ScaleFilter::Mitchell,
        ScaleFilter::EwaLanczos,
        ScaleFilter::EwaRobidoux,
    ];
    let chromas = [ChromaSubsampling::Yuv420, ChromaSubsampling::Yuv422];
    let sitings = [ChromaSiting::Left, ChromaSiting::Center];

    for (index, ((chroma_filter, chroma), chroma_siting)) in filters
        .into_iter()
        .flat_map(|filter| chromas.map(|chroma| (filter, chroma)))
        .flat_map(|pair| sitings.map(|siting| (pair, siting)))
        .enumerate()
    {
        let settings = guided(RgbConvertSettings {
            chroma_filter,
            chroma_siting,
            deband: (index % 3 == 0).then_some(DEBAND),
            chroma_antiringing: if index % 4 == 3 { 0.7 } else { 0.0 },
            range: if index % 5 == 0 {
                ColorRange::Full
            } else {
                ColorRange::Limited
            },
            ..settings(
                (45, 31),
                chroma,
                [BitDepth::Eight, BitDepth::Ten, BitDepth::Twelve][index % 3],
                [PlaneLayout::Planar, PlaneLayout::SemiPlanar][index % 2],
            )
        });

        assert_matches_reference(settings);
        assert_image_matches_reference(&strokes(45, 31), settings);
    }
}

#[test]
fn guided_chroma_matches_reference_on_an_hdr_stream() {
    for chroma_filter in [ScaleFilter::Lanczos3, ScaleFilter::EwaLanczosSharp] {
        assert_image_matches_reference(
            &strokes(45, 31),
            guided(RgbConvertSettings {
                chroma_filter,
                matrix: MatrixCoefficients::Bt2020Ncl,
                transfer: TransferFunction::Pq,
                deband: Some(DEBAND),
                ..encoded(settings(
                    (45, 31),
                    ChromaSubsampling::Yuv420,
                    BitDepth::Ten,
                    PlaneLayout::SemiPlanar,
                ))
            }),
        );
    }
}

fn chroma_error(actual: &Image, expected: &Image) -> f64 {
    let rows = MatrixCoefficients::Bt709.rows();
    let chroma = |texel: [f32; 4], row: [f64; 3]| -> f64 {
        row.iter()
            .zip(texel)
            .map(|(weight, value)| weight * f64::from(value))
            .sum()
    };

    let squares: f64 = (0..i64::from(actual.height))
        .flat_map(|y| (0..i64::from(actual.width)).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let (found, wanted) = (actual.texel(x, y), expected.texel(x, y));
            [rows[1], rows[2]].map(|row| (chroma(found, row) - chroma(wanted, row)).powi(2))
        })
        .sum();

    (squares / f64::from(2 * actual.width * actual.height)).sqrt()
}

fn encoded(settings: RgbConvertSettings) -> RgbConvertSettings {
    RgbConvertSettings {
        output: OutputLight::Encoded,
        ..settings
    }
}

#[test]
fn luma_restores_the_chroma_of_two_coloured_strokes() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let picture = Image::from_fn(72, 54, |x, y| {
        if matches!((x % 7, y % 9), (2 | 5, 1..=7) | (3..=5, 4)) {
            [0.9, 0.25, 0.2, 1.0]
        } else {
            [0.1, 0.12, 0.3, 1.0]
        }
    });

    for chroma_filter in [ScaleFilter::Lanczos3, ScaleFilter::EwaLanczos] {
        for chroma in [ChromaSubsampling::Yuv420, ChromaSubsampling::Yuv422] {
            let plain = encoded(RgbConvertSettings {
                chroma_filter,
                transfer: TransferFunction::Linear,
                ..settings((72, 54), chroma, BitDepth::Ten, PlaneLayout::SemiPlanar)
            });
            let bytes = encode_on_gpu(gpu, &picture, &plain);

            let blurred = chroma_error(&unpack_on_gpu(gpu, &bytes, plain), &picture);
            let restored = chroma_error(&unpack_on_gpu(gpu, &bytes, guided(plain)), &picture);

            assert!(
                restored < blurred / 10.0,
                "{chroma_filter} {chroma:?}: {restored} against {blurred}"
            );
        }
    }
}

#[test]
fn chroma_that_does_not_follow_luma_is_left_to_the_plain_filter() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let checks = Image::from_fn(48, 32, |x, y| {
        let level = if (x / 3 + y / 5) % 2 == 0 { 0.2 } else { 0.8 };
        [level, level, level, 1.0]
    });
    let plain = encoded(settings(
        (48, 32),
        ChromaSubsampling::Yuv420,
        BitDepth::Ten,
        PlaneLayout::SemiPlanar,
    ));

    let bytes = encode_on_gpu(gpu, &checks, &plain);

    let expected = unpack_on_gpu(gpu, &bytes, plain);
    let actual = unpack_on_gpu(gpu, &bytes, guided(plain));

    assert!(actual.max_difference(&expected) <= RGBA16F_TOLERANCE);
}

#[test]
fn a_stream_that_carries_full_chroma_is_not_guided() {
    let Some(gpu) = testing::gpu() else {
        return;
    };

    for layout in [
        PlaneLayout::Planar,
        PlaneLayout::SemiPlanar,
        PlaneLayout::Stacked,
    ] {
        let plain = settings((64, 40), ChromaSubsampling::Yuv444, BitDepth::Ten, layout);
        let bytes = encode_on_gpu(gpu, &strokes(64, 40), &plain);

        assert!(!guided(plain).guides_chroma());
        assert_eq!(
            unpack_on_gpu(gpu, &bytes, guided(plain)),
            unpack_on_gpu(gpu, &bytes, plain),
            "{layout:?}"
        );
    }
}
