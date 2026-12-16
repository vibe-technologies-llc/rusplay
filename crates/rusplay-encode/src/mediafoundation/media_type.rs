use rusplay_core::{
    BitDepth, ChromaSiting, Codec, ColorPrimaries, ColorRange, ColorSpace, FrameRate, Luminance,
    MatrixCoefficients, Resolution, TransferFunction,
};
use windows::{
    Win32::Media::MediaFoundation::{
        MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
        MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MAX_FRAME_AVERAGE_LUMINANCE_LEVEL,
        MF_MT_MAX_LUMINANCE_LEVEL, MF_MT_MAX_MASTERING_LUMINANCE, MF_MT_MIN_MASTERING_LUMINANCE,
        MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
        MF_MT_VIDEO_CHROMA_SITING, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES,
        MF_MT_YUV_MATRIX, MFMediaType_Video, MFNominalRange, MFNominalRange_0_255,
        MFNominalRange_16_235, MFVideoChromaSubsampling, MFVideoChromaSubsampling_MPEG1,
        MFVideoChromaSubsampling_MPEG2, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
        MFVideoFormat_NV12, MFVideoFormat_P010, MFVideoInterlace_Progressive, MFVideoPrimaries,
        MFVideoPrimaries_BT470_2_SysBG, MFVideoPrimaries_BT709, MFVideoPrimaries_BT2020,
        MFVideoPrimaries_DCI_P3, MFVideoPrimaries_SMPTE170M, MFVideoTransFunc_10,
        MFVideoTransFunc_22, MFVideoTransFunc_709, MFVideoTransFunc_2084, MFVideoTransFunc_HLG,
        MFVideoTransFunc_sRGB, MFVideoTransferFunction, MFVideoTransferMatrix,
        MFVideoTransferMatrix_BT601, MFVideoTransferMatrix_BT709, MFVideoTransferMatrix_BT2020_10,
        eAVEncAV1VProfile_Main_420_8, eAVEncAV1VProfile_Main_420_10, eAVEncH264VProfile_High,
        eAVEncH265VProfile_Main_420_8, eAVEncH265VProfile_Main_420_10,
    },
    core::GUID,
};

use super::{Settings, codec_api::bitrate_bps};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AttributeValue {
    U32(u32),
    U64(u64),
    Guid(GUID),
}

pub(super) type Attributes = Vec<(GUID, AttributeValue)>;

pub(super) const fn codec_subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

pub(super) const fn input_subtype(depth: BitDepth) -> GUID {
    match depth {
        BitDepth::Eight => MFVideoFormat_NV12,
        BitDepth::Ten | BitDepth::Twelve => MFVideoFormat_P010,
    }
}

pub(super) const fn profile(codec: Codec, depth: BitDepth) -> Option<i32> {
    match (codec, depth) {
        (Codec::H264, BitDepth::Eight) => Some(eAVEncH264VProfile_High.0),
        (Codec::Hevc, BitDepth::Eight) => Some(eAVEncH265VProfile_Main_420_8.0),
        (Codec::Hevc, BitDepth::Ten) => Some(eAVEncH265VProfile_Main_420_10.0),
        (Codec::Av1, BitDepth::Eight) => Some(eAVEncAV1VProfile_Main_420_8.0),
        (Codec::Av1, BitDepth::Ten) => Some(eAVEncAV1VProfile_Main_420_10.0),
        (Codec::H264, BitDepth::Ten) | (_, BitDepth::Twelve) => None,
    }
}

pub(super) const fn primaries(primaries: ColorPrimaries) -> Option<MFVideoPrimaries> {
    match primaries {
        ColorPrimaries::Bt709 => Some(MFVideoPrimaries_BT709),
        ColorPrimaries::Bt2020 => Some(MFVideoPrimaries_BT2020),
        ColorPrimaries::DciP3 => Some(MFVideoPrimaries_DCI_P3),
        ColorPrimaries::Bt601_525 => Some(MFVideoPrimaries_SMPTE170M),
        ColorPrimaries::Bt601_625 => Some(MFVideoPrimaries_BT470_2_SysBG),
        ColorPrimaries::DisplayP3 | ColorPrimaries::Custom(_) => None,
    }
}

pub(super) const fn transfer(transfer: TransferFunction) -> MFVideoTransferFunction {
    match transfer {
        TransferFunction::Bt709 => MFVideoTransFunc_709,
        TransferFunction::Srgb => MFVideoTransFunc_sRGB,
        TransferFunction::Gamma22 => MFVideoTransFunc_22,
        TransferFunction::Pq => MFVideoTransFunc_2084,
        TransferFunction::Hlg => MFVideoTransFunc_HLG,
        TransferFunction::Linear => MFVideoTransFunc_10,
    }
}

pub(super) const fn matrix(matrix: MatrixCoefficients) -> MFVideoTransferMatrix {
    match matrix {
        MatrixCoefficients::Bt709 => MFVideoTransferMatrix_BT709,
        MatrixCoefficients::Bt601 => MFVideoTransferMatrix_BT601,
        MatrixCoefficients::Bt2020Ncl => MFVideoTransferMatrix_BT2020_10,
    }
}

pub(super) const fn range(range: ColorRange) -> MFNominalRange {
    match range {
        ColorRange::Full => MFNominalRange_0_255,
        ColorRange::Limited => MFNominalRange_16_235,
    }
}

pub(super) const fn siting(siting: ChromaSiting) -> MFVideoChromaSubsampling {
    match siting {
        ChromaSiting::Left => MFVideoChromaSubsampling_MPEG2,
        ChromaSiting::Center => MFVideoChromaSubsampling_MPEG1,
    }
}

const fn packed(high: u32, low: u32) -> AttributeValue {
    AttributeValue::U64(((high as u64) << 32) | low as u64)
}

const fn code(value: i32) -> AttributeValue {
    AttributeValue::U32(value.cast_unsigned())
}

fn whole_nits(luminance: Luminance) -> u32 {
    luminance
        .units()
        .saturating_add(Luminance::UNITS_PER_NIT / 2)
        / Luminance::UNITS_PER_NIT
}

fn picture(resolution: Resolution, frame_rate: FrameRate) -> Attributes {
    vec![
        (MF_MT_MAJOR_TYPE, AttributeValue::Guid(MFMediaType_Video)),
        (
            MF_MT_FRAME_SIZE,
            packed(resolution.width, resolution.height),
        ),
        (
            MF_MT_FRAME_RATE,
            packed(frame_rate.numerator, frame_rate.denominator),
        ),
        (MF_MT_PIXEL_ASPECT_RATIO, packed(1, 1)),
        (MF_MT_INTERLACE_MODE, code(MFVideoInterlace_Progressive.0)),
    ]
}

fn color(color: &ColorSpace, chroma_siting: ChromaSiting) -> Attributes {
    let mut attributes = vec![
        (MF_MT_TRANSFER_FUNCTION, code(transfer(color.transfer).0)),
        (
            MF_MT_YUV_MATRIX,
            code(matrix(color.matrix_coefficients()).0),
        ),
        (MF_MT_VIDEO_NOMINAL_RANGE, code(range(color.range).0)),
        (MF_MT_VIDEO_CHROMA_SITING, code(siting(chroma_siting).0)),
    ];

    if let Some(primaries) = primaries(color.primaries) {
        attributes.push((MF_MT_VIDEO_PRIMARIES, code(primaries.0)));
    }

    attributes
}

fn hdr(color: &ColorSpace) -> Attributes {
    let mut attributes = Vec::new();

    if let Some(mastering) = color.hdr.mastering {
        attributes.push((
            MF_MT_MAX_MASTERING_LUMINANCE,
            AttributeValue::U32(whole_nits(mastering.max_nits)),
        ));
        attributes.push((
            MF_MT_MIN_MASTERING_LUMINANCE,
            AttributeValue::U32(mastering.min_nits.units()),
        ));
    }

    if let Some(light) = color.hdr.content_light {
        attributes.push((
            MF_MT_MAX_LUMINANCE_LEVEL,
            AttributeValue::U32(u32::from(light.max_cll_nits)),
        ));
        attributes.push((
            MF_MT_MAX_FRAME_AVERAGE_LUMINANCE_LEVEL,
            AttributeValue::U32(u32::from(light.max_fall_nits)),
        ));
    }

    attributes
}

pub(super) fn output(settings: &Settings, resolution: Resolution) -> Attributes {
    let mut attributes = picture(resolution, settings.frame_rate);

    attributes.push((
        MF_MT_SUBTYPE,
        AttributeValue::Guid(codec_subtype(settings.codec)),
    ));
    attributes.push((
        MF_MT_AVG_BITRATE,
        AttributeValue::U32(bitrate_bps(settings.bitrate_kbps).unwrap_or(u32::MAX)),
    ));

    if let Some(profile) = profile(settings.codec, settings.format.depth) {
        attributes.push((MF_MT_MPEG2_PROFILE, code(profile)));
    }

    attributes.extend(color(&settings.color, settings.siting));
    attributes.extend(hdr(&settings.color));

    attributes
}

pub(super) fn input(settings: &Settings, resolution: Resolution, stride: usize) -> Attributes {
    let mut attributes = picture(resolution, settings.frame_rate);

    attributes.push((
        MF_MT_SUBTYPE,
        AttributeValue::Guid(input_subtype(settings.format.depth)),
    ));
    attributes.push((
        MF_MT_DEFAULT_STRIDE,
        AttributeValue::U32(u32::try_from(stride).unwrap_or(u32::MAX)),
    ));
    attributes.extend(color(&settings.color, settings.siting));

    attributes
}

#[cfg(test)]
mod tests {
    use rusplay_core::{ColorPrimaries, ContentLightLevel, MasteringDisplay};

    use super::*;
    use crate::mediafoundation::tests::settings;

    fn value(attributes: &Attributes, key: GUID) -> Option<AttributeValue> {
        attributes
            .iter()
            .find(|(found, _)| *found == key)
            .map(|&(_, value)| value)
    }

    #[test]
    fn the_output_type_names_the_codec_size_rate_profile_and_bitrate() {
        let mut stream = settings(Codec::Hevc);

        stream.format.depth = BitDepth::Ten;

        let output = output(&stream, Resolution::new(1920, 1080));

        assert_eq!(
            value(&output, MF_MT_SUBTYPE),
            Some(AttributeValue::Guid(MFVideoFormat_HEVC))
        );
        assert_eq!(value(&output, MF_MT_FRAME_SIZE), Some(packed(1920, 1080)));
        assert_eq!(value(&output, MF_MT_FRAME_RATE), Some(packed(60, 1)));
        assert_eq!(
            value(&output, MF_MT_MPEG2_PROFILE),
            Some(AttributeValue::U32(2))
        );
        assert_eq!(
            value(&output, MF_MT_AVG_BITRATE),
            Some(AttributeValue::U32(20_000_000))
        );
        assert_eq!(
            value(&output, MF_MT_INTERLACE_MODE),
            Some(AttributeValue::U32(2))
        );
    }

    #[test]
    fn the_input_type_is_nv12_or_p010_at_the_packed_stride() {
        let mut stream = settings(Codec::Av1);

        let eight = input(&stream, Resolution::new(65, 33), 66);

        stream.format.depth = BitDepth::Ten;

        let ten = input(&stream, Resolution::new(65, 33), 132);

        assert_eq!(
            value(&eight, MF_MT_SUBTYPE),
            Some(AttributeValue::Guid(MFVideoFormat_NV12))
        );
        assert_eq!(
            value(&ten, MF_MT_SUBTYPE),
            Some(AttributeValue::Guid(MFVideoFormat_P010))
        );
        assert_eq!(
            value(&ten, MF_MT_DEFAULT_STRIDE),
            Some(AttributeValue::U32(132))
        );
        assert_eq!(value(&ten, MF_MT_MPEG2_PROFILE), None);
    }

    #[test]
    fn profiles_exist_for_h264_8_bit_and_hevc_and_av1_at_8_and_10_bits() {
        assert_eq!(profile(Codec::H264, BitDepth::Eight), Some(100));
        assert_eq!(profile(Codec::H264, BitDepth::Ten), None);
        assert_eq!(profile(Codec::Hevc, BitDepth::Eight), Some(1));
        assert_eq!(profile(Codec::Av1, BitDepth::Ten), Some(2));
        assert_eq!(profile(Codec::Hevc, BitDepth::Twelve), None);
    }

    #[test]
    fn colour_maps_onto_media_foundation_codes() {
        let mut stream = settings(Codec::Hevc);

        stream.color = ColorSpace {
            primaries: ColorPrimaries::Bt2020,
            transfer: TransferFunction::Pq,
            range: ColorRange::Limited,
            ..ColorSpace::default()
        };
        stream.siting = ChromaSiting::Center;

        let output = output(&stream, Resolution::new(640, 360));

        assert_eq!(
            value(&output, MF_MT_VIDEO_PRIMARIES),
            Some(AttributeValue::U32(9))
        );
        assert_eq!(
            value(&output, MF_MT_TRANSFER_FUNCTION),
            Some(AttributeValue::U32(15))
        );
        assert_eq!(
            value(&output, MF_MT_YUV_MATRIX),
            Some(AttributeValue::U32(4))
        );
        assert_eq!(
            value(&output, MF_MT_VIDEO_NOMINAL_RANGE),
            Some(AttributeValue::U32(2))
        );
        assert_eq!(
            value(&output, MF_MT_VIDEO_CHROMA_SITING),
            Some(AttributeValue::U32(1))
        );
    }

    #[test]
    fn the_default_colour_is_full_range_bt709_left_sited() {
        let output = output(&settings(Codec::H264), Resolution::new(640, 360));

        assert_eq!(
            value(&output, MF_MT_VIDEO_PRIMARIES),
            Some(AttributeValue::U32(2))
        );
        assert_eq!(
            value(&output, MF_MT_TRANSFER_FUNCTION),
            Some(AttributeValue::U32(5))
        );
        assert_eq!(
            value(&output, MF_MT_YUV_MATRIX),
            Some(AttributeValue::U32(1))
        );
        assert_eq!(
            value(&output, MF_MT_VIDEO_NOMINAL_RANGE),
            Some(AttributeValue::U32(1))
        );
        assert_eq!(
            value(&output, MF_MT_VIDEO_CHROMA_SITING),
            Some(AttributeValue::U32(5))
        );
        assert_eq!(value(&output, MF_MT_MAX_MASTERING_LUMINANCE), None);
    }

    #[test]
    fn every_named_primary_but_display_p3_has_a_code() {
        for named in ColorPrimaries::NAMED {
            assert_eq!(
                primaries(named).is_some(),
                named != ColorPrimaries::DisplayP3,
                "{named:?}"
            );
        }
    }

    #[test]
    fn hdr_levels_go_out_in_whole_nits_and_the_minimum_in_ten_thousandths() {
        let mut stream = settings(Codec::Hevc);

        stream.color.hdr.mastering = Some(MasteringDisplay {
            primaries: ColorPrimaries::Bt2020,
            max_nits: Luminance::from_whole_nits(1000).unwrap(),
            min_nits: Luminance::from_units(50).unwrap(),
        });
        stream.color.hdr.content_light = Some(ContentLightLevel {
            max_cll_nits: 1200,
            max_fall_nits: 300,
        });

        let output = output(&stream, Resolution::new(640, 360));

        assert_eq!(
            value(&output, MF_MT_MAX_MASTERING_LUMINANCE),
            Some(AttributeValue::U32(1000))
        );
        assert_eq!(
            value(&output, MF_MT_MIN_MASTERING_LUMINANCE),
            Some(AttributeValue::U32(50))
        );
        assert_eq!(
            value(&output, MF_MT_MAX_LUMINANCE_LEVEL),
            Some(AttributeValue::U32(1200))
        );
        assert_eq!(
            value(&output, MF_MT_MAX_FRAME_AVERAGE_LUMINANCE_LEVEL),
            Some(AttributeValue::U32(300))
        );
    }
}
