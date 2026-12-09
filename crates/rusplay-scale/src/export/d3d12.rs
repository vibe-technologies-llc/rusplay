use std::os::windows::io::{FromRawHandle, OwnedHandle};

use wgpu::hal::{api::Dx12, dx12};
use windows::Win32::{
    Foundation::GENERIC_ALL,
    Graphics::{
        Direct3D12::{
            D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON,
            D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12Device, ID3D12Resource,
        },
        Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC},
    },
};

use crate::{ScaleError, d3d12::raw_device};

pub(crate) struct ExportedBuffer {
    pub buffer: wgpu::Buffer,
    pub shared: OwnedHandle,
    pub allocation_size: u64,
    pub dedicated: bool,
}

pub(crate) struct Exporter {
    raw: ID3D12Device,
}

impl Exporter {
    pub fn new(device: &wgpu::Device) -> Result<Self, ScaleError> {
        Ok(Self {
            raw: raw_device(device).map_err(|_| ScaleError::MemoryExportNeedsDx12)?,
        })
    }

    pub fn export(&self, device: &wgpu::Device, size: u64) -> Result<ExportedBuffer, ScaleError> {
        let desc = buffer_desc(size);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let mut created: Option<ID3D12Resource> = None;

        unsafe {
            self.raw.CreateCommittedResource(
                &raw const heap,
                D3D12_HEAP_FLAG_SHARED,
                &raw const desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &raw mut created,
            )
        }
        .map_err(ScaleError::MemoryExportCreate)?;

        let resource = created.ok_or(ScaleError::MemoryExportMissing)?;
        let raw_handle = unsafe {
            self.raw
                .CreateSharedHandle(&resource, None, GENERIC_ALL.0, None)
        }
        .map_err(ScaleError::MemoryExportSharedHandle)?;
        let shared = unsafe { OwnedHandle::from_raw_handle(raw_handle.0) };
        let allocation_size = unsafe { self.raw.GetResourceAllocationInfo(0, &[desc]) }.SizeInBytes;

        let hal_buffer = unsafe { dx12::Device::buffer_from_raw(resource, size, None) };
        let buffer = unsafe {
            device.create_buffer_from_hal::<Dx12>(
                hal_buffer,
                &wgpu::BufferDescriptor {
                    label: Some("rusplay-exported-yuv-frame"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            )
        };

        Ok(ExportedBuffer {
            buffer,
            shared,
            allocation_size,
            dedicated: true,
        })
    }
}

const fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    }
}
