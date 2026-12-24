use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use parking_lot::Once;
use rusplay_core::Resolution;
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{HANDLE, HWND},
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D},
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT},
                IDXGIDevice,
            },
        },
        System::{
            Com::CoIncrementMTAUsage,
            Threading::{CreateEventW, SetEvent, WaitForSingleObject},
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
            },
        },
    },
    core::{self, Interface, PCWSTR},
};

use crate::{CaptureError, dxgi::device::Device, window::overlap};

const POOL_FRAMES: i32 = 2;
const SHORTEST_UPDATE_INTERVAL: TimeSpan = TimeSpan { Duration: 10_000 };

static MULTITHREADED_APARTMENT: Once = Once::new();

fn keep_multithreaded_apartment() {
    MULTITHREADED_APARTMENT.call_once(|| {
        let _ = unsafe { CoIncrementMTAUsage() };
    });
}

pub(super) fn check_supported() -> Result<(), CaptureError> {
    keep_multithreaded_apartment();

    match GraphicsCaptureSession::IsSupported() {
        Ok(true) => Ok(()),
        Ok(false) | Err(_) => Err(CaptureError::WindowCaptureUnsupported),
    }
}

struct Wake {
    event: OwnedHandle,
    closed: AtomicBool,
}

impl Wake {
    fn new() -> core::Result<Self> {
        let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }?;

        Ok(Self {
            event: unsafe { OwnedHandle::from_raw_handle(event.0) },
            closed: AtomicBool::new(false),
        })
    }

    fn event(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }

    fn raise(&self) {
        let _ = unsafe { SetEvent(self.event()) };
    }
}

pub(super) struct WindowFrame {
    frame: Direct3D11CaptureFrame,
    pub texture: ID3D11Texture2D,
    pub format: DXGI_FORMAT,
    pub content: Resolution,
    pub captured: Resolution,
}

impl WindowFrame {
    fn read(frame: Direct3D11CaptureFrame) -> core::Result<Self> {
        let content = resolution(frame.ContentSize()?);
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();

        unsafe { texture.GetDesc(&raw mut desc) };

        Ok(Self {
            frame,
            texture,
            format: desc.Format,
            content,
            captured: overlap(content, Resolution::new(desc.Width, desc.Height)),
        })
    }
}

impl Drop for WindowFrame {
    fn drop(&mut self) {
        let _ = self.frame.Close();
    }
}

pub(super) struct WindowSession {
    device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    wake: Arc<Wake>,
    _item: GraphicsCaptureItem,
}

impl WindowSession {
    pub fn open(
        window: HWND,
        device: &Device,
        format: DXGI_FORMAT,
        surface: impl FnOnce(Resolution) -> Resolution,
    ) -> Result<(Self, Resolution), CaptureError> {
        let item = core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(CaptureError::WindowCaptureSetup)?;
        let item: GraphicsCaptureItem =
            unsafe { item.CreateForWindow(window) }.map_err(CaptureError::WindowCaptureRefused)?;
        let size = item
            .Size()
            .map(resolution)
            .map_err(CaptureError::WindowCaptureRefused)?;
        let surface = surface(size);

        let session = Self::connect(item, device, format, surface)
            .map_err(CaptureError::WindowCaptureSetup)?;

        Ok((session, surface))
    }

    fn connect(
        item: GraphicsCaptureItem,
        device: &Device,
        format: DXGI_FORMAT,
        surface: Resolution,
    ) -> core::Result<Self> {
        let dxgi: IDXGIDevice = device.d3d.cast()?;
        let device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }?.cast()?;
        let wake = Arc::new(Wake::new()?);
        let arrived = Arc::clone(&wake);
        let closed = Arc::clone(&wake);

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            pixel_format(format),
            POOL_FRAMES,
            size_of(surface),
        )?;
        let session = pool.CreateCaptureSession(&item)?;

        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            arrived.raise();
            Ok(())
        }))?;
        item.Closed(&TypedEventHandler::new(move |_, _| {
            closed.closed.store(true, Ordering::Release);
            closed.raise();
            Ok(())
        }))?;

        Ok(Self {
            device,
            pool,
            session,
            wake,
            _item: item,
        })
    }

    pub fn start(&self, cursor_in_picture: bool) -> Result<bool, CaptureError> {
        let cursor_switched = self
            .session
            .SetIsCursorCaptureEnabled(cursor_in_picture)
            .is_ok();
        let _ = self.session.SetIsBorderRequired(false);
        let _ = self.session.SetMinUpdateInterval(SHORTEST_UPDATE_INTERVAL);

        self.session
            .StartCapture()
            .map_err(CaptureError::WindowCaptureSetup)?;

        Ok(cursor_switched)
    }

    pub fn resize(&self, surface: Resolution, format: DXGI_FORMAT) -> Result<(), CaptureError> {
        self.pool
            .Recreate(
                &self.device,
                pixel_format(format),
                POOL_FRAMES,
                size_of(surface),
            )
            .map_err(CaptureError::WindowCaptureResize)
    }

    pub fn wait(&self, timeout: Duration) {
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);

        unsafe { WaitForSingleObject(self.wake.event(), millis) };
    }

    pub fn is_closed(&self) -> bool {
        self.wake.closed.load(Ordering::Acquire)
    }

    pub fn newest_frame(&self) -> Result<Option<WindowFrame>, CaptureError> {
        let mut newest = None;

        loop {
            match self.pool.TryGetNextFrame() {
                Ok(frame) => {
                    newest = Some(WindowFrame::read(frame).map_err(CaptureError::WindowFrame)?);
                }

                Err(error) if error.code().is_ok() => return Ok(newest),
                Err(error) => return Err(CaptureError::WindowFrame(error)),
            }
        }
    }
}

impl Drop for WindowSession {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

pub(super) const fn window_format(hdr: bool) -> DXGI_FORMAT {
    if hdr {
        DXGI_FORMAT_R16G16B16A16_FLOAT
    } else {
        DXGI_FORMAT_B8G8R8A8_UNORM
    }
}

fn pixel_format(format: DXGI_FORMAT) -> DirectXPixelFormat {
    if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
        DirectXPixelFormat::R16G16B16A16Float
    } else {
        DirectXPixelFormat::B8G8R8A8UIntNormalized
    }
}

fn resolution(size: SizeInt32) -> Resolution {
    Resolution::new(
        u32::try_from(size.Width).unwrap_or_default(),
        u32::try_from(size.Height).unwrap_or_default(),
    )
}

fn size_of(resolution: Resolution) -> SizeInt32 {
    SizeInt32 {
        Width: i32::try_from(resolution.width).unwrap_or(i32::MAX),
        Height: i32::try_from(resolution.height).unwrap_or(i32::MAX),
    }
}
