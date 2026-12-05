mod adapter;
mod choice;
mod compose;
mod cursor;
mod dither;
mod follow;
mod indicator;
mod layout;
mod output;
mod overlay;
mod pacing;
mod presentation;
mod surface;
mod text;

use std::{
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex};
use rusplay_config::{
    Config, DisplayOutputConfig, DisplayTargetConfig, InputConfig, PointerMode, PresentMode,
    PresentPacing, VideoDecoderConfig,
};
use rusplay_core::Resolution;
pub use rusplay_input::wayland::WaylandTarget;
use rusplay_input::{
    capture::{ActivePointer, CaptureOptions, ClientAction, EscapeHold},
    wayland::{HostCursorObserver, WaylandCapture},
};
use rusplay_priority::{ThreadRole, ThreadTuning};
use rusplay_scale::ColorVolume;

pub use crate::window::{
    indicator::{HoldIndicator, HoldLabel},
    layout::{LogicalArea, WindowLayout},
    overlay::OverlayText,
    pacing::PresentationFlags,
    presentation::PresentationStats,
};
use crate::{
    ClientError, ClientStream, DisplayImage, FrameSink, Gpu, LatestCursor, PresentedFrame, Stage,
    cursor::CursorWatcher,
    display::{query_display, resolve_target},
    stats::Counter,
    window::{
        choice::{Admission, OutputChoice},
        compose::{Composer, Layers},
        cursor::CursorLayer,
        follow::DisplayFollower,
        indicator::{IndicatorLayer, redraw_interval},
        output::{Display, SurfaceOutput},
        overlay::OverlayLayer,
        pacing::{Feedback, PACED_FRAMES, PacedQueue, Pacer, PacingOptions, Submission},
        presentation::PresentationCounters,
        surface::ChildSurface,
    },
};

const INPUT_CAPTURE_ROLE: ThreadRole = ThreadRole::Frame;

const fn presenter_role(pacing: PresentPacing) -> ThreadRole {
    match pacing {
        PresentPacing::Off => ThreadRole::Frame,
        PresentPacing::Latency | PresentPacing::Smooth => ThreadRole::TimerDriven,
    }
}

#[derive(Debug, Default)]
struct Pending {
    frame: Option<PresentedFrame>,
    layout: Option<WindowLayout>,
    cursor: Option<LatestCursor>,
    display: Option<DisplayImage>,
    overlay: Option<Arc<OverlayText>>,
    indicator: Option<HoldIndicator>,
    dirty: bool,
    stop: bool,
}

#[derive(Debug)]
struct Shared {
    pending: Mutex<Pending>,
    wake: Condvar,
    color_target: Mutex<ColorVolume>,
    cursors_skipped: Arc<Counter>,
    presentation: PresentationCounters,
    tuning_refusals: Counter,
}

impl Shared {
    fn new(color_target: ColorVolume) -> Self {
        Self {
            pending: Mutex::new(Pending::default()),
            wake: Condvar::new(),
            color_target: Mutex::new(color_target),
            cursors_skipped: Arc::new(Counter::default()),
            presentation: PresentationCounters::default(),
            tuning_refusals: Counter::default(),
        }
    }

    fn arrive(&self, frame: PresentedFrame) -> Option<PresentedFrame> {
        let replaced = self.pending.lock().frame.replace(frame);

        self.wake.notify_one();

        replaced
    }

    fn set_overlay(&self, overlay: Option<OverlayText>) {
        let mut pending = self.pending.lock();

        if pending.overlay.as_deref() == overlay.as_ref() {
            return;
        }

        pending.overlay = overlay.map(Arc::new);
        pending.dirty = true;
        drop(pending);
        self.wake.notify_one();
    }

    fn set_hold_indicator(&self, indicator: Option<HoldIndicator>) {
        let mut pending = self.pending.lock();

        if pending.indicator == indicator {
            return;
        }

        pending.indicator = indicator;
        pending.dirty = true;
        drop(pending);
        self.wake.notify_one();
    }

    fn update<R>(&self, change: impl FnOnce(&mut Pending) -> R) -> R {
        let mut pending = self.pending.lock();

        let result = change(&mut pending);

        pending.dirty = true;
        drop(pending);
        self.wake.notify_one();

        result
    }
}

impl CursorWatcher for Shared {
    fn changed(&self) {
        self.update(|_| ());
    }
}

#[derive(Debug)]
struct PointerFollower {
    cursor: LatestCursor,
    observer: HostCursorObserver,
    last_visible: Mutex<Option<bool>>,
}

impl CursorWatcher for PointerFollower {
    fn changed(&self) {
        let Some(visible) = self.cursor.latest().map(|cursor| cursor.visible) else {
            return;
        };

        let mut last = self.last_visible.lock();
        if last.replace(visible) != Some(visible) {
            self.observer.observe(visible);
        }
    }
}

#[derive(Clone, Debug)]
pub struct WindowSink {
    shared: Arc<Shared>,
}

impl FrameSink for WindowSink {
    fn present(&mut self, frame: PresentedFrame) {
        let replaced = self.shared.arrive(frame);

        drop(replaced);
    }

    fn color_target(&self) -> Option<ColorVolume> {
        Some(*self.shared.color_target.lock())
    }

    fn thread_priority_failures(&self) -> u64 {
        self.shared.tuning_refusals.get()
    }
}

fn spawn_presenter(
    tuning: ThreadTuning,
    role: ThreadRole,
    shared: &Arc<Shared>,
    present: impl FnOnce(&Shared) -> Result<(), ClientError> + Send + 'static,
) -> Result<JoinHandle<Result<(), ClientError>>, ClientError> {
    let worker = Arc::clone(shared);
    let (tuned, tuning_done) = mpsc::sync_channel(1);

    let thread = thread::Builder::new()
        .name(format!("rusplay-client-{}", Stage::Window))
        .spawn(move || {
            let refused = tuning.apply(role).len() as u64;

            worker.tuning_refusals.add(refused);
            tuned.send(()).ok();

            present(&worker)
        })
        .map_err(|source| ClientError::SpawnStage {
            stage: Stage::Window,
            source,
        })?;

    tuning_done.recv().ok();

    Ok(thread)
}

pub struct StreamWindow {
    target: WaylandTarget,
    capture: Option<WaylandCapture>,
    gpu: Gpu,
    shared: Arc<Shared>,
    surface: Arc<ChildSurface>,
    presenter: Option<JoinHandle<Result<(), ClientError>>>,
    layout: Option<WindowLayout>,
    follower: Option<DisplayFollower>,
    decoder: VideoDecoderConfig,
}

impl StreamWindow {
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn attach(target: WaylandTarget, config: &Config) -> Result<Self, ClientError> {
        let child = Arc::new(unsafe { ChildSurface::attach(target) }?);
        let (Some(display), Some(window)) = (child.display(), child.surface()) else {
            return Err(ClientError::WindowHandleInvalid);
        };

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(wgpu::rwh::RawDisplayHandle::Wayland(
                    wgpu::rwh::WaylandDisplayHandle::new(display),
                )),
                raw_window_handle: wgpu::rwh::RawWindowHandle::Wayland(
                    wgpu::rwh::WaylandWindowHandle::new(window),
                ),
            })
        }
        .map_err(ClientError::WindowSurface)?;

        let adapter::Chosen { adapter, decoder } =
            adapter::choose(&instance, &surface, &config.video.decoder)?;
        let (device, queue) = pollster::block_on(rusplay_scale::request_fence_wait_device(
            &adapter,
            "rusplay-client",
        ))
        .map_err(ClientError::WindowDevice)?;

        let gpu = Gpu::new(device, queue);

        let display = display_for(config)?;
        let options = SurfaceOptions::choose(&surface, &adapter, config, &display)?;
        let shared = Arc::new(Shared::new(options.output.encoding.target));
        let pacing = PacingOptions::from(&config.video);

        shared
            .presentation
            .set_feedback(child.has_presentation_feedback());
        shared.presentation.set_margin(pacing.margin);

        let presenter = Presenter {
            composer: Composer::new(&gpu.device, &gpu.queue, &options.output.encoding),
            cursor_layer: CursorLayer::new(
                &gpu.device,
                config.scaling,
                Arc::clone(&shared.cursors_skipped),
            ),
            overlay_layer: OverlayLayer::default(),
            indicator_layer: IndicatorLayer::default(),
            gpu: gpu.clone(),
            surface,
            adapter,
            child: Arc::clone(&child),
            choice: OutputChoice::new(display, options.output),
            overrides: config.color.target,
            output_config: config.color.output,
            options,
            configured: None,
            destination: None,
            mapped: false,
            frame: None,
            fresh: false,
            target: None,
            pacer: Pacer::new(pacing),
            paced: PacedQueue::new(PACED_FRAMES),
            cursor: None,
            overlay: None,
            indicator: None,
            refresh: None,
            next_animation: None,
        };

        let thread = spawn_presenter(
            ThreadTuning::from_config(&config.network),
            presenter_role(pacing.mode),
            &shared,
            move |shared| presenter.run(shared),
        )?;

        let follower = config
            .color
            .output
            .query_display
            .then(|| {
                let notify = Arc::clone(&shared);
                DisplayFollower::start(Arc::clone(&child), move |image| {
                    notify.update(|pending| pending.display = Some(image));
                })
                .ok()
            })
            .flatten();

        Ok(Self {
            target,
            capture: None,
            gpu,
            shared,
            surface: child,
            presenter: Some(thread),
            layout: None,
            follower,
            decoder,
        })
    }

    pub fn color_target(&self) -> ColorVolume {
        *self.shared.color_target.lock()
    }

    pub fn gpu(&self) -> Gpu {
        self.gpu.clone()
    }

    pub fn decoder(&self) -> &VideoDecoderConfig {
        &self.decoder
    }

    pub fn sink(&self) -> WindowSink {
        WindowSink {
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn set_overlay(&self, overlay: Option<OverlayText>) {
        self.shared.set_overlay(overlay);
    }

    pub fn set_hold_indicator(&self, indicator: Option<HoldIndicator>) {
        self.shared.set_hold_indicator(indicator);
    }

    pub fn follow_cursor(&self, cursor: &LatestCursor) {
        let watcher: Arc<dyn CursorWatcher> = Arc::clone(&self.shared) as Arc<dyn CursorWatcher>;

        cursor.watch(watcher);

        let cursor = cursor.clone();

        self.shared.update(|pending| pending.cursor = Some(cursor));
    }

    pub fn capture_input(
        &mut self,
        stream: &ClientStream,
        input: &InputConfig,
    ) -> Result<(), ClientError> {
        if self.capture.is_some() {
            return Ok(());
        }

        let handle = stream.input();
        let capture = unsafe {
            WaylandCapture::attach_with_thread_start(
                self.target,
                CaptureOptions::from(input),
                stream.thread_start(INPUT_CAPTURE_ROLE),
                move |event| {
                    handle.send(event);
                },
            )
        }?;

        capture.set_region(self.layout.map(WindowLayout::region));

        let follower = Arc::new(PointerFollower {
            cursor: stream.cursor(),
            observer: capture.host_cursor_observer(),
            last_visible: Mutex::new(None),
        });

        stream
            .cursor()
            .watch(Arc::clone(&follower) as Arc<dyn CursorWatcher>);
        follower.changed();

        self.capture = Some(capture);

        Ok(())
    }

    pub fn is_engaged(&self) -> bool {
        self.capture
            .as_ref()
            .is_some_and(WaylandCapture::is_engaged)
    }

    pub fn pointer_mode(&self) -> Option<PointerMode> {
        self.capture.as_ref().map(WaylandCapture::pointer_mode)
    }

    pub fn cycle_pointer_mode(&self) {
        if let Some(capture) = &self.capture {
            capture.cycle_pointer_mode();
        }
    }

    pub fn active_pointer(&self) -> Option<ActivePointer> {
        self.capture.as_ref().map(WaylandCapture::active_pointer)
    }

    pub fn set_pointer_mode(&self, mode: PointerMode) {
        if let Some(capture) = &self.capture {
            capture.set_pointer_mode(mode);
        }
    }

    pub fn take_actions(&self) -> Vec<ClientAction> {
        self.capture
            .as_ref()
            .map_or_else(Vec::new, WaylandCapture::take_actions)
    }

    pub fn escape_hold(&self) -> Option<EscapeHold> {
        self.capture.as_ref().and_then(WaylandCapture::escape_hold)
    }

    pub fn release(&self) {
        if let Some(capture) = &self.capture {
            capture.release();
        }
    }

    pub fn layout(&self) -> Option<WindowLayout> {
        self.layout
    }

    pub fn set_layout(&mut self, layout: Option<WindowLayout>) -> Result<bool, ClientError> {
        if layout == self.layout {
            return Ok(false);
        }

        if let Some(layout) = layout {
            self.surface.set_position(layout.x, layout.y)?;
        }
        if let Some(capture) = &self.capture {
            capture.set_region(layout.map(WindowLayout::region));
        }
        self.layout = layout;
        self.shared.update(|pending| pending.layout = layout);

        Ok(true)
    }

    pub fn presentation(&self) -> PresentationStats {
        self.shared.presentation.snapshot()
    }

    pub fn cursors_skipped(&self) -> u64 {
        self.shared.cursors_skipped.get()
    }

    pub fn is_finished(&self) -> bool {
        self.presenter.as_ref().is_none_or(JoinHandle::is_finished)
            || self
                .capture
                .as_ref()
                .is_some_and(WaylandCapture::is_finished)
    }

    pub fn stop_input(&mut self) -> Result<(), ClientError> {
        Ok(self.capture.take().map_or(Ok(()), WaylandCapture::stop)?)
    }

    pub fn stop(mut self) -> Result<(), ClientError> {
        self.shut_down()
    }

    fn shut_down(&mut self) -> Result<(), ClientError> {
        let captured = self.stop_input();
        let followed = self.follower.take().map_or(Ok(()), DisplayFollower::stop);

        self.shared.update(|pending| {
            pending.stop = true;
            pending.frame = None;
        });

        let presented = match self.presenter.take() {
            Some(thread) => thread.join().unwrap_or(Err(ClientError::StagePanicked {
                stage: Stage::Window,
            })),
            None => Ok(()),
        };

        captured?;
        presented?;
        followed
    }
}

impl Drop for StreamWindow {
    fn drop(&mut self) {
        self.shut_down().ok();
    }
}

fn display_for(config: &Config) -> Result<Display, ClientError> {
    let overrides = &config.color.target;
    let queried = config
        .color
        .output
        .query_display
        .then(|| query_display(None).ok())
        .flatten();

    match queried {
        Some(image) => Ok(Display::Managed(resolve_target(&image, overrides)?)),
        None => Ok(Display::Unmanaged(resolve_target(
            &DisplayImage::default(),
            overrides,
        )?)),
    }
}

#[derive(Clone, Copy, Debug)]
struct SurfaceOptions {
    output: SurfaceOutput,
    present_mode: wgpu::PresentMode,
    alpha_mode: wgpu::CompositeAlphaMode,
    frame_latency: u32,
}

impl SurfaceOptions {
    fn choose(
        surface: &wgpu::Surface<'_>,
        adapter: &wgpu::Adapter,
        config: &Config,
        display: &Display,
    ) -> Result<Self, ClientError> {
        let capabilities = surface.get_capabilities(adapter);

        let output = SurfaceOutput::choose(
            &capabilities.format_capabilities,
            display,
            config.color.output,
        )?;
        let present_mode = wgpu_present_mode(config.video.present_mode);

        if !capabilities.present_modes.contains(&present_mode) {
            return Err(ClientError::PresentModeUnsupported {
                mode: config.video.present_mode,
            });
        }

        let alpha_mode = if capabilities
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::Opaque)
        {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            capabilities
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };

        Ok(Self {
            output,
            present_mode,
            alpha_mode,
            frame_latency: u32::from(config.video.present_frame_latency),
        })
    }

    fn configuration(&self, size: Resolution) -> wgpu::SurfaceConfiguration {
        wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: self.output.format,
            color_space: self.output.color_space,
            width: size.width,
            height: size.height,
            present_mode: self.present_mode,
            desired_maximum_frame_latency: self.frame_latency,
            alpha_mode: self.alpha_mode,
            view_formats: Vec::new(),
        }
    }
}

fn wgpu_present_mode(mode: PresentMode) -> wgpu::PresentMode {
    match mode {
        PresentMode::Mailbox => wgpu::PresentMode::Mailbox,
        PresentMode::Immediate => wgpu::PresentMode::Immediate,
        PresentMode::Fifo => wgpu::PresentMode::Fifo,
    }
}

struct Wake {
    changed: bool,
    arrived: Option<PresentedFrame>,
    layout: Option<WindowLayout>,
    display: Option<DisplayImage>,
}

struct Presenter {
    gpu: Gpu,
    surface: wgpu::Surface<'static>,
    adapter: wgpu::Adapter,
    child: Arc<ChildSurface>,
    choice: OutputChoice,
    overrides: DisplayTargetConfig,
    output_config: DisplayOutputConfig,
    options: SurfaceOptions,
    composer: Composer,
    cursor_layer: CursorLayer,
    overlay_layer: OverlayLayer,
    indicator_layer: IndicatorLayer,
    configured: Option<Resolution>,
    destination: Option<(u32, u32)>,
    mapped: bool,
    frame: Option<PresentedFrame>,
    fresh: bool,
    target: Option<Instant>,
    pacer: Pacer,
    paced: PacedQueue<PresentedFrame>,
    cursor: Option<LatestCursor>,
    overlay: Option<Arc<OverlayText>>,
    indicator: Option<HoldIndicator>,
    refresh: Option<Duration>,
    next_animation: Option<Instant>,
}

impl Presenter {
    fn run(mut self, shared: &Shared) -> Result<(), ClientError> {
        loop {
            let Some(wake) = self.wait(shared) else {
                break;
            };

            self.collect_feedback(shared)?;
            if let Some(frame) = wake.arrived
                && self.choice.accepts(frame.color)
            {
                let slot = self.pacer.schedule(Instant::now(), frame.captured_at);

                shared.presentation.coalesced(self.paced.push(slot, frame));
            }

            let (due, skipped) = self.paced.take_due(Instant::now());

            shared.presentation.coalesced(skipped);

            let drawn = due.is_some();

            if let Some((slot, frame)) = due {
                self.frame = Some(frame);
                self.fresh = true;
                self.target = slot.target;
            }

            if let Some(image) = wake.display {
                self.follow(&image, shared);
            }
            if wake.changed || drawn {
                let gpu = self.gpu.clone();

                gpu.guard(|| self.draw(wake.layout))?;
                self.next_animation = self
                    .indicator
                    .map(|_| Instant::now() + redraw_interval(self.refresh));
            }
        }

        self.paced.clear();
        self.frame = None;
        Ok(())
    }

    fn wait(&mut self, shared: &Shared) -> Option<Wake> {
        let mut pending = shared.pending.lock();

        loop {
            if pending.stop {
                return None;
            }
            if pending.dirty || pending.frame.is_some() {
                break;
            }

            let animation = self.next_animation.filter(|_| pending.indicator.is_some());
            let due = self.paced.next_due().into_iter().chain(animation).min();
            match due {
                Some(due) if due <= Instant::now() => break,
                Some(due) => {
                    shared.wake.wait_until(&mut pending, due);
                }
                None => shared.wake.wait(&mut pending),
            }
        }

        if let Some(cursor) = pending.cursor.take() {
            self.cursor = Some(cursor);
        }
        self.overlay.clone_from(&pending.overlay);
        self.indicator = pending.indicator;

        let animating = self
            .next_animation
            .filter(|_| self.indicator.is_some())
            .is_some_and(|due| due <= Instant::now());

        Some(Wake {
            changed: std::mem::take(&mut pending.dirty) || animating,
            arrived: pending.frame.take(),
            layout: pending.layout,
            display: pending.display.take(),
        })
    }

    fn collect_feedback(&mut self, shared: &Shared) -> Result<(), ClientError> {
        self.child.dispatch()?;

        for feedback in self.child.take_feedback() {
            if let Feedback::Presented(presented) = &feedback {
                self.pacer.observe(presented);
                self.refresh = presented.refresh.or(self.refresh);
            }
            shared.presentation.record(&feedback);
        }
        shared.presentation.set_margin(self.pacer.margin());

        Ok(())
    }

    fn follow(&mut self, image: &DisplayImage, shared: &Shared) {
        let target = self
            .choice
            .observe(image, &self.overrides, self.output_config, || {
                self.surface
                    .get_capabilities(&self.adapter)
                    .format_capabilities
            });

        if let Some(target) = target {
            *shared.color_target.lock() = target;
        }
    }

    fn draw(&mut self, layout: Option<WindowLayout>) -> Result<(), ClientError> {
        let Some(layout) = layout else {
            if self.mapped {
                self.child.unmap();
                self.mapped = false;
                self.configured = None;
            }
            return Ok(());
        };
        let Some(frame) = self.frame.as_ref() else {
            return Ok(());
        };

        if frame.resolution() != layout.pixels {
            return Ok(());
        }

        match self.choice.admit(frame.color) {
            Admission::Reject => return Ok(()),
            Admission::Draw => {}
            Admission::Switch(output) => {
                self.options.output = output;
                self.composer.set_encoding(&output.encoding);
                self.configured = None;
            }
        }

        self.gpu.check_extent(layout.pixels)?;

        if self.configured != Some(layout.pixels) {
            self.gpu
                .configure_surface(&self.surface, &self.options.configuration(layout.pixels))?;
            self.configured = Some(layout.pixels);
        }

        let texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture) => texture,
            wgpu::CurrentSurfaceTexture::Suboptimal(texture) => {
                self.configured = None;
                texture
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.configured = None;
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(ClientError::SurfaceValidation);
            }
        };

        let target = texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let picture = frame.view();
        let captured_at = frame.captured_at;
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rusplay-window"),
            });

        self.compose(&mut encoder, &picture, &target, layout.pixels)?;

        let destination = (layout.width, layout.height);

        if self.destination != Some(destination) {
            self.child.set_destination(layout.width, layout.height);
            self.destination = Some(destination);
        }

        self.gpu.queue.submit([encoder.finish()]);
        self.child.request_feedback(Submission {
            submitted_at: Instant::now(),
            captured_at: captured_at.filter(|_| self.fresh),
            target: self.target.take(),
        });
        self.fresh = false;
        self.gpu.queue.present(texture);
        self.mapped = true;

        Ok(())
    }

    fn compose(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        picture: &wgpu::TextureView,
        target: &wgpu::TextureView,
        pixels: Resolution,
    ) -> Result<(), ClientError> {
        let cursor_state = self.cursor.as_ref().and_then(LatestCursor::latest);
        let cursor = match cursor_state {
            Some(state) => self.cursor_layer.prepare(
                &self.gpu.device,
                &self.gpu.queue,
                encoder,
                &state,
                pixels,
            )?,
            None => None,
        };

        let overlay = self.overlay_layer.prepare(
            &self.gpu.device,
            &self.gpu.queue,
            self.overlay.as_deref(),
            pixels,
        );

        let indicator = self.indicator_layer.prepare(
            &self.gpu.device,
            &self.gpu.queue,
            self.indicator.as_ref(),
            pixels,
            Instant::now(),
        );

        self.composer.encode(
            &self.gpu.device,
            &self.gpu.queue,
            encoder,
            picture,
            Layers {
                cursor: cursor.as_ref().map(|(view, placement)| (view, *placement)),
                overlay: overlay.as_ref().map(|(view, placement)| (view, *placement)),
                indicator: indicator
                    .as_ref()
                    .map(|(view, placement)| (view, *placement)),
            },
            target,
            self.options.output.format,
        );

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rusplay_config::NetworkConfig;

    use super::*;

    const TEST_NICE: i8 = 7;
    const REFUSED_NICE: i8 = -20;
    const NICE_FIELD_AFTER_COMM: usize = 16;

    fn current_thread_nice() -> i32 {
        let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
        let after_comm = &stat[stat.rfind(')').unwrap() + 1..];

        after_comm
            .split_whitespace()
            .nth(NICE_FIELD_AFTER_COMM)
            .unwrap()
            .parse()
            .unwrap()
    }

    fn refusals_of(tuning: ThreadTuning, role: ThreadRole) -> u64 {
        thread::spawn(move || tuning.apply(role).len() as u64)
            .join()
            .unwrap()
    }

    fn tuning(nice: i8) -> ThreadTuning {
        ThreadTuning::from_config(&NetworkConfig {
            frame_thread_nice: nice,
            ..NetworkConfig::default()
        })
    }

    fn sink_of(shared: &Arc<Shared>) -> WindowSink {
        WindowSink {
            shared: Arc::clone(shared),
        }
    }

    #[test]
    fn the_presenter_is_timer_driven_only_when_it_paces_frames() {
        assert_eq!(presenter_role(PresentPacing::Off), ThreadRole::Frame);
        assert_eq!(
            presenter_role(PresentPacing::Latency),
            ThreadRole::TimerDriven
        );
        assert_eq!(
            presenter_role(PresentPacing::Smooth),
            ThreadRole::TimerDriven
        );
    }

    #[test]
    fn the_presenter_thread_is_tuned_before_it_presents() {
        let shared = Arc::new(Shared::new(ColorVolume::srgb_display()));
        let (observed, presenting) = mpsc::channel();

        let presenter = spawn_presenter(tuning(TEST_NICE), ThreadRole::Frame, &shared, move |_| {
            let thread = thread::current().name().map(str::to_owned);

            observed.send((thread, current_thread_nice())).ok();
            Ok(())
        })
        .unwrap();

        presenter.join().unwrap().unwrap();

        assert_eq!(
            presenting.recv().unwrap(),
            (
                Some("rusplay-client-window".to_owned()),
                i32::from(TEST_NICE)
            )
        );
        assert_eq!(sink_of(&shared).thread_priority_failures(), 0);
    }

    #[test]
    fn a_refused_presenter_tuning_is_known_to_the_sink_once_the_thread_is_spawned() {
        let shared = Arc::new(Shared::new(ColorVolume::srgb_display()));
        let (release, released) = mpsc::channel::<()>();

        let presenter = spawn_presenter(
            tuning(REFUSED_NICE),
            ThreadRole::TimerDriven,
            &shared,
            move |_| {
                released.recv().ok();
                Ok(())
            },
        )
        .unwrap();
        let counted = sink_of(&shared).thread_priority_failures();

        release.send(()).unwrap();
        presenter.join().unwrap().unwrap();

        assert_eq!(
            counted,
            refusals_of(tuning(REFUSED_NICE), ThreadRole::TimerDriven)
        );
    }
}
