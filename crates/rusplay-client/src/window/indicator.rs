use std::time::{Duration, Instant};

use rusplay_core::Resolution;

use crate::window::{
    compose::{IndicatorPlacement, Placement},
    overlay::{self, OverlayText, PADDING},
};

const LABEL_SCALE_FACTOR: u32 = 2;
const TOP_MARGIN: u32 = 16;
const BAR_HEIGHT: u32 = 2;
const CELL_GAP: u32 = 1;
const FALLBACK_REDRAW: Duration = Duration::from_micros(16_667);
const MIN_REDRAW: Duration = Duration::from_millis(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldLabel {
    ExitFullscreen,
    ReleaseInput,
}

impl HoldLabel {
    pub const fn text(self) -> &'static str {
        match self {
            Self::ExitFullscreen => "HOLD ESC TO EXIT FULLSCREEN",
            Self::ReleaseInput => "HOLD ESC TO RELEASE INPUT",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoldIndicator {
    pub since: Instant,
    pub hold: Duration,
    pub label: HoldLabel,
}

impl HoldIndicator {
    pub fn progress(&self, now: Instant) -> f64 {
        if self.hold.is_zero() {
            return 1.0;
        }

        let elapsed = now.saturating_duration_since(self.since);

        (elapsed.as_secs_f64() / self.hold.as_secs_f64()).clamp(0.0, 1.0)
    }
}

pub(crate) fn scale_for(target: Resolution) -> u32 {
    overlay::scale_for(target) * LABEL_SCALE_FACTOR
}

pub(crate) fn redraw_interval(refresh: Option<Duration>) -> Duration {
    refresh.unwrap_or(FALLBACK_REDRAW).max(MIN_REDRAW)
}

pub(crate) fn fill_width(bar_width: u32, progress: f64) -> u32 {
    let filled = f64::from(bar_width) * progress.clamp(0.0, 1.0);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let filled = filled.round() as u32;
    filled.min(bar_width)
}

fn signed(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

pub(crate) fn placement_for(
    target: Resolution,
    label: [u32; 2],
    scale: u32,
    progress: f64,
) -> IndicatorPlacement {
    let padding = u32::try_from(PADDING).unwrap_or(0) * scale;
    let [label_width, label_height] = label;

    let plate_size = [label_width, label_height + (BAR_HEIGHT * scale) + padding];
    let left = (i64::from(target.width) - i64::from(label_width)) / 2;
    let origin = [
        i32::try_from(left).unwrap_or(i32::MIN),
        signed(TOP_MARGIN * scale),
    ];
    let bar_width = label_width.saturating_sub(2 * padding + CELL_GAP * scale);

    IndicatorPlacement {
        plate: Placement {
            origin,
            size: plate_size,
        },
        label: Placement {
            origin,
            size: label,
        },
        bar: Placement {
            origin: [
                origin[0].saturating_add(signed(padding)),
                origin[1].saturating_add(signed(label_height)),
            ],
            size: [bar_width, BAR_HEIGHT * scale],
        },
        fill: fill_width(bar_width, progress),
    }
}

#[derive(Debug)]
struct UploadedLabel {
    label: HoldLabel,
    scale: u32,
    view: wgpu::TextureView,
    size: [u32; 2],
}

#[derive(Debug, Default)]
pub(crate) struct IndicatorLayer {
    uploaded: Option<UploadedLabel>,
}

impl IndicatorLayer {
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        indicator: Option<&HoldIndicator>,
        target: Resolution,
        now: Instant,
    ) -> Option<(wgpu::TextureView, IndicatorPlacement)> {
        let indicator = indicator?;
        let scale = scale_for(target);

        let current = self
            .uploaded
            .as_ref()
            .is_some_and(|uploaded| uploaded.scale == scale && uploaded.label == indicator.label);

        if !current {
            self.uploaded = upload(device, queue, indicator.label, scale);
        }

        self.uploaded.as_ref().map(|uploaded| {
            (
                uploaded.view.clone(),
                placement_for(target, uploaded.size, scale, indicator.progress(now)),
            )
        })
    }
}

fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: HoldLabel,
    scale: u32,
) -> Option<UploadedLabel> {
    let mask = overlay::rasterize(&OverlayText::new([label.text()]), scale)?;

    Some(UploadedLabel {
        label,
        scale,
        view: overlay::upload_mask(device, queue, &mask, "rusplay-hold-indicator")?,
        size: [mask.width, mask.height],
    })
}

#[cfg(test)]
mod tests;
