use std::{ffi::CStr, sync::Arc};

use ash::vk;
use parking_lot::Mutex;

use crate::loader::{cast, dispatch_key, take_instance_link};

pub(crate) const REQUIRED_API: u32 = vk::API_VERSION_1_2;

pub(crate) struct InstanceFns {
    pub destroy_instance: vk::PFN_vkDestroyInstance,
    pub enumerate_device_extension_properties: vk::PFN_vkEnumerateDeviceExtensionProperties,
    pub get_physical_device_properties: vk::PFN_vkGetPhysicalDeviceProperties,
    pub capture: Option<CaptureInstanceFns>,
}

#[allow(clippy::struct_field_names)]
pub(crate) struct CaptureInstanceFns {
    pub get_physical_device_memory_properties: vk::PFN_vkGetPhysicalDeviceMemoryProperties,
    pub get_physical_device_queue_family_properties:
        vk::PFN_vkGetPhysicalDeviceQueueFamilyProperties,
    pub get_physical_device_format_properties2: vk::PFN_vkGetPhysicalDeviceFormatProperties2,
    pub get_physical_device_image_format_properties2:
        vk::PFN_vkGetPhysicalDeviceImageFormatProperties2,
    pub get_physical_device_external_semaphore_properties:
        vk::PFN_vkGetPhysicalDeviceExternalSemaphoreProperties,
    pub get_physical_device_surface_capabilities:
        Option<vk::PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR>,
}

pub(crate) struct Instance {
    pub handle: vk::Instance,
    pub next_get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    pub api_version: u32,
    pub fns: InstanceFns,
}

impl Instance {
    pub(crate) unsafe fn load<F: Copy>(&self, name: &CStr) -> Option<F> {
        unsafe {
            cast((self.next_get_instance_proc_addr)(
                self.handle,
                name.as_ptr(),
            ))
        }
    }
}

static INSTANCES: Mutex<Vec<(usize, Arc<Instance>)>> = Mutex::new(Vec::new());

pub(crate) fn instance_for(key: usize) -> Option<Arc<Instance>> {
    INSTANCES
        .lock()
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, instance)| Arc::clone(instance))
}

unsafe fn load_fns(instance: &Instance) -> Option<InstanceFns> {
    unsafe {
        let capture = if instance.api_version >= REQUIRED_API {
            Some(CaptureInstanceFns {
                get_physical_device_memory_properties: instance
                    .load(c"vkGetPhysicalDeviceMemoryProperties")?,
                get_physical_device_queue_family_properties: instance
                    .load(c"vkGetPhysicalDeviceQueueFamilyProperties")?,
                get_physical_device_format_properties2: instance
                    .load(c"vkGetPhysicalDeviceFormatProperties2")?,
                get_physical_device_image_format_properties2: instance
                    .load(c"vkGetPhysicalDeviceImageFormatProperties2")?,
                get_physical_device_external_semaphore_properties: instance
                    .load(c"vkGetPhysicalDeviceExternalSemaphoreProperties")?,
                get_physical_device_surface_capabilities: instance
                    .load(c"vkGetPhysicalDeviceSurfaceCapabilitiesKHR"),
            })
        } else {
            None
        };

        Some(InstanceFns {
            destroy_instance: instance.load(c"vkDestroyInstance")?,
            enumerate_device_extension_properties: instance
                .load(c"vkEnumerateDeviceExtensionProperties")?,
            get_physical_device_properties: instance.load(c"vkGetPhysicalDeviceProperties")?,
            capture,
        })
    }
}

pub(crate) unsafe extern "system" fn create_instance(
    info: *const vk::InstanceCreateInfo<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    out: *mut vk::Instance,
) -> vk::Result {
    let Some(next) = (unsafe { take_instance_link(info) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let Some(create): Option<vk::PFN_vkCreateInstance> =
        (unsafe { cast(next(vk::Instance::null(), c"vkCreateInstance".as_ptr())) })
    else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    let result = unsafe { create(info, allocator, out) };

    if result != vk::Result::SUCCESS {
        return result;
    }

    let handle = unsafe { *out };
    let application = unsafe { (*info).p_application_info };
    let api_version = if application.is_null() {
        vk::API_VERSION_1_0
    } else {
        unsafe { (*application).api_version }.max(vk::API_VERSION_1_0)
    };

    let mut instance = Instance {
        handle,
        next_get_instance_proc_addr: next,
        api_version,
        fns: InstanceFns {
            destroy_instance: noop_destroy_instance,
            enumerate_device_extension_properties: noop_enumerate,
            get_physical_device_properties: noop_properties,
            capture: None,
        },
    };

    if let Some(fns) = unsafe { load_fns(&instance) } {
        instance.fns = fns;
    }

    let key = unsafe { dispatch_key(handle) };

    INSTANCES.lock().push((key, Arc::new(instance)));
    vk::Result::SUCCESS
}

pub(crate) unsafe extern "system" fn destroy_instance(
    instance: vk::Instance,
    allocator: *const vk::AllocationCallbacks<'_>,
) {
    let key = unsafe { dispatch_key(instance) };

    let removed = {
        let mut instances = INSTANCES.lock();

        instances
            .iter()
            .position(|(candidate, _)| *candidate == key)
            .map(|index| instances.swap_remove(index).1)
    };

    if let Some(removed) = removed {
        unsafe { (removed.fns.destroy_instance)(instance, allocator) };
    }
}

unsafe extern "system" fn noop_destroy_instance(
    _instance: vk::Instance,
    _allocator: *const vk::AllocationCallbacks<'_>,
) {
}

unsafe extern "system" fn noop_enumerate(
    _physical: vk::PhysicalDevice,
    _layer: *const std::ffi::c_char,
    count: *mut u32,
    _properties: *mut vk::ExtensionProperties,
) -> vk::Result {
    unsafe { *count = 0 };
    vk::Result::SUCCESS
}

unsafe extern "system" fn noop_properties(
    _physical: vk::PhysicalDevice,
    _properties: *mut vk::PhysicalDeviceProperties,
) {
}
