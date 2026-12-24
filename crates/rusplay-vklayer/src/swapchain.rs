use std::sync::Arc;

use ash::vk;
use parking_lot::Mutex;
use rusplay_gamecap::{
    HdrMetadata, LayerMessage, OUTPUT_PROTOCOL_VERSION, OutputPosition, SurfaceColor,
};

use crate::{
    device::{Device, device_for},
    export::{ExportRequest, Exports},
    format::{CaptureFormat, capture_format},
    link::{HostFormats, link},
    loader::dispatch_key,
    placement::{Location, locate},
};

pub(crate) struct Swapchain {
    surface: vk::SurfaceKHR,
    format: Option<CaptureFormat>,
    color: SurfaceColor,
    extent: vk::Extent2D,
    images: Vec<vk::Image>,
    exports: Option<Exports>,
    refused: u64,
    hdr: Option<HdrMetadata>,
    hdr_announced: bool,
    output_announced: Option<OutputPosition>,
    reported: bool,
}

unsafe fn slice<'a, T>(pointer: *const T, count: u32) -> &'a [T] {
    if pointer.is_null() || count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(pointer, count as usize) }
    }
}

fn hdr_metadata(raw: &vk::HdrMetadataEXT<'_>) -> HdrMetadata {
    let point = |point: vk::XYColorEXT| {
        [
            HdrMetadata::chromaticity(point.x),
            HdrMetadata::chromaticity(point.y),
        ]
    };

    HdrMetadata {
        red: point(raw.display_primary_red),
        green: point(raw.display_primary_green),
        blue: point(raw.display_primary_blue),
        white: point(raw.white_point),
        max_luminance: HdrMetadata::luminance(raw.max_luminance),
        min_luminance: HdrMetadata::luminance(raw.min_luminance),
        max_cll: HdrMetadata::light_level(raw.max_content_light_level),
        max_fall: HdrMetadata::light_level(raw.max_frame_average_light_level),
    }
}

impl Swapchain {
    unsafe fn retire_exports(&mut self, device: &Device) {
        let (Some(mut exports), Some(capture)) = (self.exports.take(), device.capture.as_ref())
        else {
            return;
        };

        unsafe { exports.destroy(device.handle, &capture.fns) };

        let link = link();

        link.unregister(exports.generation);

        let _ = link.send(
            &LayerMessage::Retire {
                generation: exports.generation,
            },
            None,
        );
    }

    pub(crate) unsafe fn retire(&mut self, device: &Device) {
        unsafe { self.retire_exports(device) };
    }

    fn report(&mut self, error: &crate::error::LayerError) {
        if !self.reported {
            self.reported = true;
            eprintln!("rusplay game capture: this swapchain cannot be captured: {error}");
        }
    }

    fn output_for(&self, host: &HostFormats) -> Location {
        if host.version >= OUTPUT_PROTOCOL_VERSION {
            locate(self.surface)
        } else {
            Location::Unknown
        }
    }

    unsafe fn capture(
        &mut self,
        device: &Device,
        queue: vk::Queue,
        family: u32,
        image_index: u32,
        waits: &[vk::Semaphore],
    ) -> Option<vk::Semaphore> {
        let format = self.format?;
        let capture = device.capture.as_ref()?;
        let link = link();
        let formats = link.ready()?;

        if self.refused == formats.connection {
            return None;
        }

        let output = match self.output_for(&formats) {
            Location::Locating => return None,
            Location::Unknown => None,
            Location::On(position) => Some(position),
        };

        let stale = self.exports.as_ref().is_some_and(|exports| {
            exports.broken
                || exports.family != family
                || !formats
                    .modifiers(format.fourcc)
                    .is_some_and(|modifiers| modifiers.contains(&exports.modifier))
        });

        if stale {
            let idle = self
                .exports
                .as_ref()
                .is_some_and(|exports| unsafe { exports.idle(device.handle, &capture.fns) });

            if !idle {
                return None;
            }

            unsafe { self.retire_exports(device) };
        }

        if self.exports.is_none() {
            let Some(host_modifiers) = formats.modifiers(format.fourcc) else {
                self.refused = formats.connection;
                self.report(&crate::error::LayerError::FormatRefused(format.fourcc));
                return None;
            };
            let request = ExportRequest {
                format,
                extent: self.extent,
                family,
                host_modifiers,
            };

            match unsafe { Exports::create(device.handle, device.physical, capture, &request) } {
                Ok(exports) => {
                    link.register(exports.generation, Arc::clone(&exports.states));
                    self.exports = Some(exports);
                }

                Err(error) => {
                    self.refused = formats.connection;
                    self.report(&error);
                    return None;
                }
            }
        }

        let image = *self.images.get(image_index as usize)?;
        let exports = self.exports.as_mut()?;

        if exports.announced != formats.connection {
            exports.announce(link, self.color).ok()?;
            exports.announced = formats.connection;
            self.hdr_announced = false;
            self.output_announced = None;
        }

        if let Some(metadata) = self.hdr.filter(|_| !self.hdr_announced) {
            let sent = link.send(
                &LayerMessage::HdrMetadata {
                    generation: exports.generation,
                    metadata,
                },
                None,
            );

            self.hdr_announced = sent.is_ok();
        }

        if self.output_announced != output {
            let sent = link.send(
                &LayerMessage::Output {
                    generation: exports.generation,
                    position: output,
                },
                None,
            );

            if sent.is_ok() {
                self.output_announced = output;
            }
        }

        unsafe { exports.copy(link, device.handle, capture, queue, image, waits) }
    }
}

unsafe fn swapchain_images(device: &Device, swapchain: vk::SwapchainKHR) -> Vec<vk::Image> {
    let Some(get) = device.fns.get_swapchain_images else {
        return Vec::new();
    };
    let mut count = 0;

    if unsafe {
        get(
            device.handle,
            swapchain,
            &raw mut count,
            std::ptr::null_mut(),
        )
    } != vk::Result::SUCCESS
    {
        return Vec::new();
    }

    let mut images = vec![vk::Image::null(); count as usize];

    let result = unsafe {
        get(
            device.handle,
            swapchain,
            &raw mut count,
            images.as_mut_ptr(),
        )
    };

    if result != vk::Result::SUCCESS && result != vk::Result::INCOMPLETE {
        return Vec::new();
    }

    images.truncate(count as usize);
    images
}

unsafe fn transfer_source_supported(device: &Device, surface: vk::SurfaceKHR) -> bool {
    let Some(capabilities) = device
        .capture
        .as_ref()
        .and_then(|capture| capture.instance_fns())
        .and_then(|fns| fns.get_physical_device_surface_capabilities)
    else {
        return true;
    };

    let mut found = vk::SurfaceCapabilitiesKHR::default();

    let result = unsafe { capabilities(device.physical, surface, &raw mut found) };

    result == vk::Result::SUCCESS
        && found
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::TRANSFER_SRC)
}

pub(crate) unsafe extern "system" fn create_swapchain(
    device: vk::Device,
    info: *const vk::SwapchainCreateInfoKHR<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    out: *mut vk::SwapchainKHR,
) -> vk::Result {
    let Some(found) = device_for(unsafe { dispatch_key(device) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let Some(next) = found.fns.create_swapchain else {
        return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
    };

    let original = unsafe { *info };
    let format = capture_format(original.image_format)
        .filter(|_| found.capture.is_some())
        .filter(|_| unsafe { transfer_source_supported(&found, original.surface) });

    let mut capturable = format.is_some();
    let mut result = vk::Result::ERROR_INITIALIZATION_FAILED;

    if capturable {
        let mut extended = original;

        extended.image_usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        result = unsafe { next(device, &raw const extended, allocator, out) };
        capturable = result == vk::Result::SUCCESS;
    }

    if !capturable {
        result = unsafe { next(device, info, allocator, out) };
    }

    if result != vk::Result::SUCCESS {
        return result;
    }

    let handle = unsafe { *out };
    let state = Swapchain {
        surface: original.surface,
        format: format.filter(|_| capturable),
        color: SurfaceColor::from_vulkan(original.image_color_space.as_raw()),
        extent: original.image_extent,
        images: unsafe { swapchain_images(&found, handle) },
        exports: None,
        refused: 0,
        hdr: None,
        hdr_announced: false,
        output_announced: None,
        reported: false,
    };

    found
        .swapchains
        .lock()
        .push((handle, Arc::new(Mutex::new(state))));
    result
}

pub(crate) unsafe extern "system" fn destroy_swapchain(
    device: vk::Device,
    swapchain: vk::SwapchainKHR,
    allocator: *const vk::AllocationCallbacks<'_>,
) {
    let Some(found) = device_for(unsafe { dispatch_key(device) }) else {
        return;
    };

    let removed = {
        let mut swapchains = found.swapchains.lock();

        swapchains
            .iter()
            .position(|(candidate, _)| *candidate == swapchain)
            .map(|index| swapchains.swap_remove(index).1)
    };

    if let Some(removed) = removed {
        unsafe { removed.lock().retire(&found) };
    }

    if let Some(next) = found.fns.destroy_swapchain {
        unsafe { next(device, swapchain, allocator) };
    }
}

unsafe fn capture_present(
    device: &Device,
    queue: vk::Queue,
    info: &vk::PresentInfoKHR<'_>,
) -> Option<vk::Semaphore> {
    let capture = device.capture.as_ref()?;
    let family = device.queue_family(queue)?;

    let flags = capture.queue_families.get(family as usize)?.queue_flags;

    if !flags
        .intersects(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE | vk::QueueFlags::TRANSFER)
    {
        return None;
    }

    let swapchains = unsafe { slice(info.p_swapchains, info.swapchain_count) };
    let indices = unsafe { slice(info.p_image_indices, info.swapchain_count) };
    let waits = unsafe { slice(info.p_wait_semaphores, info.wait_semaphore_count) };

    let (swapchain, index) = swapchains
        .iter()
        .zip(indices)
        .find_map(|(handle, index)| Some((device.swapchain(*handle)?, *index)))?;

    let mut state = swapchain.lock();

    unsafe { state.capture(device, queue, family, index, waits) }
}

pub(crate) unsafe extern "system" fn queue_present(
    queue: vk::Queue,
    info: *const vk::PresentInfoKHR<'_>,
) -> vk::Result {
    let Some(found) = device_for(unsafe { dispatch_key(queue) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let Some(next) = found.fns.queue_present else {
        return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
    };

    let original = unsafe { *info };

    match unsafe { capture_present(&found, queue, &original) } {
        Some(semaphore) => {
            let waits = [semaphore];
            let mut replaced = original;

            replaced.wait_semaphore_count = 1;
            replaced.p_wait_semaphores = waits.as_ptr();
            unsafe { next(queue, &raw const replaced) }
        }

        None => unsafe { next(queue, info) },
    }
}

pub(crate) unsafe extern "system" fn set_hdr_metadata(
    device: vk::Device,
    count: u32,
    swapchains: *const vk::SwapchainKHR,
    metadata: *const vk::HdrMetadataEXT<'_>,
) {
    let Some(found) = device_for(unsafe { dispatch_key(device) }) else {
        return;
    };
    let Some(next) = found.fns.set_hdr_metadata else {
        return;
    };

    unsafe { next(device, count, swapchains, metadata) };

    let handles = unsafe { slice(swapchains, count) };
    let values = unsafe { slice(metadata, count) };

    for (handle, value) in handles.iter().zip(values) {
        if let Some(swapchain) = found.swapchain(*handle) {
            let mut state = swapchain.lock();

            state.hdr = Some(hdr_metadata(value));
            state.hdr_announced = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_hdr_metadata_is_quantised_for_the_wire() {
        let raw = vk::HdrMetadataEXT::default()
            .display_primary_red(vk::XYColorEXT { x: 0.708, y: 0.292 })
            .display_primary_green(vk::XYColorEXT { x: 0.17, y: 0.797 })
            .display_primary_blue(vk::XYColorEXT { x: 0.131, y: 0.046 })
            .white_point(vk::XYColorEXT {
                x: 0.3127,
                y: 0.329,
            })
            .max_luminance(1000.0)
            .min_luminance(0.001)
            .max_content_light_level(1000.0)
            .max_frame_average_light_level(400.0);

        let metadata = hdr_metadata(&raw);

        assert_eq!(metadata.red, [35_400, 14_600]);
        assert_eq!(metadata.white, [15_635, 16_450]);
        assert_eq!(metadata.max_luminance, 10_000_000);
        assert_eq!(metadata.min_luminance, 10);
        assert_eq!((metadata.max_cll, metadata.max_fall), (1000, 400));
    }
}
