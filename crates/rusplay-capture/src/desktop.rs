use rusplay_core::{
    Chromaticities, Chromaticity, ColorPrimaries, ColorRange, ColorSpace, DrmFourcc, HdrLevels,
    Luminance, MasteringDisplay, TransferFunction,
};

use crate::CursorBitmap;

pub const DESKTOP_FOURCC: DrmFourcc = DrmFourcc::from_code(*b"XR24");
pub const SCRGB_FOURCC: DrmFourcc = DrmFourcc::from_code(*b"AB4H");
pub const UNORM16_FOURCC: DrmFourcc = DrmFourcc::from_code(*b"XB48");

const SIXTEEN_BIT_BYTES_PER_PIXEL: u32 = 8;
const DESKTOP_BYTES_PER_PIXEL: u32 = 4;
const CURSOR_BYTES_PER_PIXEL: usize = 4;
const OPAQUE: u8 = u8::MAX;

pub const fn bytes_per_pixel(fourcc: DrmFourcc) -> u32 {
    if fourcc.0 == SCRGB_FOURCC.0 || fourcc.0 == UNORM16_FOURCC.0 {
        SIXTEEN_BIT_BYTES_PER_PIXEL
    } else {
        DESKTOP_BYTES_PER_PIXEL
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutputColor {
    pub hdr: bool,
    pub red: [f32; 2],
    pub green: [f32; 2],
    pub blue: [f32; 2],
    pub white: [f32; 2],
    pub min_nits: f32,
    pub max_nits: f32,
    pub sdr_white_nits: f32,
}

impl OutputColor {
    pub fn describe(&self, configured: HdrLevels) -> ColorSpace {
        if !self.hdr {
            return ColorSpace {
                primaries: ColorPrimaries::Bt709,
                transfer: TransferFunction::Srgb,
                matrix: None,
                range: ColorRange::Full,
                hdr: configured,
            };
        }

        let reference_white_nits =
            whole_nits(self.sdr_white_nits).unwrap_or(configured.reference_white_nits);
        let peak_nits = whole_nits(self.max_nits)
            .filter(|peak| *peak > reference_white_nits)
            .unwrap_or(configured.peak_nits);

        ColorSpace {
            primaries: ColorPrimaries::Bt2020,
            transfer: TransferFunction::Pq,
            matrix: None,
            range: ColorRange::Full,
            hdr: HdrLevels {
                reference_white_nits,
                peak_nits,
                mastering: self.mastering(),
                content_light: configured.content_light,
            },
        }
    }

    fn mastering(&self) -> Option<MasteringDisplay> {
        let chromaticity =
            |[x, y]: [f32; 2]| Chromaticity::from_xy(f64::from(x), f64::from(y)).ok();
        let primaries = Chromaticities::new(
            chromaticity(self.red)?,
            chromaticity(self.green)?,
            chromaticity(self.blue)?,
            chromaticity(self.white)?,
        )
        .ok()?;
        let display = MasteringDisplay {
            primaries: ColorPrimaries::from_chromaticities(primaries),
            max_nits: Luminance::from_nits(f64::from(self.max_nits)).ok()?,
            min_nits: Luminance::from_nits(f64::from(self.min_nits)).ok()?,
        };

        display.is_ordered().then_some(display)
    }
}

fn whole_nits(nits: f32) -> Option<u32> {
    let rounded = nits.round();

    (1.0..=f32::from(u16::try_from(HdrLevels::MAX_NITS).unwrap_or(u16::MAX)))
        .contains(&rounded)
        .then(|| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let whole = rounded as u32;
            whole
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Monochrome,
    Color,
    MaskedColor,
}

#[derive(Clone, Copy, Debug)]
pub struct PointerShape<'a> {
    pub kind: PointerKind,
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
    pub hotspot: (i32, i32),
    pub data: &'a [u8],
}

impl PointerShape<'_> {
    pub fn bitmap(&self) -> Option<CursorBitmap> {
        let width = usize::try_from(self.width).ok()?;
        let rows = match self.kind {
            PointerKind::Monochrome => self.height / 2,
            PointerKind::Color | PointerKind::MaskedColor => self.height,
        };
        let height = usize::try_from(rows).ok()?;

        let mut rgba = Vec::with_capacity(
            width
                .checked_mul(height)?
                .checked_mul(CURSOR_BYTES_PER_PIXEL)?,
        );

        for y in 0..height {
            for x in 0..width {
                rgba.extend(self.texel(x, y, height)?);
            }
        }

        Some(CursorBitmap {
            width: self.width,
            height: rows,
            hotspot_x: self.hotspot.0,
            hotspot_y: self.hotspot.1,
            rgba,
        })
    }

    fn texel(&self, x: usize, y: usize, height: usize) -> Option<[u8; 4]> {
        match self.kind {
            PointerKind::Monochrome => {
                let and = self.mask_bit(x, y)?;
                let xor = self.mask_bit(x, y + height)?;

                Some(match (and, xor) {
                    (true, false) => [0, 0, 0, 0],
                    (false, false) | (true, true) => [0, 0, 0, OPAQUE],
                    (false, true) => [OPAQUE, OPAQUE, OPAQUE, OPAQUE],
                })
            }

            PointerKind::Color => {
                let [blue, green, red, alpha] = self.bgra(x, y)?;

                Some([red, green, blue, alpha])
            }

            PointerKind::MaskedColor => {
                let [blue, green, red, mask] = self.bgra(x, y)?;
                let inverts = mask == OPAQUE;

                Some(match (inverts, [red, green, blue] == [0, 0, 0]) {
                    (true, true) => [0, 0, 0, 0],
                    (true, false) => [0, 0, 0, OPAQUE],
                    (false, _) => [red, green, blue, OPAQUE],
                })
            }
        }
    }

    fn mask_bit(&self, x: usize, y: usize) -> Option<bool> {
        let byte = self
            .data
            .get(y.checked_mul(self.pitch)?.checked_add(x / 8)?)?;

        Some(byte & (0x80 >> (x % 8)) != 0)
    }

    fn bgra(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        let start = y
            .checked_mul(self.pitch)?
            .checked_add(x.checked_mul(CURSOR_BYTES_PER_PIXEL)?)?;
        let texel = self
            .data
            .get(start..start.checked_add(CURSOR_BYTES_PER_PIXEL)?)?;

        texel.try_into().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr_output() -> OutputColor {
        OutputColor {
            hdr: true,
            red: [0.708, 0.292],
            green: [0.170, 0.797],
            blue: [0.131, 0.046],
            white: [0.3127, 0.3290],
            min_nits: 0.05,
            max_nits: 1015.0,
            sdr_white_nits: 240.0,
        }
    }

    #[test]
    fn an_sdr_output_is_srgb_with_the_configured_levels() {
        let output = OutputColor {
            hdr: false,
            ..hdr_output()
        };
        let configured = HdrLevels::default();

        let color = output.describe(configured);

        assert_eq!(color.transfer, TransferFunction::Srgb);
        assert_eq!(color.primaries, ColorPrimaries::Bt709);
        assert_eq!(color.hdr, configured);
    }

    #[test]
    fn an_hdr_output_is_bt2020_pq_at_its_sdr_white_and_peak() {
        let color = hdr_output().describe(HdrLevels::default());
        let mastering = color.hdr.mastering.unwrap();

        assert_eq!(color.transfer, TransferFunction::Pq);
        assert_eq!(color.primaries, ColorPrimaries::Bt2020);
        assert_eq!(color.hdr.reference_white_nits, 240);
        assert_eq!(color.hdr.peak_nits, 1015);
        assert_eq!(mastering.primaries, ColorPrimaries::Bt2020);
        assert!((mastering.min_nits.nits() - 0.05).abs() < 1e-6);
    }

    #[test]
    fn an_hdr_output_without_levels_keeps_the_configured_ones() {
        let output = OutputColor {
            max_nits: 0.0,
            sdr_white_nits: 0.0,
            red: [0.0, 0.0],
            ..hdr_output()
        };
        let configured = HdrLevels::default();

        let color = output.describe(configured);

        assert_eq!(
            color.hdr.reference_white_nits,
            configured.reference_white_nits
        );
        assert_eq!(color.hdr.peak_nits, configured.peak_nits);
        assert_eq!(color.hdr.mastering, None);
    }

    #[test]
    fn a_monochrome_pointer_reads_its_and_and_xor_masks() {
        let data = [0b1010_0000, 0b0110_0000];
        let shape = PointerShape {
            kind: PointerKind::Monochrome,
            width: 4,
            height: 2,
            pitch: 1,
            hotspot: (1, 0),
            data: &data,
        };

        let bitmap = shape.bitmap().unwrap();

        assert_eq!((bitmap.width, bitmap.height), (4, 1));
        assert_eq!(&bitmap.rgba[0..4], &[0, 0, 0, 0]);
        assert_eq!(&bitmap.rgba[4..8], &[OPAQUE; 4]);
        assert_eq!(&bitmap.rgba[8..12], &[0, 0, 0, OPAQUE]);
        assert_eq!(&bitmap.rgba[12..16], &[0, 0, 0, OPAQUE]);
        assert_eq!(bitmap.hotspot_x, 1);
    }

    #[test]
    fn a_colour_pointer_swaps_to_rgba() {
        let data = [10, 20, 30, 40, 1, 2, 3, 4];
        let shape = PointerShape {
            kind: PointerKind::Color,
            width: 1,
            height: 2,
            pitch: 4,
            hotspot: (0, 0),
            data: &data,
        };

        let bitmap = shape.bitmap().unwrap();

        assert_eq!(bitmap.rgba, vec![30, 20, 10, 40, 3, 2, 1, 4]);
    }

    #[test]
    fn a_masked_pointer_hides_its_transparent_xor_texels() {
        let data = [0, 0, 0, OPAQUE, 9, 8, 7, 0];
        let shape = PointerShape {
            kind: PointerKind::MaskedColor,
            width: 2,
            height: 1,
            pitch: 8,
            hotspot: (0, 0),
            data: &data,
        };

        let bitmap = shape.bitmap().unwrap();

        assert_eq!(bitmap.rgba, vec![0, 0, 0, 0, 7, 8, 9, OPAQUE]);
    }

    #[test]
    fn a_short_buffer_gives_no_bitmap() {
        let shape = PointerShape {
            kind: PointerKind::Color,
            width: 4,
            height: 4,
            pitch: 16,
            hotspot: (0, 0),
            data: &[0; 8],
        };

        assert!(shape.bitmap().is_none());
    }
}
