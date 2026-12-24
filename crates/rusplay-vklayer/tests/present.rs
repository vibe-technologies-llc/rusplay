#![cfg(target_os = "linux")]

#[path = "../src/hardware.rs"]
mod hardware;
mod vulkan;

use std::{
    ffi::OsStr,
    os::fd::AsFd,
    sync::mpsc,
    time::{Duration, Instant},
};

use ash::{ext, vk};
use rusplay_capture::{
    DrmFourcc, FormatModifiers, Frame, FrameBuffer, GameCapture, GameOptions, GameSocketAddress,
    PassThroughColor,
};
use rusplay_core::{ColorPrimaries, HdrLevels, Resolution, TransferFunction};
use rusplay_scale::{DmaBuf, DmaBufFormat, DmaBufImporter, DmaBufPlane};
use vulkan::{Missing, Presenter, layer_library, load_layer};

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: 96,
    height: 64,
};
const FIRST_FRAME_DEADLINE: Duration = Duration::from_secs(10);
const MAGENTA: [f32; 4] = [1.0, 0.0, 1.0, 1.0];
const MAGENTA_EIGHT_BIT: [u8; 4] = [255, 0, 255, 255];
const MAGENTA_TEN_BIT: [u8; 4] = 0xFFF0_03FFu32.to_le_bytes();
const MAGENTA_SIXTEEN_BIT: [u8; 8] = [0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];
const MAGENTA_HALF_FLOAT: [u8; 8] = [0x00, 0x3C, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x3C];

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn open_gpu() -> Option<Gpu> {
    pollster::block_on(async {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..wgpu::RequestAdapterOptions::default()
            })
            .await
            .ok()
            .filter(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu)?;
        let (device, queue) = adapter
            .request_device(&rusplay_scale::device_descriptor(&adapter))
            .await
            .ok()?;

        Some(Gpu { device, queue })
    })
}

fn read_first_texel(
    gpu: &Gpu,
    importer: &mut DmaBufImporter,
    frame: &Frame,
    texel_len: usize,
) -> Vec<u8> {
    let FrameBuffer::DmaBuf {
        fd,
        modifier,
        planes,
        ..
    } = &frame.buffer
    else {
        panic!("the game frame is not a dma-buf");
    };

    let texture = importer
        .import(&DmaBuf {
            fourcc: frame.format.0,
            modifier: *modifier,
            width: frame.resolution.width,
            height: frame.resolution.height,
            planes: planes
                .iter()
                .map(|plane| DmaBufPlane {
                    fd: fd.as_fd(),
                    offset: u64::from(plane.offset),
                    stride: u64::from(plane.stride),
                })
                .collect(),
        })
        .unwrap();
    let texture = texture.texture(0).unwrap();
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rusplay-vklayer-test-readback"),
        size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut commands = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    commands.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([commands.finish()]);

    let (mapped, done) = mpsc::channel();

    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            mapped.send(result).unwrap();
        });
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    done.recv().unwrap().unwrap();

    let texel = readback.slice(..).get_mapped_range().unwrap()[..texel_len].to_vec();

    readback.unmap();
    texel
}

fn open_headless(wanted: vk::SurfaceFormatKHR) -> Result<Presenter, Missing> {
    unsafe {
        Presenter::open(
            ext::headless_surface::NAME,
            |entry, instance| {
                ext::headless_surface::Instance::new(entry, instance)
                    .create_headless_surface(&vk::HeadlessSurfaceCreateInfoEXT::default(), None)
            },
            wanted,
            EXTENT,
        )
    }
}

fn present_until_captured(
    presenter: &Presenter,
    capture: &mut GameCapture,
    color: [f32; 4],
) -> Frame {
    let started = Instant::now();

    loop {
        unsafe { presenter.present(color) };

        if let Some(game) = capture
            .next_frame_timeout(Duration::from_millis(20))
            .unwrap()
        {
            assert_eq!(game.output, None);

            return game.frame;
        }

        assert!(
            started.elapsed() < FIRST_FRAME_DEADLINE,
            "no frame reached the host in {FIRST_FRAME_DEADLINE:?}"
        );
    }
}

struct Case {
    surface: vk::SurfaceFormatKHR,
    dmabuf: DmaBufFormat,
    texel: &'static [u8],
    primaries: ColorPrimaries,
    transfer: TransferFunction,
}

fn capture_case(case: &Case) {
    let Some(library) = layer_library() else {
        hardware::missing("the built layer library");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let socket = format!("@rusplay-vklayer-test-{}", std::process::id());

    load_layer(directory.path(), &library, &socket);

    let Some(gpu) = hardware::require(open_gpu(), "a wgpu adapter and device") else {
        return;
    };
    let Some(mut importer) =
        hardware::require(DmaBufImporter::new(&gpu.device).ok(), "dma-buf import")
    else {
        return;
    };
    let fourcc = DrmFourcc(case.dmabuf.fourcc());
    let modifiers = importer.modifiers(case.dmabuf);

    let mut capture = GameCapture::listen(GameOptions {
        socket: GameSocketAddress::from_setting(OsStr::new(&socket)),
        hdr: HdrLevels::default(),
        fence_timeout: Duration::from_secs(1),
        formats: vec![FormatModifiers::new(fourcc, modifiers.clone())],
        pass_through: PassThroughColor::Wine,
    })
    .unwrap();

    let presenter = match open_headless(case.surface) {
        Ok(presenter) => presenter,

        Err(Missing::Device) => {
            hardware::missing("a Vulkan GPU with a headless surface");
            return;
        }

        Err(Missing::Format) => {
            hardware::unsupported(format!(
                "the headless surface does not offer {:?} in {:?}",
                case.surface.format, case.surface.color_space
            ));
            return;
        }
    };

    let frame = present_until_captured(&presenter, &mut capture, MAGENTA);
    let texel = read_first_texel(&gpu, &mut importer, &frame, case.texel.len());

    let FrameBuffer::DmaBuf {
        modifier, planes, ..
    } = &frame.buffer
    else {
        panic!("the game frame is not a dma-buf");
    };

    assert_eq!(frame.format, fourcc);
    assert_eq!(
        frame.resolution,
        Resolution::new(EXTENT.width, EXTENT.height)
    );
    assert!(modifiers.contains(modifier));
    assert_eq!(frame.color.primaries, case.primaries);
    assert_eq!(frame.color.transfer, case.transfer);
    assert!(planes[0].stride >= EXTENT.width * 4);
    assert_eq!(texel, case.texel);
    assert_eq!(capture.stats().connections(), 1);
}

#[test]
fn an_eight_bit_srgb_swapchain_reaches_the_host_as_a_dma_buf() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::B8G8R8A8_UNORM,
            color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
        },
        dmabuf: DmaBufFormat::Xrgb8888,
        texel: &MAGENTA_EIGHT_BIT,
        primaries: ColorPrimaries::Bt709,
        transfer: TransferFunction::Srgb,
    });
}

#[test]
fn a_ten_bit_srgb_swapchain_keeps_its_ten_bits() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::A2B10G10R10_UNORM_PACK32,
            color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
        },
        dmabuf: DmaBufFormat::Xbgr2101010,
        texel: &MAGENTA_TEN_BIT,
        primaries: ColorPrimaries::Bt709,
        transfer: TransferFunction::Srgb,
    });
}

#[test]
fn an_hdr10_swapchain_arrives_as_bt2020_pq() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::A2B10G10R10_UNORM_PACK32,
            color_space: vk::ColorSpaceKHR::HDR10_ST2084_EXT,
        },
        dmabuf: DmaBufFormat::Xbgr2101010,
        texel: &MAGENTA_TEN_BIT,
        primaries: ColorPrimaries::Bt2020,
        transfer: TransferFunction::Pq,
    });
}

#[test]
fn an_scrgb_swapchain_arrives_as_half_float() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::R16G16B16A16_SFLOAT,
            color_space: vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT,
        },
        dmabuf: DmaBufFormat::Abgr16161616f,
        texel: &MAGENTA_HALF_FLOAT,
        primaries: ColorPrimaries::Bt2020,
        transfer: TransferFunction::Pq,
    });
}

#[test]
fn a_sixteen_bit_unorm_swapchain_keeps_its_sixteen_bits() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::R16G16B16A16_UNORM,
            color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
        },
        dmabuf: DmaBufFormat::Xbgr16161616,
        texel: &MAGENTA_SIXTEEN_BIT,
        primaries: ColorPrimaries::Bt709,
        transfer: TransferFunction::Srgb,
    });
}

#[test]
fn a_linear_bt709_swapchain_arrives_as_linear_half_float() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::R16G16B16A16_SFLOAT,
            color_space: vk::ColorSpaceKHR::BT709_LINEAR_EXT,
        },
        dmabuf: DmaBufFormat::Abgr16161616f,
        texel: &MAGENTA_HALF_FLOAT,
        primaries: ColorPrimaries::Bt709,
        transfer: TransferFunction::Linear,
    });
}

#[test]
fn a_linear_bt2020_swapchain_arrives_as_linear_sixteen_bit_unorm() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::R16G16B16A16_UNORM,
            color_space: vk::ColorSpaceKHR::BT2020_LINEAR_EXT,
        },
        dmabuf: DmaBufFormat::Xbgr16161616,
        texel: &MAGENTA_SIXTEEN_BIT,
        primaries: ColorPrimaries::Bt2020,
        transfer: TransferFunction::Linear,
    });
}

#[test]
fn a_linear_display_p3_swapchain_arrives_as_linear_ten_bit() {
    capture_case(&Case {
        surface: vk::SurfaceFormatKHR {
            format: vk::Format::A2B10G10R10_UNORM_PACK32,
            color_space: vk::ColorSpaceKHR::DISPLAY_P3_LINEAR_EXT,
        },
        dmabuf: DmaBufFormat::Xbgr2101010,
        texel: &MAGENTA_TEN_BIT,
        primaries: ColorPrimaries::DisplayP3,
        transfer: TransferFunction::Linear,
    });
}
