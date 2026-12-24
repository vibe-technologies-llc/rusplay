use std::os::fd::{AsFd, OwnedFd};

use rusplay_core::{
    BitDepth, ChromaSubsampling, ColorPrimaries, ColorRange, HdrLevels, MatrixCoefficients,
    PixelFormat, Resolution, ScaleFilter, TransferFunction,
};

use super::*;
use crate::{
    ChromaSiting, ColorConverter, ColorLut, ColorLutSettings, ColorMapSettings, ColorVolume,
    ConvertSettings, DEFAULT_LUT_SIZE, DEFAULT_ROW_ALIGNMENT, DebandSettings, FrameLayout,
    InputLight, LineariseSettings, Lineariser, OutputLight, PlaneLayout, RgbConvertSettings,
    RgbConverter, ScalePipelines, YuvFrame, hardware,
    testing::{self, Gpu, Image, RGBA16F_TOLERANCE},
    udmabuf::PAGE_BYTES,
};

const DRM_FORMAT_MOD_LINEAR: u64 = 0;
const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
const RGB_STRIDE: u64 = 256;
const RGB_TEXEL_BYTES: u32 = 4;

fn udmabuf(bytes: &[u8]) -> Option<OwnedFd> {
    crate::udmabuf::create(bytes)
}

struct Fixture {
    gpu: &'static Gpu,
    importer: DmaBufImporter,
}

fn fixture() -> Option<Fixture> {
    let gpu = testing::gpu()?;
    let importer = hardware::require(DmaBufImporter::new(&gpu.device).ok(), "dma-buf import")?;

    hardware::require(udmabuf(&[0]), "udmabuf")?;

    Some(Fixture { gpu, importer })
}

fn single_plane(fd: &OwnedFd, fourcc: u32, size: (u32, u32), stride: u64) -> DmaBuf<'_> {
    DmaBuf {
        fourcc,
        modifier: DRM_FORMAT_MOD_LINEAR,
        width: size.0,
        height: size.1,
        planes: vec![DmaBufPlane {
            fd: fd.as_fd(),
            offset: 0,
            stride,
        }],
    }
}

fn rgb_bytes(size: (u32, u32), seed: u32) -> Vec<u8> {
    let stride = u32::try_from(RGB_STRIDE).unwrap();

    (0..size.1)
        .flat_map(|y| {
            (0..stride).map(move |x| {
                let mixed = x
                    .wrapping_mul(0x9E37_79B1)
                    .wrapping_add(y.wrapping_mul(0x85EB_CA77))
                    .wrapping_add(seed);
                (mixed >> 13).to_le_bytes()[0]
            })
        })
        .collect()
}

#[test]
fn rgb_formats_import_without_conversion() {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let size = (37, 23);
    let tight_row = (size.0 * RGB_TEXEL_BYTES) as usize;

    for format in [
        DmaBufFormat::Xrgb8888,
        DmaBufFormat::Abgr8888,
        DmaBufFormat::Abgr2101010,
    ] {
        let bytes = rgb_bytes(size, format.fourcc());
        let fd = udmabuf(&bytes).unwrap();

        let texture = fixture
            .importer
            .import(&single_plane(&fd, format.fourcc(), size, RGB_STRIDE))
            .unwrap();
        let read = testing::download_raw(fixture.gpu, texture.texture(0).unwrap(), RGB_TEXEL_BYTES);
        let expected: Vec<u8> = bytes
            .chunks_exact(usize::try_from(RGB_STRIDE).unwrap())
            .flat_map(|row| &row[..tight_row])
            .copied()
            .collect();

        assert_eq!(texture.format(), format);
        assert_eq!(texture.plane_count(), 1);
        assert_eq!(read, expected, "{format:?}");
        assert_eq!(
            texture.linear_view().is_some(),
            format != DmaBufFormat::Abgr2101010,
            "{format:?}"
        );
    }
}

fn drm_rgb(format: DmaBufFormat, word: u32) -> Option<[f32; 3]> {
    let ten = |shift: u32| f32::from(u16::try_from((word >> shift) & 1023).unwrap()) / 1023.0;
    let eight = |shift: u32| f32::from(u8::try_from((word >> shift) & 255).unwrap()) / 255.0;

    Some(match format {
        DmaBufFormat::Xrgb8888 | DmaBufFormat::Argb8888 => [eight(16), eight(8), eight(0)],
        DmaBufFormat::Xbgr8888 | DmaBufFormat::Abgr8888 => [eight(0), eight(8), eight(16)],
        DmaBufFormat::Bgrx8888 => [eight(8), eight(16), eight(24)],
        DmaBufFormat::Rgbx8888 => [eight(24), eight(16), eight(8)],
        DmaBufFormat::Xrgb2101010 | DmaBufFormat::Argb2101010 => [ten(20), ten(10), ten(0)],
        DmaBufFormat::Xbgr2101010 | DmaBufFormat::Abgr2101010 => [ten(0), ten(10), ten(20)],
        DmaBufFormat::Rgbx1010102 => [ten(22), ten(12), ten(2)],
        DmaBufFormat::Bgrx1010102 => [ten(2), ten(12), ten(22)],
        DmaBufFormat::Xbgr16161616
        | DmaBufFormat::Abgr16161616f
        | DmaBufFormat::Nv12
        | DmaBufFormat::P010 => return None,
    })
}

#[test]
fn every_rgb_format_reads_back_in_drm_channel_order() {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let pipelines = ScalePipelines::new(&fixture.gpu.device);
    let size = (37, 23);

    for format in DmaBufFormat::ALL {
        let Some(channels) = format.channels() else {
            continue;
        };

        if matches!(
            format,
            DmaBufFormat::Xbgr16161616 | DmaBufFormat::Abgr16161616f
        ) {
            continue;
        }

        let bytes = rgb_bytes(size, format.fourcc());
        let fd = udmabuf(&bytes).unwrap();
        let texture = fixture
            .importer
            .import(&single_plane(&fd, format.fourcc(), size, RGB_STRIDE))
            .unwrap();
        let mut lineariser = Lineariser::new(
            &pipelines,
            &fixture.gpu.device,
            LineariseSettings::encoded(channels),
        )
        .unwrap();
        let target = testing::storage_target(fixture.gpu, size.0, size.1);

        testing::submit(fixture.gpu, |encoder| {
            lineariser
                .encode(
                    &fixture.gpu.device,
                    encoder,
                    texture.view(0).unwrap(),
                    &testing::view(&target),
                )
                .unwrap();
        });

        let read = testing::download(fixture.gpu, &target);

        assert_eq!(texture.channels(), Some(channels));

        for (index, texel) in read.pixels.iter().enumerate() {
            let (x, y) = (index % size.0 as usize, index / size.0 as usize);

            let at = y * usize::try_from(RGB_STRIDE).unwrap() + x * RGB_TEXEL_BYTES as usize;
            let word = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            let want = drm_rgb(format, word).unwrap();

            for (got, want) in texel.iter().zip(want) {
                assert!(
                    (got - want).abs() <= RGBA16F_TOLERANCE / 2.0,
                    "{format:?} at {x},{y}: {texel:?} for {word:#010x}"
                );
            }

            if channels.opaque {
                assert!((texel[3] - 1.0).abs() < f32::EPSILON, "{format:?}");
            }
        }
    }
}

fn assert_sixteen_bit_import(
    format: DmaBufFormat,
    channels: SourceChannels,
    texel: impl Fn(u32, u32) -> [[u8; 2]; 4],
) {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let size = (19, 7);
    let tight_row = usize::try_from(size.0).unwrap() * 8;

    let tight: Vec<u8> = (0..size.1)
        .flat_map(|y| (0..size.0).map(move |x| (x, y)))
        .flat_map(|(x, y)| texel(x, y))
        .flatten()
        .collect();
    let padded: Vec<u8> = tight
        .chunks_exact(tight_row)
        .flat_map(|row| {
            let mut row = row.to_vec();

            row.resize(usize::try_from(RGB_STRIDE).unwrap(), 0);
            row
        })
        .collect();
    let fd = udmabuf(&padded).unwrap();

    let texture = fixture
        .importer
        .import(&single_plane(&fd, format.fourcc(), size, RGB_STRIDE))
        .unwrap();
    let read = testing::download_raw(fixture.gpu, texture.texture(0).unwrap(), 8);

    assert_eq!(texture.format(), format);
    assert_eq!(texture.channels(), Some(channels));
    assert!(texture.linear_view().is_none());
    assert_eq!(read, tight);
}

#[test]
fn sixteen_bit_unorm_buffers_keep_every_code() {
    assert_sixteen_bit_import(DmaBufFormat::Xbgr16161616, SourceChannels::RGBX, |x, y| {
        let column = u16::try_from(x).unwrap();
        let row = u16::try_from(y).unwrap();

        [column * 3449, row * 9362, 65535 - column * row, 1].map(u16::to_le_bytes)
    });
}

#[test]
fn half_float_buffers_import_as_rgba16_float() {
    assert_sixteen_bit_import(DmaBufFormat::Abgr16161616f, SourceChannels::RGBA, |x, y| {
        [
            f32::from(u16::try_from(x).unwrap()) * 0.37 - 1.5,
            f32::from(u16::try_from(y).unwrap()) * 1.75,
            12.5 - f32::from(u16::try_from(x + y).unwrap()) * 0.5,
            1.0,
        ]
        .map(|value| half::f16::from_f32(value).to_le_bytes())
    });
}

fn yuv_settings(size: (u32, u32), depth: BitDepth) -> RgbConvertSettings {
    RgbConvertSettings {
        resolution: Resolution::new(size.0, size.1),
        format: PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth,
        },
        layout: PlaneLayout::SemiPlanar,
        matrix: MatrixCoefficients::Bt709,
        range: ColorRange::Limited,
        transfer: TransferFunction::Srgb,
        output: OutputLight::Linear,
        chroma_filter: ScaleFilter::Lanczos3,
        chroma_siting: ChromaSiting::Left,
        chroma_antiringing: 0.0,
        chroma_from_luma: false,
        deband: None,
        row_alignment: DEFAULT_ROW_ALIGNMENT,
    }
}

fn encode_yuv(gpu: &Gpu, pipelines: &ScalePipelines, settings: &RgbConvertSettings) -> Vec<u8> {
    let (width, height) = (settings.resolution.width, settings.resolution.height);

    let image = Image::pattern(width, height, 11);

    let mut converter = ColorConverter::new(
        pipelines,
        &gpu.device,
        ConvertSettings {
            resolution: settings.resolution,
            format: settings.format,
            layout: settings.layout,
            matrix: settings.matrix,
            range: settings.range,
            transfer: settings.transfer,
            hdr: HdrLevels::default(),
            input: InputLight::Linear,
            chroma_filter: ScaleFilter::Hermite,
            chroma_siting: settings.chroma_siting,
            row_alignment: settings.row_alignment,
            extent_alignment: 1,
        },
    )
    .unwrap();

    let frame = converter.create_frame(&gpu.device);
    let source = testing::upload(gpu, &image);

    testing::submit(gpu, |encoder| {
        converter
            .encode(&gpu.device, encoder, &testing::view(&source), &frame)
            .unwrap();
    });
    testing::download_buffer(gpu, frame.buffer())
}

fn semi_planar<'a>(fd: &'a OwnedFd, format: DmaBufFormat, layout: &FrameLayout) -> DmaBuf<'a> {
    let luma = layout.planes[0];
    let chroma = layout.planes[1];

    DmaBuf {
        fourcc: format.fourcc(),
        modifier: DRM_FORMAT_MOD_LINEAR,
        width: luma.width,
        height: luma.height,
        planes: [luma, chroma]
            .iter()
            .map(|plane| DmaBufPlane {
                fd: fd.as_fd(),
                offset: plane.offset,
                stride: u64::from(plane.stride),
            })
            .collect(),
    }
}

#[test]
fn semi_planar_dmabufs_unpack_like_the_upload_buffer() {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let gpu = fixture.gpu;
    let pipelines = ScalePipelines::new(&gpu.device);

    for (format, depth) in [
        (DmaBufFormat::Nv12, BitDepth::Eight),
        (DmaBufFormat::P010, BitDepth::Ten),
    ] {
        let deband = DebandSettings {
            iterations: 2,
            radius: 16,
            threshold: 2.0,
            chroma_threshold: 2.0,
            limit: 0.5,
        };

        for ((size, deband), chroma_from_luma) in [
            ((64, 36), None),
            ((37, 23), None),
            ((64, 36), Some(deband)),
            ((37, 23), Some(deband)),
        ]
        .into_iter()
        .flat_map(|case| [false, true].map(|guided| (case, guided)))
        {
            let settings = RgbConvertSettings {
                chroma_from_luma,
                deband,
                ..yuv_settings(size, depth)
            };
            let mut converter = RgbConverter::new(&pipelines, &gpu.device, settings).unwrap();
            let bytes = encode_yuv(gpu, &pipelines, &settings);
            let fd = udmabuf(&bytes).unwrap();
            let upload = converter.create_frame(&gpu.device);
            let from_buffer = testing::storage_target(gpu, size.0, size.1);
            let from_planes = testing::storage_target(gpu, size.0, size.1);

            let texture = fixture
                .importer
                .import(&semi_planar(&fd, format, converter.layout()))
                .unwrap();

            gpu.queue.write_buffer(upload.buffer(), 0, &bytes);
            testing::submit(gpu, |encoder| {
                converter
                    .encode(&gpu.device, encoder, &upload, &testing::view(&from_buffer))
                    .unwrap();
                converter
                    .encode_planes(&gpu.device, encoder, &texture, &testing::view(&from_planes))
                    .unwrap();
            });

            let expected = testing::download(gpu, &from_buffer);
            let actual = testing::download(gpu, &from_planes);
            let (lut_expected, lut_actual) =
                unpack_through_lut(gpu, &pipelines, settings, (&upload, &texture));

            assert_eq!(texture.plane_count(), 2);
            assert_eq!(
                actual.max_difference(&expected),
                0.0,
                "{format:?} {size:?} {deband:?} {chroma_from_luma}"
            );
            assert_eq!(
                lut_actual.max_difference(&lut_expected),
                0.0,
                "{format:?} {size:?} {deband:?} {chroma_from_luma} through a lut"
            );
        }
    }
}

#[test]
fn preserved_semi_planar_planes_unpack_like_the_upload_buffer() {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let gpu = fixture.gpu;
    let pipelines = ScalePipelines::new(&gpu.device);

    for (format, depth) in [
        (DmaBufFormat::Nv12, BitDepth::Eight),
        (DmaBufFormat::P010, BitDepth::Ten),
    ] {
        for size in [(64, 36), (37, 23)] {
            let settings = yuv_settings(size, depth);
            let mut converter = RgbConverter::new(&pipelines, &gpu.device, settings).unwrap();
            let bytes = encode_yuv(gpu, &pipelines, &settings);
            let fd = udmabuf(&bytes).unwrap();
            let upload = converter.create_frame(&gpu.device);
            let from_buffer = testing::storage_target(gpu, size.0, size.1);
            let from_planes = testing::storage_target(gpu, size.0, size.1);

            let texture = fixture
                .importer
                .import_external(&semi_planar(&fd, format, converter.layout()))
                .unwrap();

            assert!(texture.preserved());
            assert!(
                texture
                    .texture(0)
                    .unwrap()
                    .usage()
                    .contains(wgpu::TextureUsages::COPY_SRC)
            );
            assert!(
                texture
                    .texture(1)
                    .unwrap()
                    .usage()
                    .contains(wgpu::TextureUsages::COPY_SRC)
            );

            gpu.queue.write_buffer(upload.buffer(), 0, &bytes);

            let mut encoder = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

            converter
                .encode(
                    &gpu.device,
                    &mut encoder,
                    &upload,
                    &testing::view(&from_buffer),
                )
                .unwrap();
            converter
                .encode_planes(
                    &gpu.device,
                    &mut encoder,
                    &texture,
                    &testing::view(&from_planes),
                )
                .unwrap();

            let acquire = texture.acquire(&gpu.device).unwrap();
            let release = texture.release(&gpu.device, &mut encoder).unwrap();

            gpu.queue
                .submit(acquire.into_iter().chain([encoder.finish()]).chain(release));

            let expected = testing::download(gpu, &from_buffer);
            let actual = testing::download(gpu, &from_planes);

            assert_eq!(actual.max_difference(&expected), 0.0, "{format:?} {size:?}");
        }
    }
}

fn unpack_through_lut(
    gpu: &Gpu,
    pipelines: &ScalePipelines,
    settings: RgbConvertSettings,
    (upload, texture): (&YuvFrame, &DmaBufTexture),
) -> (Image, Image) {
    let encoded = RgbConvertSettings {
        transfer: TransferFunction::Pq,
        output: OutputLight::Encoded,
        ..settings
    };
    let mut converter = RgbConverter::new(pipelines, &gpu.device, encoded).unwrap();
    let mut lut = ColorLut::new(
        pipelines,
        &gpu.device,
        ColorLutSettings {
            transfer: TransferFunction::Pq,
            hdr: HdrLevels::default(),
            matrix: settings.matrix,
            map: Some(ColorMapSettings {
                source: ColorVolume {
                    primaries: ColorPrimaries::Bt2020,
                    transfer: TransferFunction::Pq,
                    peak_nits: 1000.0,
                    ..ColorVolume::srgb_display()
                },
                ..ColorMapSettings::default()
            }),
            size: DEFAULT_LUT_SIZE,
        },
    )
    .unwrap();
    let (width, height) = (settings.resolution.width, settings.resolution.height);

    let from_buffer = testing::storage_target(gpu, width, height);
    let from_planes = testing::storage_target(gpu, width, height);

    testing::submit(gpu, |encoder| {
        converter
            .encode_with_lut(
                &gpu.device,
                encoder,
                upload,
                &mut lut,
                &testing::view(&from_buffer),
            )
            .unwrap();
        converter
            .encode_planes_with_lut(
                &gpu.device,
                encoder,
                texture,
                &mut lut,
                &testing::view(&from_planes),
            )
            .unwrap();
    });
    (
        testing::download(gpu, &from_buffer),
        testing::download(gpu, &from_planes),
    )
}

#[test]
fn repeated_imports_reuse_the_texture() {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let size = (16, 8);
    let fd = udmabuf(&rgb_bytes(size, 3)).unwrap();
    let fourcc = DmaBufFormat::Xrgb8888.fourcc();

    let first = fixture
        .importer
        .import(&single_plane(&fd, fourcc, size, RGB_STRIDE))
        .unwrap();
    let again = fixture
        .importer
        .import(&single_plane(&fd, fourcc, size, RGB_STRIDE))
        .unwrap();
    let narrower = fixture
        .importer
        .import(&single_plane(&fd, fourcc, (8, 8), RGB_STRIDE))
        .unwrap();

    assert_eq!(first.view(0), again.view(0));
    assert_ne!(first.view(0), narrower.view(0));
}

#[test]
fn importable_modifiers_include_linear() {
    let Some(fixture) = fixture() else {
        return;
    };

    for format in DmaBufFormat::ALL {
        let modifiers = fixture.importer.modifiers(format);

        assert!(modifiers.contains(&DRM_FORMAT_MOD_LINEAR), "{format:?}");
        assert!(!modifiers.contains(&DRM_FORMAT_MOD_INVALID), "{format:?}");
    }
}

#[test]
fn malformed_dmabufs_are_rejected() {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let size = (16, 8);
    let fd = udmabuf(&rgb_bytes(size, 5)).unwrap();
    let xrgb = DmaBufFormat::Xrgb8888.fourcc();
    let nv12 = DmaBufFormat::Nv12.fourcc();
    let yuyv = u32::from_le_bytes(*b"YUYV");

    let unknown = fixture
        .importer
        .import(&single_plane(&fd, yuyv, size, RGB_STRIDE));
    let implicit = fixture.importer.import(&DmaBuf {
        modifier: DRM_FORMAT_MOD_INVALID,
        ..single_plane(&fd, xrgb, size, RGB_STRIDE)
    });
    let one_plane_nv12 = fixture
        .importer
        .import(&single_plane(&fd, nv12, size, RGB_STRIDE));
    let mut past_end = single_plane(&fd, xrgb, size, RGB_STRIDE);

    past_end.planes[0].offset = PAGE_BYTES as u64;

    let past_end = fixture.importer.import(&past_end);

    assert_eq!(
        unknown.unwrap_err(),
        ScaleError::DmaBufFormatUnsupported(yuyv)
    );
    assert_eq!(
        implicit.unwrap_err(),
        ScaleError::DmaBufModifierUnsupported {
            fourcc: xrgb,
            modifier: DRM_FORMAT_MOD_INVALID,
        }
    );
    assert_eq!(
        one_plane_nv12.unwrap_err(),
        ScaleError::DmaBufPlaneCount {
            fourcc: nv12,
            modifier: DRM_FORMAT_MOD_LINEAR,
            expected: 2,
            found: 1,
        }
    );
    assert_eq!(
        past_end.unwrap_err(),
        ScaleError::DmaBufPlaneOutOfBounds {
            plane: 0,
            offset: PAGE_BYTES as u64,
            size: PAGE_BYTES as u64,
        }
    );
}

#[test]
fn converters_refuse_planes_of_another_format() {
    let Some(mut fixture) = fixture() else {
        return;
    };
    let gpu = fixture.gpu;
    let pipelines = ScalePipelines::new(&gpu.device);
    let size = (32, 16);
    let ten_bit = yuv_settings(size, BitDepth::Ten);

    let layout = RgbConverter::new(&pipelines, &gpu.device, yuv_settings(size, BitDepth::Eight))
        .unwrap()
        .layout()
        .clone();
    let fd = udmabuf(&vec![0; usize::try_from(layout.size).unwrap()]).unwrap();
    let target = testing::storage_target(gpu, size.0, size.1);

    let texture = fixture
        .importer
        .import(&semi_planar(&fd, DmaBufFormat::Nv12, &layout))
        .unwrap();
    let mut converter = RgbConverter::new(&pipelines, &gpu.device, ten_bit).unwrap();
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    let result =
        converter.encode_planes(&gpu.device, &mut encoder, &texture, &testing::view(&target));

    assert_eq!(
        result,
        Err(ScaleError::DmaBufFormatMismatch {
            fourcc: DmaBufFormat::Nv12.fourcc(),
            format: ten_bit.format,
            layout: PlaneLayout::SemiPlanar,
        })
    );
}

#[test]
fn import_support_matches_what_the_importer_accepts() {
    if testing::gpu().is_none() {
        return;
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..wgpu::RequestAdapterOptions::default()
    }))
    .unwrap();
    let (plain, _queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();

    let importer = DmaBufImporter::new(&plain);

    assert_eq!(importer.is_ok(), supports_dmabuf_import(&plain));

    if let Err(error) = importer {
        assert_eq!(error, ScaleError::DmaBufImportUnavailable);
    }
}

#[test]
fn an_unfenced_dmabuf_is_ready_to_read() {
    let Some(fd) = udmabuf(&[0; 64]) else {
        return;
    };

    let fence = wait_for_writes(fd.as_fd(), std::time::Duration::ZERO).unwrap();

    assert_eq!(fence, WriteFence::Signalled);
}

#[test]
fn a_fence_that_never_signals_times_out() {
    let (unready, _peer) = std::os::unix::net::UnixStream::pair().unwrap();

    let fence = wait_for_writes(unready.as_fd(), std::time::Duration::from_millis(5)).unwrap();

    assert_eq!(fence, WriteFence::TimedOut);
}

struct FenceFixture {
    gpu: &'static Gpu,
    importer: DmaBufImporter,
    waiter: GpuFenceWaiter,
}

fn fence_gpu() -> Option<&'static Gpu> {
    static GPU: std::sync::OnceLock<Option<Gpu>> = std::sync::OnceLock::new();

    GPU.get_or_init(|| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..wgpu::RequestAdapterOptions::default()
        }))
        .ok()?;
        let (device, queue) =
            pollster::block_on(request_fence_wait_device(&adapter, "rusplay-test-fence")).ok()?;

        Some(Gpu { device, queue })
    })
    .as_ref()
}

fn fence_fixture() -> Option<FenceFixture> {
    let gpu = fence_gpu()?;

    udmabuf(&[0])?;

    Some(FenceFixture {
        gpu,
        importer: DmaBufImporter::new(&gpu.device).ok()?,
        waiter: GpuFenceWaiter::new(&gpu.device).ok()?,
    })
}

fn read_through_lineariser(
    fixture: &FenceFixture,
    pipelines: &ScalePipelines,
    texture: &DmaBufTexture,
    fence: &mut dyn FnMut(),
) -> Image {
    let gpu = fixture.gpu;
    let channels = texture.channels().unwrap();

    let mut lineariser =
        Lineariser::new(pipelines, &gpu.device, LineariseSettings::encoded(channels)).unwrap();
    let (width, height) = (texture.resolution().width, texture.resolution().height);

    let target = testing::storage_target(gpu, width, height);

    fence();
    testing::submit(gpu, |encoder| {
        lineariser
            .encode(
                &gpu.device,
                encoder,
                texture.view(0).unwrap(),
                &testing::view(&target),
            )
            .unwrap();
    });

    testing::download(gpu, &target)
}

#[test]
fn the_fence_wait_device_opens_with_semaphore_import() {
    let Some(gpu) = fence_gpu() else {
        return;
    };

    let waiter = GpuFenceWaiter::new(&gpu.device);

    assert!(waiter.is_ok());
    assert_eq!(
        GpuFenceWaiter::new(&testing::gpu().unwrap().device).unwrap_err(),
        ScaleError::GpuFenceWaitUnavailable
    );
}

#[test]
fn waiting_on_the_gpu_reads_the_same_pixels_as_waiting_on_the_cpu() {
    let Some(mut fixture) = fence_fixture() else {
        return;
    };
    let pipelines = ScalePipelines::new(&fixture.gpu.device);
    let size = (37, 23);

    for format in [DmaBufFormat::Xrgb8888, DmaBufFormat::Abgr2101010] {
        let fd = udmabuf(&rgb_bytes(size, format.fourcc())).unwrap();
        let texture = fixture
            .importer
            .import(&single_plane(&fd, format.fourcc(), size, RGB_STRIDE))
            .unwrap();

        let cpu_waited = read_through_lineariser(&fixture, &pipelines, &texture, &mut || {
            wait_for_writes(fd.as_fd(), std::time::Duration::from_millis(100)).unwrap();
        });
        let mut staged = None;

        let gpu_waited = read_through_lineariser(&fixture, &pipelines, &texture, &mut || {
            staged = Some(
                fixture
                    .waiter
                    .stage(&fixture.gpu.queue, fd.as_fd())
                    .unwrap(),
            );
        });

        drop(staged);

        assert_eq!(gpu_waited.max_difference(&cpu_waited), 0.0, "{format:?}");
    }
}

#[test]
fn staged_semaphores_are_destroyed_once_their_submission_completes() {
    let Some(mut fixture) = fence_fixture() else {
        return;
    };
    let pipelines = ScalePipelines::new(&fixture.gpu.device);
    let size = (16, 8);
    let fd = udmabuf(&rgb_bytes(size, 9)).unwrap();
    let fourcc = DmaBufFormat::Xrgb8888.fourcc();

    let texture = fixture
        .importer
        .import(&single_plane(&fd, fourcc, size, RGB_STRIDE))
        .unwrap();
    let mut peak = 0;

    for _ in 0..300 {
        let mut staged = None;

        read_through_lineariser(&fixture, &pipelines, &texture, &mut || {
            staged = Some(
                fixture
                    .waiter
                    .stage(&fixture.gpu.queue, fd.as_fd())
                    .unwrap(),
            );
        });
        drop(staged);
        peak = peak.max(fixture.waiter.live_semaphores());
    }

    fixture
        .gpu
        .device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();

    assert!(peak <= 2, "{peak} semaphores alive at once");
    assert_eq!(fixture.waiter.live_semaphores(), 0);
}

#[test]
fn a_staged_wait_that_is_never_submitted_leaves_the_queue_clean() {
    let Some(fixture) = fence_fixture() else {
        return;
    };
    let fd = udmabuf(&[0]).unwrap();

    let staged = fixture
        .waiter
        .stage(&fixture.gpu.queue, fd.as_fd())
        .unwrap();

    assert_eq!(fixture.waiter.live_semaphores(), 1);

    drop(staged);

    assert_eq!(fixture.waiter.live_semaphores(), 0);
}
