use std::time::Duration;

use rusplay_core::{ColorPrimaries, Resolution, TransferFunction};

use super::{Observation, daemon::HostRecord, hardware, observe, observe_with, stack::Stack};

const VIRTUAL_SOURCE_BIT: u32 = 4;
const OUTPUT_REFRESH_HZ: u64 = 60;
const OUTPUT_REFRESH_MILLIHERTZ: i32 = 60_000;
const REFRESH_SLACK: u64 = 5;
const LEAST_CAPTURED_PERCENT_OF_PAINTED: u64 = 55;
const FIRST_KEYFRAME: u64 = 1;
const OWN_SIZE_ATTEMPTS: u32 = 3;
const OBSERVED_SECONDS: u64 = 4;

#[derive(Debug)]
struct Pace {
    captured: u64,
    painted: u64,
    elapsed: Duration,
}

impl Pace {
    fn over(observation: &Observation) -> Self {
        let [first, .., last] = observation.intervals.as_slice() else {
            panic!("too few stats lines: {:?}", observation.host);
        };

        let painted = observation
            .paint
            .commits
            .iter()
            .filter(|commit| **commit > first.at && **commit <= last.at)
            .count();

        Self {
            captured: last.counter("frames_captured") - first.counter("frames_captured"),
            painted: u64::try_from(painted).unwrap(),
            elapsed: last.at.duration_since(first.at).unwrap(),
        }
    }

    fn captured_within(&self, hertz: u64) -> bool {
        u128::from(self.captured) * 1000 <= u128::from(hertz) * self.elapsed.as_millis()
    }

    fn captured_most_of_the_painting(&self) -> bool {
        self.captured * 100 >= self.painted * LEAST_CAPTURED_PERCENT_OF_PAINTED
    }
}

fn keyframes_with_a_cause(totals: &HostRecord) -> u64 {
    let answered_requests =
        totals.counter("keyframe_requests") - totals.counter("keyframe_requests_ignored");

    FIRST_KEYFRAME + totals.counter("frames_dropped") + answered_requests
}

fn offered(width: u32, height: u32) -> Resolution {
    Resolution::new(width, height)
}

#[test]
#[ignore = "needs kwin_wayland, xdg-desktop-portal, xdg-desktop-portal-kde and PipeWire"]
fn the_portal_lists_the_virtual_source_type() {
    let Some(stack) = Stack::start() else {
        return;
    };

    let Ok(output) = stack
        .command("busctl")
        .args([
            "--user",
            "get-property",
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.ScreenCast",
            "AvailableSourceTypes",
        ])
        .output()
    else {
        hardware::missing("busctl");
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let types: u32 = text
        .trim()
        .strip_prefix("u ")
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("unexpected property {text:?}"));

    assert_ne!(types & VIRTUAL_SOURCE_BIT, 0);
}

#[test]
#[ignore = "needs kwin_wayland, xdg-desktop-portal, xdg-desktop-portal-kde, PipeWire and a GPU"]
fn the_first_keyframe_has_the_offered_size_because_the_first_frame_is_held() {
    for (width, height, millihertz) in [
        (1280, 720, 60_000),
        (1000, 700, 90_000),
        (2560, 1440, 144_000),
    ] {
        let Some(observation) = observe((width, height, millihertz), true, OBSERVED_SECONDS) else {
            return;
        };

        observation.report();

        assert_eq!(observation.sizes, [offered(width, height)]);
        assert!(observation.first.is_some_and(|first| first.keyframe));
        assert!(
            observation.totals.counter("keyframes_sent")
                <= keyframes_with_a_cause(&observation.totals),
            "{:?}",
            observation.totals
        );
        assert_eq!(observation.client.stream_formats_received, 1);
    }
}

#[test]
#[ignore = "needs kwin_wayland, xdg-desktop-portal, xdg-desktop-portal-kde, PipeWire and a GPU"]
fn without_the_hold_kwin_sends_a_keyframe_at_its_own_size_first() {
    for attempt in 1..=OWN_SIZE_ATTEMPTS {
        let Some(observation) = observe_with(
            (1280, 720, 60_000),
            true,
            OBSERVED_SECONDS,
            "virtual_first_frame_timeout_ms = 0",
        ) else {
            return;
        };

        observation.report();

        assert_eq!(observation.sizes.last(), Some(&offered(1280, 720)));

        if observation.sizes.first() == Some(&offered(1920, 1080)) {
            assert!(
                observation.totals.counter("keyframes_sent") >= 2,
                "{:?}",
                observation.totals
            );

            return;
        }

        eprintln!("REPORT attempt {attempt} never showed the size KWin chose");
    }

    panic!("KWin's own size never reached the client in {OWN_SIZE_ATTEMPTS} attempts");
}

#[test]
#[ignore = "needs kwin_wayland, xdg-desktop-portal, xdg-desktop-portal-kde, PipeWire and a GPU"]
fn an_offer_kwin_ignores_is_streamed_at_its_own_size_after_the_timeout() {
    let Some(observation) = observe_with(
        (120, 90, 60_000),
        true,
        OBSERVED_SECONDS,
        "virtual_min_resolution = { width = 1, height = 1 }",
    ) else {
        return;
    };

    observation.report();

    assert_eq!(observation.sizes, [offered(1920, 1080)]);
    assert!(observation.first.is_some_and(|first| first.keyframe));
    assert!(observation.frames > 30);
}

#[test]
#[ignore = "needs kwin_wayland, xdg-desktop-portal, xdg-desktop-portal-kde, PipeWire and a GPU"]
fn kwin_does_not_deliver_more_frames_than_its_output_refreshes() {
    for (width, height, millihertz) in [(1920, 1080, 30_000), (2560, 1440, 144_000)] {
        let Some(observation) = observe((width, height, millihertz), true, OBSERVED_SECONDS) else {
            return;
        };

        observation.report();

        let pace = Pace::over(&observation);

        eprintln!("REPORT {pace:?}");

        assert_eq!(
            observation.paint.output_millihertz,
            Some(OUTPUT_REFRESH_MILLIHERTZ)
        );
        assert!(pace.painted > 0, "{pace:?}");
        assert!(
            pace.captured_within(OUTPUT_REFRESH_HZ + REFRESH_SLACK),
            "{pace:?}"
        );
        assert!(pace.captured_most_of_the_painting(), "{pace:?}");
    }
}

#[test]
#[ignore = "needs kwin_wayland, xdg-desktop-portal, xdg-desktop-portal-kde, PipeWire and a GPU"]
fn a_static_virtual_monitor_delivers_a_frame_at_the_new_size_after_renegotiation() {
    let Some(observation) = observe((1280, 720, 60_000), false, OBSERVED_SECONDS) else {
        return;
    };

    observation.report();

    assert_eq!(observation.sizes, [offered(1280, 720)]);
    assert!(observation.first.is_some_and(|first| first.keyframe));
    assert!(observation.frames >= 1);
}

#[test]
#[ignore = "needs kwin_wayland, xdg-desktop-portal, xdg-desktop-portal-kde, PipeWire and a GPU"]
fn kwin_describes_no_colour_so_the_stream_is_taken_as_srgb() {
    let Some(observation) = observe((1280, 720, 60_000), true, OBSERVED_SECONDS) else {
        return;
    };

    observation.report();

    assert_eq!(observation.colors.len(), 1);
    assert_eq!(observation.colors[0].space.primaries, ColorPrimaries::Bt709);
    assert_eq!(observation.colors[0].space.transfer, TransferFunction::Srgb);
}
