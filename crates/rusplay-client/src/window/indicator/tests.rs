use super::*;
use crate::testing;

fn indicator(since: Instant, label: HoldLabel) -> HoldIndicator {
    HoldIndicator {
        since,
        hold: Duration::from_secs(1),
        label,
    }
}

#[test]
fn progress_runs_from_the_press_to_the_hold_time_and_stays_full() {
    let start = Instant::now();
    let held = indicator(start, HoldLabel::ReleaseInput);
    let instant = HoldIndicator {
        hold: Duration::ZERO,
        ..held
    };

    let progress = [0, 250, 500, 1000, 3000]
        .map(|millis| held.progress(start + Duration::from_millis(millis)));

    assert_eq!(progress, [0.0, 0.25, 0.5, 1.0, 1.0]);
    assert!((instant.progress(start) - 1.0).abs() < f64::EPSILON);
}

#[test]
fn the_fill_is_the_progress_share_of_the_bar_rounded_and_bounded() {
    assert_eq!(fill_width(644, 0.0), 0);
    assert_eq!(fill_width(644, 0.5), 322);
    assert_eq!(fill_width(10, 0.25), 3);
    assert_eq!(fill_width(644, 1.0), 644);
    assert_eq!(fill_width(644, 2.0), 644);
    assert_eq!(fill_width(644, -1.0), 0);
}

#[test]
fn the_plate_is_centred_near_the_top_with_the_bar_under_the_label() {
    let target = Resolution::new(1920, 1080);
    let scale = scale_for(target);

    let placement = placement_for(target, [664, 48], scale, 0.5);

    assert_eq!(scale, 4);
    assert_eq!(placement.plate.origin, [628, 64]);
    assert_eq!(placement.plate.size, [664, 64]);
    assert_eq!(placement.label.origin, [628, 64]);
    assert_eq!(placement.label.size, [664, 48]);
    assert_eq!(placement.bar.origin, [636, 112]);
    assert_eq!(placement.bar.size, [644, 8]);
    assert_eq!(placement.fill, 322);
}

#[test]
fn a_plate_wider_than_the_picture_stays_centred_and_is_clipped() {
    let placement = placement_for(Resolution::new(100, 60), [200, 12], 1, 1.0);

    assert_eq!(placement.plate.origin, [-50, 16]);
    assert_eq!(placement.bar.origin, [-48, 28]);
    assert_eq!(placement.bar.size, [195, 2]);
    assert_eq!(placement.fill, 195);
}

#[test]
fn the_label_text_names_what_the_hold_does_in_capitals() {
    assert_eq!(
        HoldLabel::ExitFullscreen.text(),
        "HOLD ESC TO EXIT FULLSCREEN"
    );
    assert_eq!(HoldLabel::ReleaseInput.text(), "HOLD ESC TO RELEASE INPUT");
}

#[test]
fn the_redraw_interval_follows_the_display_refresh_within_bounds() {
    assert_eq!(redraw_interval(None), FALLBACK_REDRAW);
    assert_eq!(
        redraw_interval(Some(Duration::from_micros(6_944))),
        Duration::from_micros(6_944)
    );
    assert_eq!(redraw_interval(Some(Duration::from_nanos(1))), MIN_REDRAW);
}

#[test]
fn the_label_is_uploaded_once_per_label_while_the_bar_advances() {
    let Some(gpu) = testing::gpu() else {
        return;
    };
    let start = Instant::now();
    let target = Resolution::new(960, 540);
    let mut layer = IndicatorLayer::default();
    let exit = indicator(start, HoldLabel::ExitFullscreen);
    let release = indicator(start, HoldLabel::ReleaseInput);

    let first = layer
        .prepare(&gpu.device, &gpu.queue, Some(&exit), target, start)
        .unwrap();
    let advanced = layer
        .prepare(
            &gpu.device,
            &gpu.queue,
            Some(&exit),
            target,
            start + Duration::from_millis(500),
        )
        .unwrap();
    let hidden = layer.prepare(&gpu.device, &gpu.queue, None, target, start);
    let other = layer
        .prepare(&gpu.device, &gpu.queue, Some(&release), target, start)
        .unwrap();

    assert_eq!(first.0, advanced.0);
    assert_eq!(first.1.fill, 0);
    assert_eq!(advanced.1.fill, advanced.1.bar.size[0].div_ceil(2));
    assert_eq!(first.1.label.size, [332, 24]);
    assert!(hidden.is_none());
    assert_ne!(first.0, other.0);
    assert_eq!(other.1.label.size, [308, 24]);
}
