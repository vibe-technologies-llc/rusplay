use std::{
    env,
    ffi::CStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use ash::{khr, vk};

const LAYER_NAME: &str = "VK_LAYER_RUSPLAY_game_capture";
const LAYER_LIBRARY: &str = "librusplay_vklayer.so";
const LAYER_BUILD_TARGET: &[&str] = if cfg!(target_arch = "x86") {
    &["--target", "i686-unknown-linux-gnu"]
} else {
    &[]
};

pub enum Missing {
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
    extent: vk::Extent2D,
    min_images: u32,
) -> Option<vk::SwapchainKHR> {
    unsafe {
        swapchain_fns.create_swapchain(
            &vk::SwapchainCreateInfoKHR::default()
                .surface(surface)
                .min_image_count(min_images.max(2))
                .image_format(format.format)
                .image_color_space(format.color_space)
                .image_extent(extent)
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

pub fn layer_library() -> Option<PathBuf> {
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

pub fn load_layer(directory: &Path, library: &Path, socket: &str) {
    write_manifest(directory, library);

    unsafe {
        env::set_var("VK_LAYER_PATH", directory);
        env::set_var("VK_LOADER_LAYERS_DISABLE", "~implicit~");
        env::set_var("RUSPLAY_GAME_CAPTURE_SOCKET", socket);
    }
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

pub struct Presenter {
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
    pub unsafe fn open(
        surface_extension: &CStr,
        create_surface: impl FnOnce(
            &ash::Entry,
            &ash::Instance,
        ) -> ash::prelude::VkResult<vk::SurfaceKHR>,
        wanted: vk::SurfaceFormatKHR,
        extent: vk::Extent2D,
    ) -> Result<Self, Missing> {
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
        let extensions = [khr::surface::NAME.as_ptr(), surface_extension.as_ptr()];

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
        let surface_fns = khr::surface::Instance::new(&entry, &instance);
        let surface = create_surface(&entry, &instance).map_err(|_| Missing::Device)?;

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
                extent,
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

    pub unsafe fn present(&self, color: [f32; 4]) {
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
