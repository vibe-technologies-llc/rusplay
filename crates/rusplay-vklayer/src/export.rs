use std::{
    ffi::c_void,
    os::fd::{AsFd, FromRawFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
};

use ash::vk::{self, Handle};
use rusplay_gamecap::{
    BufferInfo, FrameReady, LayerMessage, PlaneLayout, SurfaceColor, SwapchainInfo,
};

use crate::{
    device::{CaptureDevice, CaptureFns},
    error::{LayerError, check},
    format::CaptureFormat,
    link::{Link, SLOT_FREE, SLOT_HELD, SlotStates},
};

pub(crate) const SLOTS: usize = 8;
const IDLE_WAIT_NANOS: u64 = 1_000_000_000;

static NEXT_GENERATION: AtomicU32 = AtomicU32::new(1);

const MEMORY_PLANES: [vk::ImageAspectFlags; 4] = [
    vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
    vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
    vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
    vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
];

const COLOR_LAYER: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

const COLOR_LAYERS: vk::ImageSubresourceLayers = vk::ImageSubresourceLayers {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    mip_level: 0,
    base_array_layer: 0,
    layer_count: 1,
};

pub(crate) struct ExportRequest<'a> {
    pub format: CaptureFormat,
    pub extent: vk::Extent2D,
    pub family: u32,
    pub host_modifiers: &'a [u64],
}

#[derive(Default)]
struct Slot {
    image: vk::Image,
    memory: vk::DeviceMemory,
    fd: Option<OwnedFd>,
    planes: Vec<PlaneLayout>,
    command: vk::CommandBuffer,
    fence: vk::Fence,
    present: vk::Semaphore,
    exported: vk::Semaphore,
}

pub(crate) struct Exports {
    pub generation: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub family: u32,
    pub announced: u64,
    pub broken: bool,
    extent: vk::Extent2D,
    pool: vk::CommandPool,
    slots: Vec<Slot>,
    pub states: SlotStates,
}

unsafe fn modifier_properties(
    capture: &CaptureDevice,
    physical: vk::PhysicalDevice,
    format: vk::Format,
) -> Vec<vk::DrmFormatModifierPropertiesEXT> {
    let Some(instance) = capture.instance_fns() else {
        return Vec::new();
    };

    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();

    {
        let mut properties = vk::FormatProperties2::default().push_next(&mut list);

        unsafe {
            (instance.get_physical_device_format_properties2)(
                physical,
                format,
                &raw mut properties,
            );
        }
    }

    let mut entries = vec![
        vk::DrmFormatModifierPropertiesEXT::default();
        list.drm_format_modifier_count as usize
    ];

    let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
        .drm_format_modifier_properties(&mut entries);

    {
        let mut properties = vk::FormatProperties2::default().push_next(&mut list);

        unsafe {
            (instance.get_physical_device_format_properties2)(
                physical,
                format,
                &raw mut properties,
            );
        }
    }

    let count = list.drm_format_modifier_count as usize;

    entries.truncate(count);
    entries
}

unsafe fn exportable(
    capture: &CaptureDevice,
    physical: vk::PhysicalDevice,
    format: vk::Format,
    modifier: u64,
    extent: vk::Extent2D,
) -> bool {
    let Some(instance) = capture.instance_fns() else {
        return false;
    };

    let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);

    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::TRANSFER_DST)
        .push_next(&mut external)
        .push_next(&mut drm);

    let mut external_properties = vk::ExternalImageFormatProperties::default();

    let (result, max_extent) = {
        let mut properties =
            vk::ImageFormatProperties2::default().push_next(&mut external_properties);

        let result = unsafe {
            (instance.get_physical_device_image_format_properties2)(
                physical,
                &raw const info,
                &raw mut properties,
            )
        };

        (result, properties.image_format_properties.max_extent)
    };

    result == vk::Result::SUCCESS
        && external_properties
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE)
        && max_extent.width >= extent.width
        && max_extent.height >= extent.height
}

fn memory_type(memory: &vk::PhysicalDeviceMemoryProperties, bits: u32) -> Option<u32> {
    let types = memory
        .memory_types
        .get(..memory.memory_type_count as usize)
        .unwrap_or_default();
    let fits = |index: usize| index < 32 && bits & (1 << index) != 0;

    types
        .iter()
        .enumerate()
        .find(|(index, kind)| {
            fits(*index)
                && kind
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
        })
        .or_else(|| types.iter().enumerate().find(|(index, _)| fits(*index)))
        .and_then(|(index, _)| u32::try_from(index).ok())
}

fn layer_failure(call: &'static str, result: vk::Result) -> LayerError {
    LayerError::Vulkan { call, result }
}

impl Exports {
    pub(crate) unsafe fn create(
        device: vk::Device,
        physical: vk::PhysicalDevice,
        capture: &CaptureDevice,
        request: &ExportRequest<'_>,
    ) -> Result<Self, LayerError> {
        let format = request.format.export;
        let properties = unsafe { modifier_properties(capture, physical, format) };

        let candidates: Vec<vk::DrmFormatModifierPropertiesEXT> = properties
            .into_iter()
            .filter(|entry| {
                entry
                    .drm_format_modifier_tiling_features
                    .contains(vk::FormatFeatureFlags::TRANSFER_DST)
                    && request.host_modifiers.contains(&entry.drm_format_modifier)
                    && unsafe {
                        exportable(
                            capture,
                            physical,
                            format,
                            entry.drm_format_modifier,
                            request.extent,
                        )
                    }
            })
            .collect();

        if candidates.is_empty() {
            return Err(LayerError::NoSharedModifier(format));
        }

        let mut exports = Self {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            fourcc: request.format.fourcc,
            modifier: 0,
            family: request.family,
            announced: 0,
            broken: false,
            extent: request.extent,
            pool: vk::CommandPool::null(),
            slots: Vec::new(),
            states: (0..SLOTS)
                .map(|_| AtomicU8::new(SLOT_FREE))
                .collect::<Arc<[_]>>(),
        };

        let built = unsafe { exports.build(device, capture, format, &candidates) };

        match built {
            Ok(()) => Ok(exports),

            Err(error) => {
                unsafe { exports.destroy(device, &capture.fns) };
                Err(error)
            }
        }
    }

    unsafe fn build(
        &mut self,
        device: vk::Device,
        capture: &CaptureDevice,
        format: vk::Format,
        candidates: &[vk::DrmFormatModifierPropertiesEXT],
    ) -> Result<(), LayerError> {
        let fns = &capture.fns;
        let pool_info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(self.family);

        check("vkCreateCommandPool", unsafe {
            (fns.create_command_pool)(
                device,
                &raw const pool_info,
                std::ptr::null(),
                &raw mut self.pool,
            )
        })?;

        let modifiers: Vec<u64> = candidates
            .iter()
            .map(|entry| entry.drm_format_modifier)
            .collect();

        for _ in 0..SLOTS {
            self.slots.push(Slot::default());

            let Some(slot) = self.slots.last_mut() else {
                break;
            };
            let modifier = unsafe {
                build_slot(
                    slot,
                    device,
                    capture,
                    format,
                    self.extent,
                    &modifiers,
                    self.pool,
                )
            }?;

            if self.slots.len() == 1 {
                self.modifier = modifier;
            } else if modifier != self.modifier {
                return Err(LayerError::ModifierMismatch);
            }
        }

        let plane_count = candidates
            .iter()
            .find(|entry| entry.drm_format_modifier == self.modifier)
            .map_or(1, |entry| entry.drm_format_modifier_plane_count);

        if plane_count == 0 || plane_count as usize > MEMORY_PLANES.len() {
            return Err(LayerError::PlaneCount(self.modifier, plane_count));
        }

        for slot in &mut self.slots {
            slot.planes = MEMORY_PLANES
                .iter()
                .take(plane_count as usize)
                .map(|aspect| {
                    let subresource = vk::ImageSubresource {
                        aspect_mask: *aspect,
                        mip_level: 0,
                        array_layer: 0,
                    };
                    let mut layout = vk::SubresourceLayout::default();

                    unsafe {
                        (fns.get_image_subresource_layout)(
                            device,
                            slot.image,
                            &raw const subresource,
                            &raw mut layout,
                        );
                    }

                    PlaneLayout {
                        offset: u32::try_from(layout.offset).unwrap_or(u32::MAX),
                        stride: u32::try_from(layout.row_pitch).unwrap_or(u32::MAX),
                    }
                })
                .collect();
        }

        Ok(())
    }

    pub(crate) unsafe fn idle(&self, device: vk::Device, fns: &CaptureFns) -> bool {
        self.slots.iter().all(
            |slot| unsafe { (fns.get_fence_status)(device, slot.fence) } == vk::Result::SUCCESS,
        )
    }

    pub(crate) unsafe fn destroy(&mut self, device: vk::Device, fns: &CaptureFns) {
        let fences: Vec<vk::Fence> = self
            .slots
            .iter()
            .map(|slot| slot.fence)
            .filter(|fence| *fence != vk::Fence::null())
            .collect();

        if !fences.is_empty() {
            let _ = unsafe {
                (fns.wait_for_fences)(
                    device,
                    u32::try_from(fences.len()).unwrap_or(0),
                    fences.as_ptr(),
                    vk::TRUE,
                    IDLE_WAIT_NANOS,
                )
            };
        }

        for slot in self.slots.drain(..) {
            unsafe {
                (fns.destroy_semaphore)(device, slot.present, std::ptr::null());
                (fns.destroy_semaphore)(device, slot.exported, std::ptr::null());
                (fns.destroy_fence)(device, slot.fence, std::ptr::null());
                (fns.destroy_image)(device, slot.image, std::ptr::null());
                (fns.free_memory)(device, slot.memory, std::ptr::null());
            }
        }

        unsafe { (fns.destroy_command_pool)(device, self.pool, std::ptr::null()) };
        self.pool = vk::CommandPool::null();
    }

    pub(crate) fn announce(&self, link: &Link, color: SurfaceColor) -> Result<(), LayerError> {
        link.send(
            &LayerMessage::Swapchain(SwapchainInfo {
                generation: self.generation,
                width: self.extent.width,
                height: self.extent.height,
                fourcc: self.fourcc,
                modifier: self.modifier,
                color,
                slots: u8::try_from(self.slots.len()).unwrap_or(u8::MAX),
            }),
            None,
        )?;

        for (index, slot) in self.slots.iter().enumerate() {
            let Some(fd) = &slot.fd else {
                continue;
            };

            link.send(
                &LayerMessage::Buffer(BufferInfo {
                    generation: self.generation,
                    slot: u8::try_from(index).unwrap_or(u8::MAX),
                    planes: slot.planes.clone(),
                }),
                Some(fd.as_fd()),
            )?;
        }

        Ok(())
    }

    pub(crate) unsafe fn copy(
        &mut self,
        link: &Link,
        device: vk::Device,
        capture: &CaptureDevice,
        queue: vk::Queue,
        source: vk::Image,
        waits: &[vk::Semaphore],
    ) -> Option<vk::Semaphore> {
        let fns = &capture.fns;

        let index = (0..self.slots.len()).find(|index| {
            let free = self
                .states
                .get(*index)
                .is_some_and(|state| state.load(Ordering::Acquire) == SLOT_FREE);

            free && self.slots.get(*index).is_some_and(|slot| unsafe {
                (fns.get_fence_status)(device, slot.fence) == vk::Result::SUCCESS
            })
        })?;
        let slot = self.slots.get(index)?;
        let state = self.states.get(index)?;

        state.store(SLOT_HELD, Ordering::Release);

        if unsafe {
            record(
                fns,
                slot,
                source,
                self.extent,
                self.family,
                capture.release_family,
            )
        }
        .is_err()
        {
            state.store(SLOT_FREE, Ordering::Release);
            return None;
        }

        let stages = vec![vk::PipelineStageFlags::TRANSFER; waits.len()];
        let commands = [slot.command];
        let signals = [slot.present, slot.exported];

        let submit = vk::SubmitInfo::default()
            .wait_semaphores(waits)
            .wait_dst_stage_mask(&stages)
            .command_buffers(&commands)
            .signal_semaphores(&signals);

        let submitted = unsafe {
            (fns.reset_fences)(device, 1, &raw const slot.fence) == vk::Result::SUCCESS
                && (fns.queue_submit)(queue, 1, &raw const submit, slot.fence)
                    == vk::Result::SUCCESS
        };

        if !submitted {
            self.broken = true;
            state.store(SLOT_FREE, Ordering::Release);
            return None;
        }

        let fence = unsafe { export_sync_file(fns, device, slot.exported) };
        let frame = LayerMessage::Frame(FrameReady {
            generation: self.generation,
            slot: u8::try_from(index).unwrap_or(u8::MAX),
            sequence: link.next_sequence(),
        });

        let sent = match fence {
            SyncFile::Pending(fd) => link.send(&frame, Some(fd.as_fd())),
            SyncFile::Signalled => link.send(&frame, None),

            SyncFile::Failed => {
                self.broken = true;
                Err(rusplay_gamecap::GamecapError::ChannelFull)
            }
        };

        if sent.is_err() {
            state.store(SLOT_FREE, Ordering::Release);
        }

        Some(slot.present)
    }
}

unsafe fn build_slot(
    slot: &mut Slot,
    device: vk::Device,
    capture: &CaptureDevice,
    format: vk::Format,
    extent: vk::Extent2D,
    modifiers: &[u64],
    pool: vk::CommandPool,
) -> Result<u64, LayerError> {
    let modifier = unsafe { build_slot_image(slot, device, capture, format, extent, modifiers) }?;

    unsafe { build_slot_commands(slot, device, capture, pool) }?;

    Ok(modifier)
}

unsafe fn build_slot_image(
    slot: &mut Slot,
    device: vk::Device,
    capture: &CaptureDevice,
    format: vk::Format,
    extent: vk::Extent2D,
    modifiers: &[u64],
) -> Result<u64, LayerError> {
    let fns = &capture.fns;

    let mut modifier_list =
        vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(modifiers);
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);

    let image_info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::TRANSFER_DST)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .push_next(&mut external)
        .push_next(&mut modifier_list);

    check("vkCreateImage", unsafe {
        (fns.create_image)(
            device,
            &raw const image_info,
            std::ptr::null(),
            &raw mut slot.image,
        )
    })?;

    let mut requirements = vk::MemoryRequirements::default();

    unsafe { (fns.get_image_memory_requirements)(device, slot.image, &raw mut requirements) };

    let memory_type = memory_type(&capture.memory, requirements.memory_type_bits)
        .ok_or(LayerError::NoMemoryType)?;
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(slot.image);
    let mut export = vk::ExportMemoryAllocateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);

    let allocate_info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(memory_type)
        .push_next(&mut export)
        .push_next(&mut dedicated);

    check("vkAllocateMemory", unsafe {
        (fns.allocate_memory)(
            device,
            &raw const allocate_info,
            std::ptr::null(),
            &raw mut slot.memory,
        )
    })?;
    check("vkBindImageMemory", unsafe {
        (fns.bind_image_memory)(device, slot.image, slot.memory, 0)
    })?;

    let fd_info = vk::MemoryGetFdInfoKHR::default()
        .memory(slot.memory)
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut raw_fd = -1;

    check("vkGetMemoryFdKHR", unsafe {
        (fns.get_memory_fd)(device, &raw const fd_info, &raw mut raw_fd)
    })?;

    if raw_fd < 0 {
        return Err(layer_failure(
            "vkGetMemoryFdKHR",
            vk::Result::ERROR_INVALID_EXTERNAL_HANDLE,
        ));
    }

    slot.fd = Some(unsafe { OwnedFd::from_raw_fd(raw_fd) });

    let mut properties = vk::ImageDrmFormatModifierPropertiesEXT::default();

    check("vkGetImageDrmFormatModifierPropertiesEXT", unsafe {
        (fns.get_image_drm_format_modifier_properties)(device, slot.image, &raw mut properties)
    })?;

    Ok(properties.drm_format_modifier)
}

unsafe fn build_slot_commands(
    slot: &mut Slot,
    device: vk::Device,
    capture: &CaptureDevice,
    pool: vk::CommandPool,
) -> Result<(), LayerError> {
    let fns = &capture.fns;

    let command_info = vk::CommandBufferAllocateInfo::default()
        .command_pool(pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);

    check("vkAllocateCommandBuffers", unsafe {
        (fns.allocate_command_buffers)(device, &raw const command_info, &raw mut slot.command)
    })?;

    let dispatchable = usize::try_from(slot.command.as_raw()).unwrap_or(0) as *mut c_void;

    check("vkSetDeviceLoaderData", unsafe {
        (capture.set_loader_data)(device, dispatchable)
    })?;

    let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);

    check("vkCreateFence", unsafe {
        (fns.create_fence)(
            device,
            &raw const fence_info,
            std::ptr::null(),
            &raw mut slot.fence,
        )
    })?;

    let plain = vk::SemaphoreCreateInfo::default();

    check("vkCreateSemaphore", unsafe {
        (fns.create_semaphore)(
            device,
            &raw const plain,
            std::ptr::null(),
            &raw mut slot.present,
        )
    })?;

    let mut export_semaphore = vk::ExportSemaphoreCreateInfo::default()
        .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);

    let exported = vk::SemaphoreCreateInfo::default().push_next(&mut export_semaphore);

    check("vkCreateSemaphore", unsafe {
        (fns.create_semaphore)(
            device,
            &raw const exported,
            std::ptr::null(),
            &raw mut slot.exported,
        )
    })
}

unsafe fn record(
    fns: &CaptureFns,
    slot: &Slot,
    source: vk::Image,
    extent: vk::Extent2D,
    family: u32,
    release_family: u32,
) -> Result<(), LayerError> {
    let command = slot.command;
    let begin =
        vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);

    check("vkBeginCommandBuffer", unsafe {
        (fns.begin_command_buffer)(command, &raw const begin)
    })?;

    let acquire = [
        vk::ImageMemoryBarrier::default()
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            .old_layout(vk::ImageLayout::PRESENT_SRC_KHR)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(source)
            .subresource_range(COLOR_LAYER),
        vk::ImageMemoryBarrier::default()
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(slot.image)
            .subresource_range(COLOR_LAYER),
    ];
    let region = vk::ImageCopy {
        src_subresource: COLOR_LAYERS,
        src_offset: vk::Offset3D::default(),
        dst_subresource: COLOR_LAYERS,
        dst_offset: vk::Offset3D::default(),
        extent: vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        },
    };
    let release = [
        vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_READ)
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::PRESENT_SRC_KHR)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(source)
            .subresource_range(COLOR_LAYER),
        vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(family)
            .dst_queue_family_index(release_family)
            .image(slot.image)
            .subresource_range(COLOR_LAYER),
    ];

    unsafe {
        (fns.cmd_pipeline_barrier)(
            command,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            2,
            acquire.as_ptr(),
        );
        (fns.cmd_copy_image)(
            command,
            source,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            slot.image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            1,
            &raw const region,
        );
        (fns.cmd_pipeline_barrier)(
            command,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            vk::DependencyFlags::empty(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            2,
            release.as_ptr(),
        );
    }

    check("vkEndCommandBuffer", unsafe {
        (fns.end_command_buffer)(command)
    })
}

enum SyncFile {
    Pending(OwnedFd),
    Signalled,
    Failed,
}

unsafe fn export_sync_file(
    fns: &CaptureFns,
    device: vk::Device,
    semaphore: vk::Semaphore,
) -> SyncFile {
    let info = vk::SemaphoreGetFdInfoKHR::default()
        .semaphore(semaphore)
        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    let mut raw_fd = -1;

    if unsafe { (fns.get_semaphore_fd)(device, &raw const info, &raw mut raw_fd) }
        != vk::Result::SUCCESS
    {
        return SyncFile::Failed;
    }

    if raw_fd < 0 {
        return SyncFile::Signalled;
    }

    SyncFile::Pending(unsafe { OwnedFd::from_raw_fd(raw_fd) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(flags: &[vk::MemoryPropertyFlags]) -> vk::PhysicalDeviceMemoryProperties {
        let mut memory = vk::PhysicalDeviceMemoryProperties {
            memory_type_count: u32::try_from(flags.len()).unwrap(),
            ..Default::default()
        };

        for (index, flag) in flags.iter().enumerate() {
            memory.memory_types[index].property_flags = *flag;
        }
        memory
    }

    #[test]
    fn device_local_memory_wins_among_the_allowed_types() {
        let memory = memory(&[
            vk::MemoryPropertyFlags::HOST_VISIBLE,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        ]);

        assert_eq!(memory_type(&memory, 0b111), Some(1));
        assert_eq!(memory_type(&memory, 0b101), Some(2));
        assert_eq!(memory_type(&memory, 0b001), Some(0));
        assert_eq!(memory_type(&memory, 0b1000), None);
    }
}
