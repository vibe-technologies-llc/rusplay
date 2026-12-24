mod find;
mod pointer;
mod session;

use std::{thread, time::Duration};

use rusplay_config::{CaptureConfig, VideoConfig};
use rusplay_core::{ColorSpace, HdrLevels, Resolution};
use windows::Win32::{
    Foundation::HWND,
    Graphics::{
        Dxgi::{Common::DXGI_FORMAT, CreateDXGIFactory1, IDXGIFactory1},
        Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
    },
    UI::WindowsAndMessaging::IsWindow,
};

use self::{
    find::{find_window, geometry},
    pointer::Pointer,
    session::{WindowFrame, WindowSession, check_supported, window_format},
};
use crate::{
    CaptureError,
    dxgi::{
        LOST_RETRY, MAX_LOST_RETRIES, Ready,
        buffers::FrameBuffers,
        device::Device,
        feeds::Feeds,
        outputs::{ShowingOutput, output_showing},
    },
    window::{CursorDelivery, SourceArea, WindowGeometry, holds, surface_for},
};

const FRAME_WAIT: Duration = Duration::from_millis(50);
const FRAME_WAIT_WITH_POINTER: Duration = Duration::from_millis(4);

#[derive(Clone, Debug, PartialEq)]
pub struct WindowOptions {
    pub wanted: String,
    pub hdr: HdrLevels,
    pub shared_textures: bool,
    pub gpu_luid: Option<u64>,
    pub(crate) cursor: CursorDelivery,
}

impl WindowOptions {
    pub fn new(
        capture: &CaptureConfig,
        video: &VideoConfig,
        gpu_luid: Option<u64>,
    ) -> Result<Self, CaptureError> {
        Ok(Self {
            wanted: Self::named(capture)?,
            hdr: video.color.hdr,
            shared_textures: capture.prefer_dmabuf,
            gpu_luid,
            cursor: CursorDelivery::wanted(capture.cursor),
        })
    }

    pub(crate) fn named(capture: &CaptureConfig) -> Result<String, CaptureError> {
        capture
            .window
            .clone()
            .ok_or(CaptureError::CapturedWindowUnnamed)
    }
}

struct Live {
    window: HWND,
    session: WindowSession,
    surface: Resolution,
    monitor: HMONITOR,
    output: Resolution,
    format: DXGI_FORMAT,
    color: ColorSpace,
    buffers: Option<FrameBuffers>,
}

pub(super) struct WindowWorker {
    options: WindowOptions,
    feeds: Feeds,
    area: SourceArea,
    pointer: Pointer,
}

struct Desktop {
    device: Device,
    factory: IDXGIFactory1,
}

impl WindowWorker {
    pub fn new(options: WindowOptions, feeds: Feeds, area: SourceArea) -> Self {
        Self {
            options,
            feeds,
            area,
            pointer: Pointer::default(),
        }
    }

    pub fn run(mut self, ready: &Ready) {
        let (mut desktop, mut live) = match self.open() {
            Ok(opened) => {
                let _ = ready.send(Ok(()));
                opened
            }

            Err(error) => {
                let _ = ready.send(Err(error));

                return;
            }
        };

        while !self.feeds.stopped() {
            match self.step(&mut desktop, &mut live) {
                Ok(()) => {}

                Err(CaptureError::CapturedWindowClosed) => match self.reopen(&mut desktop) {
                    Ok(Some(found)) => live = found,
                    Ok(None) => break,
                    Err(error) => return self.feeds.fail(error),
                },

                Err(error) => return self.feeds.fail(error),
            }
        }

        self.feeds.close();
    }

    fn open(&mut self) -> Result<(Desktop, Live), CaptureError> {
        check_supported()?;

        let window = find_window(&self.options.wanted)?;
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.map_err(CaptureError::DxgiFactory)?;

        let output = output_showing(&factory, monitor_of(window))?
            .ok_or(CaptureError::DesktopOutputsMissing)?;
        let desktop = Desktop {
            device: Device::new(&output.adapter)?,
            factory,
        };

        if !self.options.shared_textures || self.options.gpu_luid != Some(output.adapter_luid) {
            self.feeds.fallback.request();
        }

        let live = self.attach(&desktop, window, &output)?;

        Ok((desktop, live))
    }

    fn reopen(&mut self, desktop: &mut Desktop) -> Result<Option<Live>, CaptureError> {
        for _ in 0..MAX_LOST_RETRIES {
            thread::sleep(LOST_RETRY);

            if self.feeds.stopped() {
                return Ok(None);
            }

            match self.find_again(desktop) {
                Ok(live) => return Ok(Some(live)),

                Err(
                    CaptureError::CapturedWindowNotFound { .. }
                    | CaptureError::WindowCaptureRefused(_)
                    | CaptureError::WindowCaptureSetup(_)
                    | CaptureError::DesktopOutputsMissing,
                ) => {}

                Err(error) => return Err(error),
            }
        }

        Err(CaptureError::CapturedWindowClosed)
    }

    fn find_again(&mut self, desktop: &mut Desktop) -> Result<Live, CaptureError> {
        let window = find_window(&self.options.wanted)?;

        desktop.factory = unsafe { CreateDXGIFactory1() }.map_err(CaptureError::DxgiFactory)?;

        let output = output_showing(&desktop.factory, monitor_of(window))?
            .ok_or(CaptureError::DesktopOutputsMissing)?;

        self.attach(desktop, window, &output)
    }

    fn attach(
        &mut self,
        desktop: &Desktop,
        window: HWND,
        output: &ShowingOutput,
    ) -> Result<Live, CaptureError> {
        let format = window_format(output.color.hdr);
        let (session, surface) = WindowSession::open(window, &desktop.device, format, |content| {
            surface_for(content, output.resolution)
        })?;

        let cursor_switched = session.start(self.options.cursor == CursorDelivery::InPicture)?;

        if !cursor_switched {
            self.feeds.cursor = None;
        }

        self.publish_refresh(output);

        if let Some(place) = geometry(window) {
            self.area.set(place.client);
        }

        Ok(Live {
            window,
            session,
            surface,
            monitor: monitor_of(window),
            output: output.resolution,
            format,
            color: output.color.describe(self.options.hdr),
            buffers: None,
        })
    }

    fn step(&mut self, desktop: &mut Desktop, live: &mut Live) -> Result<(), CaptureError> {
        live.session.wait(if self.feeds.cursor.is_some() {
            FRAME_WAIT_WITH_POINTER
        } else {
            FRAME_WAIT
        });

        if live.session.is_closed() || !unsafe { IsWindow(Some(live.window)) }.as_bool() {
            return Err(CaptureError::CapturedWindowClosed);
        }

        self.follow_output(desktop, live)?;

        let newest = live.session.newest_frame()?;
        let place = geometry(live.window);

        if let Some(place) = place {
            self.area.set(place.client);
            self.observe_pointer(place);
        }

        let Some(frame) = newest else {
            return Ok(());
        };

        if let Some(place) = place {
            self.deliver(&desktop.device, live, &frame, place)?;
        }

        let content = frame.content;

        drop(frame);

        if !holds(live.surface, content) {
            live.surface = surface_for(content, live.output);
            live.session.resize(live.surface, live.format)?;
        }

        Ok(())
    }

    fn follow_output(&self, desktop: &mut Desktop, live: &mut Live) -> Result<(), CaptureError> {
        let monitor = monitor_of(live.window);

        if monitor == live.monitor && unsafe { desktop.factory.IsCurrent() }.as_bool() {
            return Ok(());
        }

        desktop.factory = unsafe { CreateDXGIFactory1() }.map_err(CaptureError::DxgiFactory)?;
        live.monitor = monitor;

        let Some(output) = output_showing(&desktop.factory, monitor)? else {
            return Ok(());
        };
        let format = window_format(output.color.hdr);

        live.output = output.resolution;
        live.color = output.color.describe(self.options.hdr);
        self.publish_refresh(&output);

        if format != live.format {
            live.format = format;
            live.session.resize(live.surface, format)?;
        }

        Ok(())
    }

    fn publish_refresh(&self, output: &ShowingOutput) {
        if let Some((numerator, denominator)) = output.refresh {
            self.feeds.publish_refresh(numerator, denominator);
        }
    }

    fn observe_pointer(&mut self, place: WindowGeometry) {
        if self.feeds.cursor.is_none() {
            return;
        }

        if let Some(observation) = self.pointer.observe(place.client) {
            self.feeds.observe_cursor(observation);
        }
    }

    fn deliver(
        &self,
        device: &Device,
        live: &mut Live,
        frame: &WindowFrame,
        place: WindowGeometry,
    ) -> Result<(), CaptureError> {
        if frame.format != live.format {
            return Ok(());
        }

        let Some(picture) = place.picture(frame.captured) else {
            return Ok(());
        };
        let timestamp = self.feeds.timestamp();

        let buffers = match &mut live.buffers {
            Some(buffers) if buffers.fits(picture.size, frame.format) => buffers,
            stale => stale.insert(self.feeds.buffers(picture.size, frame.format)),
        };

        if let Some(buffer) = buffers.fill(device, &frame.texture, Some(picture.origin))? {
            self.feeds.publish(timestamp, live.color, buffers, buffer);
        }

        Ok(())
    }
}

fn monitor_of(window: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) }
}
