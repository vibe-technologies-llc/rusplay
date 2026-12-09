use rusplay_core::Resolution;

use crate::window::{
    compose::{Placement, Plate},
    text::{Face, Mask, TextStyle, typeset},
};

pub const MAX_OVERLAY_LINES: usize = 16;
pub const MAX_OVERLAY_COLUMNS: usize = 96;

const REFERENCE_HEIGHT: f32 = 1080.0;
const TEXT_SIZE_AT_REFERENCE: f32 = 15.0;
const MIN_TEXT_SIZE: u32 = 11;
const OVERLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverlayText {
    lines: Vec<String>,
}

impl OverlayText {
    pub fn new<I, L>(lines: I) -> Self
    where
        I: IntoIterator<Item = L>,
        L: AsRef<str>,
    {
        Self {
            lines: lines
                .into_iter()
                .take(MAX_OVERLAY_LINES)
                .map(|line| line.as_ref().chars().take(MAX_OVERLAY_COLUMNS).collect())
                .collect(),
        }
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|line| line.trim().is_empty())
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
pub(crate) fn text_size_for(target: Resolution, at_reference: f32, minimum: u32) -> u32 {
    let scaled = at_reference * target.height as f32 / REFERENCE_HEIGHT;

    (scaled.round() as u32).max(minimum)
}

pub(crate) fn size_for(target: Resolution) -> u32 {
    text_size_for(target, TEXT_SIZE_AT_REFERENCE, MIN_TEXT_SIZE)
}

pub(crate) fn share(size: u32, numerator: u32, denominator: u32) -> u32 {
    (size * numerator).div_ceil(denominator)
}

pub(crate) fn style_for(size: u32) -> TextStyle {
    TextStyle {
        face: Face::Mono,
        size,
        line_height: share(size, 7, 5),
        padding: [share(size, 2, 3), share(size, 1, 2)],
    }
}

pub(crate) fn margin_for(size: u32) -> i32 {
    i32::try_from(share(size, 4, 5)).unwrap_or(0)
}

pub(crate) fn radius_for(size: u32) -> u32 {
    share(size, 2, 5)
}

pub(crate) fn rasterize(text: &OverlayText, size: u32) -> Option<Mask> {
    if text.is_empty() {
        return None;
    }

    typeset(&text.lines, style_for(size))
}

#[derive(Debug)]
struct Uploaded {
    text: OverlayText,
    size: u32,
    view: wgpu::TextureView,
    extent: [u32; 2],
}

#[derive(Debug, Default)]
pub(crate) struct OverlayLayer {
    uploaded: Option<Uploaded>,
}

impl OverlayLayer {
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text: Option<&OverlayText>,
        target: Resolution,
    ) -> Option<(wgpu::TextureView, Plate)> {
        let Some(text) = text else {
            self.uploaded = None;
            return None;
        };
        let size = size_for(target);

        let current = self
            .uploaded
            .as_ref()
            .is_some_and(|uploaded| uploaded.size == size && uploaded.text == *text);

        if !current {
            self.uploaded = upload(device, queue, text, size);
        }

        self.uploaded.as_ref().map(|uploaded| {
            let margin = margin_for(size);

            (
                uploaded.view.clone(),
                Plate {
                    area: Placement {
                        origin: [margin, margin],
                        size: uploaded.extent,
                    },
                    radius: radius_for(size),
                },
            )
        })
    }
}

fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    text: &OverlayText,
    size: u32,
) -> Option<Uploaded> {
    let mask = rasterize(text, size)?;

    Some(Uploaded {
        text: text.clone(),
        size,
        view: upload_mask(device, queue, &mask, "rusplay-overlay")?,
        extent: [mask.width, mask.height],
    })
}

pub(crate) fn upload_mask(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mask: &Mask,
    label: &str,
) -> Option<wgpu::TextureView> {
    let limit = device.limits().max_texture_dimension_2d;

    if mask.width > limit || mask.height > limit {
        return None;
    }

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: mask.width,
            height: mask.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OVERLAY_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });

    queue.write_texture(
        texture.as_image_copy(),
        &mask.coverage,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(mask.width),
            rows_per_image: Some(mask.height),
        },
        texture.size(),
    );

    Some(texture.create_view(&wgpu::TextureViewDescriptor::default()))
}

#[cfg(test)]
mod tests;
