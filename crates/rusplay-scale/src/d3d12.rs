mod format;

use std::{
    collections::VecDeque,
    os::windows::io::{AsRawHandle, BorrowedHandle},
};

use rusplay_core::Resolution;
use wgpu::hal::{api::Dx12, dx12};
use windows::Win32::{
    Foundation::HANDLE,
    Graphics::Direct3D12::{ID3D12Device, ID3D12Resource},
};

pub use self::format::{SharedPlanarFormat, SharedTextureFormat};
use crate::{IMPORT_CACHE_ENTRIES, NormalizedPlanes, ScaleError, SourceChannels};

const SHARED_USAGE: wgpu::TextureUsages =
    wgpu::TextureUsages::TEXTURE_BINDING.union(wgpu::TextureUsages::COPY_SRC);
const PLANAR_USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING;

#[derive(Clone, Debug)]
pub struct SharedTexture {
    format: SharedTextureFormat,
    resolution: Resolution,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    linear_view: Option<wgpu::TextureView>,
}

impl SharedTexture {
    pub fn format(&self) -> SharedTextureFormat {
        self.format
    }

    pub fn resolution(&self) -> Resolution {
        self.resolution
    }

    pub fn plane_count(&self) -> usize {
        1
    }

    pub fn texture(&self, plane: usize) -> Option<&wgpu::Texture> {
        (plane == 0).then_some(&self.texture)
    }

    pub fn view(&self, plane: usize) -> Option<&wgpu::TextureView> {
        (plane == 0).then_some(&self.view)
    }

    pub fn channels(&self) -> Option<SourceChannels> {
        Some(self.format.channels())
    }

    pub fn linear_view(&self) -> Option<&wgpu::TextureView> {
        self.linear_view.as_ref()
    }

    pub fn release(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &self.texture,
                selector: None,
                state: wgpu::TextureUses::PRESENT,
            }),
        );
    }
}

#[derive(Clone, Debug)]
pub struct SharedPlanes {
    format: SharedPlanarFormat,
    texture: wgpu::Texture,
    planes: NormalizedPlanes,
}

impl SharedPlanes {
    pub fn format(&self) -> SharedPlanarFormat {
        self.format
    }

    pub fn planes(&self) -> &NormalizedPlanes {
        &self.planes
    }

    pub fn release(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &self.texture,
                selector: None,
                state: wgpu::TextureUses::PRESENT,
            }),
        );
    }
}

#[derive(Debug)]
pub struct SharedTextureImporter {
    device: wgpu::Device,
    raw: ID3D12Device,
    cache: VecDeque<(u64, SharedTexture)>,
    planar_cache: VecDeque<(u64, SharedPlanes)>,
}

impl SharedTextureImporter {
    pub fn new(device: &wgpu::Device) -> Result<Self, ScaleError> {
        Ok(Self {
            device: device.clone(),
            raw: raw_device(device)?,
            cache: VecDeque::with_capacity(IMPORT_CACHE_ENTRIES),
            planar_cache: VecDeque::with_capacity(IMPORT_CACHE_ENTRIES),
        })
    }

    pub fn import(
        &mut self,
        handle: BorrowedHandle<'_>,
        allocation: u64,
    ) -> Result<SharedTexture, ScaleError> {
        if let Some((_, texture)) = self.cache.iter().find(|(cached, _)| *cached == allocation) {
            return Ok(texture.clone());
        }

        let texture = self.import_uncached(handle)?;

        if self.cache.len() == IMPORT_CACHE_ENTRIES {
            self.cache.pop_front();
        }

        self.cache.push_back((allocation, texture.clone()));
        Ok(texture)
    }

    pub fn import_planes(
        &mut self,
        handle: BorrowedHandle<'_>,
        allocation: u64,
    ) -> Result<SharedPlanes, ScaleError> {
        if let Some((_, planes)) = self
            .planar_cache
            .iter()
            .find(|(cached, _)| *cached == allocation)
        {
            return Ok(planes.clone());
        }

        let planes = self.import_planes_uncached(handle)?;

        if self.planar_cache.len() == IMPORT_CACHE_ENTRIES {
            self.planar_cache.pop_front();
        }

        self.planar_cache.push_back((allocation, planes.clone()));
        Ok(planes)
    }

    pub fn forget(&mut self, allocation: u64) {
        self.cache.retain(|(cached, _)| *cached != allocation);
        self.planar_cache
            .retain(|(cached, _)| *cached != allocation);
    }

    fn open(&self, handle: BorrowedHandle<'_>) -> Result<ID3D12Resource, ScaleError> {
        let mut opened: Option<ID3D12Resource> = None;

        unsafe {
            self.raw
                .OpenSharedHandle(HANDLE(handle.as_raw_handle()), &raw mut opened)
        }
        .map_err(ScaleError::SharedTextureOpen)?;

        opened.ok_or(ScaleError::SharedTextureMissing)
    }

    fn import_planes_uncached(
        &self,
        handle: BorrowedHandle<'_>,
    ) -> Result<SharedPlanes, ScaleError> {
        let resource = self.open(handle)?;
        let desc = unsafe { resource.GetDesc() };
        let format = SharedPlanarFormat::from_dxgi(desc.Format)
            .ok_or(ScaleError::SharedTextureFormatUnsupported(desc.Format.0))?;
        let extent_error = ScaleError::SharedTextureExtentUnsupported {
            width: desc.Width,
            height: desc.Height,
        };

        let width = u32::try_from(desc.Width).map_err(|_| extent_error.clone())?;

        let resolution = Resolution::new(width, desc.Height);

        crate::check_extent(&self.device, resolution).map_err(|_| extent_error)?;

        let size = wgpu::Extent3d {
            width,
            height: desc.Height,
            depth_or_array_layers: 1,
        };
        let texture_format = format.texture_format();

        let hal = unsafe {
            dx12::Device::texture_from_raw(
                resource,
                texture_format,
                wgpu::TextureDimension::D2,
                size,
                1,
                1,
                None,
            )
        };
        let texture = unsafe {
            self.device.create_texture_from_hal::<Dx12>(
                hal,
                &wgpu::TextureDescriptor {
                    label: Some("rusplay shared planes"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: texture_format,
                    usage: PLANAR_USAGE,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::TextureUses::PRESENT,
                true,
            )
        };
        let plane = |aspect: wgpu::TextureAspect| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                format: texture_format.aspect_specific_format(aspect),
                aspect,
                ..Default::default()
            })
        };

        let planes = NormalizedPlanes {
            luma: plane(wgpu::TextureAspect::Plane0),
            chroma: plane(wgpu::TextureAspect::Plane1),
            format: format.pixel_format(),
            resolution,
        };

        Ok(SharedPlanes {
            format,
            texture,
            planes,
        })
    }

    fn import_uncached(&self, handle: BorrowedHandle<'_>) -> Result<SharedTexture, ScaleError> {
        let resource = self.open(handle)?;
        let desc = unsafe { resource.GetDesc() };
        let format = SharedTextureFormat::from_dxgi(desc.Format)
            .ok_or(ScaleError::SharedTextureFormatUnsupported(desc.Format.0))?;
        let width =
            u32::try_from(desc.Width).map_err(|_| ScaleError::SharedTextureExtentUnsupported {
                width: desc.Width,
                height: desc.Height,
            })?;

        let resolution = Resolution::new(width, desc.Height);

        crate::check_extent(&self.device, resolution).map_err(|_| {
            ScaleError::SharedTextureExtentUnsupported {
                width: desc.Width,
                height: desc.Height,
            }
        })?;

        let size = wgpu::Extent3d {
            width,
            height: desc.Height,
            depth_or_array_layers: 1,
        };
        let linear = format
            .linear_format()
            .filter(|_| format::is_typeless(desc.Format));
        let view_formats: Vec<wgpu::TextureFormat> = linear.into_iter().collect();
        let texture_format = format.texture_format();

        let hal = unsafe {
            dx12::Device::texture_from_raw(
                resource,
                texture_format,
                wgpu::TextureDimension::D2,
                size,
                1,
                1,
                None,
            )
        };
        let texture = unsafe {
            self.device.create_texture_from_hal::<Dx12>(
                hal,
                &wgpu::TextureDescriptor {
                    label: Some("rusplay shared texture"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: texture_format,
                    usage: SHARED_USAGE,
                    view_formats: &view_formats,
                    texture_binding_view_dimension: None,
                },
                wgpu::TextureUses::PRESENT,
                true,
            )
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let linear_view = linear.map(|format| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                ..Default::default()
            })
        });

        Ok(SharedTexture {
            format,
            resolution,
            texture,
            view,
            linear_view,
        })
    }
}

pub(crate) fn raw_device(device: &wgpu::Device) -> Result<ID3D12Device, ScaleError> {
    let hal = unsafe { device.as_hal::<Dx12>() }.ok_or(ScaleError::SharedMemoryNeedsDx12)?;

    Ok(hal.raw_device().clone())
}

pub fn adapter_luid(adapter: &wgpu::Adapter) -> Option<u64> {
    let hal = unsafe { adapter.as_hal::<Dx12>() }?;
    let desc = unsafe { hal.raw_adapter().GetDesc1() }.ok()?;
    let luid = desc.AdapterLuid;

    Some(u64::from(luid.HighPart.cast_unsigned()) << 32 | u64::from(luid.LowPart))
}
