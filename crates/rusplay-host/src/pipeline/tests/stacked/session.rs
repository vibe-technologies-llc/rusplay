use rusplay_scale::unstack;

use super::*;
use crate::quality::PictureSample;

const LARGEST: Resolution = Resolution::new(8192, 4352);
const ODD: Resolution = Resolution::new(401, 225);
const FRAMES: u32 = 10;
const BITRATE_KBPS: u32 = 60_000;
const SHARPER_BY_DB: f32 = 8.0;
const PLAUSIBLE_LUMA_DB: f32 = 34.0;
const PALETTE: [u32; 6] = [
    0x00ff_4040,
    0x0040_ff60,
    0x0050_70ff,
    0x00ff_e040,
    0x00e0_50ff,
    0x0040_f0ff,
];
const TEXT_WINDOW: Resolution = Resolution::new(900, 500);
const BACKDROP: u32 = 0x0018_1c22;

fn session_config(codec: Codec, depth: BitDepth, handoff: bool) -> Config {
    let mut config = stream_config(ODD, BITRATE_KBPS);

    config.video.resolution = None;
    config.video.codec = rusplay_config::CodecChoice::pinned(codec);
    config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(PixelFormat {
        chroma: ChromaSubsampling::Yuv420,
        depth,
    });
    config.video.encoder_gpu_handoff = handoff;
    config
}

fn colored_strokes(resolution: Resolution, index: u32) -> Frame {
    let texel = |x: u32, y: u32| {
        let (cell_x, cell_y) = (x % 7, y % 11);

        let written = x < TEXT_WINDOW.width && y < TEXT_WINDOW.height;
        let stroke =
            written && cell_y < 9 && (cell_x == 2 || cell_x == 4 || (cell_x < 5 && cell_y == 4));

        if stroke {
            PALETTE[((x / 7 + 2 * (y / 11)) % 6) as usize]
        } else {
            BACKDROP
        }
    };

    Frame {
        resolution,
        format: DrmFourcc::from_code(*b"XR24"),
        color: srgb(),
        timestamp: Timestamp::from_micros(u64::from(index) * 16_667),
        buffer: FrameBuffer::Shm {
            data: (0..resolution.height)
                .flat_map(|y| (0..resolution.width).map(move |x| texel(x, y)))
                .flat_map(u32::to_le_bytes)
                .collect(),
            stride: resolution.width * 4,
        },
    }
}

fn uploaded(gpu: &Gpu, frame: &Frame) -> wgpu::TextureView {
    let FrameBuffer::Shm { data, stride } = &frame.buffer else {
        unreachable!("the strokes are drawn in shared memory");
    };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rusplay-strokes"),
        size: extent(frame.resolution),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });

    gpu.queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(*stride),
            rows_per_image: None,
        },
        extent(frame.resolution),
    );
    view(&texture)
}

fn packing_pipeline(gpu: &Gpu, config: Config, largest: Option<Resolution>) -> GpuPipeline {
    GpuPipeline::new(gpu.clone(), config, None).packing_up_to(largest)
}

struct Streamed {
    packets: Vec<EncodedFrame>,
    format: StreamFormat,
    handed_off: bool,
}

fn stream(mut pipeline: GpuPipeline, frame: &Frame) -> Streamed {
    let packets = (0..FRAMES)
        .filter_map(|index| pipeline.encode(frame, index == 0).unwrap())
        .collect();

    Streamed {
        packets,
        format: pipeline.stream_format().unwrap(),
        handed_off: pipeline.hands_off(),
    }
}

fn shown(gpu: &Gpu, streamed: &Streamed) -> SamplePicture {
    let format = streamed.format;
    let layout = match format.packing {
        ChromaPacking::None => PlaneLayout::SemiPlanar,
        ChromaPacking::Stacked => PlaneLayout::Stacked,
    };

    let settings = RgbConvertSettings {
        resolution: format.resolution,
        format: format.format,
        layout,
        matrix: format.color.matrix_coefficients(),
        range: format.color.range,
        transfer: format.color.transfer,
        output: OutputLight::Encoded,
        chroma_filter: ScaleFilter::Lanczos3,
        chroma_siting: format.siting,
        chroma_antiringing: 0.0,
        chroma_from_luma: false,
        deband: None,
        row_alignment: ROW_ALIGNMENT,
    };
    let pipelines = ScalePipelines::new(&gpu.device);

    let mut decoder = VaapiDecoder::new(format.codec, &VaapiDecoderConfig::default()).unwrap();
    let mut importer = DmaBufImporter::new(&gpu.device).unwrap();
    let mut converter = RgbConverter::new(&pipelines, &gpu.device, settings).unwrap();
    let restored = restored_target(gpu, format.resolution);

    for packet in &streamed.packets {
        let picture = decoder.decode(packet).unwrap().unwrap();

        assert_eq!(
            picture.resolution,
            layout.coded_resolution(format.resolution),
            "{format:?}"
        );

        unpack_decoded(gpu, &mut importer, &mut converter, &restored, &picture);
    }

    Scorer::new(gpu, &pipelines, format.resolution, InputLight::Encoded).picture(gpu, &restored)
}

fn scored(gpu: &Gpu, frame: &Frame, streamed: &Streamed) -> QualityScore {
    let pipelines = ScalePipelines::new(&gpu.device);
    let reference = Scorer::new(gpu, &pipelines, frame.resolution, InputLight::Encoded)
        .picture(gpu, &uploaded(gpu, frame));
    let luma = reference.luma();

    measure(
        &reference,
        &shown(gpu, streamed),
        &[luma, luma],
        TemporalOrder::Second,
    )
    .unwrap()
}

fn assert_sharper_chroma(resolution: Resolution, depths: &[BitDepth]) {
    let Some(gpu) = open_gpu() else {
        return;
    };
    let frame = colored_strokes(resolution, 0);
    let even_frame = colored_strokes(
        Resolution::new(
            resolution.width.next_multiple_of(2),
            resolution.height.next_multiple_of(2),
        ),
        0,
    );

    for codec in [Codec::Hevc, Codec::Av1] {
        for depth in depths {
            let config = |handoff| session_config(codec, *depth, handoff);

            if !hardware::encoder_supports_configured_format(&config(true)) {
                continue;
            }

            let plain = stream(packing_pipeline(&gpu, config(true), None), &even_frame);
            let subsampled = scored(&gpu, &even_frame, &plain);

            assert_eq!(plain.format.packing, ChromaPacking::None);
            assert_eq!(plain.format.siting, ChromaSiting::Left);

            for handoff in [true, false] {
                let packed = stream(
                    packing_pipeline(&gpu, config(handoff), Some(LARGEST)),
                    &frame,
                );
                let score = scored(&gpu, &frame, &packed);
                let what = format!(
                    "{codec} {depth:?} {resolution} handoff {handoff}: cb {} cr {} luma {}, 4:2:0 cb {} cr {} luma {}",
                    score.psnr.cb,
                    score.psnr.cr,
                    score.psnr.luma,
                    subsampled.psnr.cb,
                    subsampled.psnr.cr,
                    subsampled.psnr.luma,
                );

                println!("{what}");

                assert_eq!(packed.handed_off, handoff, "{what}");
                assert_eq!(packed.packets.len(), FRAMES as usize, "{what}");
                assert_eq!(packed.format.packing, ChromaPacking::Stacked);
                assert_eq!(packed.format.resolution, resolution);
                assert_eq!(packed.format.format.chroma, ChromaSubsampling::Yuv444);
                assert_eq!(packed.format.siting, ChromaSiting::Center);
                assert!(
                    score.psnr.cb.value() > subsampled.psnr.cb.value() + SHARPER_BY_DB,
                    "{what}"
                );
                assert!(
                    score.psnr.cr.value() > subsampled.psnr.cr.value() + SHARPER_BY_DB,
                    "{what}"
                );
                assert!(score.psnr.luma.value() > PLAUSIBLE_LUMA_DB, "{what}");
            }
        }
    }
}

#[test]
fn a_stacked_stream_keeps_the_chroma_a_subsampled_one_loses() {
    assert_sharper_chroma(QUAD_HD, &[BitDepth::Ten]);
}

#[test]
fn a_stacked_stream_of_an_odd_size_keeps_its_chroma() {
    assert_sharper_chroma(ODD, &[BitDepth::Eight, BitDepth::Ten]);
}

#[test]
fn a_resize_past_the_limit_streams_subsampled_and_packs_again_below_it() {
    let config = session_config(Codec::Hevc, BitDepth::Ten, true);

    if !hardware::encoder_supports_configured_format(&config) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };
    let frame = colored_strokes(ODD, 0);
    let limit = PlaneLayout::Stacked.coded_resolution(ODD);

    let mut pipeline = packing_pipeline(&gpu, config, Some(limit));

    let sizes = [
        StreamSize::Configured,
        StreamSize::Requested(Resolution::new(640, 360)),
        StreamSize::Configured,
    ];
    let formats = sizes.map(|size| {
        pipeline.resize(size);

        let encoded = pipeline.encode(&frame, false).unwrap().unwrap();

        assert!(encoded.keyframe, "{size:?}");
        pipeline.stream_format().unwrap()
    });
    let repeated = pipeline.repeat(Timestamp::from_micros(50_000), true);

    assert!(repeated.unwrap().is_some());
    assert_eq!(
        formats.map(|format| (format.resolution, format.packing)),
        [
            (ODD, ChromaPacking::Stacked),
            (Resolution::new(640, 360), ChromaPacking::None),
            (ODD, ChromaPacking::Stacked),
        ]
    );
    assert_eq!(formats[1].format, SUBSAMPLED);
    assert_eq!(formats[1].siting, ChromaSiting::Left);
    assert!(pipeline.hands_off());
}

#[test]
fn a_stacked_sample_is_taken_apart_into_the_full_chroma_picture() {
    let Some(gpu) = open_gpu() else {
        return;
    };
    let frame = colored_strokes(ODD, 0);

    let sampled = |handoff: bool| {
        let config = session_config(Codec::Hevc, BitDepth::Ten, handoff);

        if !hardware::encoder_supports_configured_format(&config) {
            return None;
        }

        let mut pipeline = packing_pipeline(&gpu, config, Some(LARGEST));

        for index in 0..FRAMES {
            pipeline.encode(&frame, index == 0).unwrap();
        }

        pipeline.sample_next(SampleKind::Luma);
        pipeline.encode(&frame, false).unwrap();

        let Some(Sample::Luma(luma)) = pipeline.take_sample() else {
            panic!("a luma sample was asked for");
        };

        pipeline.sample_next(SampleKind::Picture);
        pipeline.encode(&frame, false).unwrap();

        let Some(Sample::Picture(picture)) = pipeline.take_sample() else {
            panic!("a picture sample was asked for");
        };

        Some((luma, *picture))
    };
    let (Some((luma, handed_off)), Some((_, read_back))) = (sampled(true), sampled(false)) else {
        return;
    };
    let PictureSample {
        source,
        reconstruction: Some(reconstruction),
        stacked: Some(ODD),
    } = handed_off
    else {
        panic!("the sample carries a reconstruction and its picture size");
    };

    let source_picture = unstack(&source, ODD).unwrap();
    let score = measure(
        &source_picture,
        &unstack(&reconstruction, ODD).unwrap(),
        &[&luma],
        TemporalOrder::First,
    )
    .unwrap();

    assert_eq!(source, read_back.source);
    assert_eq!(&luma, source_picture.luma());
    assert_eq!(source_picture.format(), FULL_CHROMA);
    assert!(score.psnr.luma.value() > PLAUSIBLE_LUMA_DB, "{score:?}");
    assert!(score.psnr.cb.value() > PLAUSIBLE_LUMA_DB, "{score:?}");
}
