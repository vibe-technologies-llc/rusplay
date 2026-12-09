pub const IMPORT_CACHE_ENTRIES: usize = 16;

const NORMALIZED_PLANE_FEATURES: wgpu::Features = wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;

#[cfg(windows)]
const IMPORT_FEATURES: wgpu::Features = NORMALIZED_PLANE_FEATURES
    .union(wgpu::Features::TEXTURE_FORMAT_NV12)
    .union(wgpu::Features::TEXTURE_FORMAT_P010);
#[cfg(not(windows))]
const IMPORT_FEATURES: wgpu::Features = NORMALIZED_PLANE_FEATURES;

pub fn device_descriptor(adapter: &wgpu::Adapter) -> wgpu::DeviceDescriptor<'static> {
    wgpu::DeviceDescriptor {
        label: Some("rusplay"),
        required_features: adapter.features() & IMPORT_FEATURES,
        ..wgpu::DeviceDescriptor::default()
    }
}

pub fn release_after_submission(queue: &wgpu::Queue, lease: impl Send + 'static) {
    queue.on_submitted_work_done(move || drop(lease));
}

#[cfg(not(target_os = "linux"))]
pub async fn request_fence_wait_device(
    adapter: &wgpu::Adapter,
    label: &'static str,
) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some(label),
            ..device_descriptor(adapter)
        })
        .await
}
