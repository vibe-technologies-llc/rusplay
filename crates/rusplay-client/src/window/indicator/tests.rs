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
fn the_plate_is_centred_near_the_top_with_the_label_centred_over_the_bar() {
    let target = Resolution::new(1920, 1080);
    let size = size_for(target);

    let placement = placement_for(target, [240, 24], size, 0.5);

    assert_eq!(size, 18);
    assert_eq!(placement.plate.area.origin, [818, 36]);
    assert_eq!(placement.plate.area.size, [284, 70]);
    assert_eq!(placement.plate.radius, 11);
    assert_eq!(placement.label.origin, [840, 51]);
    assert_eq!(placement.label.size, [240, 24]);
    assert_eq!(placement.bar.area.origin, [840, 84]);
    assert_eq!(placement.bar.area.size, [240, 4]);
    assert_eq!(placement.bar.radius, 2);
    assert_eq!(placement.fill, 120);
}

#[test]
fn a_plate_wider_than_the_picture_stays_centred_and_is_clipped() {
    let placement = placement_for(Resolution::new(100, 60), [300, 18], 13, 1.0);

    assert_eq!(placement.plate.area.size[0], 332);
    assert_eq!(placement.plate.area.origin[0], -116);
    assert_eq!(placement.label.origin[0], -100);
    assert_eq!(placement.bar.area.size, [300, 3]);
    assert_eq!(placement.fill, 300);
}

#[test]
fn the_label_text_names_what_the_hold_does() {
    assert_eq!(
        HoldLabel::ExitFullscreen.text(),
        "Hold Esc to exit fullscreen"
    );
    assert_eq!(HoldLabel::ReleaseInput.text(), "Hold Esc to release input");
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
    assert_eq!(advanced.1.fill, advanced.1.bar.area.size[0].div_ceil(2));
    assert!(hidden.is_none());
    assert_ne!(first.0, other.0);
    assert_eq!(first.1.label.size[1], other.1.label.size[1]);
    assert!(first.1.label.size[0] > other.1.label.size[0]);
}
