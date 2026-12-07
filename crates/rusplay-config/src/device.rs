use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::ConfigError;

pub const DEVICE_NAME_MAX_BYTES: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DeviceName {
    bytes: [u8; DEVICE_NAME_MAX_BYTES],
    len: u8,
}

impl DeviceName {
    pub fn new(name: &str) -> Result<Self, ConfigError> {
        if name.trim().is_empty() {
            return Err(ConfigError::EmptyDeviceName);
        }

        let len = u8::try_from(name.len())
            .ok()
            .filter(|len| usize::from(*len) <= DEVICE_NAME_MAX_BYTES)
            .ok_or(ConfigError::DeviceNameTooLong { bytes: name.len() })?;
        let mut bytes = [0; DEVICE_NAME_MAX_BYTES];

        bytes[..name.len()].copy_from_slice(name.as_bytes());

        Ok(Self { bytes, len })
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }

    pub fn matches(&self, candidate: &str) -> bool {
        candidate
            .to_lowercase()
            .contains(&self.as_str().to_lowercase())
    }
}

impl fmt::Debug for DeviceName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), formatter)
    }
}

impl fmt::Display for DeviceName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Serialize for DeviceName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DeviceName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;

        Self::new(&name).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_round_trips_through_toml() {
        #[derive(Debug, PartialEq, Deserialize, Serialize)]
        struct Holder {
            device: DeviceName,
        }

        let parsed: Holder = toml::from_str("device = \"CABLE Input\"").unwrap();
        let written = toml::to_string(&parsed).unwrap();

        assert_eq!(parsed.device.as_str(), "CABLE Input");
        assert_eq!(written.trim(), "device = \"CABLE Input\"");
    }

    #[test]
    fn matching_is_a_case_insensitive_substring() {
        let name = DeviceName::new("cable input").unwrap();

        assert!(name.matches("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!name.matches("Speakers (Realtek(R) Audio)"));
    }

    #[test]
    fn empty_and_oversized_names_are_rejected() {
        let longest = "a".repeat(DEVICE_NAME_MAX_BYTES);
        let beyond = "a".repeat(DEVICE_NAME_MAX_BYTES + 1);

        assert!(matches!(
            DeviceName::new("  "),
            Err(ConfigError::EmptyDeviceName)
        ));
        assert!(matches!(
            DeviceName::new(&beyond),
            Err(ConfigError::DeviceNameTooLong { bytes }) if bytes == DEVICE_NAME_MAX_BYTES + 1
        ));
        assert_eq!(DeviceName::new(&longest).unwrap().as_str(), longest);
    }

    #[test]
    fn multibyte_names_keep_their_characters() {
        let name = DeviceName::new("Lautsprecher (Mikrofon-Kabel ä)").unwrap();

        assert_eq!(name.as_str(), "Lautsprecher (Mikrofon-Kabel ä)");
        assert!(name.matches("LAUTSPRECHER (MIKROFON-KABEL Ä) 2"));
    }
}
