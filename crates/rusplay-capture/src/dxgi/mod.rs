mod buffers;
mod device;
mod feeds;
mod outputs;
mod window;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use rusplay_config::{CaptureConfig, CursorMode, SourceKind, VideoConfig};
use rusplay_core::{ColorSpace, HdrLevels, Resolution};
use windows::{
    Win32::{
        Graphics::{
            Direct3D11::ID3D11Texture2D,
            Dxgi::{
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

use self::{
    buffers::FrameBuffers,
    device::Device,
    feeds::{Failure, Feeds},
    outputs::{current_color, find_output},
    window::WindowWorker,
};
pub use self::{
    outputs::{DxgiOutput, desktop_outputs},
    window::WindowOptions,
};
use crate::{
    CaptureError, CaptureSource, CursorObservation, CursorShape, CursorUpdate, Frame, PointerKind,
    PointerShape, Received, ShmFallback, Signal, SourceRefresh, Subscriber, latest,
    window::{CursorDelivery, SourceArea},
};

const ACQUIRE_TIMEOUT_MS: u32 = 50;
const LOST_RETRY: Duration = Duration::from_millis(200);
const MAX_LOST_RETRIES: u32 = 50;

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
        SourceKind::Window => WindowOptions::named(capture).map(drop),
        requested => Err(CaptureError::SourceUnavailable { requested }),
    }
}

type Ready = mpsc::SyncSender<Result<(), CaptureError>>;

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
        let target = output.clone();

        Self::spawn(
            "rusplay-dxgi",
            options.cursor,
            on_thread_start,
            move |feeds, ready| {
                if !options.shared_textures {
                    feeds.fallback.request();
                }

                Worker {
                    target,
                    options,
                    feeds,
                }
                .run(&ready);
            },
        )
    }

    pub fn open_window(
        options: WindowOptions,
        on_thread_start: impl FnOnce() + Send + 'static,
    ) -> Result<(Self, SourceArea), CaptureError> {
        let area = SourceArea::default();
        let followed = area.clone();

        let capture = Self::spawn(
            "rusplay-window",
            options.cursor == CursorDelivery::Separate,
            on_thread_start,
            move |feeds, ready| WindowWorker::new(options, feeds, followed).run(&ready),
        )?;

        Ok((capture, area))
    }

    fn spawn(
        thread_name: &str,
        cursor_updates: bool,
        on_thread_start: impl FnOnce() + Send + 'static,
        work: impl FnOnce(Feeds, Ready) + Send + 'static,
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

        let feeds = Feeds::new(
            frames,
            cursor_updates.then_some(cursor_publisher),
            Arc::clone(&failure),
            fallback.clone(),
            refresh.clone(),
            Arc::clone(&stop),
        );

        let thread = thread::Builder::new()
            .name(thread_name.to_owned())
            .spawn(move || {
                on_thread_start();
                work(feeds, ready);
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
            cursor: cursor_updates.then_some(cursor),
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
    color: ColorSpace,
    buffers: FrameBuffers,
}

struct Worker {
    target: DxgiOutput,
    options: DxgiOptions,
    feeds: Feeds,
}

impl Worker {
    fn run(&mut self, ready: &Ready) {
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

        while !self.feeds.stopped() {
            match self.step(&device, &mut duplication) {
                Ok(()) => lost = 0,

                Err(CaptureError::DuplicationLost) if lost < MAX_LOST_RETRIES => {
                    lost += 1;
                    thread::sleep(LOST_RETRY);
                    match self.reopen(&device, &factory) {
                        Ok(fresh) => duplication = fresh,
                        Err(CaptureError::DuplicationLost | CaptureError::Duplicate(_)) => {}
                        Err(error) => return self.feeds.fail(error),
                    }
                }

                Err(error) => return self.feeds.fail(error),
            }
        }

        self.feeds.close();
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

        self.feeds
            .publish_refresh(mode.RefreshRate.Numerator, mode.RefreshRate.Denominator);

        Ok(Duplication {
            session: duplication,
            color: color.describe(self.options.hdr),
            buffers: self
                .feeds
                .buffers(Resolution::new(mode.Width, mode.Height), mode.Format),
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
        let timestamp = self.feeds.timestamp();

        if let Some(buffer) = duplication.buffers.fill(device, &texture, None)? {
            self.feeds
                .publish(timestamp, duplication.color, &duplication.buffers, buffer);
        }

        Ok(())
    }

    fn observe_pointer(&mut self, duplication: &Duplication, info: &DXGI_OUTDUPL_FRAME_INFO) {
        if self.feeds.cursor.is_none() {
            return;
        }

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

        self.feeds.observe_cursor(CursorObservation {
            x: position.Position.x,
            y: position.Position.y,
            shape,
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn capturing(source: SourceKind, window: Option<&str>) -> CaptureConfig {
        CaptureConfig {
            source,
            window: window.map(str::to_owned),
            ..CaptureConfig::default()
        }
    }

    #[test]
    fn a_monitor_and_a_named_window_can_be_captured() {
        assert!(check_source(&capturing(SourceKind::Monitor, None)).is_ok());
        assert!(check_source(&capturing(SourceKind::Window, Some("game.exe"))).is_ok());
        assert!(matches!(
            check_source(&capturing(SourceKind::Window, None)),
            Err(CaptureError::CapturedWindowUnnamed)
        ));

        for requested in [SourceKind::Any, SourceKind::Virtual] {
            assert!(matches!(
                check_source(&capturing(requested, Some("game.exe"))),
                Err(CaptureError::SourceUnavailable { requested: refused }) if refused == requested
            ));
        }
    }

    #[test]
    fn a_window_nobody_opened_fails_before_the_capture_starts() {
        let capture = capturing(SourceKind::Window, Some("rusplay-has-no-such-window"));
        let options = WindowOptions::new(&capture, &VideoConfig::default(), None).unwrap();

        let opened = DxgiCapture::open_window(options, || {});

        assert!(matches!(
            opened.map(drop),
            Err(CaptureError::CapturedWindowNotFound { .. }
                | CaptureError::WindowCaptureUnsupported)
        ));
    }
}
