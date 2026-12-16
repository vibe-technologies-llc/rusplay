use rusplay_core::{BitDepth, Resolution};

use crate::input::{YuvFrame, YuvPlane, bytes_per_sample};

const P010_SHIFT: u32 = 16 - 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub width: usize,
    pub padded_width: usize,
    pub stride: usize,
    pub luma_rows: usize,
    pub chroma_rows: usize,
    pub depth: BitDepth,
}

impl Layout {
    pub(super) const fn of(resolution: Resolution, depth: BitDepth) -> Self {
        let width = resolution.width as usize;
        let padded_width = width.next_multiple_of(2);
        let luma_rows = resolution.height as usize;

        Self {
            width,
            padded_width,
            stride: padded_width * bytes_per_sample(depth),
            luma_rows,
            chroma_rows: luma_rows.div_ceil(2),
            depth,
        }
    }

    pub(super) const fn len(self) -> usize {
        self.stride * (self.luma_rows + self.chroma_rows)
    }

    pub(super) const fn chroma_offset(self) -> usize {
        self.stride * self.luma_rows
    }
}

fn rows<'a>(plane: &YuvPlane<'a>, row_bytes: usize) -> impl Iterator<Item = &'a [u8]> {
    plane
        .data
        .chunks(plane.stride.max(1))
        .take(plane.rows)
        .filter_map(move |row| row.get(..row_bytes))
}

pub(super) fn pack(view: &YuvFrame<'_>, layout: Layout, out: &mut [u8]) {
    let (luma, chroma) = out.split_at_mut(layout.chroma_offset().min(out.len()));
    let [y, u, v] = &view.planes;

    match layout.depth {
        BitDepth::Eight => {
            pack_luma_8(y, layout, luma);
            pack_chroma_8(u, v, layout, chroma);
        }

        BitDepth::Ten | BitDepth::Twelve => {
            pack_luma_16(y, layout, luma);
            pack_chroma_16(u, v, layout, chroma);
        }
    }
}

fn pack_luma_8(plane: &YuvPlane<'_>, layout: Layout, out: &mut [u8]) {
    for (target, source) in out
        .chunks_exact_mut(layout.stride)
        .zip(rows(plane, layout.width))
    {
        target[..layout.width].copy_from_slice(source);

        if layout.padded_width > layout.width
            && let Some(&last) = source.last()
        {
            target[layout.width] = last;
        }
    }
}

fn pack_chroma_8(u: &YuvPlane<'_>, v: &YuvPlane<'_>, layout: Layout, out: &mut [u8]) {
    let pairs = layout.padded_width / 2;

    for ((target, cb), cr) in out
        .chunks_exact_mut(layout.stride)
        .zip(rows(u, pairs))
        .zip(rows(v, pairs))
    {
        for ((pair, &blue), &red) in target.as_chunks_mut::<2>().0.iter_mut().zip(cb).zip(cr) {
            *pair = [blue, red];
        }
    }
}

fn msb_aligned(sample: [u8; 2]) -> [u8; 2] {
    (u16::from_le_bytes(sample) << P010_SHIFT).to_le_bytes()
}

fn pack_luma_16(plane: &YuvPlane<'_>, layout: Layout, out: &mut [u8]) {
    let row_bytes = layout.width * 2;

    for (target, source) in out
        .chunks_exact_mut(layout.stride)
        .zip(rows(plane, row_bytes))
    {
        for (written, sample) in target
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(source.as_chunks::<2>().0)
        {
            *written = msb_aligned(*sample);
        }

        if layout.padded_width > layout.width && row_bytes >= 2 {
            target.copy_within(row_bytes - 2..row_bytes, row_bytes);
        }
    }
}

fn pack_chroma_16(u: &YuvPlane<'_>, v: &YuvPlane<'_>, layout: Layout, out: &mut [u8]) {
    let row_bytes = layout.padded_width;

    for ((target, cb), cr) in out
        .chunks_exact_mut(layout.stride)
        .zip(rows(u, row_bytes))
        .zip(rows(v, row_bytes))
    {
        for ((pair, blue), red) in target
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(cb.as_chunks::<2>().0)
            .zip(cr.as_chunks::<2>().0)
        {
            let [blue_low, blue_high] = msb_aligned(*blue);
            let [red_low, red_high] = msb_aligned(*red);

            *pair = [blue_low, blue_high, red_low, red_high];
        }
    }
}

#[cfg(test)]
mod tests {
    use rusplay_core::{ChromaSubsampling, PixelFormat, Timestamp};

    use super::*;
    use crate::{Backend, input::fixtures::yuv_frame};

    fn sample(plane: &YuvPlane<'_>, x: usize, y: usize, depth: BitDepth) -> u16 {
        let size = bytes_per_sample(depth);
        let at = y * plane.stride + x * size;

        match depth {
            BitDepth::Eight => u16::from(plane.data[at]),

            BitDepth::Ten | BitDepth::Twelve => {
                u16::from_le_bytes([plane.data[at], plane.data[at + 1]])
            }
        }
    }

    fn packed(out: &[u8], layout: Layout, offset: usize, index: usize) -> u16 {
        match layout.depth {
            BitDepth::Eight => u16::from(out[offset + index]),

            BitDepth::Ten | BitDepth::Twelve => {
                u16::from_le_bytes([out[offset + 2 * index], out[offset + 2 * index + 1]])
                    >> P010_SHIFT
            }
        }
    }

    fn check(resolution: Resolution, depth: BitDepth) {
        let format = PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth,
        };
        let stored = Resolution::new(resolution.width.next_multiple_of(2), resolution.height);

        let frame = yuv_frame(format, stored, 5, Timestamp::ZERO);

        let mut view = YuvFrame::from_frame(&frame, Backend::MediaFoundation, format).unwrap();

        view.resolution = resolution;
        view.planes[0].width = resolution.width as usize;

        let layout = Layout::of(resolution, depth);
        let mut out = vec![0xAA; layout.len()];

        pack(&view, layout, &mut out);

        let [y, u, v] = &view.planes;

        for row in 0..layout.luma_rows {
            for column in 0..layout.padded_width {
                let source = column.min(layout.width - 1);

                assert_eq!(
                    packed(&out, layout, row * layout.stride, column),
                    sample(y, source, row, depth),
                    "luma {column},{row} at {resolution}"
                );
            }
        }

        for row in 0..layout.chroma_rows {
            let offset = layout.chroma_offset() + row * layout.stride;

            for pair in 0..layout.padded_width / 2 {
                assert_eq!(
                    packed(&out, layout, offset, 2 * pair),
                    sample(u, pair, row, depth)
                );
                assert_eq!(
                    packed(&out, layout, offset, 2 * pair + 1),
                    sample(v, pair, row, depth)
                );
            }
        }
    }

    #[test]
    fn nv12_and_p010_hold_every_sample_with_the_odd_edge_repeated() {
        for resolution in [
            Resolution::new(64, 32),
            Resolution::new(65, 33),
            Resolution::new(3, 1),
        ] {
            check(resolution, BitDepth::Eight);
            check(resolution, BitDepth::Ten);
        }
    }

    #[test]
    fn the_layout_is_even_width_rows_with_chroma_after_the_luma() {
        let layout = Layout::of(Resolution::new(1919, 1081), BitDepth::Ten);

        assert_eq!(layout.stride, 1920 * 2);
        assert_eq!(layout.chroma_offset(), 1920 * 2 * 1081);
        assert_eq!(layout.len(), 1920 * 2 * (1081 + 541));
    }

    #[test]
    fn p010_samples_sit_in_the_top_ten_bits() {
        assert_eq!(
            msb_aligned(1023_u16.to_le_bytes()),
            0xFFC0_u16.to_le_bytes()
        );
        assert_eq!(msb_aligned(1_u16.to_le_bytes()), 0x0040_u16.to_le_bytes());
    }
}
