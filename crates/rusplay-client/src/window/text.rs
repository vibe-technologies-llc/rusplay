use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source},
    shape::ShapeContext,
    zeno::{Format, Vector},
};

const INTER_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");
const JETBRAINS_MONO_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Medium.ttf");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Face {
    Sans,
    Mono,
}

impl Face {
    fn font(self) -> Option<FontRef<'static>> {
        let data = match self {
            Self::Sans => INTER_SEMIBOLD,
            Self::Mono => JETBRAINS_MONO_MEDIUM,
        };

        FontRef::from_index(data, 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextStyle {
    pub face: Face,
    pub size: u32,
    pub line_height: u32,
    pub padding: [u32; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mask {
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
struct PlacedGlyph {
    id: u16,
    x: f32,
}

struct ShapedLine {
    glyphs: Vec<PlacedGlyph>,
    width: f32,
}

fn shape_line(context: &mut ShapeContext, font: FontRef<'_>, size: f32, line: &str) -> ShapedLine {
    let mut shaper = context.builder(font).size(size).build();
    let mut glyphs = Vec::new();
    let mut pen = 0.0_f32;

    shaper.add_str(line);
    shaper.shape_with(|cluster| {
        for glyph in cluster.glyphs {
            glyphs.push(PlacedGlyph {
                id: glyph.id,
                x: pen + glyph.x,
            });
            pen += glyph.advance;
        }
    });

    ShapedLine { glyphs, width: pen }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole_pixels(value: f32) -> u32 {
    value.max(0.0).ceil() as u32
}

#[allow(clippy::cast_precision_loss)]
fn pixels(value: u32) -> f32 {
    value as f32
}

pub(crate) fn typeset<L: AsRef<str>>(lines: &[L], style: TextStyle) -> Option<Mask> {
    if lines.iter().all(|line| line.as_ref().trim().is_empty()) || style.size == 0 {
        return None;
    }

    let font = style.face.font()?;
    let size = pixels(style.size);

    let metrics = font.metrics(&[]).scale(size);
    let mut shape_context = ShapeContext::new();

    let shaped: Vec<ShapedLine> = lines
        .iter()
        .map(|line| shape_line(&mut shape_context, font, size, line.as_ref()))
        .collect();

    let text_width = shaped
        .iter()
        .map(|line| whole_pixels(line.width))
        .max()
        .unwrap_or(0);
    let [pad_x, pad_y] = style.padding;
    let line_count = u32::try_from(shaped.len()).ok()?;

    let width = text_width.checked_add(pad_x.checked_mul(2)?)?;
    let height = line_count
        .checked_mul(style.line_height)?
        .checked_add(pad_y.checked_mul(2)?)?;
    let ascent_offset = (pixels(style.line_height) - (metrics.ascent + metrics.descent)) / 2.0;

    let mut coverage = vec![0u8; usize::try_from(width).ok()? * usize::try_from(height).ok()?];
    let mut scale_context = ScaleContext::new();

    let mut scaler = scale_context.builder(font).size(size).hint(true).build();

    for (index, line) in (0u32..).zip(&shaped) {
        let top = pixels(pad_y + index * style.line_height);
        let baseline = (top + ascent_offset + metrics.ascent).round();

        for glyph in &line.glyphs {
            let x = pixels(pad_x) + glyph.x;
            let whole = x.floor();

            let Some(image) = Render::new(&[Source::Outline])
                .format(Format::Alpha)
                .offset(Vector::new(x - whole, 0.0))
                .render(&mut scaler, glyph.id)
            else {
                continue;
            };

            #[allow(clippy::cast_possible_truncation)]
            let origin = [
                whole as i32 + image.placement.left,
                baseline as i32 - image.placement.top,
            ];

            blend(
                &mut coverage,
                [width, height],
                origin,
                [image.placement.width, image.placement.height],
                &image.data,
            );
        }
    }

    Some(Mask {
        width,
        height,
        coverage,
    })
}

fn blend(coverage: &mut [u8], size: [u32; 2], origin: [i32; 2], glyph: [u32; 2], data: &[u8]) {
    let [width, height] = size.map(i64::from);
    let [glyph_width, glyph_height] = glyph.map(i64::from);

    for row in 0..glyph_height {
        let y = i64::from(origin[1]) + row;

        if !(0..height).contains(&y) {
            continue;
        }

        for column in 0..glyph_width {
            let x = i64::from(origin[0]) + column;

            if !(0..width).contains(&x) {
                continue;
            }

            let source = usize::try_from(row * glyph_width + column).unwrap_or(usize::MAX);
            let target = usize::try_from(y * width + x).unwrap_or(usize::MAX);

            if let (Some(ink), Some(slot)) = (data.get(source), coverage.get_mut(target)) {
                *slot = (*slot).max(*ink);
            }
        }
    }
}

#[cfg(test)]
mod tests;
