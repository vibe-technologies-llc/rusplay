#[cfg(test)]
mod tests;

use rusplay_core::{ChromaSubsampling, PixelFormat, Resolution, SamplePicture, SamplePlane};

use crate::ScaleError;

pub(crate) const STACKED_BLOCK: u32 = 64;
const SPREAD_PER_STEP: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StackedPicture {
    pub tile_width: u32,
    pub lower_row: u32,
    pub coded: Resolution,
}

impl StackedPicture {
    pub fn new(picture: Resolution) -> Self {
        let tile_width = picture.width.div_ceil(2).next_multiple_of(STACKED_BLOCK);
        let lower_row = picture.height.next_multiple_of(STACKED_BLOCK);

        Self {
            tile_width,
            lower_row,
            coded: Resolution::new(
                2 * tile_width,
                lower_row + picture.height.next_multiple_of(2),
            ),
        }
    }

    pub fn check(format: PixelFormat, extent_alignment: u32) -> Result<(), ScaleError> {
        if format.chroma != ChromaSubsampling::Yuv444 {
            return Err(ScaleError::StackedChroma(format.chroma));
        }

        if extent_alignment > STACKED_BLOCK {
            return Err(ScaleError::StackedExtentAlignment(extent_alignment));
        }

        Ok(())
    }
}

struct StackedSamples<'a> {
    planes: &'a [SamplePlane; 3],
    tile_width: usize,
    lower_row: usize,
    middle: i32,
    highest: i32,
}

impl StackedSamples<'_> {
    fn step(&self, plane: &SamplePlane, x: usize, y: usize) -> i32 {
        i32::from(plane.samples()[y * plane.width() + x]) - self.middle
    }

    fn chroma(&self, plane: usize, x: usize, y: usize) -> u16 {
        let halves = &self.planes[plane];
        let tile = (plane - 1) * self.tile_width;
        let base = self.step(halves, x / 2, y / 2);
        let down = self.step(halves, x / 2, self.lower_row / 2 + y / 2) * SPREAD_PER_STEP;
        let across = self.step(&self.planes[0], tile + x / 2, self.lower_row + y) * SPREAD_PER_STEP;

        let vertical = if y.is_multiple_of(2) { down } else { -down };
        let horizontal = if x.is_multiple_of(2) { across } else { -across };

        let code = (self.middle + base + vertical + horizontal).clamp(0, self.highest);

        u16::try_from(code).unwrap_or(u16::MAX)
    }
}

pub fn unstack(coded: &SamplePicture, picture: Resolution) -> Result<SamplePicture, ScaleError> {
    let stacked = StackedPicture::new(picture);
    let format = coded.format();

    if format.chroma != ChromaSubsampling::Yuv420 {
        return Err(ScaleError::StackedCodedChroma(format.chroma));
    }

    if coded.resolution() != stacked.coded {
        return Err(ScaleError::StackedCodedSize {
            coded: coded.resolution(),
            expected: stacked.coded,
        });
    }

    let (width, height) = (picture.width as usize, picture.height as usize);
    let samples = StackedSamples {
        planes: coded.planes(),
        tile_width: stacked.tile_width as usize,
        lower_row: stacked.lower_row as usize,
        middle: 1 << (format.depth.bits() - 1),
        highest: (1 << format.depth.bits()) - 1,
    };

    let luma = coded
        .luma()
        .samples()
        .chunks_exact(coded.luma().width())
        .take(height)
        .flat_map(|row| &row[..width])
        .copied()
        .collect();
    let chroma = |plane: usize| {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| samples.chroma(plane, x, y))
            .collect()
    };
    let full = |samples: Vec<u16>| {
        SamplePlane::new(width, height, samples).map_err(ScaleError::StackedSamples)
    };

    SamplePicture::new(
        PixelFormat {
            chroma: ChromaSubsampling::Yuv444,
            depth: format.depth,
        },
        [full(luma)?, full(chroma(1))?, full(chroma(2))?],
    )
    .map_err(ScaleError::StackedSamples)
}
