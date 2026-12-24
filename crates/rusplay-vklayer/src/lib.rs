mod device;
mod error;
mod export;
mod format;
mod instance;
mod link;
mod loader;
mod placement;
mod surface;
mod swapchain;

use std::ffi::{CStr, c_char};

use ash::vk;

use crate::{
    device::{create_device, destroy_device, device_for, get_device_queue, get_device_queue2},
    instance::{create_instance, destroy_instance, instance_for},
    loader::{
        LOADER_INTERFACE_VERSION, NEGOTIATE_INTERFACE_STRUCT, NegotiateLayerInterface,
        dispatch_key, erase,
    },
    surface::{create_wayland_surface, destroy_surface},
    swapchain::{create_swapchain, destroy_swapchain, queue_present, set_hdr_metadata},
};

enum Hook {
    Always(vk::PFN_vkVoidFunction),
    WhenNextHas(vk::PFN_vkVoidFunction),
}

fn device_hook(name: &CStr) -> Option<Hook> {
    let hook = match name.to_bytes() {
        b"vkGetDeviceProcAddr" => {
            Hook::Always(erase::<vk::PFN_vkGetDeviceProcAddr>(get_device_proc_addr))
        }

        b"vkDestroyDevice" => Hook::Always(erase::<vk::PFN_vkDestroyDevice>(destroy_device)),
        b"vkGetDeviceQueue" => Hook::Always(erase::<vk::PFN_vkGetDeviceQueue>(get_device_queue)),

        b"vkGetDeviceQueue2" => {
            Hook::WhenNextHas(erase::<vk::PFN_vkGetDeviceQueue2>(get_device_queue2))
        }

        b"vkCreateSwapchainKHR" => {
            Hook::WhenNextHas(erase::<vk::PFN_vkCreateSwapchainKHR>(create_swapchain))
        }

        b"vkDestroySwapchainKHR" => {
            Hook::WhenNextHas(erase::<vk::PFN_vkDestroySwapchainKHR>(destroy_swapchain))
        }

        b"vkQueuePresentKHR" => {
            Hook::WhenNextHas(erase::<vk::PFN_vkQueuePresentKHR>(queue_present))
        }

        b"vkSetHdrMetadataEXT" => {
            Hook::WhenNextHas(erase::<vk::PFN_vkSetHdrMetadataEXT>(set_hdr_metadata))
        }

        _ => return None,
    };

    Some(hook)
}

fn surface_hook(name: &CStr) -> Option<Hook> {
    let hook = match name.to_bytes() {
        b"vkCreateWaylandSurfaceKHR" => {
            erase::<vk::PFN_vkCreateWaylandSurfaceKHR>(create_wayland_surface)
        }

        b"vkDestroySurfaceKHR" => erase::<vk::PFN_vkDestroySurfaceKHR>(destroy_surface),
        _ => return None,
    };

    Some(Hook::WhenNextHas(hook))
}

fn instance_hook(name: &CStr) -> Option<vk::PFN_vkVoidFunction> {
    let hook = match name.to_bytes() {
        b"vkGetInstanceProcAddr" => erase::<vk::PFN_vkGetInstanceProcAddr>(get_instance_proc_addr),
        b"vkCreateInstance" => erase::<vk::PFN_vkCreateInstance>(create_instance),
        b"vkDestroyInstance" => erase::<vk::PFN_vkDestroyInstance>(destroy_instance),
        b"vkCreateDevice" => erase::<vk::PFN_vkCreateDevice>(create_device),
        _ => return None,
    };

    Some(hook)
}

unsafe extern "system" fn get_device_proc_addr(
    device: vk::Device,
    name: *const c_char,
) -> vk::PFN_vkVoidFunction {
    if name.is_null() {
        return None;
    }

    let name = unsafe { CStr::from_ptr(name) };
    let found = device_for(unsafe { dispatch_key(device) })?;

    let next = || unsafe { (found.next_get_device_proc_addr)(device, name.as_ptr()) };

    match device_hook(name) {
        Some(Hook::Always(hook)) => hook,
        Some(Hook::WhenNextHas(hook)) => next().and(hook),
        None => next(),
    }
}

unsafe extern "system" fn get_instance_proc_addr(
    instance: vk::Instance,
    name: *const c_char,
) -> vk::PFN_vkVoidFunction {
    if name.is_null() {
        return None;
    }

    let name = unsafe { CStr::from_ptr(name) };

    if let Some(hook) = instance_hook(name) {
        return hook;
    }

    let found = instance_for(unsafe { dispatch_key(instance) })?;
    let next = || unsafe { (found.next_get_instance_proc_addr)(instance, name.as_ptr()) };

    match surface_hook(name).or_else(|| device_hook(name)) {
        Some(Hook::Always(hook)) => hook,
        Some(Hook::WhenNextHas(hook)) => next().and(hook),
        None => next(),
    }
}

#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkNegotiateLoaderLayerInterfaceVersion(
    interface: *mut std::ffi::c_void,
) -> vk::Result {
    let interface = interface.cast::<NegotiateLayerInterface>();

    if interface.is_null() {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }

    let interface = unsafe { &mut *interface };

    if interface.s_type != NEGOTIATE_INTERFACE_STRUCT
        || interface.loader_layer_interface_version < LOADER_INTERFACE_VERSION
    {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    }

    interface.loader_layer_interface_version = LOADER_INTERFACE_VERSION;
    interface.get_instance_proc_addr = Some(get_instance_proc_addr);
    interface.get_device_proc_addr = Some(get_device_proc_addr);
    interface.get_physical_device_proc_addr = None;
    vk::Result::SUCCESS
}
