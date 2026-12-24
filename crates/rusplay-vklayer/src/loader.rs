use std::ffi::{c_char, c_void};

use ash::vk;

pub(crate) type SetDeviceLoaderData =
    unsafe extern "system" fn(device: vk::Device, object: *mut c_void) -> vk::Result;

type GetPhysicalDeviceProcAddr = unsafe extern "system" fn(
    instance: vk::Instance,
    name: *const c_char,
) -> vk::PFN_vkVoidFunction;

pub(crate) const NEGOTIATE_INTERFACE_STRUCT: u32 = 1;
pub(crate) const LOADER_INTERFACE_VERSION: u32 = 2;

const LAYER_LINK_INFO: u32 = 0;
const LOADER_DATA_CALLBACK: u32 = 1;

#[repr(C)]
pub(crate) struct NegotiateLayerInterface {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub loader_layer_interface_version: u32,
    pub get_instance_proc_addr: Option<vk::PFN_vkGetInstanceProcAddr>,
    pub get_device_proc_addr: Option<vk::PFN_vkGetDeviceProcAddr>,
    pub get_physical_device_proc_addr: Option<GetPhysicalDeviceProcAddr>,
}

#[repr(C)]
struct LayerInstanceLink {
    next: *mut LayerInstanceLink,
    next_get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    next_get_physical_device_proc_addr: Option<GetPhysicalDeviceProcAddr>,
}

#[repr(C)]
union LayerInstanceUnion {
    layer_info: *mut LayerInstanceLink,
    other: [usize; 2],
}

#[repr(C)]
struct LayerInstanceCreateInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    function: u32,
    u: LayerInstanceUnion,
}

#[repr(C)]
struct LayerDeviceLink {
    next: *mut LayerDeviceLink,
    next_get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    next_get_device_proc_addr: vk::PFN_vkGetDeviceProcAddr,
}

#[repr(C)]
union LayerDeviceUnion {
    layer_info: *mut LayerDeviceLink,
    set_device_loader_data: Option<SetDeviceLoaderData>,
}

#[repr(C)]
struct LayerDeviceCreateInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    function: u32,
    u: LayerDeviceUnion,
}

unsafe fn find<T>(mut next: *const c_void, s_type: vk::StructureType, function: u32) -> *mut T {
    while !next.is_null() {
        let base = next.cast::<LayerInstanceCreateInfo>();

        let (found_type, found_function, following) =
            unsafe { ((*base).s_type, (*base).function, (*base).p_next) };

        if found_type == s_type && found_function == function {
            return next.cast::<T>().cast_mut();
        }

        next = following;
    }

    std::ptr::null_mut()
}

pub(crate) unsafe fn take_instance_link(
    info: *const vk::InstanceCreateInfo<'_>,
) -> Option<vk::PFN_vkGetInstanceProcAddr> {
    let chain = unsafe { (*info).p_next };
    let found: *mut LayerInstanceCreateInfo = unsafe {
        find(
            chain,
            vk::StructureType::LOADER_INSTANCE_CREATE_INFO,
            LAYER_LINK_INFO,
        )
    };

    if found.is_null() {
        return None;
    }

    unsafe {
        let link = (*found).u.layer_info;

        if link.is_null() {
            return None;
        }

        let next = (*link).next_get_instance_proc_addr;

        (*found).u.layer_info = (*link).next;
        Some(next)
    }
}

pub(crate) struct DeviceLink {
    pub next_get_instance_proc_addr: vk::PFN_vkGetInstanceProcAddr,
    pub next_get_device_proc_addr: vk::PFN_vkGetDeviceProcAddr,
    pub set_device_loader_data: Option<SetDeviceLoaderData>,
}

pub(crate) unsafe fn take_device_link(info: *const vk::DeviceCreateInfo<'_>) -> Option<DeviceLink> {
    let chain = unsafe { (*info).p_next };
    let found: *mut LayerDeviceCreateInfo = unsafe {
        find(
            chain,
            vk::StructureType::LOADER_DEVICE_CREATE_INFO,
            LAYER_LINK_INFO,
        )
    };
    let callback: *mut LayerDeviceCreateInfo = unsafe {
        find(
            chain,
            vk::StructureType::LOADER_DEVICE_CREATE_INFO,
            LOADER_DATA_CALLBACK,
        )
    };

    if found.is_null() {
        return None;
    }

    unsafe {
        let link = (*found).u.layer_info;

        if link.is_null() {
            return None;
        }

        let taken = DeviceLink {
            next_get_instance_proc_addr: (*link).next_get_instance_proc_addr,
            next_get_device_proc_addr: (*link).next_get_device_proc_addr,
            set_device_loader_data: if callback.is_null() {
                None
            } else {
                (*callback).u.set_device_loader_data
            },
        };

        (*found).u.layer_info = (*link).next;
        Some(taken)
    }
}

pub(crate) unsafe fn cast<F: Copy>(function: vk::PFN_vkVoidFunction) -> Option<F> {
    const {
        assert!(size_of::<F>() == size_of::<unsafe extern "system" fn()>());
    }

    function.map(|function| unsafe {
        std::mem::transmute_copy::<unsafe extern "system" fn(), F>(&function)
    })
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn erase<F: Copy>(function: F) -> vk::PFN_vkVoidFunction {
    const {
        assert!(size_of::<F>() == size_of::<unsafe extern "system" fn()>());
    }

    Some(unsafe { std::mem::transmute_copy::<F, unsafe extern "system" fn()>(&function) })
}

pub(crate) unsafe fn dispatch_key<T: vk::Handle>(handle: T) -> usize {
    let raw = handle.as_raw();

    if raw == 0 {
        return 0;
    }

    let pointer = usize::try_from(raw).unwrap_or(0) as *const usize;

    unsafe { pointer.read() }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    const WORD: usize = size_of::<usize>();

    #[test]
    fn the_loader_structs_follow_the_c_layout_on_either_word_size() {
        let negotiation = [
            offset_of!(NegotiateLayerInterface, s_type),
            offset_of!(NegotiateLayerInterface, p_next),
            offset_of!(NegotiateLayerInterface, loader_layer_interface_version),
            offset_of!(NegotiateLayerInterface, get_instance_proc_addr),
            offset_of!(NegotiateLayerInterface, get_device_proc_addr),
            offset_of!(NegotiateLayerInterface, get_physical_device_proc_addr),
        ];
        let instance = [
            offset_of!(LayerInstanceCreateInfo, s_type),
            offset_of!(LayerInstanceCreateInfo, p_next),
            offset_of!(LayerInstanceCreateInfo, function),
            offset_of!(LayerInstanceCreateInfo, u),
        ];
        let device = [
            offset_of!(LayerDeviceCreateInfo, s_type),
            offset_of!(LayerDeviceCreateInfo, p_next),
            offset_of!(LayerDeviceCreateInfo, function),
            offset_of!(LayerDeviceCreateInfo, u),
        ];

        assert_eq!(
            negotiation,
            [0, WORD, 2 * WORD, 3 * WORD, 4 * WORD, 5 * WORD]
        );
        assert_eq!(instance, [0, WORD, 2 * WORD, 3 * WORD]);
        assert_eq!(device, [0, WORD, 2 * WORD, 3 * WORD]);
        assert_eq!(size_of::<LayerInstanceLink>(), 3 * WORD);
        assert_eq!(size_of::<LayerDeviceLink>(), 3 * WORD);
    }
}
