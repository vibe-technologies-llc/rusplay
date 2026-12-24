use std::{
    os::windows::io::{AsHandle, OwnedHandle},
    sync::Arc,
};

use parking_lot::Mutex;
use rusplay_core::Resolution;
use windows::Win32::Graphics::{
    Direct3D11::{D3D11_BOX, ID3D11Texture2D},
    Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R16G16B16A16_FLOAT},
};

use crate::{
    CaptureError, DESKTOP_FOURCC, DrmFourcc, FrameBuffer, SCRGB_FOURCC, ShmBytes, ShmFallback,
    bytes_per_pixel,
    dxgi::device::{Device, SharedPool},
};

const IDLE_SHM_BUFFERS: usize = 3;

pub(crate) type IdleBytes = Arc<Mutex<Vec<Vec<u8>>>>;

pub(crate) fn fourcc_of(format: DXGI_FORMAT) -> DrmFourcc {
    if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
        SCRGB_FOURCC
    } else {
        DESKTOP_FOURCC
    }
}

pub(crate) struct FrameBuffers {
    size: Resolution,
    format: DXGI_FORMAT,
    fallback: ShmFallback,
    idle: IdleBytes,
    pool: Option<SharedPool>,
    staging: Option<ID3D11Texture2D>,
}

impl FrameBuffers {
    pub fn new(
        size: Resolution,
        format: DXGI_FORMAT,
        fallback: ShmFallback,
        idle: IdleBytes,
    ) -> Self {
        Self {
            size,
            format,
            fallback,
            idle,
            pool: None,
            staging: None,
        }
    }

    pub const fn size(&self) -> Resolution {
        self.size
    }

    pub const fn format(&self) -> DXGI_FORMAT {
        self.format
    }

    pub fn fits(&self, size: Resolution, format: DXGI_FORMAT) -> bool {
        self.size == size && self.format == format
    }

    pub fn fill(
        &mut self,
        device: &Device,
        source: &ID3D11Texture2D,
        origin: Option<(u32, u32)>,
    ) -> Result<Option<FrameBuffer>, CaptureError> {
        if self.fallback.is_requested() {
            self.read_back(device, source, origin).map(Some)
        } else {
            self.share(device, source, origin)
        }
    }

    fn share(
        &mut self,
        device: &Device,
        source: &ID3D11Texture2D,
        origin: Option<(u32, u32)>,
    ) -> Result<Option<FrameBuffer>, CaptureError> {
        if self.pool.is_none() {
            self.pool = Some(SharedPool::new(device, self.size, self.format)?);
        }

        let Some(slot) = self.pool.as_ref().and_then(SharedPool::free_slot) else {
            return Ok(None);
        };

        self.copy(device, source, origin, &slot.texture);
        device.wait_idle()?;

        let handle: OwnedHandle = slot
            .handle
            .as_handle()
            .try_clone_to_owned()
            .map_err(CaptureError::CaptureHandleDuplicate)?;

        Ok(Some(FrameBuffer::SharedTexture {
            handle,
            allocation: slot.allocation,
            lease: slot.lease(),
        }))
    }

    fn read_back(
        &mut self,
        device: &Device,
        source: &ID3D11Texture2D,
        origin: Option<(u32, u32)>,
    ) -> Result<FrameBuffer, CaptureError> {
        if self.staging.is_none() {
            self.staging = Some(device.texture(self.size, self.format, true)?);
        }

        let Some(staging) = self.staging.as_ref() else {
            return Err(CaptureError::D3d11DeviceMissing);
        };
        let stride = self.size.width * bytes_per_pixel(fourcc_of(self.format));
        let mut bytes = self.idle.lock().pop().unwrap_or_default();

        self.copy(device, source, origin, staging);
        device.map_rows(
            staging,
            stride as usize,
            self.size.height as usize,
            &mut bytes,
        )?;

        let pool = Arc::clone(&self.idle);
        Ok(FrameBuffer::Shm {
            data: ShmBytes::recycled(bytes, move |returned| {
                let mut idle = pool.lock();

                if idle.len() < IDLE_SHM_BUFFERS {
                    idle.push(returned);
                }
            }),
            stride,
        })
    }

    fn copy(
        &self,
        device: &Device,
        source: &ID3D11Texture2D,
        origin: Option<(u32, u32)>,
        target: &ID3D11Texture2D,
    ) {
        let Some((left, top)) = origin else {
            unsafe { device.context.CopyResource(target, source) };
            return;
        };

        let region = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + self.size.width,
            bottom: top + self.size.height,
            back: 1,
        };

        unsafe {
            device.context.CopySubresourceRegion(
                target,
                0,
                0,
                0,
                0,
                source,
                0,
                Some(&raw const region),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::{
        Direct3D11::{D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT},
        Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
            CreateDXGIFactory1, IDXGIFactory1,
        },
    };

    use super::*;
    use crate::hardware::missing;

    const SOURCE_WIDTH: u8 = 8;
    const SOURCE_HEIGHT: u8 = 6;

    fn device() -> Option<Device> {
        let opened = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }
            .and_then(|factory| unsafe { factory.EnumAdapters1(0) })
            .ok()
            .and_then(|adapter| Device::new(&adapter).ok());

        if opened.is_none() {
            missing("a d3d11 adapter");
        }

        opened
    }

    fn pixel(x: u8, y: u8) -> [u8; 4] {
        [x, y, 0, u8::MAX]
    }

    fn numbered_texture(device: &Device) -> ID3D11Texture2D {
        let pixels: Vec<u8> = (0..SOURCE_HEIGHT)
            .flat_map(|y| (0..SOURCE_WIDTH).flat_map(move |x| pixel(x, y)))
            .collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: u32::from(SOURCE_WIDTH),
            Height: u32::from(SOURCE_HEIGHT),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            ..D3D11_TEXTURE2D_DESC::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: u32::from(SOURCE_WIDTH) * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;

        unsafe {
            device.d3d.CreateTexture2D(
                &raw const desc,
                Some(&raw const data),
                Some(&raw mut texture),
            )
        }
        .unwrap();

        texture.unwrap()
    }

    fn read_back(size: Resolution, origin: Option<(u32, u32)>) -> Option<Vec<u8>> {
        let device = device()?;
        let source = numbered_texture(&device);
        let fallback = ShmFallback::default();

        fallback.request();

        let mut buffers = FrameBuffers::new(
            size,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            fallback,
            IdleBytes::default(),
        );

        match buffers.fill(&device, &source, origin).unwrap() {
            Some(FrameBuffer::Shm { data, stride }) => {
                assert_eq!(stride, size.width * 4);
                Some(data.to_vec())
            }

            other => panic!("expected shared memory, got {other:?}"),
        }
    }

    #[test]
    fn a_picture_is_cut_out_of_its_window_at_the_origin() {
        let Some(bytes) = read_back(Resolution::new(4, 2), Some((3, 1))) else {
            return;
        };

        let expected: Vec<u8> = (1..3)
            .flat_map(|y| (3..7).flat_map(move |x| pixel(x, y)))
            .collect();

        assert_eq!(bytes, expected);
    }

    #[test]
    fn a_whole_texture_is_copied_as_it_is() {
        let size = Resolution::new(u32::from(SOURCE_WIDTH), u32::from(SOURCE_HEIGHT));
        let Some(bytes) = read_back(size, None) else {
            return;
        };

        let expected: Vec<u8> = (0..SOURCE_HEIGHT)
            .flat_map(|y| (0..SOURCE_WIDTH).flat_map(move |x| pixel(x, y)))
            .collect();

        assert_eq!(bytes, expected);
    }
}
