use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use rusplay_core::{BufferLease, Resolution};
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE, WAIT_OBJECT_0},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::{
                D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FENCE_FLAG_NONE, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
                D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice,
                ID3D11Device, ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4,
                ID3D11Fence, ID3D11Query, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
                },
                DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIAdapter1, IDXGIOutput,
                IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource1,
            },
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{Interface, PCWSTR},
};

use crate::CaptureError;

pub(crate) const POOL_SLOTS: usize = 4;
const FENCE_WAIT_MS: u32 = 1000;

static NEXT_ALLOCATION: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Device {
    pub d3d: ID3D11Device,
    pub context: ID3D11DeviceContext,
    completion: Completion,
}

impl Device {
    pub fn new(adapter: &IDXGIAdapter1) -> Result<Self, CaptureError> {
        let mut device = None;
        let mut context = None;

        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        }
        .map_err(CaptureError::D3d11Device)?;

        let device: ID3D11Device = device.ok_or(CaptureError::D3d11DeviceMissing)?;
        let context: ID3D11DeviceContext = context.ok_or(CaptureError::D3d11DeviceMissing)?;

        let completion = Completion::new(&device, &context)?;

        Ok(Self {
            d3d: device,
            context,
            completion,
        })
    }

    pub fn duplicate(
        &self,
        output: &IDXGIOutput,
        hdr: bool,
    ) -> Result<IDXGIOutputDuplication, CaptureError> {
        let formats: &[DXGI_FORMAT] = if hdr {
            &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]
        } else {
            &[DXGI_FORMAT_B8G8R8A8_UNORM]
        };

        if let Ok(five) = output.cast::<IDXGIOutput5>() {
            return unsafe { five.DuplicateOutput1(&self.d3d, 0, formats) }
                .map_err(CaptureError::Duplicate);
        }

        let one: IDXGIOutput1 = output.cast().map_err(CaptureError::Duplicate)?;
        unsafe { one.DuplicateOutput(&self.d3d) }.map_err(CaptureError::Duplicate)
    }

    pub fn wait_idle(&self) -> Result<(), CaptureError> {
        self.completion.wait(&self.context)
    }

    pub fn texture(
        &self,
        size: Resolution,
        format: DXGI_FORMAT,
        staging: bool,
    ) -> Result<ID3D11Texture2D, CaptureError> {
        let shared_misc = D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0.cast_unsigned()
            | D3D11_RESOURCE_MISC_SHARED.0.cast_unsigned();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.width,
            Height: size.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: if staging {
                format
            } else {
                shared_format(format)
            },
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: if staging {
                D3D11_USAGE_STAGING
            } else {
                D3D11_USAGE_DEFAULT
            },
            BindFlags: if staging {
                0
            } else {
                D3D11_BIND_SHADER_RESOURCE.0.cast_unsigned()
            },
            CPUAccessFlags: if staging {
                D3D11_CPU_ACCESS_READ.0.cast_unsigned()
            } else {
                0
            },
            MiscFlags: if staging { 0 } else { shared_misc },
        };
        let mut texture = None;

        unsafe {
            self.d3d
                .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
        }
        .map_err(CaptureError::CaptureTexture)?;
        texture.ok_or(CaptureError::D3d11DeviceMissing)
    }

    pub fn map_rows(
        &self,
        staging: &ID3D11Texture2D,
        row_bytes: usize,
        rows: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), CaptureError> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();

        unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
        }
        .map_err(CaptureError::CaptureMap)?;

        let pitch = mapped.RowPitch as usize;

        out.clear();
        out.reserve(row_bytes * rows);

        for row in 0..rows {
            let line = unsafe {
                std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(row * pitch), row_bytes)
            };

            out.extend_from_slice(line);
        }

        unsafe { self.context.Unmap(staging, 0) };
        Ok(())
    }
}

const fn shared_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    if format.0 == DXGI_FORMAT_B8G8R8A8_UNORM.0 {
        DXGI_FORMAT_B8G8R8A8_TYPELESS
    } else {
        format
    }
}

enum Completion {
    Fence {
        fence: ID3D11Fence,
        context: ID3D11DeviceContext4,
        event: OwnedHandle,
        value: u64,
    },
    Query(ID3D11Query),
}

impl Completion {
    fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self, CaptureError> {
        if let Some(fence) = Self::fence(device, context) {
            return Ok(fence);
        }

        let desc = D3D11_QUERY_DESC {
            Query: D3D11_QUERY_EVENT,
            MiscFlags: 0,
        };
        let mut query = None;

        unsafe { device.CreateQuery(&raw const desc, Some(&raw mut query)) }
            .map_err(CaptureError::CaptureSync)?;
        query
            .map(Self::Query)
            .ok_or(CaptureError::D3d11DeviceMissing)
    }

    fn fence(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Option<Self> {
        let five: ID3D11Device5 = device.cast().ok()?;
        let context: ID3D11DeviceContext4 = context.cast().ok()?;
        let mut fence: Option<ID3D11Fence> = None;

        unsafe { five.CreateFence(0, D3D11_FENCE_FLAG_NONE, &raw mut fence) }.ok()?;

        let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok()?;

        Some(Self::Fence {
            fence: fence?,
            context,
            event: unsafe { OwnedHandle::from_raw_handle(event.0) },
            value: 0,
        })
    }

    fn wait(&self, context: &ID3D11DeviceContext) -> Result<(), CaptureError> {
        match self {
            Self::Fence {
                fence,
                context,
                event,
                value,
            } => {
                let next = value + 1;
                let event = HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(event));

                unsafe { context.Signal(fence, next) }.map_err(CaptureError::CaptureSync)?;
                unsafe { fence.SetEventOnCompletion(next, event) }
                    .map_err(CaptureError::CaptureSync)?;

                let waited = unsafe { WaitForSingleObject(event, FENCE_WAIT_MS) };

                if waited == WAIT_OBJECT_0 {
                    Ok(())
                } else {
                    Err(CaptureError::CaptureCopyTimeout)
                }
            }

            Self::Query(query) => {
                unsafe { context.End(query) };

                let started = std::time::Instant::now();
                loop {
                    let mut done = windows::core::BOOL(0);

                    unsafe {
                        context.GetData(
                            query,
                            Some((&raw mut done).cast()),
                            u32::try_from(std::mem::size_of_val(&done)).unwrap_or_default(),
                            0,
                        )
                    }
                    .map_err(CaptureError::CaptureSync)?;

                    if done.as_bool() {
                        return Ok(());
                    }

                    if started.elapsed().as_millis() > u128::from(FENCE_WAIT_MS) {
                        return Err(CaptureError::CaptureCopyTimeout);
                    }

                    std::thread::yield_now();
                }
            }
        }
    }
}

pub(crate) struct SharedSlot {
    pub texture: ID3D11Texture2D,
    pub handle: OwnedHandle,
    pub allocation: u64,
    busy: Arc<AtomicBool>,
}

impl SharedSlot {
    pub fn lease(&self) -> BufferLease {
        let busy = Arc::clone(&self.busy);

        self.busy.store(true, Ordering::Release);
        BufferLease::new(move || busy.store(false, Ordering::Release))
    }

    fn free(&self) -> bool {
        !self.busy.load(Ordering::Acquire)
    }
}

pub(crate) struct SharedPool {
    pub size: Resolution,
    pub format: DXGI_FORMAT,
    slots: Vec<SharedSlot>,
}

impl SharedPool {
    pub fn new(
        device: &Device,
        size: Resolution,
        format: DXGI_FORMAT,
    ) -> Result<Self, CaptureError> {
        let slots = (0..POOL_SLOTS)
            .map(|_| {
                let texture = device.texture(size, format, false)?;
                let resource: IDXGIResource1 =
                    texture.cast().map_err(CaptureError::CaptureSharedHandle)?;
                let raw = unsafe {
                    resource.CreateSharedHandle(
                        None,
                        (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0,
                        PCWSTR::null(),
                    )
                }
                .map_err(CaptureError::CaptureSharedHandle)?;

                Ok(SharedSlot {
                    texture,
                    handle: unsafe { OwnedHandle::from_raw_handle(raw.0) },
                    allocation: NEXT_ALLOCATION.fetch_add(1, Ordering::Relaxed),
                    busy: Arc::new(AtomicBool::new(false)),
                })
            })
            .collect::<Result<Vec<_>, CaptureError>>()?;

        Ok(Self {
            size,
            format,
            slots,
        })
    }

    pub fn fits(&self, size: Resolution, format: DXGI_FORMAT) -> bool {
        self.size == size && self.format == format
    }

    pub fn free_slot(&self) -> Option<&SharedSlot> {
        self.slots.iter().find(|slot| slot.free())
    }
}
