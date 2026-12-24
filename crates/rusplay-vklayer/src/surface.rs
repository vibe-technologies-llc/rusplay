use ash::vk;

use crate::{
    instance::instance_for,
    loader::dispatch_key,
    placement::{forget, watch},
};

pub(crate) unsafe extern "system" fn create_wayland_surface(
    instance: vk::Instance,
    info: *const vk::WaylandSurfaceCreateInfoKHR<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    out: *mut vk::SurfaceKHR,
) -> vk::Result {
    let Some(found) = instance_for(unsafe { dispatch_key(instance) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let Some(next): Option<vk::PFN_vkCreateWaylandSurfaceKHR> =
        (unsafe { found.load(c"vkCreateWaylandSurfaceKHR") })
    else {
        return vk::Result::ERROR_EXTENSION_NOT_PRESENT;
    };

    let result = unsafe { next(instance, info, allocator, out) };

    if result == vk::Result::SUCCESS {
        let (display, surface) = unsafe { ((*info).display, (*info).surface) };

        watch(unsafe { *out }, display.cast(), surface.cast());
    }

    result
}

pub(crate) unsafe extern "system" fn destroy_surface(
    instance: vk::Instance,
    surface: vk::SurfaceKHR,
    allocator: *const vk::AllocationCallbacks<'_>,
) {
    forget(surface);

    let next: Option<vk::PFN_vkDestroySurfaceKHR> = instance_for(unsafe { dispatch_key(instance) })
        .and_then(|found| unsafe { found.load(c"vkDestroySurfaceKHR") });

    if let Some(next) = next {
        unsafe { next(instance, surface, allocator) };
    }
}
