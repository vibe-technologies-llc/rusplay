use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use gpui::{Context, Window};
use rusplay_client::{
    ActivePointer, ClientStats, DisplaySelection, HostDisplay, HostDisplays, StreamDescription,
};
use rusplay_config::{Config, PointerMode};
use rusplay_core::{
    BitDepth, ChromaPacking, ChromaSiting, ChromaSubsampling, Codec, CodecFormat, ColorSpace,
    PixelFormat, Resolution,
};

use super::{CanvasConnect, Disclosure, Live, Observed, Phase, Screen, StreamView, live_fields};
use crate::{
    clipboard::FocusSlot,
    hosts::HostEntry,
    stats::{
        ClientLatency, DisplayTiming, EndToEnd, FrameTimings, StatsHistory, StatsSampler,
        StreamRates,
    },
};

const REFRESH: Duration = Duration::from_micros(6_944);
const ROUND_TRIP_MICROS: u64 = 640;
const LATENCY_JITTER_MICROS: [u64; 12] = [0, 310, 120, 540, 90, 260, 1_900, 430, 60, 380, 150, 720];
const HISTORY: usize = 52;

fn micros(value: u64) -> Duration {
    Duration::from_micros(value)
}

fn rates(jitter: u64) -> StreamRates {
    let jitter = micros(jitter);

    StreamRates {
        received_fps: 144.0,
        presented_fps: 144.0 - jitter.as_secs_f64() * 900.0,
        frames_lost: 0.0,
        frames_recovered: 0.4,
        frames_superseded: 0.0,
        keyframe_requests: 0.0,
        decode_errors: 0.0,
        audio_underruns: 0.0,
        audio_buffer: Duration::from_millis(12),
        latency: Some(ClientLatency {
            decode: micros(1_900),
            present: micros(700),
            peak: micros(4_300),
        }),
        end_to_end: Some(EndToEnd {
            receive: Some(micros(4_100) + jitter),
            decode: Some(micros(6_000) + jitter),
            present: micros(6_700) + jitter,
        }),
        display: Some(DisplayTiming {
            submit_to_display: micros(2_600),
            capture_to_display: Some(micros(9_300) + jitter),
            refresh: Some(REFRESH),
        }),
        quality: None,
    }
}

fn format() -> StreamDescription {
    let format = PixelFormat {
        chroma: ChromaSubsampling::Yuv444,
        depth: BitDepth::Ten,
    };

    StreamDescription {
        generation: 1,
        codec: Codec::Hevc,
        resolution: Resolution::new(2560, 1440),
        format,
        color: ColorSpace::default(),
        configured: CodecFormat::new(Codec::Hevc, format),
        siting: ChromaSiting::Left,
        packing: ChromaPacking::None,
    }
}

impl StreamView {
    pub fn staged(host: HostEntry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = Config::default();
        let kbps = config.video.bitrate_kbps;
        let (bitrate_field, resolution_field, fields) = live_fields(kbps, None, cx);

        Self {
            host,
            phase: Phase::Connecting,
            live: Rc::new(RefCell::new(Live {
                window: None,
                stream: None,
                failure: None,
                refresh: config.video.frame_rate,
                announced: None,
                connect: CanvasConnect::new(),
                staged: None,
            })),
            format_generation: None,
            input: config.input,
            decoder: config.video.decoder,
            engaged: false,
            pointer: None,
            displays: None,
            clipboard_slot: FocusSlot::default(),
            clipboard: None,
            show_stats: true,
            controls: Disclosure::Collapsed,
            stats_overlay: false,
            preferred_bitrate_kbps: kbps,
            requested_resolution: None,
            bitrate_field,
            resolution_field,
            sampler: StatsSampler::new(Arc::new(FrameTimings::default())),
            json_reporter: None,
            rates: None,
            history: StatsHistory::default(),
            screen: Screen::from_window(false),
            focus_handle: cx.focus_handle(),
            tasks: Vec::new(),
            _activation: cx.observe_window_activation(window, |_, _, _| {}),
            _fields: fields,
        }
    }

    pub fn stage_streaming(&mut self, cx: &mut Context<Self>) {
        let display = HostDisplay {
            resolution: Resolution::new(2560, 1440),
            position: None,
        };

        self.phase = Phase::Streaming;
        self.pointer = Some((PointerMode::Auto, ActivePointer::Absolute));
        self.displays = HostDisplays::new(&[display; 2], DisplaySelection::One(0)).ok();

        for sample in 0..HISTORY {
            let jitter = LATENCY_JITTER_MICROS[sample % LATENCY_JITTER_MICROS.len()];
            let rates = rates(jitter);

            self.history
                .push(&rates, Some(micros(ROUND_TRIP_MICROS + jitter / 4)));
            self.rates = Some(rates);
        }

        self.live.borrow_mut().staged = Some(Observed {
            stats: Some(ClientStats {
                rtt: Some(micros(ROUND_TRIP_MICROS)),
                host_limit_kbps: Some(200_000),
                bitrate_target_kbps: Some(80_000),
                ..ClientStats::default()
            }),
            format: Some(format()),
            measuring: false,
        });
        cx.notify();
    }

    pub fn stage_engaged(&mut self, cx: &mut Context<Self>) {
        self.engaged = true;
        cx.notify();
    }

    pub fn stage_controls_open(&mut self, cx: &mut Context<Self>) {
        self.controls = Disclosure::Expanded;
        cx.notify();
    }
}
