use std::{
    ffi::{CStr, c_char},
    sync::Arc,
};

use ash::vk;
use parking_lot::Mutex;

use crate::{
    instance::{CaptureInstanceFns, Instance, REQUIRED_API, instance_for},
    link::link as host_link,
    loader::{SetDeviceLoaderData, cast, dispatch_key, take_device_link},
    swapchain::Swapchain,
};

const REQUIRED_EXTENSIONS: [&CStr; 4] = [
    c"VK_KHR_external_memory_fd",
    c"VK_EXT_external_memory_dma_buf",
    c"VK_EXT_image_drm_format_modifier",
    c"VK_KHR_external_semaphore_fd",
];
const FOREIGN_QUEUE_EXTENSION: &CStr = c"VK_EXT_queue_family_foreign";

pub(crate) struct PassThroughFns {
    pub destroy_device: vk::PFN_vkDestroyDevice,
    pub get_device_queue: vk::PFN_vkGetDeviceQueue,
    pub get_device_queue2: Option<vk::PFN_vkGetDeviceQueue2>,
    pub create_swapchain: Option<vk::PFN_vkCreateSwapchainKHR>,
    pub destroy_swapchain: Option<vk::PFN_vkDestroySwapchainKHR>,
    pub get_swapchain_images: Option<vk::PFN_vkGetSwapchainImagesKHR>,
    pub queue_present: Option<vk::PFN_vkQueuePresentKHR>,
    pub set_hdr_metadata: Option<vk::PFN_vkSetHdrMetadataEXT>,
}

pub(crate) struct CaptureFns {
    pub queue_submit: vk::PFN_vkQueueSubmit,
    pub create_image: vk::PFN_vkCreateImage,
    pub destroy_image: vk::PFN_vkDestroyImage,
    pub get_image_memory_requirements: vk::PFN_vkGetImageMemoryRequirements,
    pub allocate_memory: vk::PFN_vkAllocateMemory,
    pub free_memory: vk::PFN_vkFreeMemory,
    pub bind_image_memory: vk::PFN_vkBindImageMemory,
    pub get_memory_fd: vk::PFN_vkGetMemoryFdKHR,
    pub get_image_subresource_layout: vk::PFN_vkGetImageSubresourceLayout,
    pub get_image_drm_format_modifier_properties: vk::PFN_vkGetImageDrmFormatModifierPropertiesEXT,
    pub create_command_pool: vk::PFN_vkCreateCommandPool,
    pub destroy_command_pool: vk::PFN_vkDestroyCommandPool,
    pub allocate_command_buffers: vk::PFN_vkAllocateCommandBuffers,
    pub begin_command_buffer: vk::PFN_vkBeginCommandBuffer,
    pub end_command_buffer: vk::PFN_vkEndCommandBuffer,
    pub cmd_pipeline_barrier: vk::PFN_vkCmdPipelineBarrier,
    pub cmd_copy_image: vk::PFN_vkCmdCopyImage,
    pub create_fence: vk::PFN_vkCreateFence,
    pub destroy_fence: vk::PFN_vkDestroyFence,
    pub reset_fences: vk::PFN_vkResetFences,
    pub get_fence_status: vk::PFN_vkGetFenceStatus,
    pub wait_for_fences: vk::PFN_vkWaitForFences,
    pub create_semaphore: vk::PFN_vkCreateSemaphore,
    pub destroy_semaphore: vk::PFN_vkDestroySemaphore,
    pub get_semaphore_fd: vk::PFN_vkGetSemaphoreFdKHR,
}

pub(crate) struct CaptureDevice {
    pub fns: CaptureFns,
    pub instance: Arc<Instance>,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    pub queue_families: Vec<vk::QueueFamilyProperties>,
    pub release_family: u32,
    pub set_loader_data: SetDeviceLoaderData,
}

impl CaptureDevice {
    pub(crate) fn instance_fns(&self) -> Option<&CaptureInstanceFns> {
        self.instance.fns.capture.as_ref()
    }
}

pub(crate) struct Device {
    pub handle: vk::Device,
    pub physical: vk::PhysicalDevice,
    pub next_get_device_proc_addr: vk::PFN_vkGetDeviceProcAddr,
    pub fns: PassThroughFns,
    pub capture: Option<CaptureDevice>,
    queues: Mutex<Vec<(vk::Queue, u32)>>,
    pub swapchains: Mutex<Vec<(vk::SwapchainKHR, Arc<Mutex<Swapchain>>)>>,
}

impl Device {
    pub(crate) unsafe fn load<F: Copy>(&self, name: &CStr) -> Option<F> {
        unsafe { cast((self.next_get_device_proc_addr)(self.handle, name.as_ptr())) }
    }

    pub(crate) fn queue_family(&self, queue: vk::Queue) -> Option<u32> {
        self.queues
            .lock()
            .iter()
            .find(|(candidate, _)| *candidate == queue)
            .map(|(_, family)| *family)
    }

    fn remember_queue(&self, queue: vk::Queue, family: u32) {
        let mut queues = self.queues.lock();

        if !queues.iter().any(|(candidate, _)| *candidate == queue) {
            queues.push((queue, family));
        }
    }

    pub(crate) fn swapchain(&self, handle: vk::SwapchainKHR) -> Option<Arc<Mutex<Swapchain>>> {
        self.swapchains
            .lock()
            .iter()
            .find(|(candidate, _)| *candidate == handle)
            .map(|(_, swapchain)| Arc::clone(swapchain))
    }
}

static DEVICES: Mutex<Vec<(usize, Arc<Device>)>> = Mutex::new(Vec::new());

pub(crate) fn device_for(key: usize) -> Option<Arc<Device>> {
    DEVICES
        .lock()
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, device)| Arc::clone(device))
}

unsafe fn supported_extensions(
    instance: &Instance,
    physical: vk::PhysicalDevice,
) -> Vec<vk::ExtensionProperties> {
    let enumerate = instance.fns.enumerate_device_extension_properties;
    let mut count = 0;

    if unsafe {
        enumerate(
            physical,
            std::ptr::null(),
            &raw mut count,
            std::ptr::null_mut(),
        )
    } != vk::Result::SUCCESS
    {
        return Vec::new();
    }

    let mut properties = vec![vk::ExtensionProperties::default(); count as usize];

    let result = unsafe {
        enumerate(
            physical,
            std::ptr::null(),
            &raw mut count,
            properties.as_mut_ptr(),
        )
    };

    if result != vk::Result::SUCCESS && result != vk::Result::INCOMPLETE {
        return Vec::new();
    }

    properties.truncate(count as usize);
    properties
}

fn has_extension(properties: &[vk::ExtensionProperties], name: &CStr) -> bool {
    properties
        .iter()
        .any(|property| property.extension_name_as_c_str() == Ok(name))
}

unsafe fn requested(info: &vk::DeviceCreateInfo<'_>) -> Vec<*const c_char> {
    if info.pp_enabled_extension_names.is_null() {
        return Vec::new();
    }

    unsafe {
        std::slice::from_raw_parts(
            info.pp_enabled_extension_names,
            info.enabled_extension_count as usize,
        )
    }
    .to_vec()
}

fn already_requested(names: &[*const c_char], name: &CStr) -> bool {
    names
        .iter()
        .any(|candidate| !candidate.is_null() && unsafe { CStr::from_ptr(*candidate) } == name)
}

struct ExtensionPlan {
    names: Vec<*const c_char>,
    foreign: bool,
}

unsafe fn plan_extensions(
    instance: &Instance,
    physical: vk::PhysicalDevice,
    info: &vk::DeviceCreateInfo<'_>,
) -> Option<ExtensionPlan> {
    instance.fns.capture.as_ref()?;

    let mut properties = vk::PhysicalDeviceProperties::default();

    unsafe { (instance.fns.get_physical_device_properties)(physical, &raw mut properties) };

    if properties.api_version < REQUIRED_API {
        return None;
    }

    let supported = unsafe { supported_extensions(instance, physical) };

    if !REQUIRED_EXTENSIONS
        .iter()
        .all(|name| has_extension(&supported, name))
    {
        return None;
    }

    let mut names = unsafe { requested(info) };
    let foreign = has_extension(&supported, FOREIGN_QUEUE_EXTENSION);
    let wanted = REQUIRED_EXTENSIONS
        .iter()
        .chain(foreign.then_some(&FOREIGN_QUEUE_EXTENSION));

    for name in wanted {
        if !already_requested(&names, name) {
            names.push(name.as_ptr());
        }
    }

    Some(ExtensionPlan { names, foreign })
}

unsafe fn load_capture_fns(device: &Device) -> Option<CaptureFns> {
    unsafe {
        Some(CaptureFns {
            queue_submit: device.load(c"vkQueueSubmit")?,
            create_image: device.load(c"vkCreateImage")?,
            destroy_image: device.load(c"vkDestroyImage")?,
            get_image_memory_requirements: device.load(c"vkGetImageMemoryRequirements")?,
            allocate_memory: device.load(c"vkAllocateMemory")?,
            free_memory: device.load(c"vkFreeMemory")?,
            bind_image_memory: device.load(c"vkBindImageMemory")?,
            get_memory_fd: device.load(c"vkGetMemoryFdKHR")?,
            get_image_subresource_layout: device.load(c"vkGetImageSubresourceLayout")?,
            get_image_drm_format_modifier_properties: device
                .load(c"vkGetImageDrmFormatModifierPropertiesEXT")?,
            create_command_pool: device.load(c"vkCreateCommandPool")?,
            destroy_command_pool: device.load(c"vkDestroyCommandPool")?,
            allocate_command_buffers: device.load(c"vkAllocateCommandBuffers")?,
            begin_command_buffer: device.load(c"vkBeginCommandBuffer")?,
            end_command_buffer: device.load(c"vkEndCommandBuffer")?,
            cmd_pipeline_barrier: device.load(c"vkCmdPipelineBarrier")?,
            cmd_copy_image: device.load(c"vkCmdCopyImage")?,
            create_fence: device.load(c"vkCreateFence")?,
            destroy_fence: device.load(c"vkDestroyFence")?,
            reset_fences: device.load(c"vkResetFences")?,
            get_fence_status: device.load(c"vkGetFenceStatus")?,
            wait_for_fences: device.load(c"vkWaitForFences")?,
            create_semaphore: device.load(c"vkCreateSemaphore")?,
            destroy_semaphore: device.load(c"vkDestroySemaphore")?,
            get_semaphore_fd: device.load(c"vkGetSemaphoreFdKHR")?,
        })
    }
}

unsafe fn exports_sync_files(fns: &CaptureInstanceFns, physical: vk::PhysicalDevice) -> bool {
    let info = vk::PhysicalDeviceExternalSemaphoreInfo::default()
        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    let mut properties = vk::ExternalSemaphoreProperties::default();

    unsafe {
        (fns.get_physical_device_external_semaphore_properties)(
            physical,
            &raw const info,
            &raw mut properties,
        );
    }

    properties
        .external_semaphore_features
        .contains(vk::ExternalSemaphoreFeatureFlags::EXPORTABLE)
}

unsafe fn queue_families(
    fns: &CaptureInstanceFns,
    physical: vk::PhysicalDevice,
) -> Vec<vk::QueueFamilyProperties> {
    let mut count = 0;

    unsafe {
        (fns.get_physical_device_queue_family_properties)(
            physical,
            &raw mut count,
            std::ptr::null_mut(),
        );
    }

    let mut families = vec![vk::QueueFamilyProperties::default(); count as usize];

    unsafe {
        (fns.get_physical_device_queue_family_properties)(
            physical,
            &raw mut count,
            families.as_mut_ptr(),
        );
    }

    families.truncate(count as usize);
    families
}

unsafe fn capture_device(
    device: &Device,
    instance: &Arc<Instance>,
    foreign: bool,
    set_loader_data: Option<SetDeviceLoaderData>,
) -> Option<CaptureDevice> {
    let instance_fns = instance.fns.capture.as_ref()?;
    let set_loader_data = set_loader_data?;
    let fns = unsafe { load_capture_fns(device) }?;

    if !unsafe { exports_sync_files(instance_fns, device.physical) } {
        return None;
    }

    let mut memory = vk::PhysicalDeviceMemoryProperties::default();

    unsafe {
        (instance_fns.get_physical_device_memory_properties)(device.physical, &raw mut memory);
    }

    Some(CaptureDevice {
        fns,
        instance: Arc::clone(instance),
        memory,
        queue_families: unsafe { queue_families(instance_fns, device.physical) },
        release_family: if foreign {
            vk::QUEUE_FAMILY_FOREIGN_EXT
        } else {
            vk::QUEUE_FAMILY_EXTERNAL
        },
        set_loader_data,
    })
}

pub(crate) unsafe extern "system" fn create_device(
    physical: vk::PhysicalDevice,
    info: *const vk::DeviceCreateInfo<'_>,
    allocator: *const vk::AllocationCallbacks<'_>,
    out: *mut vk::Device,
) -> vk::Result {
    let Some(instance) = instance_for(unsafe { dispatch_key(physical) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };
    let Some(chain) = (unsafe { take_device_link(info) }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    let Some(create): Option<vk::PFN_vkCreateDevice> = (unsafe {
        cast((chain.next_get_instance_proc_addr)(
            instance.handle,
            c"vkCreateDevice".as_ptr(),
        ))
    }) else {
        return vk::Result::ERROR_INITIALIZATION_FAILED;
    };

    let original = unsafe { *info };
    let plan = unsafe { plan_extensions(&instance, physical, &original) };

    let mut result = vk::Result::ERROR_INITIALIZATION_FAILED;
    let mut foreign = None;

    if let Some(plan) = &plan {
        let mut extended = original;

        extended.enabled_extension_count = u32::try_from(plan.names.len()).unwrap_or(u32::MAX);
        extended.pp_enabled_extension_names = plan.names.as_ptr();

        result = unsafe { create(physical, &raw const extended, allocator, out) };

        if result == vk::Result::SUCCESS {
            foreign = Some(plan.foreign);
        }
    }

    if foreign.is_none() {
        result = unsafe { create(physical, info, allocator, out) };
    }

    if result != vk::Result::SUCCESS {
        return result;
    }

    let handle = unsafe { *out };
    let next_get_device_proc_addr = chain.next_get_device_proc_addr;

    let load = |name: &CStr| unsafe { next_get_device_proc_addr(handle, name.as_ptr()) };

    let (Some(destroy_device), Some(get_device_queue)) = (unsafe {
        (
            cast::<vk::PFN_vkDestroyDevice>(load(c"vkDestroyDevice")),
            cast::<vk::PFN_vkGetDeviceQueue>(load(c"vkGetDeviceQueue")),
        )
    }) else {
        return vk::Result::SUCCESS;
    };

    let mut device = Device {
        handle,
        physical,
        next_get_device_proc_addr,
        fns: PassThroughFns {
            destroy_device,
            get_device_queue,
            get_device_queue2: unsafe { cast(load(c"vkGetDeviceQueue2")) },
            create_swapchain: unsafe { cast(load(c"vkCreateSwapchainKHR")) },
            destroy_swapchain: unsafe { cast(load(c"vkDestroySwapchainKHR")) },
            get_swapchain_images: unsafe { cast(load(c"vkGetSwapchainImagesKHR")) },
            queue_present: unsafe { cast(load(c"vkQueuePresentKHR")) },
            set_hdr_metadata: unsafe { cast(load(c"vkSetHdrMetadataEXT")) },
        },
        capture: None,
        queues: Mutex::new(Vec::new()),
        swapchains: Mutex::new(Vec::new()),
    };

    if let Some(foreign) = foreign {
        device.capture =
            unsafe { capture_device(&device, &instance, foreign, chain.set_device_loader_data) };
    }

    if device.capture.is_some() {
        host_link();
    }

    let key = unsafe { dispatch_key(handle) };

    DEVICES.lock().push((key, Arc::new(device)));
    vk::Result::SUCCESS
}

pub(crate) unsafe extern "system" fn destroy_device(
    device: vk::Device,
    allocator: *const vk::AllocationCallbacks<'_>,
) {
    let key = unsafe { dispatch_key(device) };

    let removed = {
        let mut devices = DEVICES.lock();

        devices
            .iter()
            .position(|(candidate, _)| *candidate == key)
            .map(|index| devices.swap_remove(index).1)
    };

    let Some(removed) = removed else {
        return;
    };

    let swapchains = std::mem::take(&mut *removed.swapchains.lock());

    for (_, swapchain) in swapchains {
        unsafe { swapchain.lock().retire(&removed) };
    }

    unsafe { (removed.fns.destroy_device)(device, allocator) };
}

pub(crate) unsafe extern "system" fn get_device_queue(
    device: vk::Device,
    family: u32,
    index: u32,
    queue: *mut vk::Queue,
) {
    let Some(found) = device_for(unsafe { dispatch_key(device) }) else {
        return;
    };

    unsafe { (found.fns.get_device_queue)(device, family, index, queue) };

    let handle = unsafe { *queue };

    if handle != vk::Queue::null() {
        found.remember_queue(handle, family);
    }
}

pub(crate) unsafe extern "system" fn get_device_queue2(
    device: vk::Device,
    info: *const vk::DeviceQueueInfo2<'_>,
    queue: *mut vk::Queue,
) {
    let Some(found) = device_for(unsafe { dispatch_key(device) }) else {
        return;
    };
    let Some(next) = found.fns.get_device_queue2 else {
        return;
    };

    unsafe { next(device, info, queue) };

    let handle = unsafe { *queue };

    if handle != vk::Queue::null() {
        found.remember_queue(handle, unsafe { (*info).queue_family_index });
    }
}
