#[cfg(test)]
mod tests;

use rusplay_core::{ChromaSubsampling, PixelFormat, Resolution};

use crate::ScaleError;

pub(crate) const STACKED_BLOCK: u32 = 64;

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
