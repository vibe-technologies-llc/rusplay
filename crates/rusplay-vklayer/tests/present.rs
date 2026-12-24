#![cfg(target_os = "linux")]

#[path = "../src/hardware.rs"]
mod hardware;

use std::{
    env,
    ffi::OsStr,
    fs,
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::{Duration, Instant},
};

use ash::{ext, khr, vk};
use rusplay_capture::{
    DrmFourcc, FormatModifiers, Frame, FrameBuffer, GameCapture, GameOptions, GameSocketAddress,
    PassThroughColor,
};
use rusplay_core::{ColorPrimaries, HdrLevels, Resolution, TransferFunction};
use rusplay_scale::{DmaBuf, DmaBufFormat, DmaBufImporter, DmaBufPlane};

const LAYER_NAME: &str = "VK_LAYER_RUSPLAY_game_capture";
const LAYER_LIBRARY: &str = "librusplay_vklayer.so";
const LAYER_BUILD_TARGET: &[&str] = if cfg!(target_arch = "x86") {
    &["--target", "i686-unknown-linux-gnu"]
} else {
    &[]
};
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

enum Missing {
    Device,
    Format,
}

struct Commands {
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
    acquired: vk::Semaphore,
    rendered: vk::Semaphore,
    fence: vk::Fence,
}

impl Commands {
    unsafe fn create(device: &ash::Device, family: u32) -> Option<Self> {
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .ok()?;
        let command = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }
        .ok()?
        .pop()?;
        let acquired =
            unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }.ok()?;
        let rendered =
            unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }.ok()?;
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }.ok()?;

        Some(Self {
            pool,
            command,
            acquired,
            rendered,
            fence,
        })
    }
}

unsafe fn graphics_queue(
    instance: &ash::Instance,
    surface_fns: &khr::surface::Instance,
    surface: vk::SurfaceKHR,
) -> Option<(vk::PhysicalDevice, u32)> {
    unsafe { instance.enumerate_physical_devices() }
        .ok()?
        .into_iter()
        .filter(|physical| {
            let properties = unsafe { instance.get_physical_device_properties(*physical) };

            properties.device_type != vk::PhysicalDeviceType::CPU
        })
        .find_map(|physical| {
            let families =
                unsafe { instance.get_physical_device_queue_family_properties(physical) };

            (0..u32::try_from(families.len()).ok()?)
                .zip(families)
                .find(|(index, family)| {
                    family.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                        && unsafe {
                            surface_fns
                                .get_physical_device_surface_support(physical, *index, surface)
                        }
                        .unwrap_or(false)
                })
                .map(|(index, _)| (physical, index))
        })
}

unsafe fn create_swapchain(
    swapchain_fns: &khr::swapchain::Device,
    surface: vk::SurfaceKHR,
    format: vk::SurfaceFormatKHR,
    min_images: u32,
) -> Option<vk::SwapchainKHR> {
    unsafe {
        swapchain_fns.create_swapchain(
            &vk::SwapchainCreateInfoKHR::default()
                .surface(surface)
                .min_image_count(min_images.max(2))
                .image_format(format.format)
                .image_color_space(format.color_space)
                .image_extent(EXTENT)
                .image_array_layers(1)
                .image_usage(
                    vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST,
                )
                .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
                .pre_transform(vk::SurfaceTransformFlagsKHR::IDENTITY)
                .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
                .present_mode(vk::PresentModeKHR::FIFO)
                .clipped(true),
            None,
        )
    }
    .ok()
}

fn layer_library() -> Option<PathBuf> {
    let build = Command::new(env!("CARGO"))
        .args([
            "build",
            "--quiet",
            "--package",
            "rusplay-vklayer",
            "--lib",
            "--message-format=json",
        ])
        .args(LAYER_BUILD_TARGET)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()
        .filter(|build| build.status.success())?;

    String::from_utf8_lossy(&build.stdout)
        .lines()
        .filter(|line| line.contains("\"compiler-artifact\""))
        .flat_map(|line| line.split('"'))
        .find(|piece| piece.ends_with(LAYER_LIBRARY))
        .map(PathBuf::from)
}

fn write_manifest(directory: &Path, library: &Path) {
    let manifest = format!(
        r#"{{
    "file_format_version": "1.2.0",
    "layer": {{
        "name": "{LAYER_NAME}",
        "type": "GLOBAL",
        "library_path": "{}",
        "api_version": "1.3.0",
        "implementation_version": "1",
        "description": "Rusplay game capture"
    }}
}}"#,
        library.display()
    );

    fs::write(directory.join("rusplay_game_capture.json"), manifest).unwrap();
}

struct Presenter {
    _entry: ash::Entry,
    instance: ash::Instance,
    surface_fns: khr::surface::Instance,
    surface: vk::SurfaceKHR,
    device: ash::Device,
    swapchain_fns: khr::swapchain::Device,
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    queue: vk::Queue,
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
    acquired: vk::Semaphore,
    rendered: vk::Semaphore,
    fence: vk::Fence,
}

impl Presenter {
    unsafe fn open(wanted: vk::SurfaceFormatKHR) -> Result<Self, Missing> {
        let entry = unsafe { ash::Entry::load() }.map_err(|_| Missing::Device)?;
        let layer = c"VK_LAYER_RUSPLAY_game_capture";
        let available =
            unsafe { entry.enumerate_instance_layer_properties() }.map_err(|_| Missing::Device)?;

        assert!(
            available
                .iter()
                .any(|properties| properties.layer_name_as_c_str() == Ok(layer)),
            "the layer manifest was not found"
        );

        let application = vk::ApplicationInfo::default()
            .application_name(c"rusplay-vklayer-test")
            .api_version(vk::API_VERSION_1_3);
        let layers = [layer.as_ptr()];
        let extensions = [
            khr::surface::NAME.as_ptr(),
            ext::headless_surface::NAME.as_ptr(),
        ];

        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default()
                    .application_info(&application)
                    .enabled_layer_names(&layers)
                    .enabled_extension_names(&extensions),
                None,
            )
        }
        .map_err(|_| Missing::Device)?;
        let headless = ext::headless_surface::Instance::new(&entry, &instance);
        let surface_fns = khr::surface::Instance::new(&entry, &instance);
        let surface = unsafe {
            headless.create_headless_surface(&vk::HeadlessSurfaceCreateInfoEXT::default(), None)
        }
        .map_err(|_| Missing::Device)?;

        let (physical, family) =
            unsafe { graphics_queue(&instance, &surface_fns, surface) }.ok_or(Missing::Device)?;

        let formats = unsafe { surface_fns.get_physical_device_surface_formats(physical, surface) }
            .map_err(|_| Missing::Device)?;

        if !formats.contains(&wanted) {
            unsafe {
                surface_fns.destroy_surface(surface, None);
                instance.destroy_instance(None);
            }

            return Err(Missing::Format);
        }

        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&priorities)];
        let device_extensions = [khr::swapchain::NAME.as_ptr()];

        let device = unsafe {
            instance.create_device(
                physical,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&device_extensions),
                None,
            )
        }
        .map_err(|_| Missing::Device)?;
        let queue = unsafe { device.get_device_queue(family, 0) };
        let swapchain_fns = khr::swapchain::Device::new(&instance, &device);
        let capabilities =
            unsafe { surface_fns.get_physical_device_surface_capabilities(physical, surface) }
                .map_err(|_| Missing::Device)?;

        let swapchain = unsafe {
            create_swapchain(
                &swapchain_fns,
                surface,
                wanted,
                capabilities.min_image_count,
            )
        }
        .ok_or(Missing::Device)?;
        let images = unsafe { swapchain_fns.get_swapchain_images(swapchain) }
            .map_err(|_| Missing::Device)?;
        let commands = unsafe { Commands::create(&device, family) }.ok_or(Missing::Device)?;

        Ok(Self {
            _entry: entry,
            instance,
            surface_fns,
            surface,
            device,
            swapchain_fns,
            swapchain,
            images,
            queue,
            pool: commands.pool,
            command: commands.command,
            acquired: commands.acquired,
            rendered: commands.rendered,
            fence: commands.fence,
        })
    }

    unsafe fn present(&self, color: [f32; 4]) {
        let (index, _) = unsafe {
            self.swapchain_fns.acquire_next_image(
                self.swapchain,
                u64::MAX,
                self.acquired,
                vk::Fence::null(),
            )
        }
        .unwrap();
        let image = self.images[usize::try_from(index).unwrap()];
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);

        unsafe {
            self.device
                .begin_command_buffer(self.command, &vk::CommandBufferBeginInfo::default())
                .unwrap();
            self.device.cmd_pipeline_barrier(
                self.command,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[vk::ImageMemoryBarrier::default()
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(image)
                    .subresource_range(range)],
            );
            self.device.cmd_clear_color_image(
                self.command,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &vk::ClearColorValue { float32: color },
                &[range],
            );
            self.device.cmd_pipeline_barrier(
                self.command,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                    .new_layout(vk::ImageLayout::PRESENT_SRC_KHR)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(image)
                    .subresource_range(range)],
            );
            self.device.end_command_buffer(self.command).unwrap();
        }

        let waits = [self.acquired];
        let stages = [vk::PipelineStageFlags::TRANSFER];
        let commands = [self.command];
        let signals = [self.rendered];

        unsafe {
            self.device
                .queue_submit(
                    self.queue,
                    &[vk::SubmitInfo::default()
                        .wait_semaphores(&waits)
                        .wait_dst_stage_mask(&stages)
                        .command_buffers(&commands)
                        .signal_semaphores(&signals)],
                    self.fence,
                )
                .unwrap();
        }

        let swapchains = [self.swapchain];
        let indices = [index];

        unsafe {
            self.swapchain_fns
                .queue_present(
                    self.queue,
                    &vk::PresentInfoKHR::default()
                        .wait_semaphores(&signals)
                        .swapchains(&swapchains)
                        .image_indices(&indices),
                )
                .unwrap();
            self.device
                .wait_for_fences(&[self.fence], true, u64::MAX)
                .unwrap();
            self.device.reset_fences(&[self.fence]).unwrap();
            self.device.queue_wait_idle(self.queue).unwrap();
        }
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();

            self.device.destroy_fence(self.fence, None);
            self.device.destroy_semaphore(self.rendered, None);
            self.device.destroy_semaphore(self.acquired, None);
            self.device.destroy_command_pool(self.pool, None);
            self.swapchain_fns.destroy_swapchain(self.swapchain, None);
            self.device.destroy_device(None);
            self.surface_fns.destroy_surface(self.surface, None);
            self.instance.destroy_instance(None);
        }
    }
}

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

fn present_until_captured(
    presenter: &Presenter,
    capture: &mut GameCapture,
    color: [f32; 4],
) -> Frame {
    let started = Instant::now();

    loop {
        unsafe { presenter.present(color) };

        if let Some(frame) = capture
            .next_frame_timeout(Duration::from_millis(20))
            .unwrap()
        {
            return frame;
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

    write_manifest(directory.path(), &library);

    unsafe {
        env::set_var("VK_LAYER_PATH", directory.path());
        env::set_var("VK_LOADER_LAYERS_DISABLE", "~implicit~");
        env::set_var("RUSPLAY_GAME_CAPTURE_SOCKET", &socket);
    }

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

    let presenter = match unsafe { Presenter::open(case.surface) } {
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
