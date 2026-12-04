use std::time::Duration;

use super::{HISTORY_SAMPLES, Series, StatsHistory, headline_latency};
use crate::stats::{ClientLatency, DisplayTiming, EndToEnd, StreamRates};

fn rates(presented_fps: f64, client_ms: u64) -> StreamRates {
    StreamRates {
        received_fps: presented_fps,
        presented_fps,
        frames_lost: 0.0,
        frames_recovered: 0.0,
        frames_superseded: 0.0,
        keyframe_requests: 0.0,
        decode_errors: 0.0,
        audio_underruns: 0.0,
        audio_buffer: Duration::ZERO,
        latency: Some(ClientLatency {
            decode: Duration::from_millis(client_ms),
            present: Duration::ZERO,
            peak: Duration::from_millis(client_ms),
        }),
        end_to_end: None,
        display: None,
        quality: None,
    }
}

#[test]
fn an_empty_history_has_a_full_width_of_empty_slots() {
    let history = StatsHistory::default();

    let bars = history.bars(Series::Latency);

    assert_eq!(bars.len(), HISTORY_SAMPLES);
    assert!(bars.iter().all(Option::is_none));
    assert_eq!(history.peak(Series::Presented), None);
}

#[test]
fn bars_span_the_window_with_the_newest_on_the_right() {
    let mut history = StatsHistory::default();

    history.push(&rates(30.0, 2), Some(Duration::from_millis(4)));
    history.push(&rates(60.0, 8), None);

    let fps = history.bars(Series::Presented);
    let latency = history.bars(Series::Latency);
    let round_trip = history.bars(Series::RoundTrip);

    assert_eq!(fps.len(), HISTORY_SAMPLES);
    assert_eq!(fps[HISTORY_SAMPLES - 2..], [Some(0.5), Some(1.0)]);
    assert_eq!(latency[HISTORY_SAMPLES - 2..], [Some(0.25), Some(1.0)]);
    assert_eq!(round_trip[HISTORY_SAMPLES - 2..], [Some(1.0), None]);
    assert!(fps[..HISTORY_SAMPLES - 2].iter().all(Option::is_none));
    assert_eq!(history.peak(Series::Latency), Some(8.0));
}

#[test]
fn a_steady_series_still_shows_its_variation_and_a_dip_stands_out() {
    let mut steady = StatsHistory::default();
    let mut dipped = StatsHistory::default();

    steady.push(&rates(119.0, 1), None);
    steady.push(&rates(120.0, 1), None);
    dipped.push(&rates(120.0, 1), None);
    dipped.push(&rates(60.0, 1), None);

    let steady = steady.bars(Series::Presented);
    let dipped = dipped.bars(Series::Presented);

    assert_eq!(steady[HISTORY_SAMPLES - 1], Some(1.0));
    assert!(steady[HISTORY_SAMPLES - 2].unwrap() < 0.7);
    assert_eq!(dipped[HISTORY_SAMPLES - 2..], [Some(1.0), Some(0.5)]);
}

#[test]
fn a_tiny_series_is_not_blown_up_to_full_height() {
    let mut history = StatsHistory::default();

    history.push(&rates(0.0, 0), Some(Duration::from_micros(250)));

    let round_trip = history.bars(Series::RoundTrip);
    let fps = history.bars(Series::Presented);

    assert_eq!(round_trip[HISTORY_SAMPLES - 1], Some(0.125));
    assert_eq!(fps[HISTORY_SAMPLES - 1], Some(0.0));
}

#[test]
fn the_ring_keeps_only_the_newest_samples() {
    let mut history = StatsHistory::default();
    let pushed = u32::try_from(HISTORY_SAMPLES).unwrap() + 5;

    for fps in 0..pushed {
        history.push(&rates(f64::from(fps), 1), None);
    }

    let bars = history.bars(Series::Presented);

    assert_eq!(bars.len(), HISTORY_SAMPLES);
    assert_eq!(history.peak(Series::Presented), Some(f64::from(pushed - 1)));
    assert_eq!(bars[HISTORY_SAMPLES - 1], Some(1.0));
    assert!(bars.iter().all(Option::is_some));
}

#[test]
fn the_headline_latency_prefers_the_display_then_the_present_then_the_client() {
    let client = rates(60.0, 4);
    let present = StreamRates {
        end_to_end: Some(EndToEnd {
            receive: None,
            decode: None,
            present: Duration::from_millis(12),
        }),
        ..client
    };
    let display = StreamRates {
        display: Some(DisplayTiming {
            submit_to_display: Duration::from_millis(4),
            capture_to_display: Some(Duration::from_millis(16)),
            refresh: None,
        }),
        ..present
    };

    let label = |rates: &StreamRates| headline_latency(rates).map(|headline| headline.label);

    assert_eq!(label(&client), Some("Client latency"));
    assert_eq!(label(&present), Some("Capture → present"));
    assert_eq!(label(&display), Some("Capture → display"));
}
