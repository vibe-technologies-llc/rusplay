use std::time::{Duration, Instant};

use rusplay_core::Resolution;

use crate::window::{
    compose::{IndicatorPlacement, Placement, Plate},
    overlay::{self, share, text_size_for},
    text::{Face, TextStyle, typeset},
};

const TEXT_SIZE_AT_REFERENCE: f32 = 18.0;
const MIN_TEXT_SIZE: u32 = 13;
const MIN_BAR_HEIGHT: u32 = 3;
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
            Self::ExitFullscreen => "Hold Esc to exit fullscreen",
            Self::ReleaseInput => "Hold Esc to release input",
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

pub(crate) fn size_for(target: Resolution) -> u32 {
    text_size_for(target, TEXT_SIZE_AT_REFERENCE, MIN_TEXT_SIZE)
}

fn label_style(size: u32) -> TextStyle {
    TextStyle {
        face: Face::Sans,
        size,
        line_height: share(size, 4, 3),
        padding: [0, 0],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spacing {
    top_margin: u32,
    inset_x: u32,
    inset_top: u32,
    gap: u32,
    bar_height: u32,
    inset_bottom: u32,
    min_bar_width: u32,
    radius: u32,
}

impl Spacing {
    fn for_size(size: u32) -> Self {
        Self {
            top_margin: share(size, 2, 1),
            inset_x: share(size, 6, 5),
            inset_top: share(size, 4, 5),
            gap: share(size, 1, 2),
            bar_height: share(size, 1, 5).max(MIN_BAR_HEIGHT),
            inset_bottom: share(size, 1, 1),
            min_bar_width: share(size, 12, 1),
            radius: share(size, 3, 5),
        }
    }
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
    size: u32,
    progress: f64,
) -> IndicatorPlacement {
    let spacing = Spacing::for_size(size);
    let [label_width, label_height] = label;

    let bar_width = label_width.max(spacing.min_bar_width);
    let plate_size = [
        bar_width + 2 * spacing.inset_x,
        spacing.inset_top + label_height + spacing.gap + spacing.bar_height + spacing.inset_bottom,
    ];
    let left = (i64::from(target.width) - i64::from(plate_size[0])) / 2;
    let origin = [
        i32::try_from(left).unwrap_or(i32::MIN),
        signed(spacing.top_margin),
    ];
    let label_left = (i64::from(plate_size[0]) - i64::from(label_width)) / 2;

    IndicatorPlacement {
        plate: Plate {
            area: Placement {
                origin,
                size: plate_size,
            },
            radius: spacing.radius,
        },
        label: Placement {
            origin: [
                origin[0].saturating_add(i32::try_from(label_left).unwrap_or(0)),
                origin[1].saturating_add(signed(spacing.inset_top)),
            ],
            size: label,
        },
        bar: Plate {
            area: Placement {
                origin: [
                    origin[0].saturating_add(signed(spacing.inset_x)),
                    origin[1]
                        .saturating_add(signed(spacing.inset_top + label_height + spacing.gap)),
                ],
                size: [bar_width, spacing.bar_height],
            },
            radius: spacing.bar_height / 2,
        },
        fill: fill_width(bar_width, progress),
    }
}

#[derive(Debug)]
struct UploadedLabel {
    label: HoldLabel,
    size: u32,
    view: wgpu::TextureView,
    extent: [u32; 2],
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
        let size = size_for(target);

        let current = self
            .uploaded
            .as_ref()
            .is_some_and(|uploaded| uploaded.size == size && uploaded.label == indicator.label);

        if !current {
            self.uploaded = upload(device, queue, indicator.label, size);
        }

        self.uploaded.as_ref().map(|uploaded| {
            (
                uploaded.view.clone(),
                placement_for(target, uploaded.extent, size, indicator.progress(now)),
            )
        })
    }
}

fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: HoldLabel,
    size: u32,
) -> Option<UploadedLabel> {
    let mask = typeset(&[label.text()], label_style(size))?;

    Some(UploadedLabel {
        label,
        size,
        view: overlay::upload_mask(device, queue, &mask, "rusplay-hold-indicator")?,
        extent: [mask.width, mask.height],
    })
}

#[cfg(test)]
mod tests;
