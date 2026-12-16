use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rusplay_config::MediaFoundationAdapter;
use rusplay_core::{Codec, Resolution};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1},
            Direct3D11::{
                D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                D3D11_QUERY_DESC, D3D11_QUERY_EVENT, D3D11_RESOURCE_MISC_SHARED,
                D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Multithread, ID3D11Query, ID3D11Texture2D, ID3D11VideoDevice,
            },
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_SAMPLE_DESC},
                CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_SHARED_RESOURCE_READ, IDXGIAdapter1,
                IDXGIFactory1, IDXGIResource1,
            },
        },
        Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager},
    },
    core::{BOOL, GUID, Interface, PCWSTR},
};

use crate::{
    DecodeError,
    dxva::{self, DecodableSurface, SurfaceFormat},
    error::{MediaFoundationCall, media_foundation},
};

pub(crate) const OUTPUT_FRAMES_IN_FLIGHT: usize = 8;
const COPY_WAIT: Duration = Duration::from_secs(1);

static NEXT_ALLOCATION: AtomicU64 = AtomicU64::new(1);

fn factory() -> Result<IDXGIFactory1, DecodeError> {
    unsafe { CreateDXGIFactory1() }
        .map_err(media_foundation(MediaFoundationCall::CreateDxgiFactory))
}

fn indexed(factory: &IDXGIFactory1, index: u32) -> Result<Option<IDXGIAdapter1>, DecodeError> {
    match unsafe { factory.EnumAdapters1(index) } {
        Ok(adapter) => Ok(Some(adapter)),
        Err(source) if source.code() == DXGI_ERROR_NOT_FOUND => Ok(None),
        Err(source) => Err(DecodeError::MediaFoundation {
            call: MediaFoundationCall::EnumAdapters,
            source,
        }),
    }
}

fn luid_of(adapter: &IDXGIAdapter1) -> Result<u64, DecodeError> {
    let desc = unsafe { adapter.GetDesc1() }
        .map_err(media_foundation(MediaFoundationCall::AdapterDescription))?;

    Ok(dxva::luid(
        desc.AdapterLuid.HighPart,
        desc.AdapterLuid.LowPart,
    ))
}

pub(crate) fn adapter(wanted: MediaFoundationAdapter) -> Result<IDXGIAdapter1, DecodeError> {
    let factory = factory()?;
    let missing = DecodeError::AdapterMissing { adapter: wanted };

    match wanted {
        MediaFoundationAdapter::Auto => indexed(&factory, 0)?.ok_or(missing),
        MediaFoundationAdapter::Index(index) => indexed(&factory, index)?.ok_or(missing),

        MediaFoundationAdapter::Luid(luid) => {
            for index in 0.. {
                let Some(adapter) = indexed(&factory, index)? else {
                    break;
                };

                if luid_of(&adapter)? == luid {
                    return Ok(adapter);
                }
            }
            Err(missing)
        }
    }
}

pub(crate) fn adapter_luid(wanted: MediaFoundationAdapter) -> Result<u64, DecodeError> {
    luid_of(&adapter(wanted)?)
}

const fn dxgi_format(surface: SurfaceFormat) -> DXGI_FORMAT {
    match surface {
        SurfaceFormat::Nv12 => DXGI_FORMAT_NV12,
        SurfaceFormat::P010 => DXGI_FORMAT_P010,
    }
}

pub(crate) struct Device {
    pub d3d: ID3D11Device,
    pub manager: IMFDXGIDeviceManager,
    context: ID3D11DeviceContext,
    query: ID3D11Query,
}

impl Device {
    pub fn open(wanted: MediaFoundationAdapter) -> Result<Self, DecodeError> {
        let adapter = adapter(wanted)?;
        let mut device = None;
        let mut context = None;

        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        }
        .map_err(media_foundation(MediaFoundationCall::CreateDevice))?;

        let d3d: ID3D11Device = device.ok_or(DecodeError::MediaFoundationNoObject {
            call: MediaFoundationCall::CreateDevice,
        })?;
        let context: ID3D11DeviceContext = context.ok_or(DecodeError::MediaFoundationNoObject {
            call: MediaFoundationCall::CreateDevice,
        })?;
        let multithread: ID3D11Multithread = d3d
            .cast()
            .map_err(media_foundation(MediaFoundationCall::DeviceInterface))?;

        let _was_protected = unsafe { multithread.SetMultithreadProtected(true) };

        let manager = device_manager(&d3d)?;
        let query = event_query(&d3d)?;

        Ok(Self {
            d3d,
            manager,
            context,
            query,
        })
    }

    pub fn surfaces(&self) -> Result<Vec<DecodableSurface>, DecodeError> {
        let video: ID3D11VideoDevice = self
            .d3d
            .cast()
            .map_err(media_foundation(MediaFoundationCall::DeviceInterface))?;
        let count = unsafe { video.GetVideoDecoderProfileCount() };
        let mut surfaces = Vec::new();

        for index in 0..count {
            let profile: GUID = unsafe { video.GetVideoDecoderProfile(index) }
                .map_err(media_foundation(MediaFoundationCall::DecoderProfile))?;

            for surface in SurfaceFormat::ALL {
                let decodes = unsafe {
                    video.CheckVideoDecoderFormat(&raw const profile, dxgi_format(surface))
                }
                .is_ok_and(BOOL::as_bool);

                if decodes {
                    surfaces.push(DecodableSurface {
                        profile: profile.to_u128(),
                        surface,
                    });
                }
            }
        }
        Ok(surfaces)
    }

    pub fn copy(
        &self,
        target: &ID3D11Texture2D,
        source: &ID3D11Texture2D,
        subresource: u32,
        extent: Resolution,
    ) {
        let mut desc = D3D11_TEXTURE2D_DESC::default();

        unsafe { source.GetDesc(&raw mut desc) };

        let copied = dxva::copy_extent(extent, Resolution::new(desc.Width, desc.Height));
        let region = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: copied.width,
            bottom: copied.height,
            back: 1,
        };

        unsafe {
            self.context.CopySubresourceRegion(
                target,
                0,
                0,
                0,
                0,
                source,
                subresource,
                Some(&raw const region),
            );
        }
    }

    pub fn wait(&self, codec: Codec) -> Result<(), DecodeError> {
        unsafe { self.context.End(&self.query) };
        unsafe { self.context.Flush() };

        let started = Instant::now();

        loop {
            let mut done = BOOL(0);

            unsafe {
                self.context.GetData(
                    &self.query,
                    Some((&raw mut done).cast()),
                    u32::try_from(size_of::<BOOL>()).unwrap_or_default(),
                    0,
                )
            }
            .map_err(media_foundation(MediaFoundationCall::QueryData))?;

            if done.as_bool() {
                return Ok(());
            }

            if started.elapsed() > COPY_WAIT {
                return Err(DecodeError::SharedTextureCopyTimeout {
                    codec,
                    waited_ms: u64::try_from(COPY_WAIT.as_millis()).unwrap_or(u64::MAX),
                });
            }

            std::thread::yield_now();
        }
    }

    fn shared_texture(
        &self,
        size: Resolution,
        surface: SurfaceFormat,
    ) -> Result<(ID3D11Texture2D, OwnedHandle), DecodeError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.width,
            Height: size.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: dxgi_format(surface),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0.cast_unsigned(),
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0.cast_unsigned()
                | D3D11_RESOURCE_MISC_SHARED.0.cast_unsigned(),
        };
        let mut texture = None;

        unsafe {
            self.d3d
                .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
        }
        .map_err(media_foundation(MediaFoundationCall::CreateTexture))?;

        let texture: ID3D11Texture2D = texture.ok_or(DecodeError::MediaFoundationNoObject {
            call: MediaFoundationCall::CreateTexture,
        })?;
        let resource: IDXGIResource1 = texture
            .cast()
            .map_err(media_foundation(MediaFoundationCall::CreateSharedHandle))?;
        let raw = unsafe {
            resource.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, PCWSTR::null())
        }
        .map_err(media_foundation(MediaFoundationCall::CreateSharedHandle))?;

        Ok((texture, unsafe { OwnedHandle::from_raw_handle(raw.0) }))
    }
}

fn device_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager, DecodeError> {
    let mut token = 0;
    let mut manager = None;

    unsafe { MFCreateDXGIDeviceManager(&raw mut token, &raw mut manager) }
        .map_err(media_foundation(MediaFoundationCall::CreateDeviceManager))?;

    let manager: IMFDXGIDeviceManager = manager.ok_or(DecodeError::MediaFoundationNoObject {
        call: MediaFoundationCall::CreateDeviceManager,
    })?;

    unsafe { manager.ResetDevice(device, token) }
        .map_err(media_foundation(MediaFoundationCall::ResetDevice))?;
    Ok(manager)
}

fn event_query(device: &ID3D11Device) -> Result<ID3D11Query, DecodeError> {
    let desc = D3D11_QUERY_DESC {
        Query: D3D11_QUERY_EVENT,
        MiscFlags: 0,
    };
    let mut query = None;

    unsafe { device.CreateQuery(&raw const desc, Some(&raw mut query)) }
        .map_err(media_foundation(MediaFoundationCall::CreateQuery))?;
    query.ok_or(DecodeError::MediaFoundationNoObject {
        call: MediaFoundationCall::CreateQuery,
    })
}

pub(crate) struct Slot {
    pub texture: ID3D11Texture2D,
    pub handle: Arc<OwnedHandle>,
    pub allocation: u64,
}

impl Slot {
    fn free(&self) -> bool {
        Arc::strong_count(&self.handle) == 1
    }
}

pub(crate) struct SharedPool {
    size: Resolution,
    surface: SurfaceFormat,
    slots: Vec<Slot>,
}

impl SharedPool {
    pub const fn new() -> Self {
        Self {
            size: Resolution::new(0, 0),
            surface: SurfaceFormat::Nv12,
            slots: Vec::new(),
        }
    }

    pub fn acquire(
        &mut self,
        device: &Device,
        size: Resolution,
        surface: SurfaceFormat,
    ) -> Result<&Slot, DecodeError> {
        if self.size != size || self.surface != surface {
            self.slots.clear();
            self.size = size;
            self.surface = surface;
        }

        if let Some(index) = self.slots.iter().position(Slot::free) {
            return Ok(&self.slots[index]);
        }

        if self.slots.len() == OUTPUT_FRAMES_IN_FLIGHT {
            return Err(DecodeError::SurfacePoolExhausted {
                capacity: OUTPUT_FRAMES_IN_FLIGHT,
            });
        }

        let (texture, handle) = device.shared_texture(size, surface)?;

        self.slots.push(Slot {
            texture,
            handle: Arc::new(handle),
            allocation: NEXT_ALLOCATION.fetch_add(1, Ordering::Relaxed),
        });
        Ok(&self.slots[self.slots.len() - 1])
    }
}
