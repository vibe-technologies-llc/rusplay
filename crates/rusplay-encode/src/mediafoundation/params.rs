use rusplay_config::EncoderParams;

use super::codec_api::{CodecProperty, CodecSetting, CodecValue, Refusal};
use crate::{Backend, EncodeError};

const MAX_QUALITY_VS_SPEED: u32 = 100;

struct Key {
    name: &'static str,
    property: CodecProperty,
    max: u32,
}

const KEYS: [Key; 4] = [
    Key {
        name: "quality-vs-speed",
        property: CodecProperty::QualityVsSpeed,
        max: MAX_QUALITY_VS_SPEED,
    },
    Key {
        name: "gop-size",
        property: CodecProperty::GopSize,
        max: u32::MAX,
    },
    Key {
        name: "min-qp",
        property: CodecProperty::MinQp,
        max: u32::MAX,
    },
    Key {
        name: "max-qp",
        property: CodecProperty::MaxQp,
        max: u32::MAX,
    },
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MediaFoundationParams {
    pub settings: Vec<CodecSetting>,
}

impl MediaFoundationParams {
    pub(super) fn parse(params: &EncoderParams) -> Result<Self, EncodeError> {
        let settings = params
            .iter()
            .map(|(name, value)| {
                let key = KEYS.iter().find(|key| key.name == name).ok_or_else(|| {
                    EncodeError::UnknownParameter {
                        backend: Backend::MediaFoundation,
                        key: name.clone(),
                    }
                })?;
                let number = value
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|&number| number <= key.max)
                    .ok_or_else(|| EncodeError::InvalidParameterValue {
                        backend: Backend::MediaFoundation,
                        key: name.clone(),
                        value: value.clone(),
                    })?;

                Ok(CodecSetting {
                    property: key.property,
                    value: CodecValue::U32(number),
                    refusal: Refusal::Parameter(key.name),
                })
            })
            .collect::<Result<_, EncodeError>>()?;

        Ok(Self { settings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> EncoderParams {
        pairs
            .iter()
            .map(|&(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
    }

    #[test]
    fn named_keys_become_codec_api_values() {
        let parsed =
            MediaFoundationParams::parse(&params(&[("max-qp", "40"), ("quality-vs-speed", "100")]))
                .unwrap();

        assert_eq!(
            parsed.settings,
            [
                CodecSetting {
                    property: CodecProperty::MaxQp,
                    value: CodecValue::U32(40),
                    refusal: Refusal::Parameter("max-qp"),
                },
                CodecSetting {
                    property: CodecProperty::QualityVsSpeed,
                    value: CodecValue::U32(100),
                    refusal: Refusal::Parameter("quality-vs-speed"),
                },
            ]
        );
    }

    #[test]
    fn unknown_keys_and_bad_values_name_the_key() {
        assert!(matches!(
            MediaFoundationParams::parse(&params(&[("preset", "p4")])),
            Err(EncodeError::UnknownParameter { key, .. }) if key == "preset"
        ));

        for (key, value) in [
            ("quality-vs-speed", "101"),
            ("gop-size", "-1"),
            ("min-qp", "low"),
        ] {
            assert!(matches!(
                MediaFoundationParams::parse(&params(&[(key, value)])),
                Err(EncodeError::InvalidParameterValue { key: named, value: given, .. })
                    if named == key && given == value
            ));
        }
    }
}
