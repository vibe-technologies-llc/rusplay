use crate::{
    BitDepth, ChromaSubsampling, Codec, CodecFormat, FormatPreference, FormatSet, PixelFormat,
    Resolution,
};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum ChromaPacking {
    #[default]
    None,
    Stacked,
}

impl ChromaPacking {
    pub const fn is_packed(self) -> bool {
        matches!(self, Self::Stacked)
    }

    pub const fn carried_by(self, coded: PixelFormat) -> PixelFormat {
        match self {
            Self::None => coded,

            Self::Stacked => PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: coded.depth,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub struct PackedChroma {
    pub hevc: Option<Resolution>,
    pub av1: Option<Resolution>,
}

impl PackedChroma {
    pub const NONE: Self = Self {
        hevc: None,
        av1: None,
    };

    pub fn probe<E>(
        mut largest: impl FnMut(Codec) -> Result<Option<Resolution>, E>,
    ) -> Result<Self, E> {
        Ok(Self {
            hevc: largest(Codec::Hevc)?,
            av1: largest(Codec::Av1)?,
        })
    }

    pub const fn largest(self, codec: Codec) -> Option<Resolution> {
        match codec {
            Codec::H264 => None,
            Codec::Hevc => self.hevc,
            Codec::Av1 => self.av1,
        }
    }

    #[must_use]
    pub fn common(self, other: Self) -> Self {
        let smaller = |ours: Option<Resolution>, theirs: Option<Resolution>| {
            ours.zip(theirs)
                .map(|(ours, theirs)| ours.smaller_sides(theirs))
        };

        Self {
            hevc: smaller(self.hevc, other.hevc),
            av1: smaller(self.av1, other.av1),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub struct FormatOffer {
    pub formats: FormatSet,
    pub packed: PackedChroma,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct OfferedFormat {
    pub coded: CodecFormat,
    pub packed: Option<Resolution>,
}

impl OfferedFormat {
    const fn native(coded: CodecFormat) -> Self {
        Self {
            coded,
            packed: None,
        }
    }

    fn packed(coded: CodecFormat, packed: PackedChroma) -> Option<Self> {
        let packable = coded.format.chroma == ChromaSubsampling::Yuv420
            && matches!(coded.format.depth, BitDepth::Eight | BitDepth::Ten);

        packed
            .largest(coded.codec)
            .filter(|_| packable)
            .map(|largest| Self {
                coded,
                packed: Some(largest),
            })
    }

    pub const fn packing(self) -> ChromaPacking {
        match self.packed {
            Some(_) => ChromaPacking::Stacked,
            None => ChromaPacking::None,
        }
    }

    pub const fn carried(self) -> CodecFormat {
        CodecFormat::new(
            self.coded.codec,
            self.packing().carried_by(self.coded.format),
        )
    }
}

impl FormatOffer {
    #[must_use]
    pub fn common(self, other: Self) -> Self {
        Self {
            formats: self.formats.intersection(other.formats),
            packed: self.packed.common(other.packed),
        }
    }

    pub fn best_for(self, preference: FormatPreference) -> Option<OfferedFormat> {
        let native = self.formats.best_for(preference)?;

        if native.format.chroma == ChromaSubsampling::Yuv444 {
            return Some(OfferedFormat::native(native));
        }

        let packable = || {
            self.formats
                .iter()
                .filter_map(|coded| OfferedFormat::packed(coded, self.packed))
        };
        let choices: FormatSet = packable()
            .map(OfferedFormat::carried)
            .chain([native])
            .collect();
        let chosen = choices.best_for(preference)?;

        packable()
            .find(|packed| packed.carried() == chosen)
            .or(Some(OfferedFormat::native(native)))
    }
}

impl From<FormatSet> for FormatOffer {
    fn from(formats: FormatSet) -> Self {
        Self {
            formats,
            packed: PackedChroma::NONE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BitDepth;

    const WIDE: Resolution = Resolution::new(8192, 4352);
    const TALL: Resolution = Resolution::new(4096, 8192);

    #[test]
    fn two_ends_share_the_smaller_side_of_each_codec() {
        let ours = PackedChroma {
            hevc: Some(WIDE),
            av1: Some(WIDE),
        };
        let theirs = PackedChroma {
            hevc: Some(TALL),
            av1: None,
        };

        let common = ours.common(theirs);

        assert_eq!(
            common.largest(Codec::Hevc),
            Some(Resolution::new(4096, 4352))
        );
        assert_eq!(common.largest(Codec::Av1), None);
        assert_eq!(common, theirs.common(ours));
        assert_eq!(ours.common(PackedChroma::NONE), PackedChroma::NONE);
    }

    #[test]
    fn h264_never_carries_packed_chroma() {
        let probed = PackedChroma::probe(|_| Ok::<_, ()>(Some(WIDE))).unwrap();

        assert_eq!(probed.largest(Codec::H264), None);
        assert_eq!(probed.largest(Codec::Hevc), Some(WIDE));
    }

    #[test]
    fn a_stacked_picture_carries_full_chroma_at_the_coded_depth() {
        let coded = PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth: BitDepth::Ten,
        };

        assert_eq!(ChromaPacking::None.carried_by(coded), coded);
        assert_eq!(
            ChromaPacking::Stacked.carried_by(coded),
            PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Ten,
            }
        );
    }
}
