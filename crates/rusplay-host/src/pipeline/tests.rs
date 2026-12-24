mod composite;
#[cfg(target_os = "linux")]
mod dmabuf;
#[cfg(target_os = "linux")]
mod handoff;
#[cfg(target_os = "linux")]
mod stacked;

use rusplay_capture::DrmFourcc;
use rusplay_core::{BitDepth, ChromaSubsampling, ColorPrimaries, TransferFunction, pq_from_nits};
use rusplay_scale::GpuFault;

use super::*;
use crate::hardware;

const SIZE: Resolution = Resolution::new(16, 8);
const TEN_BIT_MAX: f64 = 1023.0;
const EIGHT_BIT_MAX: f64 = 255.0;

fn config(color: ColorSpace, depth: BitDepth) -> Config {
    let mut config = Config::default();

    config.video.color_mode = rusplay_config::StreamColorMode::Configured;
    config.video.color = color;
    config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(PixelFormat {
        chroma: ChromaSubsampling::Yuv444,
        depth,
    });
    config
}

fn open_gpu() -> Option<Gpu> {
    hardware::require(Gpu::open().ok(), "a wgpu device")
}

fn pipeline(config: Config) -> Option<GpuPipeline> {
    let gpu = open_gpu()?;

    Some(GpuPipeline::new(gpu, config, None))
}

fn srgb() -> ColorSpace {
    ColorSpace {
        transfer: TransferFunction::Srgb,
        ..ColorSpace::default()
    }
}

fn pq_bt2020() -> ColorSpace {
    ColorSpace {
        primaries: ColorPrimaries::Bt2020,
        transfer: TransferFunction::Pq,
        ..ColorSpace::default()
    }
}

fn frame(fourcc: [u8; 4], color: ColorSpace, texel: impl Fn(u32) -> u32) -> Frame {
    let stride = SIZE.width * 4;
    let data = (0..SIZE.height)
        .flat_map(|_| (0..SIZE.width).map(&texel))
        .flat_map(u32::to_le_bytes)
        .collect();

    Frame {
        resolution: SIZE,
        format: DrmFourcc::from_code(fourcc),
        color,
        timestamp: Timestamp::ZERO,
        buffer: FrameBuffer::Shm { data, stride },
    }
}

fn sixteen_bit_frame(
    fourcc: [u8; 4],
    color: ColorSpace,
    texel: impl Fn(u32) -> [[u8; 2]; 4],
) -> Frame {
    let data = (0..SIZE.height)
        .flat_map(|_| (0..SIZE.width).map(&texel))
        .flatten()
        .flatten()
        .collect();

    Frame {
        resolution: SIZE,
        format: DrmFourcc::from_code(fourcc),
        color,
        timestamp: Timestamp::ZERO,
        buffer: FrameBuffer::Shm {
            data,
            stride: SIZE.width * 8,
        },
    }
}

fn linear_light(primaries: ColorPrimaries) -> ColorSpace {
    ColorSpace {
        primaries,
        transfer: TransferFunction::Linear,
        ..ColorSpace::default()
    }
}

fn srgb_code(light: f64, max: f64) -> u32 {
    let light = light.clamp(0.0, 1.0);
    let encoded = if light <= 0.003_130_8 {
        light * 12.92
    } else {
        1.055 * light.powf(1.0 / 2.4) - 0.055
    };

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let code = (encoded * max).round() as u32;
    code
}

fn xrgb8888(red: u32, green: u32, blue: u32) -> u32 {
    (0xff << 24) | (red << 16) | (green << 8) | blue
}

fn xrgb2101010(red: u32, green: u32, blue: u32) -> u32 {
    (3 << 30) | (red << 20) | (green << 10) | blue
}

fn ten_bit_code(value: f64) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let code = (value * TEN_BIT_MAX).round() as u32;
    code
}

fn luma_row(pipeline: &mut GpuPipeline, frame: &Frame) -> Vec<u32> {
    let mut source = pipeline.upload(0, frame).unwrap().unwrap();

    pipeline.convert(&mut source).unwrap();
    pipeline.read_back(frame.timestamp).unwrap();

    first_row(pipeline)
}

fn first_row(pipeline: &GpuPipeline) -> Vec<u32> {
    let input = pipeline.input.as_ref().unwrap();
    let FrameBuffer::Shm { data, .. } = &input.frame.buffer else {
        unreachable!("the encoder input is always shared memory");
    };
    let sample = match pipeline.config.video.stream_pixel_format().depth {
        BitDepth::Eight => 1,
        BitDepth::Ten | BitDepth::Twelve => 2,
    };

    data.chunks_exact(sample)
        .take(input.frame.resolution.width as usize)
        .map(|bytes| match bytes {
            [low] => u32::from(*low),
            [low, high] => u32::from(u16::from_le_bytes([*low, *high])),
            _ => unreachable!("samples are one or two bytes"),
        })
        .collect()
}

fn composite_row(
    pipeline: &mut GpuPipeline,
    frames: Vec<Frame>,
    origins: Vec<(u32, u32)>,
) -> Vec<u32> {
    let canvas =
        frames
            .iter()
            .zip(&origins)
            .fold(Resolution::new(0, 0), |canvas, (frame, origin)| {
                Resolution::new(
                    canvas.width.max(origin.0 + frame.resolution.width),
                    canvas.height.max(origin.1 + frame.resolution.height),
                )
            });
    let layout = crate::displays::Layout { canvas, origins };
    let composite = Composite::new(
        frames.into_iter().map(std::sync::Arc::new).collect(),
        &layout,
    );

    let color = pipeline.hold_canvas_color(&composite);
    let mut source = pipeline.compose(&composite, color).unwrap().unwrap();

    pipeline.convert(&mut source).unwrap();
    pipeline.read_back(Timestamp::ZERO).unwrap();
    pipeline.gpu.faults.check().unwrap();

    first_row(pipeline)
}

fn assert_codes(row: &[u32], expected: u32, slack: u32, what: &str) {
    for code in row {
        assert!(
            code.abs_diff(expected) <= slack,
            "{what}: code {code}, expected {expected}"
        );
    }
}

#[test]
fn a_ten_bit_capture_in_the_stream_encoding_keeps_its_codes_and_channel_order() {
    let Some(mut pipeline) = pipeline(config(pq_bt2020(), BitDepth::Ten)) else {
        return;
    };

    let grey = luma_row(
        &mut pipeline,
        &frame(*b"XR30", pq_bt2020(), |_| xrgb2101010(520, 520, 520)),
    );
    let red = luma_row(
        &mut pipeline,
        &frame(*b"XR30", pq_bt2020(), |_| xrgb2101010(1023, 0, 0)),
    );
    let blue_first = luma_row(
        &mut pipeline,
        &frame(*b"XB30", pq_bt2020(), |_| xrgb2101010(0, 0, 1023)),
    );

    assert_codes(&grey, 520, 0, "grey");
    assert_codes(&red, ten_bit_code(0.2627), 1, "red");
    assert_codes(&blue_first, ten_bit_code(0.2627), 1, "xb30 red");
}

#[test]
fn a_stream_that_follows_its_source_takes_each_new_description_and_replans() {
    let mut followed = config(ColorSpace::default(), BitDepth::Ten);

    followed.video.color_mode = rusplay_config::StreamColorMode::Source;

    let Some(mut pipeline) = pipeline(followed) else {
        return;
    };
    let pq = ColorSpace {
        primaries: rusplay_core::ColorPrimaries::Bt2020,
        transfer: rusplay_core::TransferFunction::Pq,
        ..ColorSpace::default()
    };

    pipeline.follow_source_color(pq);

    let after_pq = pipeline.config.video.color;

    pipeline.follow_source_color(ColorSpace::default());

    let after_sdr = pipeline.config.video.color;

    assert_eq!(after_pq, pq);
    assert_eq!(after_sdr, ColorSpace::default());
    assert!(pipeline.route.is_none());
}

#[test]
fn linear_light_captures_stream_srgb_coded_in_their_own_primaries() {
    let mut followed = config(ColorSpace::default(), BitDepth::Ten);

    followed.video.color_mode = rusplay_config::StreamColorMode::Source;

    let Some(mut pipeline) = pipeline(followed) else {
        return;
    };

    for primaries in [
        ColorPrimaries::Bt709,
        ColorPrimaries::Bt2020,
        ColorPrimaries::DisplayP3,
    ] {
        let linear = linear_light(primaries);

        for light in [-0.5, 0.0, 0.001, 0.18, 0.5, 1.0, 4.0] {
            #[allow(clippy::cast_possible_truncation)]
            let half = half::f16::from_f64(light).to_le_bytes();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let sixteen = ((light.clamp(0.0, 1.0) * 65_535.0).round() as u16).to_le_bytes();
            let ten = ten_bit_code(light.clamp(0.0, 1.0));

            pipeline.follow_source_color(linear);

            let from_float = luma_row(
                &mut pipeline,
                &sixteen_bit_frame(*b"AB4H", linear, |_| [half; 4]),
            );
            let from_unorm = luma_row(
                &mut pipeline,
                &sixteen_bit_frame(*b"XB48", linear, |_| [sixteen; 4]),
            );
            let from_ten_bit = luma_row(
                &mut pipeline,
                &frame(*b"XR30", linear, |_| xrgb2101010(ten, ten, ten)),
            );
            let expected = srgb_code(light, TEN_BIT_MAX);
            let expected_ten_bit = srgb_code(f64::from(ten) / TEN_BIT_MAX, TEN_BIT_MAX);

            assert_codes(&from_float, expected, 1, "half float");
            assert_codes(&from_unorm, expected, 1, "16-bit unorm");
            assert_codes(&from_ten_bit, expected_ten_bit, 1, "10-bit unorm");
        }

        assert_eq!(
            pipeline.config.video.color,
            ColorSpace {
                transfer: TransferFunction::Srgb,
                ..linear
            }
        );
    }
}

#[test]
fn linear_white_is_reference_white_where_scrgb_one_is_eighty_nits() {
    let Some(mut pipeline) = pipeline(config(pq_bt2020(), BitDepth::Ten)) else {
        return;
    };
    let one = half::f16::ONE.to_le_bytes();
    let reference_white = f64::from(rusplay_core::HdrLevels::BT2408_REFERENCE_WHITE_NITS);

    let linear = luma_row(
        &mut pipeline,
        &sixteen_bit_frame(*b"AB4H", linear_light(ColorPrimaries::Bt709), |_| [one; 4]),
    );
    let scrgb = luma_row(
        &mut pipeline,
        &sixteen_bit_frame(*b"AB4H", pq_bt2020(), |_| [one; 4]),
    );

    assert_codes(
        &linear,
        ten_bit_code(pq_from_nits(reference_white)),
        1,
        "linear",
    );
    assert_codes(&scrgb, ten_bit_code(pq_from_nits(80.0)), 1, "scrgb");
}

#[test]
fn a_sixteen_bit_capture_in_the_stream_encoding_keeps_its_codes() {
    let Some(mut pipeline) = pipeline(config(pq_bt2020(), BitDepth::Ten)) else {
        return;
    };

    let grey = luma_row(
        &mut pipeline,
        &sixteen_bit_frame(*b"XB48", pq_bt2020(), |_| [33_312_u16.to_le_bytes(); 4]),
    );

    assert_codes(&grey, 520, 0, "grey");
}

#[test]
fn a_configured_stream_colour_is_kept_whatever_the_source_says() {
    let Some(mut pipeline) = pipeline(config(ColorSpace::default(), BitDepth::Eight)) else {
        return;
    };
    let pq = ColorSpace {
        transfer: rusplay_core::TransferFunction::Pq,
        ..ColorSpace::default()
    };

    pipeline.follow_source_color(pq);

    assert_eq!(pipeline.config.video.color, ColorSpace::default());
}

#[test]
fn an_hdr_capture_is_linearised_and_mapped_into_an_sdr_stream() {
    let Some(mut pipeline) = pipeline(config(ColorSpace::default(), BitDepth::Eight)) else {
        return;
    };
    let nits = 10.0;
    let code = ten_bit_code(pq_from_nits(nits));
    let linear = nits / f64::from(rusplay_core::HdrLevels::BT2408_REFERENCE_WHITE_NITS);
    let bt709 = 1.099 * linear.powf(0.45) - 0.099;

    let row = luma_row(
        &mut pipeline,
        &frame(*b"XR30", pq_bt2020(), |_| xrgb2101010(code, code, code)),
    );

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let expected = (bt709 * EIGHT_BIT_MAX).round() as u32;

    assert_codes(&row, expected, 1, "10 cd/m² grey");
}

#[test]
fn a_changed_source_description_reconfigures_the_pipeline() {
    let Some(mut pipeline) = pipeline(config(pq_bt2020(), BitDepth::Ten)) else {
        return;
    };
    let white = pq_from_nits(f64::from(
        rusplay_core::HdrLevels::BT2408_REFERENCE_WHITE_NITS,
    ));

    let first = luma_row(
        &mut pipeline,
        &frame(*b"XR24", srgb(), |_| xrgb8888(255, 255, 255)),
    );
    let second = luma_row(
        &mut pipeline,
        &frame(*b"XR30", pq_bt2020(), |_| xrgb2101010(700, 700, 700)),
    );
    let third = luma_row(
        &mut pipeline,
        &frame(*b"XR24", srgb(), |_| xrgb8888(255, 255, 255)),
    );

    assert_codes(&first, ten_bit_code(white), 1, "sdr white");
    assert_codes(&second, 700, 0, "pq grey");

    assert_eq!(first, third);
}

#[test]
fn downscaling_follows_the_linear_light_setting() {
    let stripes = |column: u32| {
        if column.is_multiple_of(2) {
            xrgb8888(0, 0, 0)
        } else {
            xrgb8888(255, 255, 255)
        }
    };
    let downscaled = |linear_light: bool| {
        let mut config = config(srgb(), BitDepth::Eight);

        config.video.resolution = Some(Resolution::new(SIZE.width / 2, SIZE.height));
        config.scaling.downscale.filter = rusplay_core::ScaleFilter::Bilinear;
        config.scaling.downscale.linear_light = linear_light;

        let mut pipeline = pipeline(config)?;

        Some(luma_row(&mut pipeline, &frame(*b"XR24", srgb(), stripes)))
    };

    let (Some(linear), Some(gamma)) = (downscaled(true), downscaled(false)) else {
        return;
    };
    let srgb_half = 1.055 * 0.5_f64.powf(1.0 / 2.4) - 0.055;

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let linear_code = (srgb_half * EIGHT_BIT_MAX).round() as u32;

    assert_codes(&linear[1..linear.len() - 1], linear_code, 1, "linear light");
    assert_codes(&gamma[1..gamma.len() - 1], 128, 1, "gamma light");
}

#[test]
fn a_poll_that_times_out_with_a_staged_fence_is_a_fence_timeout() {
    let timeout = Some(Duration::from_millis(600));

    let fenced = poll_failure(wgpu::PollError::Timeout, timeout);
    let unfenced = poll_failure(wgpu::PollError::Timeout, None);

    assert!(matches!(
        fenced,
        HostError::GpuFenceTimeout(waited) if Some(waited) == timeout
    ));
    assert!(is_fence_timeout(&fenced));
    assert!(matches!(unfenced, HostError::GpuPoll(_)));
}

#[test]
fn a_capture_wider_than_the_device_limit_is_an_error_not_an_abort() {
    let Ok(gpu) = Gpu::open() else {
        return;
    };
    let limit = gpu.device.limits().max_texture_dimension_2d;
    let mut pipeline = GpuPipeline::new(gpu, Config::default(), None);
    let mut oversized = frame(*b"XR24", srgb(), |_| 0);

    oversized.resolution = Resolution::new(limit + 1, 1);

    let result = pipeline.encode(&oversized, true);

    assert!(matches!(
        result,
        Err(HostError::Gpu(GpuFault::TextureTooLarge { width, limit: found, .. }))
            if width == limit + 1 && found == limit
    ));
}

#[test]
fn a_resize_changes_the_converted_size_and_configured_restores_it() {
    let Some(mut pipeline) = pipeline(config(srgb(), BitDepth::Eight)) else {
        return;
    };
    let grey = frame(*b"XR24", srgb(), |_| xrgb8888(128, 128, 128));
    let half = Resolution::new(SIZE.width / 2, SIZE.height / 2);

    let unchanged = pipeline.resize(StreamSize::Configured);
    let native = luma_row(&mut pipeline, &grey).len();
    let resized = pipeline.resize(StreamSize::Requested(half));
    let again = pipeline.resize(StreamSize::Requested(half));
    let scaled = luma_row(&mut pipeline, &grey);
    let restored = pipeline.resize(StreamSize::Configured);
    let back = luma_row(&mut pipeline, &grey).len();

    assert!(!unchanged);
    assert!(resized);
    assert!(!again);
    assert!(restored);
    assert_eq!(native, SIZE.width as usize);
    assert_eq!(scaled.len(), half.width as usize);

    assert_codes(&scaled, 128, 2, "scaled grey");

    assert_eq!(back, SIZE.width as usize);
}

#[test]
fn a_resize_past_the_device_limit_fails_the_next_frame_and_reverting_recovers() {
    let Some(mut pipeline) = pipeline(config(srgb(), BitDepth::Eight)) else {
        return;
    };
    let limit = pipeline.gpu.device.limits().max_texture_dimension_2d;
    let grey = frame(*b"XR24", srgb(), |_| xrgb8888(128, 128, 128));

    pipeline.resize(StreamSize::Requested(Resolution::new(limit + 2, 2)));

    let refused = pipeline.encode(&grey, true);

    pipeline.resize(StreamSize::Configured);

    assert!(matches!(
        refused,
        Err(HostError::Gpu(GpuFault::TextureTooLarge { .. }))
    ));
    assert_eq!(luma_row(&mut pipeline, &grey).len(), SIZE.width as usize);
}

#[test]
fn a_stream_resolution_past_the_device_limit_is_an_error_not_an_abort() {
    let Ok(gpu) = Gpu::open() else {
        return;
    };
    let limit = gpu.device.limits().max_texture_dimension_2d;
    let mut config = Config::default();

    config.video.resolution = Some(Resolution::new(1, limit + 1));

    let mut pipeline = GpuPipeline::new(gpu, config, None);

    let result = pipeline.encode(&frame(*b"XR24", srgb(), |_| 0), true);

    assert!(matches!(
        result,
        Err(HostError::Gpu(GpuFault::TextureTooLarge { height, .. })) if height == limit + 1
    ));
}

#[test]
fn a_gpu_error_raised_between_frames_ends_the_next_frame_with_it() {
    let Ok(gpu) = Gpu::open() else {
        return;
    };
    let side = gpu.device.limits().max_texture_dimension_2d + 1;
    let mut pipeline = GpuPipeline::new(gpu.clone(), Config::default(), None);

    drop(gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rusplay-test-oversized"),
        size: wgpu::Extent3d {
            width: side,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }));

    let repeated = pipeline.repeat(Timestamp::ZERO, false);
    let after = pipeline.encode(&frame(*b"XR24", srgb(), |_| 0), true);

    assert!(matches!(
        repeated,
        Err(HostError::Gpu(GpuFault::Validation(_)))
    ));
    assert!(!matches!(after, Err(HostError::Gpu(_))));
}

#[test]
fn a_conversion_the_handoff_refuses_falls_back_to_the_readback() {
    let mut config = config(srgb(), BitDepth::Eight);

    config.video.pixel_format.chroma =
        rusplay_config::ChromaChoice::pinned(ChromaSubsampling::Yuv420);
    config.video.encoder_gpu_handoff = false;

    let format = config.video.pixel_format;
    let grey = frame(*b"XR30", srgb(), |_| xrgb2101010(512, 512, 512));
    let Some(mut reference) = pipeline(config.clone()) else {
        return;
    };
    let mut pipeline = pipeline(config).unwrap();

    pipeline.handoff = HandoffState::Trying(Handoff {
        backend: rusplay_encode::Backend::X264,
        input: rusplay_encode::device::device_input(
            rusplay_encode::Backend::Nvenc,
            format.or_unnegotiated(),
        )
        .unwrap(),
    });

    let expected = luma_row(&mut reference, &grey);
    let row = luma_row(&mut pipeline, &grey);

    assert_eq!(row, expected);
    assert!(matches!(pipeline.handoff, HandoffState::Off));
    assert!(matches!(
        pipeline.conversion,
        Some(Conversion {
            target: Target::Readback(_),
            ..
        })
    ));
    assert_eq!(pipeline.take_notices().handoff_disabled, 1);
}

#[test]
fn the_place_pass_lays_displays_side_by_side_on_one_canvas() {
    let Some(mut pipeline) = pipeline(config(ColorSpace::default(), BitDepth::Eight)) else {
        return;
    };
    let black = || frame(*b"XR24", srgb(), |_| xrgb8888(0, 0, 0));
    let white = || frame(*b"XR24", srgb(), |_| xrgb8888(255, 255, 255));

    let black_code = luma_row(&mut pipeline, &black())[0];
    let white_code = luma_row(&mut pipeline, &white())[0];

    let row = composite_row(&mut pipeline, vec![black(), white()], vec![(0, 0), (16, 0)]);
    let swapped = composite_row(&mut pipeline, vec![black(), white()], vec![(16, 0), (0, 0)]);

    assert_eq!(row.len(), 32);

    assert_codes(&row[..16], black_code, 0, "left display");
    assert_codes(&row[16..], white_code, 0, "right display");
    assert_codes(&swapped[..16], white_code, 0, "white moved left");
    assert_codes(&swapped[16..], black_code, 0, "black moved right");
}

#[test]
fn the_canvas_outside_every_display_is_black() {
    let Some(mut pipeline) = pipeline(config(ColorSpace::default(), BitDepth::Eight)) else {
        return;
    };
    let white = || frame(*b"XR24", srgb(), |_| xrgb8888(255, 255, 255));
    let black_code = luma_row(&mut pipeline, &frame(*b"XR24", srgb(), |_| 0xff00_0000))[0];

    let white_code = luma_row(&mut pipeline, &white())[0];

    let row = composite_row(&mut pipeline, vec![white(), white()], vec![(0, 0), (16, 4)]);

    assert_codes(&row[..16], white_code, 0, "the upper display");
    assert_codes(&row[16..], black_code, 0, "the gap above the lower display");
}
