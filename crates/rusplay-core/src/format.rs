use std::{cmp::Ordering, fmt};

use crate::{BitDepth, ChromaSubsampling, Codec, PixelFormat};

const CODECS: [Codec; 3] = [Codec::H264, Codec::Hevc, Codec::Av1];
const CHROMAS: [ChromaSubsampling; 3] = [
    ChromaSubsampling::Yuv420,
    ChromaSubsampling::Yuv422,
    ChromaSubsampling::Yuv444,
];
const DEPTHS: [BitDepth; 3] = [BitDepth::Eight, BitDepth::Ten, BitDepth::Twelve];
const CODEC_FALLBACK_ORDER: [Codec; 3] = [Codec::Av1, Codec::Hevc, Codec::H264];
const FORMATS_PER_CODEC: usize = CHROMAS.len() * DEPTHS.len();
const FORMAT_COUNT: usize = CODECS.len() * FORMATS_PER_CODEC;
const KNOWN_BITS: u32 = (1 << FORMAT_COUNT) - 1;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct CodecFormat {
    pub codec: Codec,
    pub format: PixelFormat,
}

impl CodecFormat {
    pub const fn new(codec: Codec, format: PixelFormat) -> Self {
        Self { codec, format }
    }

    pub fn all() -> impl Iterator<Item = Self> {
        CODECS.into_iter().flat_map(|codec| {
            CHROMAS.into_iter().flat_map(move |chroma| {
                DEPTHS
                    .into_iter()
                    .map(move |depth| Self::new(codec, PixelFormat { chroma, depth }))
            })
        })
    }

    const fn bit(self) -> u32 {
        let index = codec_index(self.codec) * FORMATS_PER_CODEC
            + chroma_index(self.format.chroma) * DEPTHS.len()
            + depth_index(self.format.depth);

        1 << index
    }

    fn rank(self, preference: FormatPreference) -> PreferenceRank {
        let pinned_axis = |own: usize, pinned: Option<usize>| {
            pinned.map_or(AxisRank::Same, |pinned| AxisRank::of(own, pinned))
        };
        let depth = depth_index(self.format.depth);
        let chroma = chroma_index(self.format.chroma);
        let automatic = match preference.depth {
            DepthPreference::Pinned(_) => None,
            DepthPreference::Auto(automatic) => Some(automatic.span_for(self.codec)),
        };

        PreferenceRank {
            pinned_codec: preference
                .codec
                .map_or(0, |pinned| codec_rank(self.codec, pinned)),
            pinned_chroma: pinned_axis(chroma, preference.chroma.map(chroma_index)),
            pinned_depth: match preference.depth {
                DepthPreference::Pinned(pinned) => AxisRank::of(depth, depth_index(pinned)),
                DepthPreference::Auto(_) => AxisRank::Same,
            },
            auto_depth: automatic.map_or(AxisRank::Same, |span| span.rank(depth)),
            auto_chroma: if preference.chroma.is_some() {
                0
            } else {
                CHROMAS.len() - 1 - chroma
            },
            auto_codec: if preference.codec.is_some() {
                0
            } else {
                codec_rank(self.codec, CODEC_FALLBACK_ORDER[0])
            },
            auto_precision: automatic
                .map_or(AxisRank::Same, |span| AxisRank::of(depth, span.deepest)),
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum DepthPreference {
    Pinned(BitDepth),
    Auto(AutoDepth),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct AutoDepth {
    pub source: BitDepth,
    pub deeper: BitDepth,
}

impl AutoDepth {
    pub const fn of_source(source: BitDepth) -> Self {
        Self {
            source,
            deeper: source,
        }
    }

    pub const fn deepened(source: BitDepth, deeper: BitDepth) -> Self {
        Self {
            source,
            deeper: if deeper.bits() > source.bits() {
                deeper
            } else {
                source
            },
        }
    }

    const fn span_for(self, codec: Codec) -> DepthSpan {
        DepthSpan {
            shallowest: depth_index(self.source),
            deepest: depth_index(if deepens_cheaply(codec) {
                self.deeper
            } else {
                self.source
            }),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct DepthSpan {
    shallowest: usize,
    deepest: usize,
}

impl DepthSpan {
    fn rank(self, depth: usize) -> AxisRank {
        if depth < self.shallowest {
            AxisRank::Below(self.shallowest - depth)
        } else if depth > self.deepest {
            AxisRank::Above(depth - self.deepest)
        } else {
            AxisRank::Same
        }
    }
}

const fn deepens_cheaply(codec: Codec) -> bool {
    matches!(codec, Codec::Hevc | Codec::Av1)
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct FormatPreference {
    pub codec: Option<Codec>,
    pub chroma: Option<ChromaSubsampling>,
    pub depth: DepthPreference,
}

impl FormatPreference {
    pub const fn pinned(format: CodecFormat) -> Self {
        Self {
            codec: Some(format.codec),
            chroma: Some(format.format.chroma),
            depth: DepthPreference::Pinned(format.format.depth),
        }
    }

    pub const fn is_pinned(self) -> bool {
        self.codec.is_some()
            && self.chroma.is_some()
            && matches!(self.depth, DepthPreference::Pinned(_))
    }

    pub const fn configured(self, chosen: CodecFormat) -> CodecFormat {
        CodecFormat::new(
            match self.codec {
                Some(codec) => codec,
                None => chosen.codec,
            },
            PixelFormat {
                chroma: match self.chroma {
                    Some(chroma) => chroma,
                    None => chosen.format.chroma,
                },
                depth: match self.depth {
                    DepthPreference::Pinned(depth) => depth,
                    DepthPreference::Auto(_) => chosen.format.depth,
                },
            },
        )
    }
}

impl fmt::Display for CodecFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {}-bit",
            self.codec,
            self.format.chroma,
            self.format.depth.bits()
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum AxisRank {
    Same,
    Above(usize),
    Below(usize),
}

impl AxisRank {
    fn of(candidate: usize, preferred: usize) -> Self {
        match candidate.cmp(&preferred) {
            Ordering::Equal => Self::Same,
            Ordering::Greater => Self::Above(candidate - preferred),
            Ordering::Less => Self::Below(preferred - candidate),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PreferenceRank {
    pinned_codec: usize,
    pinned_chroma: AxisRank,
    pinned_depth: AxisRank,
    auto_depth: AxisRank,
    auto_chroma: usize,
    auto_codec: usize,
    auto_precision: AxisRank,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub struct FormatSet(u32);

impl FormatSet {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(KNOWN_BITS);

    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !KNOWN_BITS == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, format: CodecFormat) -> bool {
        self.0 & format.bit() != 0
    }

    pub const fn insert(&mut self, format: CodecFormat) {
        self.0 |= format.bit();
    }

    #[must_use]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub fn iter(self) -> impl Iterator<Item = CodecFormat> {
        CodecFormat::all().filter(move |format| self.contains(*format))
    }

    pub fn closest_to(self, preferred: CodecFormat) -> Option<CodecFormat> {
        self.best_for(FormatPreference::pinned(preferred))
    }

    pub fn best_for(self, preference: FormatPreference) -> Option<CodecFormat> {
        self.iter()
            .min_by_key(|candidate| candidate.rank(preference))
    }
}

impl FromIterator<CodecFormat> for FormatSet {
    fn from_iter<I: IntoIterator<Item = CodecFormat>>(formats: I) -> Self {
        let mut set = Self::EMPTY;

        for format in formats {
            set.insert(format);
        }

        set
    }
}

impl fmt::Display for FormatSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("no format");
        }

        for (index, format) in self.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }

            write!(f, "{format}")?;
        }

        Ok(())
    }
}

const fn codec_index(codec: Codec) -> usize {
    match codec {
        Codec::H264 => 0,
        Codec::Hevc => 1,
        Codec::Av1 => 2,
    }
}

const fn chroma_index(chroma: ChromaSubsampling) -> usize {
    match chroma {
        ChromaSubsampling::Yuv420 => 0,
        ChromaSubsampling::Yuv422 => 1,
        ChromaSubsampling::Yuv444 => 2,
    }
}

const fn depth_index(depth: BitDepth) -> usize {
    match depth {
        BitDepth::Eight => 0,
        BitDepth::Ten => 1,
        BitDepth::Twelve => 2,
    }
}

fn codec_rank(codec: Codec, preferred: Codec) -> usize {
    if codec == preferred {
        return 0;
    }

    1 + CODEC_FALLBACK_ORDER
        .iter()
        .filter(|&&candidate| candidate != preferred)
        .position(|&candidate| candidate == codec)
        .unwrap_or(CODECS.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTO_EIGHT: FormatPreference = FormatPreference {
        codec: None,
        chroma: None,
        depth: DepthPreference::Auto(AutoDepth::of_source(BitDepth::Eight)),
    };
    const AUTO_TEN: FormatPreference = FormatPreference {
        depth: DepthPreference::Auto(AutoDepth::of_source(BitDepth::Ten)),
        ..AUTO_EIGHT
    };
    const AUTO_EIGHT_DEEPENED: FormatPreference = FormatPreference {
        depth: DepthPreference::Auto(AutoDepth::deepened(BitDepth::Eight, BitDepth::Ten)),
        ..AUTO_EIGHT
    };

    #[test]
    fn auto_takes_the_source_depth_then_the_widest_chroma_then_the_best_codec() {
        let radeonsi = set(&[
            format(Codec::H264, ChromaSubsampling::Yuv420, BitDepth::Eight),
            format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Eight),
            format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Ten),
            format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Eight),
            format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Ten),
        ]);
        let blackwell = set(&[
            format(Codec::Hevc, ChromaSubsampling::Yuv444, BitDepth::Ten),
            format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Ten),
            format(Codec::H264, ChromaSubsampling::Yuv444, BitDepth::Eight),
        ]);

        assert_eq!(
            radeonsi.best_for(AUTO_TEN),
            Some(format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Ten))
        );
        assert_eq!(
            radeonsi.best_for(AUTO_EIGHT),
            Some(format(
                Codec::Av1,
                ChromaSubsampling::Yuv420,
                BitDepth::Eight
            ))
        );
        assert_eq!(
            blackwell.best_for(AUTO_TEN),
            Some(format(
                Codec::Hevc,
                ChromaSubsampling::Yuv444,
                BitDepth::Ten
            ))
        );
        assert_eq!(
            blackwell.best_for(AUTO_EIGHT),
            Some(format(
                Codec::H264,
                ChromaSubsampling::Yuv444,
                BitDepth::Eight
            ))
        );
    }

    #[test]
    fn a_deepened_eight_bit_source_takes_ten_bits_after_chroma_and_codec() {
        let radeonsi = set(&[H264_420_8, HEVC_420_8, HEVC_420_10, AV1_420_8, AV1_420_10]);
        let wide_but_shallow = set(&[HEVC_444_8, AV1_420_10]);
        let better_codec_but_shallow = set(&[AV1_420_8, HEVC_420_10]);
        let h264_only = set(&[H264_420_8, H264_420_10]);
        let deep_only = set(&[HEVC_420_10, HEVC_420_12]);

        assert_eq!(radeonsi.best_for(AUTO_EIGHT_DEEPENED), Some(AV1_420_10));
        assert_eq!(
            wide_but_shallow.best_for(AUTO_EIGHT_DEEPENED),
            Some(HEVC_444_8)
        );
        assert_eq!(
            better_codec_but_shallow.best_for(AUTO_EIGHT_DEEPENED),
            Some(AV1_420_8)
        );
        assert_eq!(h264_only.best_for(AUTO_EIGHT_DEEPENED), Some(H264_420_8));
        assert_eq!(deep_only.best_for(AUTO_EIGHT_DEEPENED), Some(HEVC_420_10));
        assert_eq!(radeonsi.best_for(AUTO_EIGHT), Some(AV1_420_8));
    }

    #[test]
    fn deepening_never_lowers_the_source_depth() {
        let deepened = AutoDepth::deepened(BitDepth::Ten, BitDepth::Eight);

        assert_eq!(deepened, AutoDepth::of_source(BitDepth::Ten));
        assert_eq!(
            set(&[HEVC_420_8, HEVC_420_10]).best_for(FormatPreference {
                depth: DepthPreference::Auto(deepened),
                ..AUTO_EIGHT
            }),
            Some(HEVC_420_10)
        );
    }

    #[test]
    fn an_auto_preference_orders_every_format_strictly() {
        for preference in [AUTO_EIGHT, AUTO_TEN, AUTO_EIGHT_DEEPENED] {
            let mut ranks: Vec<_> = CodecFormat::all()
                .map(|candidate| candidate.rank(preference))
                .collect();

            let count = ranks.len();

            ranks.sort();
            ranks.dedup();

            assert_eq!(ranks.len(), count);
        }
    }

    #[test]
    fn a_pinned_axis_outranks_every_auto_axis() {
        let available = set(&[
            format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Eight),
            format(Codec::Av1, ChromaSubsampling::Yuv444, BitDepth::Ten),
        ]);
        let hevc = FormatPreference {
            codec: Some(Codec::Hevc),
            ..AUTO_TEN
        };

        assert_eq!(
            available.best_for(hevc),
            Some(format(
                Codec::Hevc,
                ChromaSubsampling::Yuv420,
                BitDepth::Eight
            ))
        );
        assert_eq!(
            hevc.configured(format(
                Codec::Hevc,
                ChromaSubsampling::Yuv420,
                BitDepth::Eight
            )),
            format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Eight)
        );
    }

    #[test]
    fn an_auto_axis_never_makes_the_choice_a_fallback() {
        let chosen = format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Eight);
        let pinned_chroma = FormatPreference {
            chroma: Some(ChromaSubsampling::Yuv444),
            ..AUTO_TEN
        };

        assert_eq!(AUTO_TEN.configured(chosen), chosen);
        assert_eq!(
            pinned_chroma.configured(chosen),
            format(Codec::Av1, ChromaSubsampling::Yuv444, BitDepth::Eight)
        );
        assert!(FormatPreference::pinned(chosen).is_pinned());
        assert!(!AUTO_TEN.is_pinned());
    }

    #[test]
    fn a_fully_pinned_preference_ranks_exactly_like_closest_to() {
        let pool: Vec<CodecFormat> = CodecFormat::all().collect();

        for mask in [
            0x0005_5555_u32,
            0x0002_a2aa,
            0x0001_f0f0,
            0x0007_ffff,
            0x0003_c3c3,
        ] {
            let available = set(&pool
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(_, format)| *format)
                .collect::<Vec<_>>());

            for preferred in CodecFormat::all() {
                assert_eq!(
                    available.best_for(FormatPreference::pinned(preferred)),
                    available.closest_to(preferred)
                );
            }
        }
    }

    const fn format(codec: Codec, chroma: ChromaSubsampling, depth: BitDepth) -> CodecFormat {
        CodecFormat::new(codec, PixelFormat { chroma, depth })
    }

    const HEVC_422_8: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv422, BitDepth::Eight);
    const HEVC_420_8: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Eight);
    const HEVC_420_10: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Ten);
    const HEVC_420_12: CodecFormat =
        format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Twelve);
    const HEVC_444_8: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv444, BitDepth::Eight);
    const H264_420_10: CodecFormat = format(Codec::H264, ChromaSubsampling::Yuv420, BitDepth::Ten);
    const HEVC_444_10: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv444, BitDepth::Ten);
    const AV1_420_8: CodecFormat = format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Eight);
    const AV1_420_10: CodecFormat = format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Ten);
    const AV1_444_10: CodecFormat = format(Codec::Av1, ChromaSubsampling::Yuv444, BitDepth::Ten);
    const H264_420_8: CodecFormat = format(Codec::H264, ChromaSubsampling::Yuv420, BitDepth::Eight);

    fn set(formats: &[CodecFormat]) -> FormatSet {
        formats.iter().copied().collect()
    }

    #[test]
    fn every_format_has_its_own_bit() {
        let bits = CodecFormat::all().map(CodecFormat::bit).collect::<Vec<_>>();

        assert_eq!(bits.len(), FORMAT_COUNT);
        assert_eq!(bits.iter().fold(0, |all, bit| all | bit), KNOWN_BITS);
        assert_eq!(bits.iter().map(|bit| bit.count_ones()).sum::<u32>(), 27);
    }

    #[test]
    fn a_set_holds_exactly_what_was_inserted() {
        let formats = set(&[HEVC_422_8, AV1_420_10]);

        assert!(formats.contains(HEVC_422_8));
        assert!(formats.contains(AV1_420_10));
        assert!(!formats.contains(HEVC_420_8));
        assert_eq!(formats.iter().collect::<Vec<_>>(), [HEVC_422_8, AV1_420_10]);
        assert!(FormatSet::EMPTY.is_empty());
        assert_eq!(FormatSet::ALL.iter().count(), FORMAT_COUNT);
    }

    #[test]
    fn bits_round_trip_and_unknown_bits_are_refused() {
        let formats = set(&[H264_420_8, AV1_444_10]);

        assert_eq!(FormatSet::from_bits(formats.bits()), Some(formats));
        assert_eq!(FormatSet::from_bits(KNOWN_BITS), Some(FormatSet::ALL));
        assert_eq!(FormatSet::from_bits(1 << FORMAT_COUNT), None);
        assert_eq!(FormatSet::from_bits(u32::MAX), None);
    }

    #[test]
    fn intersection_keeps_only_shared_formats() {
        let encodable = set(&[HEVC_422_8, HEVC_420_8, AV1_420_8]);
        let decodable = set(&[HEVC_420_8, AV1_420_8, H264_420_8]);

        assert_eq!(
            encodable.intersection(decodable),
            set(&[HEVC_420_8, AV1_420_8])
        );
        assert!(encodable.intersection(set(&[H264_420_8])).is_empty());
    }

    #[test]
    fn the_preferred_format_wins_when_present() {
        assert_eq!(FormatSet::ALL.closest_to(HEVC_422_8), Some(HEVC_422_8));
    }

    #[test]
    fn nothing_is_chosen_from_an_empty_set() {
        assert_eq!(FormatSet::EMPTY.closest_to(HEVC_422_8), None);
    }

    #[test]
    fn codec_is_kept_over_chroma() {
        let candidates = set(&[HEVC_420_10, AV1_444_10, H264_420_8]);

        assert_eq!(candidates.closest_to(HEVC_444_10), Some(HEVC_420_10));
    }

    #[test]
    fn codec_is_kept_over_depth() {
        let candidates = set(&[HEVC_420_8, AV1_420_10]);

        assert_eq!(candidates.closest_to(HEVC_420_10), Some(HEVC_420_8));
    }

    #[test]
    fn the_preferred_codec_wins_whenever_any_of_its_formats_is_supported() {
        for preferred in CodecFormat::all() {
            for supported in CodecFormat::all().filter(|format| format.codec == preferred.codec) {
                let candidates: FormatSet = CodecFormat::all()
                    .filter(|format| format.codec != preferred.codec)
                    .chain([supported])
                    .collect();

                assert_eq!(candidates.closest_to(preferred), Some(supported));
            }
        }
    }

    #[test]
    fn a_radeonsi_host_falls_back_from_422_to_420_in_the_same_codec() {
        let radeonsi = set(&[HEVC_420_8, HEVC_420_10, AV1_420_8, AV1_420_10, H264_420_8]);

        assert_eq!(radeonsi.closest_to(HEVC_422_8), Some(HEVC_420_8));
    }

    #[test]
    fn chroma_rises_before_it_falls() {
        let hevc = |chroma| format(Codec::Hevc, chroma, BitDepth::Eight);
        let candidates = set(&[
            hevc(ChromaSubsampling::Yuv420),
            hevc(ChromaSubsampling::Yuv444),
        ]);

        assert_eq!(
            candidates.closest_to(HEVC_422_8),
            Some(hevc(ChromaSubsampling::Yuv444))
        );
    }

    #[test]
    fn depth_rises_before_it_falls_and_nearest_first() {
        let av1 = |depth| format(Codec::Av1, ChromaSubsampling::Yuv420, depth);
        let ten = av1(BitDepth::Ten);

        assert_eq!(
            set(&[av1(BitDepth::Eight), av1(BitDepth::Twelve)]).closest_to(ten),
            Some(av1(BitDepth::Twelve))
        );
        assert_eq!(
            set(&[
                av1(BitDepth::Eight),
                av1(BitDepth::Ten),
                av1(BitDepth::Twelve)
            ])
            .closest_to(av1(BitDepth::Eight)),
            Some(av1(BitDepth::Eight))
        );
        assert_eq!(
            set(&[av1(BitDepth::Ten), av1(BitDepth::Twelve)]).closest_to(av1(BitDepth::Eight)),
            Some(ten)
        );
    }

    #[test]
    fn chroma_falls_to_the_nearest_lower_step() {
        let h264 = |chroma| format(Codec::H264, chroma, BitDepth::Eight);
        let candidates = set(&[
            h264(ChromaSubsampling::Yuv420),
            h264(ChromaSubsampling::Yuv422),
        ]);

        assert_eq!(
            candidates.closest_to(h264(ChromaSubsampling::Yuv444)),
            Some(h264(ChromaSubsampling::Yuv422))
        );
    }

    #[test]
    fn other_codecs_follow_av1_then_hevc_then_h264() {
        let all_codecs = set(&[
            format(Codec::H264, ChromaSubsampling::Yuv420, BitDepth::Eight),
            format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Eight),
            format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Eight),
        ]);
        let without_av1 = set(&[H264_420_8, HEVC_420_8]);
        let hevc_preferred = format(Codec::Hevc, ChromaSubsampling::Yuv422, BitDepth::Ten);
        let h264_preferred = format(Codec::H264, ChromaSubsampling::Yuv444, BitDepth::Ten);

        assert_eq!(
            set(&[H264_420_8, AV1_420_8]).closest_to(HEVC_420_8),
            Some(AV1_420_8)
        );
        assert_eq!(without_av1.closest_to(AV1_420_8), Some(HEVC_420_8));
        assert_eq!(all_codecs.closest_to(hevc_preferred), Some(HEVC_420_8));
        assert_eq!(all_codecs.closest_to(h264_preferred), Some(H264_420_8));
    }

    #[test]
    fn the_choice_is_always_a_member_and_the_order_is_total() {
        for preferred in CodecFormat::all() {
            let ranks = CodecFormat::all()
                .map(|candidate| candidate.rank(FormatPreference::pinned(preferred)))
                .collect::<Vec<_>>();
            let mut sorted = ranks.clone();

            sorted.sort();
            sorted.dedup();

            assert_eq!(sorted.len(), ranks.len());
            assert_eq!(FormatSet::ALL.closest_to(preferred), Some(preferred));
        }

        for bits in (0..=KNOWN_BITS).step_by(4099) {
            let candidates = FormatSet::from_bits(bits).unwrap();

            for preferred in CodecFormat::all() {
                let chosen = candidates.closest_to(preferred);

                assert_eq!(chosen.is_none(), candidates.is_empty());
                assert!(chosen.is_none_or(|chosen| candidates.contains(chosen)));
            }
        }
    }

    #[test]
    fn formats_print_codec_chroma_and_depth() {
        assert_eq!(HEVC_422_8.to_string(), "hevc 4:2:2 8-bit");
        assert_eq!(
            set(&[H264_420_8, AV1_420_10]).to_string(),
            "h264 4:2:0 8-bit, av1 4:2:0 10-bit"
        );
        assert_eq!(FormatSet::EMPTY.to_string(), "no format");
    }
}
