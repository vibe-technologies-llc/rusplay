mod details;
mod live;
mod readout;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{
    Bounds, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    Pixels, Subscription, Task, Window, canvas, div, prelude::*, px,
};
use parking_lot::{Condvar, Mutex};
use rusplay_client::{
    ActivePointer, BackendKind, ClientAction, ClientDisplay, ClientError, ClientStream,
    ClipboardState, Credentials, DisplaySelection, EscapeHold, FocusClipboardHandle, HoldEffect,
    HoldIndicator, HoldLabel, HostDisplays, LogicalArea, OverlayText, PeerRecord, StreamWindow,
    WindowLayout, announced_display,
};
use rusplay_config::{
    Config, FrameRateChoice, InputConfig, PointerMode, ReleaseChord, UNDETECTED_FRAME_RATE,
    VideoDecoderConfig,
};
use rusplay_core::{FrameRate, Resolution};

use self::{
    details::Disclosure,
    live::{ResolutionChoice, Running, live_changes, parse_resolution, resolution_input_text},
};
use crate::{
    clipboard::{self, FocusSlot},
    hosts::{HostEntry, HostId},
    notice::{Notice, error_chain},
    session::{self, SessionError},
    stats::{FrameTimings, JsonReporter, StatsHistory, StatsSampler, StreamRates, TimingSink},
    theme,
    units::{bitrate_input_text, parse_bitrate_kbps},
    widgets::{
        controls::{ButtonStyle, Tone, button, button_toggled, segment, segmented, status_dot},
        text_field::{TextField, TextFieldEvent},
    },
};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const BITRATE_PLACEHOLDER: &str = "80 Mbit/s";
const RESOLUTION_PLACEHOLDER: &str = "Custom, e.g. 3440×1440";
const DIVIDER_HEIGHT: f32 = 16.0;
const HEADER_HEIGHT: f32 = 40.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    Paired {
        host: HostId,
        name: String,
        peer: PeerRecord,
    },
    Notice(Notice),
    OpenSettings,
    Abandoned,
    Ended(Notice),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Connecting,
    Streaming,
    Abandoned,
    Ended,
}

struct Live {
    window: Option<StreamWindow>,
    stream: Option<ClientStream>,
    failure: Option<ClientError>,
    refresh: FrameRateChoice,
    announced: Option<(Resolution, FrameRate)>,
    connect: CanvasConnect,
}

impl Live {
    fn apply_layout(&mut self, bounds: Bounds<Pixels>, scale: f32, display: Option<Duration>) {
        let area = LogicalArea {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
        };
        let Some(wanted) = canvas_size(area, scale) else {
            return;
        };
        let refresh = announced_refresh(self.refresh, display);
        let Some(stream) = &self.stream else {
            self.offer_connect(wanted, refresh);
            return;
        };
        let Some(window) = &mut self.window else {
            return;
        };

        if self.announced != Some((wanted, refresh)) {
            self.announced = Some((wanted, refresh));

            if let Ok(display) = announced_display(wanted, refresh, &window.color_target()) {
                stream.announce_display(display);
            }
        }

        let layout = stream
            .stream_format()
            .and_then(|format| WindowLayout::letterbox(area, scale, format.resolution));

        stream.set_target(layout.map(|layout| layout.pixels));

        if let Err(error) = window.set_layout(layout) {
            self.failure.get_or_insert(error);
        }
    }

    fn offer_connect(&mut self, wanted: Resolution, refresh: FrameRate) {
        if self.announced.is_some() {
            return;
        }

        let Some(volume) = self.window.as_ref().map(StreamWindow::color_target) else {
            return;
        };
        let Ok(display) = announced_display(wanted, refresh, &volume) else {
            return;
        };

        if self.connect.offer(display) {
            self.announced = Some((wanted, refresh));
        }
    }

    fn has_ended(&self) -> bool {
        self.failure.is_some()
            || self.stream.as_ref().is_some_and(ClientStream::is_finished)
            || self.window.as_ref().is_some_and(StreamWindow::is_finished)
    }

    fn stop(&mut self) -> Result<(), ClientError> {
        self.connect.cancel();

        let input = self
            .window
            .as_mut()
            .map_or(Ok(()), StreamWindow::stop_input);
        let stream = self.stream.take().map_or(Ok(()), ClientStream::stop);
        let window = self.window.take().map_or(Ok(()), StreamWindow::stop);

        match self.failure.take() {
            Some(failure) => Err(failure),
            None => stream.and(input).and(window),
        }
    }
}

pub struct StreamView {
    host: HostEntry,
    phase: Phase,
    live: Rc<RefCell<Live>>,
    format_generation: Option<u32>,
    input: InputConfig,
    decoder: VideoDecoderConfig,
    engaged: bool,
    pointer: Option<(PointerMode, ActivePointer)>,
    displays: Option<HostDisplays>,
    clipboard_slot: FocusSlot,
    clipboard: Option<FocusClipboardHandle>,
    show_stats: bool,
    controls: Disclosure,
    stats_overlay: bool,
    preferred_bitrate_kbps: u32,
    requested_resolution: Option<Resolution>,
    bitrate_field: Entity<TextField>,
    resolution_field: Entity<TextField>,
    sampler: StatsSampler,
    json_reporter: Option<JsonReporter>,
    rates: Option<StreamRates>,
    history: StatsHistory,
    screen: Screen,
    focus_handle: FocusHandle,
    tasks: Vec<Task<()>>,
    _activation: Subscription,
    _fields: [Subscription; 2],
}

impl EventEmitter<StreamEvent> for StreamView {}

impl StreamView {
    pub fn new(
        host: HostEntry,
        credentials: Credentials,
        config: Config,
        stream_window: StreamWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let gpu = stream_window.gpu();
        let timings = Arc::new(FrameTimings::default());
        let sink = TimingSink::new(stream_window.sink(), Arc::clone(&timings));
        let address = host.address;
        let input = config.input;
        let decoder = config.video.decoder.clone();
        let stats_overlay = config.video.stats_overlay;
        let refresh = config.video.frame_rate;
        let config = Config {
            video: rusplay_config::VideoConfig {
                decoder: stream_window.decoder().clone(),
                ..config.video
            },
            ..config
        };
        let preferred_bitrate_kbps = config.video.bitrate_kbps;
        let requested_resolution = config.video.resolution;

        let (bitrate_field, resolution_field, fields) =
            live_fields(preferred_bitrate_kbps, requested_resolution, cx);
        let json_reporter = JsonReporter::new(&config.network, Instant::now());
        let connect = CanvasConnect::new();
        let connect_wait = connect.waiter();

        let clipboard_slot = FocusSlot::default();
        let clipboard_opener = clipboard::session_opener(Arc::clone(&clipboard_slot));

        let connecting = cx.background_spawn(async move {
            let display = connect_wait.wait()?;

            Some(session::connect(
                config,
                address,
                &credentials,
                gpu,
                sink,
                Some(display),
                clipboard_opener,
            ))
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let Some(result) = connecting.await else {
                this.update_in(cx, |this, _, cx| this.connect_cancelled(cx))
                    .ok();
                return;
            };

            this.update_in(cx, |this, window, cx| this.connected(result, window, cx))
                .ok();
        });

        Self {
            host,
            phase: Phase::Connecting,
            live: Rc::new(RefCell::new(Live {
                window: Some(stream_window),
                stream: None,
                failure: None,
                refresh,
                announced: None,
                connect,
            })),
            format_generation: None,
            input,
            decoder,
            engaged: false,
            pointer: None,
            displays: None,
            clipboard_slot,
            clipboard: None,
            show_stats: true,
            controls: Disclosure::Collapsed,
            stats_overlay,
            preferred_bitrate_kbps,
            requested_resolution,
            bitrate_field,
            resolution_field,
            sampler: StatsSampler::new(timings),
            json_reporter,
            rates: None,
            history: StatsHistory::default(),
            screen: Screen::from_window(window.is_fullscreen()),
            focus_handle: cx.focus_handle(),
            tasks: vec![task],
            _activation: cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.focus_gained(cx);
                } else {
                    this.release(cx);
                }
            }),
            _fields: fields,
        }
    }

    pub fn apply_live(&mut self, previous: &Config, saved: &Config, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Abandoned | Phase::Ended) {
            return;
        }

        let merged = session::merge_profile(&self.host.profile, previous).and_then(|previous| {
            session::merge_profile(&self.host.profile, saved).map(|saved| (previous, saved))
        });
        let Ok((previous, saved)) = merged else {
            return;
        };

        let changes = live_changes(
            &previous,
            &saved,
            Running {
                preferred_kbps: self.preferred_bitrate_kbps,
                resolution: self.requested_resolution,
            },
        );

        if let Some(kbps) = changes.preferred_kbps {
            self.set_preferred_bitrate(kbps, cx);
        }

        if let Some(resolution) = changes.resolution {
            self.choose_resolution(resolution.0, cx);
        }

        if let Some(text) = changes.notice() {
            cx.emit(StreamEvent::Notice(Notice::Info(text)));
        }
    }

    pub fn apply_saved_bitrate(&mut self, kbps: u32, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Abandoned | Phase::Ended)
            || kbps == self.preferred_bitrate_kbps
        {
            return;
        }

        self.set_preferred_bitrate(kbps, cx);
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.release(cx);

        {
            let mut live = self.live.borrow_mut();

            if let Some(window) = &mut live.window
                && let Err(error) = window.set_layout(None)
            {
                live.failure.get_or_insert(error);
            }
        }

        cx.emit(StreamEvent::OpenSettings);
    }

    fn set_preferred_bitrate(&mut self, kbps: u32, cx: &mut Context<Self>) {
        self.preferred_bitrate_kbps = kbps;

        if let Some(stream) = &self.live.borrow().stream {
            stream.set_preferred_bitrate(kbps);
        }

        self.bitrate_field.update(cx, |field, cx| {
            field.set_invalid(false, cx);
            field.set_text(&bitrate_input_text(kbps), cx);
        });
        cx.notify();
    }

    fn choose_resolution(&mut self, resolution: Option<Resolution>, cx: &mut Context<Self>) {
        self.requested_resolution = resolution;

        if let Some(stream) = &self.live.borrow().stream {
            stream.request_resolution(resolution);
        }

        self.show_requested_resolution(cx);
    }

    fn show_requested_resolution(&self, cx: &mut Context<Self>) {
        let text = custom_resolution_text(self.requested_resolution);

        self.resolution_field.update(cx, |field, cx| {
            field.set_invalid(false, cx);
            field.set_text(&text, cx);
        });
        cx.notify();
    }

    fn submit_bitrate(&mut self, cx: &mut Context<Self>) {
        let text = self.bitrate_field.read(cx).text().to_owned();

        match parse_bitrate_kbps(&text) {
            Ok(kbps) => self.set_preferred_bitrate(kbps, cx),

            Err(error) => {
                self.bitrate_field
                    .update(cx, |field, cx| field.set_invalid(true, cx));
                cx.emit(StreamEvent::Notice(Notice::Failure(format!(
                    "Preferred bitrate: {error}"
                ))));
            }
        }
    }

    fn submit_resolution(&mut self, cx: &mut Context<Self>) {
        let text = self.resolution_field.read(cx).text().to_owned();

        if text.trim().is_empty() {
            self.choose_resolution(None, cx);
            return;
        }
        match parse_resolution(&text) {
            Ok(resolution) => self.choose_resolution(Some(resolution), cx),

            Err(error) => {
                self.resolution_field
                    .update(cx, |field, cx| field.set_invalid(true, cx));
                cx.emit(StreamEvent::Notice(Notice::Failure(format!(
                    "Resolution: {error}"
                ))));
            }
        }
    }

    fn follow_rejection(&mut self, cx: &mut Context<Self>) {
        let rejection = self.live.borrow().stream.as_ref().and_then(|stream| {
            stream
                .take_resolution_rejection()
                .map(|rejected| (rejected, stream.requested_resolution()))
        });
        let Some((rejected, kept)) = rejection else {
            return;
        };

        self.requested_resolution = kept;
        self.show_requested_resolution(cx);
        cx.emit(StreamEvent::Notice(Notice::Failure(format!(
            "{} cannot stream at {}, so the stream keeps its size",
            self.host.name,
            resolution_input_text(rejected)
        ))));
    }

    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        if self.phase == Phase::Connecting {
            self.live.borrow_mut().stop().ok();
            self.phase = Phase::Abandoned;
            cx.emit(StreamEvent::Abandoned);
            return;
        }

        self.finish(cx);
    }

    pub fn is_engaged(&self) -> bool {
        self.engaged
            || self
                .live
                .borrow()
                .window
                .as_ref()
                .is_some_and(StreamWindow::is_engaged)
    }

    pub const fn host_id(&self) -> HostId {
        self.host.id
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = &self.live.borrow().window {
            window.release();
        }

        if self.engaged {
            self.engaged = false;
            cx.notify();
        }
    }

    fn cycle_pointer_mode(&mut self) {
        if let Some(window) = &self.live.borrow().window {
            window.cycle_pointer_mode();
        }
    }

    fn select_display(&mut self, selection: DisplaySelection) {
        if let Some(stream) = &self.live.borrow().stream {
            stream.select_display(selection);
        }
    }

    fn next_display(&mut self) {
        if let Some(list) = self.displays {
            self.select_display(list.active().next(list.displays().len()));
        }
    }

    fn toggle_quality(&mut self, cx: &mut Context<Self>) {
        if let Some(stream) = &self.live.borrow().stream {
            stream.set_quality_metrics(!stream.quality_metrics());
        }

        cx.notify();
    }

    fn toggle_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.controls = self.controls.toggled();

        if self.controls == Disclosure::Collapsed {
            window.focus(&self.focus_handle, cx);
        }

        cx.notify();
    }

    fn toggle_stats(&mut self, cx: &mut Context<Self>) {
        self.show_stats = !self.show_stats;
        self.sync_overlay();
        cx.notify();
    }

    fn sync_overlay(&self) {
        let hint = if self.screen.shows_hint() {
            fullscreen_hint(&self.input, display_count(self.displays))
        } else {
            Vec::new()
        };
        let stats = (self.stats_overlay && self.show_stats)
            .then(|| self.rates.as_ref().map(StreamRates::overlay))
            .flatten();

        let separator = (!hint.is_empty() && stats.is_some()).then(String::new);
        let lines: Vec<String> = hint
            .into_iter()
            .chain(separator)
            .chain(stats.iter().flat_map(|text| text.lines().iter().cloned()))
            .collect();
        let text = (!lines.is_empty()).then(|| OverlayText::new(lines));

        if let Some(window) = &self.live.borrow().window {
            window.set_overlay(text);
        }
    }

    fn run_action(&mut self, action: ClientAction, window: &mut Window, cx: &mut Context<Self>) {
        if toggles_fullscreen(action, window.is_fullscreen()) {
            window.toggle_fullscreen();
        }
        match action {
            ClientAction::ToggleFullscreen | ClientAction::ExitFullscreen => {}
            ClientAction::ToggleStats => self.toggle_stats(cx),
            ClientAction::Disconnect => self.disconnect(cx),
            ClientAction::NextDisplay => self.next_display(),
        }
    }

    fn follow_fullscreen(&mut self, fullscreen: bool, now: Instant) {
        let hint = Duration::from_millis(u64::from(self.input.fullscreen_hint_ms));
        let previous = self.screen;

        self.screen = previous.follow(fullscreen, now, hint);

        if previous.shows_hint() != self.screen.shows_hint() {
            self.sync_overlay();
        }
    }

    fn connect_cancelled(&mut self, cx: &mut Context<Self>) {
        if self.phase == Phase::Ended || self.phase == Phase::Streaming {
            return;
        }

        self.live.borrow_mut().stop().ok();
        self.phase = Phase::Ended;
        cx.emit(StreamEvent::Ended(Notice::Info(format!(
            "Connection to {} cancelled",
            self.host.name
        ))));
    }

    fn connected(
        &mut self,
        result: Result<ClientStream, SessionError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.phase == Phase::Abandoned {
            if let Ok(stream) = result {
                self.report_pairing(&stream, cx);
                stream.stop().ok();
            }

            self.phase = Phase::Ended;
            cx.emit(StreamEvent::Ended(Notice::Info(format!(
                "Connection to {} cancelled",
                self.host.name
            ))));
            return;
        }

        if self.phase != Phase::Connecting {
            return;
        }

        let stream = match result {
            Ok(stream) => stream,

            Err(error) => {
                self.live.borrow_mut().stop().ok();
                self.phase = Phase::Ended;
                cx.emit(StreamEvent::Ended(Notice::Failure(format!(
                    "Could not connect to {}: {}",
                    self.host.name,
                    error_chain(&error)
                ))));
                return;
            }
        };

        self.report_pairing(&stream, cx);
        Self::report_clipboard(&stream, cx);

        if matches!(
            stream.clipboard(),
            ClipboardState::Active(BackendKind::Focus)
        ) {
            self.clipboard = self.clipboard_slot.lock().take();
        }

        let captured = {
            let mut live = self.live.borrow_mut();

            let captured = match &mut live.window {
                Some(window) => {
                    window.follow_cursor(&stream.cursor());
                    window.capture_input(&stream, &self.input)
                }

                None => Ok(()),
            };

            if stream.preferred_bitrate() != self.preferred_bitrate_kbps {
                stream.set_preferred_bitrate(self.preferred_bitrate_kbps);
            }

            if stream.requested_resolution() != self.requested_resolution {
                stream.request_resolution(self.requested_resolution);
            }

            live.stream = Some(stream);
            captured
        };

        if let Err(error) = captured {
            cx.emit(StreamEvent::Notice(Notice::Failure(format!(
                "Streaming without input: {}",
                error_chain(&error)
            ))));
        }

        self.phase = Phase::Streaming;
        self.tasks.push(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;

                let running = this.update_in(cx, Self::poll).unwrap_or(false);

                if !running {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn report_clipboard(stream: &ClientStream, cx: &mut Context<Self>) {
        if let Some(text) = clipboard::notice_text(stream.clipboard()) {
            cx.emit(StreamEvent::Notice(Notice::Info(text)));
        }
    }

    fn focus_gained(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = &mut self.clipboard else {
            return;
        };

        if !handle.reads_on_focus() {
            return;
        }

        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            handle.offer(text);
        }
    }

    fn apply_incoming_clipboard(&mut self, cx: &mut Context<Self>) {
        let incoming = self
            .clipboard
            .as_mut()
            .and_then(FocusClipboardHandle::take_incoming);

        if let Some(text) = incoming {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn report_pairing(&self, stream: &ClientStream, cx: &mut Context<Self>) {
        let Some(secret) = stream.paired_secret() else {
            return;
        };

        match PeerRecord::new(&self.host.name, secret.clone()) {
            Ok(peer) => cx.emit(StreamEvent::Paired {
                host: self.host.id,
                name: self.host.name.clone(),
                peer,
            }),
            Err(error) => cx.emit(StreamEvent::Notice(Notice::Failure(format!(
                "Paired with {}, but the pairing cannot be remembered: {error}",
                self.host.name
            )))),
        }
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.phase != Phase::Streaming {
            return false;
        }

        if self.live.borrow().has_ended() {
            self.finish(cx);
            return false;
        }

        self.apply_incoming_clipboard(cx);
        self.follow_rejection(cx);

        let actions = self
            .live
            .borrow()
            .window
            .as_ref()
            .map_or_else(Vec::new, StreamWindow::take_actions);

        for action in actions {
            self.run_action(action, window, cx);
        }

        if self.phase != Phase::Streaming {
            return false;
        }

        self.follow_fullscreen(window.is_fullscreen(), Instant::now());
        self.sync_hold_indicator(window.is_fullscreen());

        let generation = self
            .live
            .borrow()
            .stream
            .as_ref()
            .and_then(ClientStream::stream_format)
            .map(|format| format.generation);

        if generation != self.format_generation {
            self.format_generation = generation;
            cx.notify();
        }

        let engaged = self
            .live
            .borrow()
            .window
            .as_ref()
            .is_some_and(StreamWindow::is_engaged);

        if engaged != self.engaged {
            self.engaged = engaged;

            if engaged {
                window.focus(&self.focus_handle, cx);
            }

            cx.notify();
        }

        let pointer = self
            .live
            .borrow()
            .window
            .as_ref()
            .and_then(|window| window.pointer_mode().zip(window.active_pointer()));

        if pointer != self.pointer {
            self.pointer = pointer;
            cx.notify();
        }

        let displays = self
            .live
            .borrow()
            .stream
            .as_ref()
            .and_then(ClientStream::displays);

        if displays != self.displays {
            self.displays = displays;
            self.sync_overlay();
            cx.notify();
        }

        let stats = self.live.borrow().stream.as_ref().map(ClientStream::stats);

        if let (Some(reporter), Some(stats)) = (&mut self.json_reporter, &stats) {
            reporter.report_if_due(Instant::now(), stats);
        }

        if let Some(rates) = stats
            .as_ref()
            .and_then(|stats| self.sampler.sample(Instant::now(), stats))
        {
            let presentation = self
                .live
                .borrow()
                .window
                .as_ref()
                .map(StreamWindow::presentation);
            let rates = match presentation {
                Some(presentation) => rates.with_presentation(&presentation),
                None => rates,
            };

            self.history
                .push(&rates, stats.as_ref().and_then(|stats| stats.rtt));
            self.rates = Some(rates);
            self.sync_overlay();
            cx.notify();
        }

        true
    }

    fn sync_hold_indicator(&self, fullscreen: bool) {
        if let Some(window) = &self.live.borrow().window {
            window.set_hold_indicator(hold_indicator(window.escape_hold(), fullscreen));
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if self.phase == Phase::Ended {
            return;
        }

        let last = self.live.borrow().stream.as_ref().map(ClientStream::stats);

        if let (Some(_), Some(stats)) = (&self.json_reporter, &last) {
            JsonReporter::report_final(stats);
        }

        self.clipboard = None;

        let result = self.live.borrow_mut().stop();

        self.phase = Phase::Ended;

        let notice = match result {
            Ok(()) => Notice::Info(format!("Session with {} ended", self.host.name)),
            Err(error) => Notice::Failure(format!(
                "Session with {} ended: {}",
                self.host.name,
                error_chain(&error)
            )),
        };

        cx.emit(StreamEvent::Ended(notice));
    }

    const fn tone(&self) -> Tone {
        match self.phase {
            Phase::Connecting => Tone::Warning,
            Phase::Streaming if self.engaged => Tone::Accent,
            Phase::Streaming => Tone::Live,
            Phase::Abandoned | Phase::Ended => Tone::Neutral,
        }
    }

    const fn state_word(&self) -> &'static str {
        match self.phase {
            Phase::Connecting => "Connecting\u{2026}",
            Phase::Streaming if self.engaged => "Input captured",
            Phase::Streaming => "Streaming",
            Phase::Abandoned | Phase::Ended => "Session ended",
        }
    }

    fn status_hint(&self) -> Option<String> {
        match self.phase {
            Phase::Streaming if self.engaged => Some(format!(
                "{}{} releases",
                chord_label(self.input.release_chord),
                escape_hint(&self.input)
            )),
            Phase::Streaming => Some(format!(
                "Click the picture or press {} to capture input",
                chord_label(self.input.release_chord)
            )),
            Phase::Connecting | Phase::Abandoned | Phase::Ended => None,
        }
    }
}

const MILLIHERTZ_PER_HERTZ: f64 = 1_000.0;

fn announced_refresh(choice: FrameRateChoice, display: Option<Duration>) -> FrameRate {
    match (choice, display) {
        (FrameRateChoice::Fixed(rate), _) => rate,

        (FrameRateChoice::Auto, Some(interval)) if !interval.is_zero() => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let millihertz = (MILLIHERTZ_PER_HERTZ / interval.as_secs_f64()).round() as u32;
            FrameRate::new(millihertz, 1_000)
        }

        (FrameRateChoice::Auto, _) => UNDETECTED_FRAME_RATE,
    }
}

fn live_fields(
    preferred_bitrate_kbps: u32,
    requested_resolution: Option<Resolution>,
    cx: &mut Context<StreamView>,
) -> (Entity<TextField>, Entity<TextField>, [Subscription; 2]) {
    let bitrate_field = cx.new(|cx| {
        TextField::new(
            &bitrate_input_text(preferred_bitrate_kbps),
            BITRATE_PLACEHOLDER,
            cx,
        )
    });
    let resolution_field = cx.new(|cx| {
        TextField::new(
            &custom_resolution_text(requested_resolution),
            RESOLUTION_PLACEHOLDER,
            cx,
        )
    });

    let fields = [
        cx.subscribe(&bitrate_field, |this, _, event, cx| {
            if *event == TextFieldEvent::Submitted {
                this.submit_bitrate(cx);
            }
        }),
        cx.subscribe(&resolution_field, |this, _, event, cx| {
            if *event == TextFieldEvent::Submitted {
                this.submit_resolution(cx);
            }
        }),
    ];

    (bitrate_field, resolution_field, fields)
}

fn custom_resolution_text(requested: Option<Resolution>) -> String {
    ResolutionChoice::of(requested)
        .custom()
        .map_or_else(String::new, resolution_input_text)
}

fn area_size(area: LogicalArea, scale: f32) -> Resolution {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let device = |logical: f32| (logical * scale).round().max(1.0) as u32;

    Resolution::new(device(area.width), device(area.height))
}

fn canvas_size(area: LogicalArea, scale: f32) -> Option<Resolution> {
    if area.width < 1.0 || area.height < 1.0 {
        return None;
    }

    Some(area_size(area, scale))
}

struct HeldOnce<T> {
    value: Mutex<Option<T>>,
    ready: Condvar,
    cancelled: AtomicBool,
}

impl<T> HeldOnce<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            value: Mutex::new(None),
            ready: Condvar::new(),
            cancelled: AtomicBool::new(false),
        })
    }

    fn offer(&self, value: T) -> bool {
        let mut slot = self.value.lock();

        if self.cancelled.load(Ordering::Relaxed) || slot.is_some() {
            return false;
        }

        *slot = Some(value);
        self.ready.notify_one();
        true
    }

    fn cancel(&self) {
        let _slot = self.value.lock();

        self.cancelled.store(true, Ordering::Relaxed);
        self.ready.notify_one();
    }

    fn wait(&self) -> Option<T> {
        let mut slot = self.value.lock();

        while slot.is_none() && !self.cancelled.load(Ordering::Relaxed) {
            self.ready.wait(&mut slot);
        }
        if self.cancelled.load(Ordering::Relaxed) {
            None
        } else {
            slot.take()
        }
    }
}

struct CanvasConnect {
    gate: Arc<HeldOnce<ClientDisplay>>,
}

impl CanvasConnect {
    fn new() -> Self {
        Self {
            gate: HeldOnce::new(),
        }
    }

    fn waiter(&self) -> Arc<HeldOnce<ClientDisplay>> {
        Arc::clone(&self.gate)
    }

    fn offer(&self, display: ClientDisplay) -> bool {
        self.gate.offer(display)
    }

    fn cancel(&self) {
        self.gate.cancel();
    }
}

impl Drop for CanvasConnect {
    fn drop(&mut self) {
        self.gate.cancel();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Windowed,
    Fullscreen { hint_until: Option<Instant> },
}

impl Screen {
    fn from_window(fullscreen: bool) -> Self {
        if fullscreen {
            Self::Fullscreen { hint_until: None }
        } else {
            Self::Windowed
        }
    }

    fn follow(self, fullscreen: bool, now: Instant, hint: Duration) -> Self {
        match (self, fullscreen) {
            (_, false) => Self::Windowed,
            (Self::Windowed, true) => Self::Fullscreen {
                hint_until: (!hint.is_zero()).then(|| now + hint),
            },
            (Self::Fullscreen { hint_until }, true) => Self::Fullscreen {
                hint_until: hint_until.filter(|until| now < *until),
            },
        }
    }

    fn shows_hint(self) -> bool {
        matches!(
            self,
            Self::Fullscreen {
                hint_until: Some(_)
            }
        )
    }
}

fn escape_hint(input: &InputConfig) -> &'static str {
    if input.escape_hold_ms == 0 {
        ""
    } else {
        " or hold Esc"
    }
}

fn display_count(displays: Option<HostDisplays>) -> usize {
    displays.map_or(1, |list| list.displays().len())
}

fn display_segments(displays: Option<HostDisplays>) -> Vec<(DisplaySelection, String, bool)> {
    let Some(list) = displays.filter(|list| list.displays().len() > 1) else {
        return Vec::new();
    };
    let active = list.active();

    (0..list.displays().len())
        .filter_map(|index| u8::try_from(index).ok().map(DisplaySelection::One))
        .chain([DisplaySelection::All])
        .map(|selection| {
            let label = match selection {
                DisplaySelection::One(index) => (u16::from(index) + 1).to_string(),
                DisplaySelection::All => "All".to_owned(),
            };

            (selection, label, selection == active)
        })
        .collect()
}

fn fullscreen_hint(input: &InputConfig, displays: usize) -> Vec<String> {
    let mut lines = Vec::new();

    if input.escape_hold_ms != 0 {
        lines.push("Hold Esc to exit fullscreen".to_owned());
    }

    if input.hotkeys {
        lines.push(format!(
            "{}+{:?} toggles fullscreen",
            chord_label(input.hotkey_chord),
            input.hotkey_fullscreen
        ));
    }

    if input.hotkeys && displays > 1 {
        lines.push(format!(
            "{}+{:?} next display",
            chord_label(input.hotkey_chord),
            input.hotkey_next_display
        ));
    }

    lines.push(format!(
        "{} releases input",
        chord_label(input.release_chord)
    ));

    lines
}

fn hold_indicator(hold: Option<EscapeHold>, fullscreen: bool) -> Option<HoldIndicator> {
    let hold = hold?;
    let label = match (fullscreen, hold.effect) {
        (true, _) => HoldLabel::ExitFullscreen,
        (false, HoldEffect::ReleaseInput) => HoldLabel::ReleaseInput,
        (false, HoldEffect::ExitFullscreen) => return None,
    };

    Some(HoldIndicator {
        since: hold.since,
        hold: hold.hold,
        label,
    })
}

fn pointer_label(mode: PointerMode, active: ActivePointer) -> String {
    let active = match active {
        ActivePointer::Absolute => "absolute",
        ActivePointer::Relative => "relative",
    };

    match mode {
        PointerMode::Absolute | PointerMode::Relative => format!("Pointer: {active}"),
        PointerMode::Auto => format!("Pointer: auto ({active})"),
    }
}

fn chord_label(chord: ReleaseChord) -> &'static str {
    match chord {
        ReleaseChord::CtrlAlt => "Ctrl+Alt",
        ReleaseChord::CtrlShift => "Ctrl+Shift",
        ReleaseChord::AltShift => "Alt+Shift",
        ReleaseChord::CtrlAltShift => "Ctrl+Alt+Shift",
    }
}

impl Focusable for StreamView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl StreamView {
    fn render_display_picker(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let segments = display_segments(self.displays);

        if segments.is_empty() {
            return None;
        }

        let buttons =
            segments
                .into_iter()
                .enumerate()
                .map(|(position, (selection, label, selected))| {
                    segment(("display", position), label, selected)
                        .on_click(cx.listener(move |this, _, _, _| this.select_display(selection)))
                });

        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_faint())
                        .child("Display"),
                )
                .child(segmented(buttons)),
        )
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picker = self.render_display_picker(cx);
        let pointer = self.pointer.map(|(mode, active)| {
            button(
                "pointer-mode",
                pointer_label(mode, active),
                ButtonStyle::Quiet,
                true,
            )
            .on_click(cx.listener(|this, _, _, _| this.cycle_pointer_mode()))
        });

        let has_stream_controls = picker.is_some() || pointer.is_some();
        let hint = self.status_hint().map(|hint| {
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(theme::text_muted())
                .child(hint)
        });

        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_4()
            .h(px(HEADER_HEIGHT))
            .pl_4()
            .pr_2()
            .border_b_1()
            .border_color(theme::rule())
            .bg(theme::chrome())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .min_w_0()
                    .child(status_dot(self.tone()))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(self.host.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_features(theme::tabular())
                                    .text_color(theme::text_faint())
                                    .child(self.host.address.to_string()),
                            ),
                    )
                    .child(divider())
                    .child(
                        div()
                            .flex_none()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.tone().color())
                            .child(self.state_word()),
                    )
                    .children(hint),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .children(pointer)
                    .children(picker)
                    .when(has_stream_controls, |this| this.child(divider()))
                    .child(
                        button_toggled("stats", "Details", self.show_stats)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_stats(cx))),
                    )
                    .child(
                        button("stream-settings", "Settings", ButtonStyle::Quiet, true)
                            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                    )
                    .child(
                        button("fullscreen", "Fullscreen", ButtonStyle::Quiet, true)
                            .on_click(cx.listener(|_, _, window, _| window.toggle_fullscreen())),
                    )
                    .child(divider())
                    .child(
                        button("disconnect", "Disconnect", ButtonStyle::Danger, true)
                            .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                    ),
            )
    }

    fn render_connecting(&self) -> Option<impl IntoElement + use<>> {
        (self.phase == Phase::Connecting).then(|| {
            div()
                .absolute()
                .top_4()
                .left_4()
                .right_4()
                .truncate()
                .text_sm()
                .font_features(theme::tabular())
                .text_color(theme::text_muted())
                .child(format!(
                    "Connecting to {} at {}\u{2026}",
                    self.host.name, self.host.address
                ))
        })
    }
}

fn divider() -> impl IntoElement {
    div()
        .flex_none()
        .w(px(1.0))
        .h(px(DIVIDER_HEIGHT))
        .mx_1()
        .bg(theme::rule_strong())
}

impl Render for StreamView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let live = Rc::clone(&self.live);
        let picture = canvas(
            move |bounds, window, cx| {
                let display = window.refresh_interval(cx);

                live.borrow_mut()
                    .apply_layout(bounds, window.scale_factor(), display);
            },
            |_, (), _, _| {},
        )
        .size_full();

        let header = self.render_header(cx);
        let connecting = self.render_connecting();

        div()
            .id("stream")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .children((!window.is_fullscreen()).then_some(header))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .bg(theme::backdrop())
                            .child(picture)
                            .children(connecting),
                    )
                    .children(
                        (self.show_stats && !window.is_fullscreen())
                            .then(|| self.render_details(cx)),
                    ),
            )
    }
}

const fn toggles_fullscreen(action: ClientAction, fullscreen: bool) -> bool {
    match action {
        ClientAction::ToggleFullscreen => true,
        ClientAction::ExitFullscreen => fullscreen,
        ClientAction::ToggleStats | ClientAction::Disconnect | ClientAction::NextDisplay => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_fullscreen_leaves_fullscreen_and_never_enters_it() {
        assert!(toggles_fullscreen(ClientAction::ExitFullscreen, true));
        assert!(!toggles_fullscreen(ClientAction::ExitFullscreen, false));
        assert!(toggles_fullscreen(ClientAction::ToggleFullscreen, true));
        assert!(toggles_fullscreen(ClientAction::ToggleFullscreen, false));
        assert!(!toggles_fullscreen(ClientAction::ToggleStats, true));
        assert!(!toggles_fullscreen(ClientAction::Disconnect, true));
        assert!(!toggles_fullscreen(ClientAction::NextDisplay, true));
    }

    #[test]
    fn the_hold_indicator_names_what_the_hold_will_do_and_hides_when_it_does_nothing() {
        let since = Instant::now();
        let hold = |effect| EscapeHold {
            since,
            hold: Duration::from_secs(1),
            effect,
        };
        let label = |hold, fullscreen| {
            hold_indicator(Some(hold), fullscreen).map(|indicator| indicator.label)
        };

        let shown = hold_indicator(Some(hold(HoldEffect::ReleaseInput)), true);

        assert_eq!(
            shown,
            Some(HoldIndicator {
                since,
                hold: Duration::from_secs(1),
                label: HoldLabel::ExitFullscreen,
            })
        );
        assert_eq!(
            label(hold(HoldEffect::ExitFullscreen), true),
            Some(HoldLabel::ExitFullscreen)
        );
        assert_eq!(
            label(hold(HoldEffect::ReleaseInput), false),
            Some(HoldLabel::ReleaseInput)
        );
        assert_eq!(label(hold(HoldEffect::ExitFullscreen), false), None);
        assert_eq!(hold_indicator(None, true), None);
    }

    #[test]
    fn an_automatic_refresh_follows_the_display_and_a_pinned_one_does_not() {
        let display = Some(Duration::from_nanos(6_944_444));
        let pinned = FrameRate::integer(60);

        assert_eq!(
            announced_refresh(FrameRateChoice::Auto, display),
            FrameRate::new(144_000, 1_000)
        );
        assert_eq!(
            announced_refresh(FrameRateChoice::Fixed(pinned), display),
            pinned
        );
        assert_eq!(
            announced_refresh(FrameRateChoice::Auto, None),
            UNDETECTED_FRAME_RATE
        );
        assert_eq!(
            announced_refresh(FrameRateChoice::Auto, Some(Duration::ZERO)),
            UNDETECTED_FRAME_RATE
        );
    }

    #[test]
    fn the_announced_area_is_the_canvas_in_device_pixels_and_never_empty() {
        let area = |width, height| LogicalArea {
            x: 0.0,
            y: 40.0,
            width,
            height,
        };

        assert_eq!(
            canvas_size(area(1280.0, 680.0), 1.5),
            Some(Resolution::new(1920, 1020))
        );
        assert_eq!(canvas_size(area(0.0, 0.0), 2.0), None);
        assert_eq!(canvas_size(area(0.0, -3.0), 2.0), None);
    }

    #[test]
    fn the_connect_gate_keeps_the_first_offer_and_a_cancel_wakes_the_waiter() {
        let gate = HeldOnce::new();

        assert!(gate.offer(Resolution::new(1280, 720)));
        assert!(!gate.offer(Resolution::new(800, 600)));
        assert_eq!(gate.wait(), Some(Resolution::new(1280, 720)));

        let gate = HeldOnce::new();
        let waiting = Arc::clone(&gate);
        let thread = std::thread::spawn(move || waiting.wait());

        gate.cancel();

        assert_eq!(thread.join().unwrap(), None);
        assert!(!gate.offer(Resolution::new(640, 360)));
    }

    #[test]
    fn the_pointer_label_names_the_active_pointer_and_whether_auto_chose_it() {
        assert_eq!(
            pointer_label(PointerMode::Relative, ActivePointer::Relative),
            "Pointer: relative"
        );
        assert_eq!(
            pointer_label(PointerMode::Auto, ActivePointer::Absolute),
            "Pointer: auto (absolute)"
        );
    }

    #[test]
    fn the_fullscreen_hint_names_every_way_out_that_is_turned_on() {
        let on = InputConfig::default();
        let bare = InputConfig {
            hotkeys: false,
            escape_hold_ms: 0,
            ..InputConfig::default()
        };

        assert_eq!(
            fullscreen_hint(&on, 1),
            [
                "Hold Esc to exit fullscreen",
                "Ctrl+Alt+F toggles fullscreen",
                "Ctrl+Alt+Shift releases input"
            ]
        );
        assert_eq!(
            fullscreen_hint(&on, 2),
            [
                "Hold Esc to exit fullscreen",
                "Ctrl+Alt+F toggles fullscreen",
                "Ctrl+Alt+N next display",
                "Ctrl+Alt+Shift releases input"
            ]
        );
        assert_eq!(fullscreen_hint(&bare, 2), ["Ctrl+Alt+Shift releases input"]);
        assert_eq!(escape_hint(&on), " or hold Esc");
        assert_eq!(escape_hint(&bare), "");
    }

    #[test]
    fn the_hint_shows_from_entering_fullscreen_until_it_expires_or_the_window_leaves() {
        let start = Instant::now();
        let hint = Duration::from_secs(3);

        let entered = Screen::Windowed.follow(true, start, hint);
        let showing = entered.follow(true, start + Duration::from_millis(2999), hint);
        let expired = showing.follow(true, start + hint, hint);
        let left = entered.follow(false, start, hint);
        let silent = Screen::Windowed.follow(true, start, Duration::ZERO);
        let already = Screen::from_window(true).follow(true, start, hint);

        assert!(entered.shows_hint() && showing.shows_hint());
        assert!(!expired.shows_hint());
        assert_eq!(left, Screen::Windowed);
        assert!(!silent.shows_hint() && !already.shows_hint());
    }

    fn host_displays(count: usize, active: DisplaySelection) -> HostDisplays {
        let display = rusplay_client::HostDisplay {
            resolution: Resolution::new(1920, 1080),
            position: None,
        };

        HostDisplays::new(&vec![display; count], active).unwrap()
    }

    #[test]
    fn the_display_picker_offers_each_display_then_all_and_marks_the_active_one() {
        let two = display_segments(Some(host_displays(2, DisplaySelection::One(1))));
        let all = display_segments(Some(host_displays(3, DisplaySelection::All)));

        assert_eq!(
            two,
            [
                (DisplaySelection::One(0), "1".to_owned(), false),
                (DisplaySelection::One(1), "2".to_owned(), true),
                (DisplaySelection::All, "All".to_owned(), false),
            ]
        );
        assert_eq!(all.len(), 4);
        assert!(all.last().unwrap().2);
        assert_eq!(
            display_count(Some(host_displays(3, DisplaySelection::All))),
            3
        );
    }

    #[test]
    fn the_display_picker_is_hidden_for_a_single_display_or_an_unknown_list() {
        assert_eq!(
            display_segments(Some(host_displays(1, DisplaySelection::One(0)))),
            []
        );
        assert_eq!(display_segments(None), []);
        assert_eq!(display_count(None), 1);
    }

    #[test]
    fn every_release_chord_has_a_label_naming_its_keys() {
        assert_eq!(chord_label(ReleaseChord::default()), "Ctrl+Alt+Shift");
        assert_eq!(chord_label(ReleaseChord::CtrlAlt), "Ctrl+Alt");
        assert_eq!(chord_label(ReleaseChord::CtrlShift), "Ctrl+Shift");
        assert_eq!(chord_label(ReleaseChord::AltShift), "Alt+Shift");
    }
}
