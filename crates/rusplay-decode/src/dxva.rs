use rusplay_core::{
    BitDepth, ChromaSubsampling, Codec, CodecFormat, FormatSet, PixelFormat, Resolution, Timestamp,
};

pub(crate) const H264_VLD_NOFGT: u128 = 0x1b81_be68_a0c7_11d3_b984_00c0_4f2e_73c5;
pub(crate) const HEVC_VLD_MAIN: u128 = 0x5b11_d51b_2f4c_4452_bcc3_09f2_a116_0cc0;
pub(crate) const HEVC_VLD_MAIN10: u128 = 0x107a_f0e0_ef1a_4d19_aba8_67a1_6307_3d13;
pub(crate) const AV1_VLD_PROFILE0: u128 = 0xb8be_4ccb_cf53_46ba_8d59_d6b8_a6da_5d2a;

pub(crate) const NV12_SUBTYPE: u128 = 0x3231_564e_0000_0010_8000_00aa_0038_9b71;
pub(crate) const P010_SUBTYPE: u128 = 0x3031_3050_0000_0010_8000_00aa_0038_9b71;

const HUNDRED_NANOSECONDS_PER_MICROSECOND: u64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DecoderProfile {
    pub guid: u128,
    pub codec: Codec,
    pub depths: &'static [BitDepth],
}

pub(crate) const PROFILES: [DecoderProfile; 4] = [
    DecoderProfile {
        guid: H264_VLD_NOFGT,
        codec: Codec::H264,
        depths: &[BitDepth::Eight],
    },
    DecoderProfile {
        guid: HEVC_VLD_MAIN,
        codec: Codec::Hevc,
        depths: &[BitDepth::Eight],
    },
    DecoderProfile {
        guid: HEVC_VLD_MAIN10,
        codec: Codec::Hevc,
        depths: &[BitDepth::Ten],
    },
    DecoderProfile {
        guid: AV1_VLD_PROFILE0,
        codec: Codec::Av1,
        depths: &[BitDepth::Eight, BitDepth::Ten],
    },
];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum SurfaceFormat {
    Nv12,
    P010,
}

impl SurfaceFormat {
    pub(crate) const ALL: [Self; 2] = [Self::Nv12, Self::P010];

    pub(crate) const fn for_depth(depth: BitDepth) -> Option<Self> {
        match depth {
            BitDepth::Eight => Some(Self::Nv12),
            BitDepth::Ten => Some(Self::P010),
            BitDepth::Twelve => None,
        }
    }

    pub(crate) const fn from_subtype(subtype: u128) -> Option<Self> {
        match subtype {
            NV12_SUBTYPE => Some(Self::Nv12),
            P010_SUBTYPE => Some(Self::P010),
            _ => None,
        }
    }

    pub(crate) const fn pixel_format(self) -> PixelFormat {
        PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth: match self {
                Self::Nv12 => BitDepth::Eight,
                Self::P010 => BitDepth::Ten,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DecodableSurface {
    pub profile: u128,
    pub surface: SurfaceFormat,
}

pub(crate) fn formats(device: &[DecodableSurface], transforms: &[Codec]) -> FormatSet {
    PROFILES
        .iter()
        .filter(|profile| transforms.contains(&profile.codec))
        .flat_map(|profile| {
            profile.depths.iter().filter_map(move |depth| {
                let surface = SurfaceFormat::for_depth(*depth)?;
                let decodable = DecodableSurface {
                    profile: profile.guid,
                    surface,
                };

                device
                    .contains(&decodable)
                    .then(|| CodecFormat::new(profile.codec, surface.pixel_format()))
            })
        })
        .collect()
}

pub(crate) fn unpack_frame_size(packed: u64) -> Resolution {
    let width = u32::try_from(packed >> 32).unwrap_or(u32::MAX);
    let height = u32::try_from(packed & u64::from(u32::MAX)).unwrap_or(u32::MAX);

    Resolution::new(width, height)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Aperture {
    pub left: i16,
    pub top: i16,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CropOrigin {
    pub left: u64,
    pub top: u64,
}

pub(crate) fn visible_size(
    coded: Resolution,
    aperture: Option<Aperture>,
) -> Result<Resolution, CropOrigin> {
    let Some(aperture) = aperture else {
        return Ok(coded);
    };

    if aperture.left != 0 || aperture.top != 0 {
        return Err(CropOrigin {
            left: u64::from(aperture.left.unsigned_abs()),
            top: u64::from(aperture.top.unsigned_abs()),
        });
    }

    let clamp = |area: i32, limit: u32| {
        u32::try_from(area)
            .ok()
            .filter(|value| *value > 0)
            .map_or(limit, |value| value.min(limit))
    };

    Ok(Resolution::new(
        clamp(aperture.width, coded.width),
        clamp(aperture.height, coded.height),
    ))
}

pub(crate) const fn even_extent(size: Resolution) -> Resolution {
    Resolution::new(
        size.width.next_multiple_of(2),
        size.height.next_multiple_of(2),
    )
}

pub(crate) fn copy_extent(extent: Resolution, source: Resolution) -> Resolution {
    let even = |wanted: u32, available: u32| {
        let available = available - available % 2;

        if wanted < available {
            wanted
        } else {
            available
        }
    };

    Resolution::new(
        even(extent.width, source.width),
        even(extent.height, source.height),
    )
}

pub(crate) fn luid(high: i32, low: u32) -> u64 {
    (u64::from(high.cast_unsigned()) << 32) | u64::from(low)
}

pub(crate) fn sample_time(timestamp: Timestamp) -> i64 {
    i64::try_from(
        timestamp
            .as_micros()
            .saturating_mul(HUNDRED_NANOSECONDS_PER_MICROSECOND),
    )
    .unwrap_or(i64::MAX)
}

pub(crate) fn timestamp_of(sample_time: i64) -> Timestamp {
    Timestamp::from_micros(sample_time.max(0).cast_unsigned() / HUNDRED_NANOSECONDS_PER_MICROSECOND)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decodable(profile: u128, surface: SurfaceFormat) -> DecodableSurface {
        DecodableSurface { profile, surface }
    }

    fn format(codec: Codec, depth: BitDepth) -> CodecFormat {
        CodecFormat::new(
            codec,
            PixelFormat {
                chroma: ChromaSubsampling::Yuv420,
                depth,
            },
        )
    }

    #[test]
    fn a_format_needs_the_profile_its_surface_and_a_transform() {
        let device = [
            decodable(H264_VLD_NOFGT, SurfaceFormat::Nv12),
            decodable(HEVC_VLD_MAIN, SurfaceFormat::Nv12),
            decodable(HEVC_VLD_MAIN10, SurfaceFormat::P010),
            decodable(AV1_VLD_PROFILE0, SurfaceFormat::Nv12),
        ];

        let found = formats(&device, &[Codec::H264, Codec::Hevc, Codec::Av1]);
        let without_av1 = formats(&device, &[Codec::H264, Codec::Hevc]);

        assert!(found.contains(format(Codec::H264, BitDepth::Eight)));
        assert!(found.contains(format(Codec::Hevc, BitDepth::Eight)));
        assert!(found.contains(format(Codec::Hevc, BitDepth::Ten)));
        assert!(found.contains(format(Codec::Av1, BitDepth::Eight)));
        assert!(!found.contains(format(Codec::Av1, BitDepth::Ten)));
        assert_eq!(found.iter().count(), 4);
        assert!(!without_av1.contains(format(Codec::Av1, BitDepth::Eight)));
    }

    #[test]
    fn a_profile_without_its_surface_format_decodes_nothing() {
        let device = [
            decodable(HEVC_VLD_MAIN10, SurfaceFormat::Nv12),
            decodable(AV1_VLD_PROFILE0, SurfaceFormat::P010),
        ];

        let found = formats(&device, &[Codec::Hevc, Codec::Av1]);

        assert_eq!(
            found.iter().collect::<Vec<_>>(),
            [format(Codec::Av1, BitDepth::Ten)]
        );
    }

    #[test]
    fn nothing_above_ten_bit_or_four_two_zero_is_offered() {
        let every = PROFILES
            .iter()
            .flat_map(|profile| {
                SurfaceFormat::ALL
                    .into_iter()
                    .map(|surface| decodable(profile.guid, surface))
            })
            .collect::<Vec<_>>();

        let found = formats(&every, &[Codec::H264, Codec::Hevc, Codec::Av1]);

        assert!(found.iter().all(|format| {
            format.format.chroma == ChromaSubsampling::Yuv420
                && format.format.depth != BitDepth::Twelve
        }));
        assert_eq!(found.iter().count(), 5);
    }

    #[test]
    fn surfaces_follow_the_depth_and_the_media_subtype() {
        assert_eq!(
            SurfaceFormat::from_subtype(NV12_SUBTYPE),
            Some(SurfaceFormat::Nv12)
        );
        assert_eq!(
            SurfaceFormat::from_subtype(P010_SUBTYPE),
            Some(SurfaceFormat::P010)
        );

        for surface in SurfaceFormat::ALL {
            assert_eq!(
                SurfaceFormat::for_depth(surface.pixel_format().depth),
                Some(surface)
            );
        }

        assert_eq!(SurfaceFormat::for_depth(BitDepth::Twelve), None);
        assert_eq!(SurfaceFormat::from_subtype(H264_VLD_NOFGT), None);
    }

    #[test]
    fn the_frame_size_attribute_packs_width_above_height() {
        assert_eq!(
            unpack_frame_size(0x0780_0000_0440),
            Resolution::new(1920, 1088)
        );
    }

    #[test]
    fn the_aperture_crops_the_bottom_and_right_only() {
        let coded = Resolution::new(1920, 1088);
        let display = Aperture {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let oversized = Aperture {
            width: 4096,
            height: 0,
            ..display
        };
        let shifted = Aperture {
            left: 8,
            top: -2,
            ..display
        };

        assert_eq!(visible_size(coded, None), Ok(coded));
        assert_eq!(
            visible_size(coded, Some(display)),
            Ok(Resolution::new(1920, 1080))
        );
        assert_eq!(visible_size(coded, Some(oversized)), Ok(coded));
        assert_eq!(
            visible_size(coded, Some(shifted)),
            Err(CropOrigin { left: 8, top: 2 })
        );
    }

    #[test]
    fn copies_cover_whole_chroma_samples() {
        assert_eq!(
            even_extent(Resolution::new(401, 225)),
            Resolution::new(402, 226)
        );
        assert_eq!(
            even_extent(Resolution::new(1920, 1080)),
            Resolution::new(1920, 1080)
        );
    }

    #[test]
    fn copies_stop_at_the_even_edge_of_the_decoder_texture() {
        assert_eq!(
            copy_extent(Resolution::new(1920, 1080), Resolution::new(1920, 1088)),
            Resolution::new(1920, 1080)
        );
        assert_eq!(
            copy_extent(Resolution::new(402, 226), Resolution::new(401, 225)),
            Resolution::new(400, 224)
        );
    }

    #[test]
    fn adapter_luids_pack_the_high_part_above_the_low_part() {
        assert_eq!(luid(0, 0x0001_2345), 0x0001_2345);
        assert_eq!(luid(1, 7), (1 << 32) | 7);
        assert_eq!(luid(-1, u32::MAX), u64::MAX);
    }

    #[test]
    fn sample_times_round_trip_capture_microseconds() {
        let captured = Timestamp::from_micros(1_234_567_890);

        assert_eq!(sample_time(captured), 12_345_678_900);
        assert_eq!(timestamp_of(sample_time(captured)), captured);
        assert_eq!(timestamp_of(-5), Timestamp::from_micros(0));
        assert_eq!(sample_time(Timestamp::from_micros(u64::MAX)), i64::MAX);
    }
}
