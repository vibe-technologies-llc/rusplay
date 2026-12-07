use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::ConfigError;

const AUTO: &str = "auto";
const LUID_PREFIX: &str = "luid:";

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum MediaFoundationAdapter {
    #[default]
    Auto,
    Index(u32),
    Luid(u64),
}

impl fmt::Display for MediaFoundationAdapter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => formatter.write_str(AUTO),
            Self::Index(index) => write!(formatter, "{index}"),
            Self::Luid(luid) => write!(formatter, "{LUID_PREFIX}{luid:016x}"),
        }
    }
}

impl FromStr for MediaFoundationAdapter {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let trimmed = text.trim();
        let invalid = || ConfigError::InvalidMediaFoundationAdapter {
            value: text.to_owned(),
        };

        if trimmed.eq_ignore_ascii_case(AUTO) {
            return Ok(Self::Auto);
        }

        let lowered = trimmed.to_ascii_lowercase();

        if let Some(hex) = lowered.strip_prefix(LUID_PREFIX) {
            let digits = hex.strip_prefix("0x").unwrap_or(hex);

            return u64::from_str_radix(digits, 16)
                .map(Self::Luid)
                .map_err(|_| invalid());
        }

        trimmed.parse().map(Self::Index).map_err(|_| invalid())
    }
}

impl Serialize for MediaFoundationAdapter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MediaFoundationAdapter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;

        text.parse().map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Holder {
        adapter: MediaFoundationAdapter,
    }

    #[test]
    fn every_form_round_trips_through_toml() {
        for adapter in [
            MediaFoundationAdapter::Auto,
            MediaFoundationAdapter::Index(0),
            MediaFoundationAdapter::Index(3),
            MediaFoundationAdapter::Luid(0x0000_0001_0000_2a3f),
        ] {
            let written = toml::to_string(&Holder { adapter }).unwrap();
            let parsed: Holder = toml::from_str(&written).unwrap();

            assert_eq!(parsed.adapter, adapter, "{written}");
        }
    }

    #[test]
    fn the_text_forms_are_auto_an_index_or_a_hex_luid() {
        assert_eq!(
            MediaFoundationAdapter::Luid(0x0000_0001_0000_2a3f).to_string(),
            "luid:0000000100002a3f"
        );
        assert_eq!(
            " AUTO ".parse::<MediaFoundationAdapter>().unwrap(),
            MediaFoundationAdapter::Auto
        );
        assert_eq!(
            "2".parse::<MediaFoundationAdapter>().unwrap(),
            MediaFoundationAdapter::Index(2)
        );
        assert_eq!(
            "LUID:0x1A".parse::<MediaFoundationAdapter>().unwrap(),
            MediaFoundationAdapter::Luid(0x1a)
        );
    }

    #[test]
    fn anything_else_is_rejected_with_the_text() {
        for text in ["", "first", "-1", "luid:", "luid:xyz", "1.5"] {
            let error = text.parse::<MediaFoundationAdapter>().unwrap_err();

            assert!(
                matches!(
                    &error,
                    ConfigError::InvalidMediaFoundationAdapter { value } if value == text
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_bad_adapter_fails_the_document() {
        let parsed = toml::from_str::<Holder>("adapter = \"gpu\"");

        assert!(parsed.is_err());
    }
}
