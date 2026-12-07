use rusplay_config::RateControl;
use rusplay_core::Codec;
use windows::{
    Win32::{
        Media::MediaFoundation::{
            CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
            CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
            CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
            CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoEncodeQP,
            CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVEncVideoMaxQP, CODECAPI_AVEncVideoMinQP,
            CODECAPI_AVLowLatencyMode, eAVEncCommonRateControlMode,
            eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
            eAVEncCommonRateControlMode_Quality,
        },
        System::Variant::VARIANT,
    },
    core::GUID,
};

use super::{Settings, params::MediaFoundationParams};
use crate::rate::vbv_buffer_kbit;

pub(super) const INFINITE_GOP: u32 = u32::MAX;
const BITS_PER_KILOBIT: u32 = 1_000;
const AV1_QINDEX_PER_QP: u64 = 5;
const AV1_MAX_QINDEX: u64 = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CodecProperty {
    LowLatencyMode,
    BPictureCount,
    GopSize,
    RateControlMode,
    MeanBitRate,
    MaxBitRate,
    BufferSize,
    Qp,
    QualityVsSpeed,
    MinQp,
    MaxQp,
    ForceKeyFrame,
}

impl CodecProperty {
    pub(super) const fn guid(self) -> GUID {
        match self {
            Self::LowLatencyMode => CODECAPI_AVLowLatencyMode,
            Self::BPictureCount => CODECAPI_AVEncMPVDefaultBPictureCount,
            Self::GopSize => CODECAPI_AVEncMPVGOPSize,
            Self::RateControlMode => CODECAPI_AVEncCommonRateControlMode,
            Self::MeanBitRate => CODECAPI_AVEncCommonMeanBitRate,
            Self::MaxBitRate => CODECAPI_AVEncCommonMaxBitRate,
            Self::BufferSize => CODECAPI_AVEncCommonBufferSize,
            Self::Qp => CODECAPI_AVEncVideoEncodeQP,
            Self::QualityVsSpeed => CODECAPI_AVEncCommonQualityVsSpeed,
            Self::MinQp => CODECAPI_AVEncVideoMinQP,
            Self::MaxQp => CODECAPI_AVEncVideoMaxQP,
            Self::ForceKeyFrame => CODECAPI_AVEncVideoForceKeyFrame,
        }
    }

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::LowLatencyMode => "CODECAPI_AVLowLatencyMode",
            Self::BPictureCount => "CODECAPI_AVEncMPVDefaultBPictureCount",
            Self::GopSize => "CODECAPI_AVEncMPVGOPSize",
            Self::RateControlMode => "CODECAPI_AVEncCommonRateControlMode",
            Self::MeanBitRate => "CODECAPI_AVEncCommonMeanBitRate",
            Self::MaxBitRate => "CODECAPI_AVEncCommonMaxBitRate",
            Self::BufferSize => "CODECAPI_AVEncCommonBufferSize",
            Self::Qp => "CODECAPI_AVEncVideoEncodeQP",
            Self::QualityVsSpeed => "CODECAPI_AVEncCommonQualityVsSpeed",
            Self::MinQp => "CODECAPI_AVEncVideoMinQP",
            Self::MaxQp => "CODECAPI_AVEncVideoMaxQP",
            Self::ForceKeyFrame => "CODECAPI_AVEncVideoForceKeyFrame",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CodecValue {
    Bool(bool),
    U32(u32),
    U64(u64),
}

impl From<CodecValue> for VARIANT {
    fn from(value: CodecValue) -> Self {
        match value {
            CodecValue::Bool(flag) => Self::from(flag),
            CodecValue::U32(number) => Self::from(number),
            CodecValue::U64(number) => Self::from(number),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Optional,
    Value,
    RateControl,
    Parameter(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CodecSetting {
    pub property: CodecProperty,
    pub value: CodecValue,
    pub refusal: Refusal,
}

impl CodecSetting {
    const fn new(property: CodecProperty, value: CodecValue, refusal: Refusal) -> Self {
        Self {
            property,
            value,
            refusal,
        }
    }
}

const fn mode(rate: eAVEncCommonRateControlMode) -> CodecValue {
    CodecValue::U32(rate.0.cast_unsigned())
}

pub(super) fn bitrate_bps(kbps: u32) -> Option<u32> {
    kbps.checked_mul(BITS_PER_KILOBIT).filter(|&bps| bps > 0)
}

pub(super) fn qp_value(codec: Codec, qp: u8) -> u64 {
    match codec {
        Codec::Av1 => (u64::from(qp) * AV1_QINDEX_PER_QP).min(AV1_MAX_QINDEX),
        Codec::H264 | Codec::Hevc => u64::from(qp),
    }
}

fn buffer_bits(peak_kbps: u32, settings: &Settings) -> u32 {
    vbv_buffer_kbit(peak_kbps, settings.frame_rate, settings.vbv_frames)
        .saturating_mul(BITS_PER_KILOBIT)
}

fn low_latency() -> [CodecSetting; 3] {
    [
        CodecSetting::new(
            CodecProperty::LowLatencyMode,
            CodecValue::Bool(true),
            Refusal::Optional,
        ),
        CodecSetting::new(
            CodecProperty::BPictureCount,
            CodecValue::U32(0),
            Refusal::Optional,
        ),
        CodecSetting::new(
            CodecProperty::GopSize,
            CodecValue::U32(INFINITE_GOP),
            Refusal::Optional,
        ),
    ]
}

fn rate(settings: &Settings) -> Vec<CodecSetting> {
    let mean = bitrate_bps(settings.bitrate_kbps).unwrap_or(u32::MAX);

    match settings.rate_control {
        RateControl::Cbr => vec![
            CodecSetting::new(
                CodecProperty::RateControlMode,
                mode(eAVEncCommonRateControlMode_CBR),
                Refusal::RateControl,
            ),
            CodecSetting::new(
                CodecProperty::MeanBitRate,
                CodecValue::U32(mean),
                Refusal::Value,
            ),
            CodecSetting::new(
                CodecProperty::BufferSize,
                CodecValue::U32(buffer_bits(settings.bitrate_kbps, settings)),
                Refusal::Optional,
            ),
        ],
        RateControl::Vbr { max_bitrate_kbps } => vec![
            CodecSetting::new(
                CodecProperty::RateControlMode,
                mode(eAVEncCommonRateControlMode_PeakConstrainedVBR),
                Refusal::RateControl,
            ),
            CodecSetting::new(
                CodecProperty::MeanBitRate,
                CodecValue::U32(mean),
                Refusal::Value,
            ),
            CodecSetting::new(
                CodecProperty::MaxBitRate,
                CodecValue::U32(bitrate_bps(max_bitrate_kbps).unwrap_or(u32::MAX)),
                Refusal::RateControl,
            ),
            CodecSetting::new(
                CodecProperty::BufferSize,
                CodecValue::U32(buffer_bits(max_bitrate_kbps, settings)),
                Refusal::Optional,
            ),
        ],
        RateControl::ConstantQuality { qp } => vec![
            CodecSetting::new(
                CodecProperty::RateControlMode,
                mode(eAVEncCommonRateControlMode_Quality),
                Refusal::RateControl,
            ),
            CodecSetting::new(
                CodecProperty::Qp,
                CodecValue::U64(qp_value(settings.codec, qp)),
                Refusal::RateControl,
            ),
        ],
    }
}

pub(super) fn stream_settings(settings: &Settings) -> Vec<CodecSetting> {
    let MediaFoundationParams { settings: params } = &settings.params;

    low_latency()
        .into_iter()
        .chain(params.iter().copied())
        .chain(rate(settings))
        .collect()
}

pub(super) const fn force_keyframe() -> CodecSetting {
    CodecSetting::new(
        CodecProperty::ForceKeyFrame,
        CodecValue::U32(1),
        Refusal::Value,
    )
}

pub(super) const fn mean_bitrate(bps: u32) -> CodecSetting {
    CodecSetting::new(
        CodecProperty::MeanBitRate,
        CodecValue::U32(bps),
        Refusal::Value,
    )
}

#[cfg(test)]
mod tests {
    use rusplay_config::EncoderParams;

    use super::*;
    use crate::mediafoundation::tests::settings;

    fn properties(found: &[CodecSetting]) -> Vec<CodecProperty> {
        found.iter().map(|setting| setting.property).collect()
    }

    #[test]
    fn low_latency_comes_first_then_params_then_the_typed_rate() {
        let mut stream = settings(Codec::Hevc);

        stream.params = MediaFoundationParams::parse(&EncoderParams::from([(
            "gop-size".to_owned(),
            "120".to_owned(),
        )]))
        .unwrap();

        let found = stream_settings(&stream);

        assert_eq!(
            properties(&found),
            [
                CodecProperty::LowLatencyMode,
                CodecProperty::BPictureCount,
                CodecProperty::GopSize,
                CodecProperty::GopSize,
                CodecProperty::RateControlMode,
                CodecProperty::MeanBitRate,
                CodecProperty::BufferSize,
            ]
        );
        assert_eq!(found[0].value, CodecValue::Bool(true));
        assert_eq!(found[1].value, CodecValue::U32(0));
        assert_eq!(found[2].value, CodecValue::U32(INFINITE_GOP));
        assert_eq!(found[3].value, CodecValue::U32(120));
        assert_eq!(found[3].refusal, Refusal::Parameter("gop-size"));
    }

    #[test]
    fn cbr_sends_the_bitrate_in_bits_and_a_buffer_of_vbv_frames() {
        let stream = settings(Codec::H264);
        let found = stream_settings(&stream);
        let rate = &found[3..];

        assert_eq!(
            rate[0],
            CodecSetting::new(
                CodecProperty::RateControlMode,
                CodecValue::U32(0),
                Refusal::RateControl
            )
        );
        assert_eq!(rate[1].value, CodecValue::U32(20_000_000));
        assert_eq!(rate[2].value, CodecValue::U32(666_000));
        assert_eq!(rate[2].refusal, Refusal::Optional);
    }

    #[test]
    fn vbr_is_peak_constrained_with_the_maximum_as_the_peak() {
        let mut stream = settings(Codec::Av1);

        stream.rate_control = RateControl::Vbr {
            max_bitrate_kbps: 60_000,
        };

        let found = stream_settings(&stream);
        let rate = &found[3..];

        assert_eq!(rate[0].value, CodecValue::U32(1));
        assert_eq!(rate[1].value, CodecValue::U32(20_000_000));
        assert_eq!(
            rate[2],
            CodecSetting::new(
                CodecProperty::MaxBitRate,
                CodecValue::U32(60_000_000),
                Refusal::RateControl
            )
        );
        assert_eq!(rate[3].value, CodecValue::U32(2_000_000));
    }

    #[test]
    fn constant_quality_is_quality_mode_with_the_qp_and_av1_in_qindex() {
        for (codec, expected) in [(Codec::Hevc, 30), (Codec::Av1, 150)] {
            let mut stream = settings(codec);

            stream.rate_control = RateControl::ConstantQuality { qp: 30 };

            let found = stream_settings(&stream);

            assert_eq!(found[3].value, CodecValue::U32(3));
            assert_eq!(
                found[4],
                CodecSetting::new(
                    CodecProperty::Qp,
                    CodecValue::U64(expected),
                    Refusal::RateControl
                )
            );
            assert_eq!(found.len(), 5);
        }

        assert_eq!(qp_value(Codec::Av1, 51), 255);
    }

    #[test]
    fn bitrates_outside_u32_bits_are_refused() {
        assert_eq!(bitrate_bps(20_000), Some(20_000_000));
        assert_eq!(bitrate_bps(0), None);
        assert_eq!(bitrate_bps(u32::MAX), None);
    }

    #[test]
    fn every_property_has_its_own_guid_and_name() {
        let all = [
            CodecProperty::LowLatencyMode,
            CodecProperty::BPictureCount,
            CodecProperty::GopSize,
            CodecProperty::RateControlMode,
            CodecProperty::MeanBitRate,
            CodecProperty::MaxBitRate,
            CodecProperty::BufferSize,
            CodecProperty::Qp,
            CodecProperty::QualityVsSpeed,
            CodecProperty::MinQp,
            CodecProperty::MaxQp,
            CodecProperty::ForceKeyFrame,
        ];

        for (index, left) in all.iter().enumerate() {
            for right in &all[index + 1..] {
                assert_ne!(left.guid(), right.guid());
                assert_ne!(left.name(), right.name());
            }
        }
    }
}
