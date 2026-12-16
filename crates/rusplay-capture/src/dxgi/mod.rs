mod device;
mod outputs;

use std::{
    os::windows::io::{AsHandle, OwnedHandle},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_config::{CaptureConfig, CursorMode, SourceKind, VideoConfig};
use rusplay_core::{FrameRate, HdrLevels, Resolution, Timestamp};
use windows::{
    Win32::{
        Graphics::{
            Direct3D11::ID3D11Texture2D,
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_R16G16B16A16_FLOAT},
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
                DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
                DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
                DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, IDXGIFactory1, IDXGIOutput,
                IDXGIOutputDuplication, IDXGIResource,
            },
        },
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
    },
    core::Interface,
};

pub use self::outputs::{DxgiOutput, desktop_outputs};
use self::{
    device::{Device, SharedPool},
    outputs::{current_color, find_output},
};
use crate::{
    CaptureError, CaptureSource, CursorObservation, CursorShape, CursorTracker, CursorUpdate,
    DESKTOP_FOURCC, Frame, FrameBuffer, PointerKind, PointerShape, Publisher, Received,
    SCRGB_FOURCC, ShmBytes, ShmFallback, Signal, SourceRefresh, Subscriber, bytes_per_pixel,
    latest,
};

const ACQUIRE_TIMEOUT_MS: u32 = 50;
const LOST_RETRY: Duration = Duration::from_millis(200);
const MAX_LOST_RETRIES: u32 = 50;
const IDLE_SHM_BUFFERS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DxgiOptions {
    pub cursor: bool,
    pub hdr: HdrLevels,
    pub shared_textures: bool,
}

impl DxgiOptions {
    pub fn new(capture: &CaptureConfig, video: &VideoConfig) -> Self {
        Self {
            cursor: capture.cursor != CursorMode::Hidden,
            hdr: video.color.hdr,
            shared_textures: capture.prefer_dmabuf,
        }
    }
}

pub fn check_source(capture: &CaptureConfig) -> Result<(), CaptureError> {
    match capture.source {
        SourceKind::Monitor => Ok(()),
        requested => Err(CaptureError::SourceUnavailable { requested }),
    }
}

type Failure = Arc<Mutex<Option<CaptureError>>>;

pub struct DxgiCapture {
    deliveries: Subscriber<Frame>,
    cursor: Option<Subscriber<CursorUpdate>>,
    failure: Failure,
    fallback: ShmFallback,
    refresh: SourceRefresh,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl DxgiCapture {
    pub fn open(
        output: &DxgiOutput,
        options: DxgiOptions,
        on_thread_start: impl FnOnce() + Send + 'static,
    ) -> Result<Self, CaptureError> {
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

        let (frames, deliveries) = latest();
        let (cursor_publisher, cursor) = latest();
        let failure = Failure::default();
        let fallback = ShmFallback::default();
        let refresh = SourceRefresh::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, started) = mpsc::sync_channel(1);

        if !options.shared_textures {
            fallback.request();
        }

        let mut worker = Worker {
            target: output.clone(),
            options,
            frames,
            cursor: options.cursor.then_some(cursor_publisher),
            failure: Arc::clone(&failure),
            fallback: fallback.clone(),
            refresh: refresh.clone(),
            stop: Arc::clone(&stop),
            epoch: Instant::now(),
            tracker: CursorTracker::default(),
            shm_buffers: Arc::default(),
        };

        let thread = thread::Builder::new()
            .name("rusplay-dxgi".into())
            .spawn(move || {
                on_thread_start();
                worker.run(&ready);
            })
            .map_err(CaptureError::CaptureThreadSpawn)?;

        match started.recv() {
            Ok(Ok(())) => {}

            Ok(Err(error)) => {
                let _ = thread.join();

                return Err(error);
            }

            Err(_) => {
                let _ = thread.join();

                return Err(CaptureError::CaptureThreadExited);
            }
        }

        Ok(Self {
            deliveries,
            cursor: options.cursor.then_some(cursor),
            failure,
            fallback,
            refresh,
            stop,
            worker: Some(thread),
        })
    }

    pub fn try_next_frame(&mut self) -> Result<Option<Frame>, CaptureError> {
        let received = self.deliveries.try_recv();
        self.resolve(received)
    }

    pub fn next_frame_timeout(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        let received = self.deliveries.recv_timeout(timeout);
        self.resolve(received)
    }

    pub fn signal_frames(&self, signal: Signal) {
        self.deliveries.notify(signal);
    }

    pub fn superseded_frames(&self) -> u64 {
        self.deliveries.superseded()
    }

    pub fn shm_fallback(&self) -> ShmFallback {
        self.fallback.clone()
    }

    pub fn source_refresh(&self) -> SourceRefresh {
        self.refresh.clone()
    }

    fn resolve(&self, received: Received<Frame>) -> Result<Option<Frame>, CaptureError> {
        match received {
            Received::Value(frame) => Ok(Some(frame)),
            Received::Empty => Ok(None),
            Received::Closed => Err(self
                .failure
                .lock()
                .take()
                .unwrap_or(CaptureError::StreamEnded)),
        }
    }
}

impl CaptureSource for DxgiCapture {
    fn next_frame(&mut self) -> Result<Frame, CaptureError> {
        self.deliveries.recv().ok_or_else(|| {
            self.failure
                .lock()
                .take()
                .unwrap_or(CaptureError::StreamEnded)
        })
    }

    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        self.cursor.clone()
    }
}

impl Drop for DxgiCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Duplication {
    session: IDXGIOutputDuplication,
    size: Resolution,
    format: DXGI_FORMAT,
    color: rusplay_core::ColorSpace,
    pool: Option<SharedPool>,
    staging: Option<ID3D11Texture2D>,
}

struct Worker {
    target: DxgiOutput,
    options: DxgiOptions,
    frames: Publisher<Frame>,
    cursor: Option<Publisher<CursorUpdate>>,
    failure: Failure,
    fallback: ShmFallback,
    refresh: SourceRefresh,
    stop: Arc<AtomicBool>,
    epoch: Instant,
    tracker: CursorTracker,
    shm_buffers: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Worker {
    fn run(&mut self, ready: &mpsc::SyncSender<Result<(), CaptureError>>) {
        let opened = self.open();
        let (device, factory, mut duplication) = match opened {
            Ok(opened) => {
                let _ = ready.send(Ok(()));
                opened
            }

            Err(error) => {
                let _ = ready.send(Err(error));

                return;
            }
        };

        let mut lost = 0;

        while !self.stop.load(Ordering::Acquire) {
            match self.step(&device, &mut duplication) {
                Ok(()) => lost = 0,

                Err(CaptureError::DuplicationLost) if lost < MAX_LOST_RETRIES => {
                    lost += 1;
                    thread::sleep(LOST_RETRY);
                    match self.reopen(&device, &factory) {
                        Ok(fresh) => duplication = fresh,
                        Err(CaptureError::DuplicationLost | CaptureError::Duplicate(_)) => {}
                        Err(error) => return self.fail(error),
                    }
                }

                Err(error) => return self.fail(error),
            }
        }

        self.close();
    }

    fn fail(&self, error: CaptureError) {
        *self.failure.lock() = Some(error);
        self.close();
    }

    fn close(&self) {
        self.frames.close();

        if let Some(cursor) = &self.cursor {
            cursor.close();
        }
    }

    fn open(&self) -> Result<(Device, IDXGIFactory1, Duplication), CaptureError> {
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.map_err(CaptureError::DxgiFactory)?;
        let (adapter, output) = find_output(&factory, &self.target)?;
        let device = Device::new(&adapter)?;

        let duplication = self.duplicate(&device, &output)?;

        Ok((device, factory, duplication))
    }

    fn reopen(
        &self,
        device: &Device,
        factory: &IDXGIFactory1,
    ) -> Result<Duplication, CaptureError> {
        let (_, output) = find_output(factory, &self.target)?;

        self.duplicate(device, &output)
    }

    fn duplicate(
        &self,
        device: &Device,
        output: &IDXGIOutput,
    ) -> Result<Duplication, CaptureError> {
        let color = current_color(output)?;
        let duplication = device.duplicate(output, color.hdr)?;
        let desc = unsafe { duplication.GetDesc() };
        let mode = desc.ModeDesc;

        if mode.RefreshRate.Numerator > 0 && mode.RefreshRate.Denominator > 0 {
            self.refresh.set(Some(FrameRate::new(
                mode.RefreshRate.Numerator,
                mode.RefreshRate.Denominator,
            )));
        }

        Ok(Duplication {
            session: duplication,
            size: Resolution::new(mode.Width, mode.Height),
            format: mode.Format,
            color: color.describe(self.options.hdr),
            pool: None,
            staging: None,
        })
    }

    fn step(&mut self, device: &Device, duplication: &mut Duplication) -> Result<(), CaptureError> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;

        let acquired = unsafe {
            duplication.session.AcquireNextFrame(
                ACQUIRE_TIMEOUT_MS,
                &raw mut info,
                &raw mut resource,
            )
        };

        match acquired {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),

            Err(error) if error.code() == DXGI_ERROR_ACCESS_LOST => {
                return Err(CaptureError::DuplicationLost);
            }

            Err(error) => return Err(CaptureError::AcquireFrame(error)),
        }

        let result = self.handle_frame(device, duplication, &info, resource.as_ref());
        let released = unsafe { duplication.session.ReleaseFrame() };

        result?;
        match released {
            Err(error) if error.code() == DXGI_ERROR_ACCESS_LOST => {
                Err(CaptureError::DuplicationLost)
            }

            Err(error) => Err(CaptureError::AcquireFrame(error)),
            Ok(()) => Ok(()),
        }
    }

    fn handle_frame(
        &mut self,
        device: &Device,
        duplication: &mut Duplication,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        resource: Option<&IDXGIResource>,
    ) -> Result<(), CaptureError> {
        self.observe_pointer(duplication, info);

        if info.LastPresentTime == 0 {
            return Ok(());
        }

        let Some(resource) = resource else {
            return Ok(());
        };
        let texture: ID3D11Texture2D = resource.cast().map_err(CaptureError::AcquireFrame)?;
        let timestamp = self.timestamp();

        let buffer = if self.fallback.is_requested() {
            self.read_back(device, duplication, &texture)?
        } else {
            match Self::share(device, duplication, &texture)? {
                Some(buffer) => buffer,
                None => return Ok(()),
            }
        };

        self.frames.replace(Frame {
            resolution: duplication.size,
            format: if duplication.format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                SCRGB_FOURCC
            } else {
                DESKTOP_FOURCC
            },
            timestamp,
            color: duplication.color,
            buffer,
        });
        Ok(())
    }

    fn share(
        device: &Device,
        duplication: &mut Duplication,
        texture: &ID3D11Texture2D,
    ) -> Result<Option<FrameBuffer>, CaptureError> {
        if !duplication
            .pool
            .as_ref()
            .is_some_and(|pool| pool.fits(duplication.size, duplication.format))
        {
            duplication.pool = Some(SharedPool::new(
                device,
                duplication.size,
                duplication.format,
            )?);
        }

        let Some(slot) = duplication.pool.as_ref().and_then(SharedPool::free_slot) else {
            return Ok(None);
        };

        unsafe { device.context.CopyResource(&slot.texture, texture) };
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
        &self,
        device: &Device,
        duplication: &mut Duplication,
        texture: &ID3D11Texture2D,
    ) -> Result<FrameBuffer, CaptureError> {
        if duplication.staging.is_none() {
            duplication.staging =
                Some(device.texture(duplication.size, duplication.format, true)?);
        }

        let Some(staging) = duplication.staging.as_ref() else {
            return Err(CaptureError::D3d11DeviceMissing);
        };
        let fourcc = if duplication.format == DXGI_FORMAT_R16G16B16A16_FLOAT {
            SCRGB_FOURCC
        } else {
            DESKTOP_FOURCC
        };
        let stride = duplication.size.width * bytes_per_pixel(fourcc);
        let mut bytes = self.shm_buffers.lock().pop().unwrap_or_default();

        unsafe { device.context.CopyResource(staging, texture) };
        device.map_rows(
            staging,
            stride as usize,
            duplication.size.height as usize,
            &mut bytes,
        )?;

        let pool = Arc::clone(&self.shm_buffers);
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

    fn observe_pointer(&mut self, duplication: &Duplication, info: &DXGI_OUTDUPL_FRAME_INFO) {
        let Some(cursor) = &self.cursor else {
            return;
        };

        if info.LastMouseUpdateTime == 0 && info.PointerShapeBufferSize == 0 {
            return;
        }

        let position = info.PointerPosition;
        let shape = if !position.Visible.as_bool() {
            CursorShape::Absent
        } else if info.PointerShapeBufferSize > 0 {
            pointer_shape(&duplication.session, info.PointerShapeBufferSize)
                .map_or(CursorShape::Unchanged, CursorShape::Bitmap)
        } else {
            CursorShape::Unchanged
        };

        if let Some(update) = self.tracker.observe(CursorObservation {
            x: position.Position.x,
            y: position.Position.y,
            shape,
        }) {
            cursor.merge(update, CursorUpdate::absorb);
        }
    }

    fn timestamp(&self) -> Timestamp {
        Timestamp::from_micros(u64::try_from(self.epoch.elapsed().as_micros()).unwrap_or(u64::MAX))
    }
}

fn pointer_shape(duplication: &IDXGIOutputDuplication, size: u32) -> Option<crate::CursorBitmap> {
    let mut buffer = vec![0_u8; size as usize];
    let mut required = 0;
    let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();

    unsafe {
        duplication.GetFramePointerShape(
            size,
            buffer.as_mut_ptr().cast(),
            &raw mut required,
            &raw mut info,
        )
    }
    .ok()?;

    let kind = match info.Type {
        kind if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0.cast_unsigned() => {
            PointerKind::Color
        }

        kind if kind
            == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR
                .0
                .cast_unsigned() =>
        {
            PointerKind::MaskedColor
        }

        _ => PointerKind::Monochrome,
    };

    PointerShape {
        kind,
        width: info.Width,
        height: info.Height,
        pitch: info.Pitch as usize,
        hotspot: (info.HotSpot.x, info.HotSpot.y),
        data: &buffer,
    }
    .bitmap()
}
