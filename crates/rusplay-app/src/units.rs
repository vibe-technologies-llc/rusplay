use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum UnitError {
    #[error("no value was given")]
    Empty,
    #[error("not a number")]
    NotANumber,
    #[error("{unit} is not a known unit")]
    UnknownUnit { unit: String },
    #[error("the value is negative")]
    Negative,
    #[error("the value is too large")]
    TooLarge,
}

const KBPS_PER_MBPS: u32 = 1_000;
const MAX_FRACTION_DIGITS: u32 = 18;
const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

const RATE_UNITS: &[(&str, u128)] = &[
    ("k", 1),
    ("kb", 1),
    ("kbps", 1),
    ("kbit", 1),
    ("kbit/s", 1),
    ("kb/s", 1),
    ("m", 1_000),
    ("mb", 1_000),
    ("mbps", 1_000),
    ("mbit", 1_000),
    ("mbit/s", 1_000),
    ("mb/s", 1_000),
    ("g", 1_000_000),
    ("gb", 1_000_000),
    ("gbps", 1_000_000),
    ("gbit", 1_000_000),
    ("gbit/s", 1_000_000),
    ("gb/s", 1_000_000),
];
const BARE_RATE_KBPS: u128 = 1_000;

const SIZE_UNITS: &[(&str, u128)] = &[
    ("b", 1),
    ("byte", 1),
    ("bytes", 1),
    ("k", 1_024),
    ("ki", 1_024),
    ("kib", 1_024),
    ("kb", 1_000),
    ("m", 1_048_576),
    ("mi", 1_048_576),
    ("mib", 1_048_576),
    ("mb", 1_000_000),
    ("g", 1_073_741_824),
    ("gi", 1_073_741_824),
    ("gib", 1_073_741_824),
    ("gb", 1_000_000_000),
];
const BARE_SIZE_BYTES: u128 = 1;

struct Quantity<'a> {
    digits: u128,
    scale: u32,
    negative: bool,
    unit: &'a str,
}

impl Quantity<'_> {
    fn parse(text: &str) -> Result<Quantity<'_>, UnitError> {
        let text = text.trim();

        if text.is_empty() {
            return Err(UnitError::Empty);
        }

        let (negative, body) = match text.strip_prefix('-') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, text.strip_prefix('+').unwrap_or(text).trim_start()),
        };
        let end = body
            .find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
            .unwrap_or(body.len());

        let (number, unit) = body.split_at(end);
        let unit = unit.trim();

        if !unit.is_empty() && !unit.starts_with(|ch: char| ch.is_alphabetic()) {
            return Err(UnitError::NotANumber);
        }

        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));

        if (whole.is_empty() && fraction.is_empty()) || fraction.contains('.') {
            return Err(UnitError::NotANumber);
        }

        let mut digits: u128 = 0;
        let mut scale = 0;

        for digit in whole.bytes() {
            digits = push_digit(digits, digit).ok_or(UnitError::TooLarge)?;
        }

        for digit in fraction.bytes().take(MAX_FRACTION_DIGITS as usize) {
            digits = push_digit(digits, digit).ok_or(UnitError::TooLarge)?;
            scale += 1;
        }

        Ok(Quantity {
            digits,
            scale,
            negative,
            unit,
        })
    }

    fn scaled(&self, units: &[(&str, u128)], bare: u128) -> Result<u128, UnitError> {
        let multiplier = if self.unit.is_empty() {
            bare
        } else {
            let unit = self.unit.to_lowercase();

            units
                .iter()
                .find(|(name, _)| *name == unit)
                .map(|(_, multiplier)| *multiplier)
                .ok_or_else(|| UnitError::UnknownUnit {
                    unit: self.unit.to_owned(),
                })?
        };

        let divisor = 10_u128.pow(self.scale);
        let rounded = self
            .digits
            .checked_mul(multiplier)
            .and_then(|product| product.checked_add(divisor / 2))
            .ok_or(UnitError::TooLarge)?
            / divisor;

        if self.negative && rounded > 0 {
            return Err(UnitError::Negative);
        }

        Ok(rounded)
    }
}

fn push_digit(digits: u128, digit: u8) -> Option<u128> {
    digits
        .checked_mul(10)?
        .checked_add(u128::from(digit - b'0'))
}

pub fn parse_bitrate_kbps(text: &str) -> Result<u32, UnitError> {
    let kbps = Quantity::parse(text)?.scaled(RATE_UNITS, BARE_RATE_KBPS)?;

    u32::try_from(kbps).map_err(|_| UnitError::TooLarge)
}

pub fn bitrate_input_text(kbps: u32) -> String {
    if kbps < KBPS_PER_MBPS {
        return format!("{kbps} kbit/s");
    }

    let whole = kbps / KBPS_PER_MBPS;
    let fraction = kbps % KBPS_PER_MBPS;

    if fraction == 0 {
        format!("{whole} Mbit/s")
    } else {
        let fraction = format!("{fraction:03}");

        format!("{whole}.{} Mbit/s", fraction.trim_end_matches('0'))
    }
}

pub fn parse_bytes(text: &str) -> Result<u64, UnitError> {
    let bytes = Quantity::parse(text)?.scaled(SIZE_UNITS, BARE_SIZE_BYTES)?;

    u64::try_from(bytes).map_err(|_| UnitError::TooLarge)
}

pub fn bytes_input_text(bytes: u64) -> String {
    let binary = [(GIB, "GiB"), (MIB, "MiB"), (KIB, "KiB")];

    binary
        .into_iter()
        .find(|(size, _)| bytes > 0 && bytes.is_multiple_of(*size))
        .map_or_else(
            || match bytes {
                1 => "1 byte".to_owned(),
                _ => format!("{bytes} bytes"),
            },
            |(size, name)| format!("{} {name}", bytes / size),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrates_parse_with_and_without_units() {
        let cases: &[(&str, u32)] = &[
            ("80", 80_000),
            ("80 Mbit/s", 80_000),
            ("80mbps", 80_000),
            ("80 MB", 80_000),
            ("80M", 80_000),
            ("80 mbit", 80_000),
            ("  80   Mb/s  ", 80_000),
            ("80.5", 80_500),
            ("123.456 Mbit/s", 123_456),
            ("0.5", 500),
            (".5 m", 500),
            ("5.", 5_000),
            ("500 kbit/s", 500),
            ("500k", 500),
            ("500 KBPS", 500),
            ("256 kb", 256),
            ("1.5 kbps", 2),
            ("1.2 Gbit/s", 1_200_000),
            ("2g", 2_000_000),
            ("1 GBPS", 1_000_000),
            ("+3", 3_000),
            ("0", 0),
            ("-0", 0),
            ("4294967.295", u32::MAX),
        ];

        for (text, kbps) in cases {
            assert_eq!(parse_bitrate_kbps(text), Ok(*kbps), "{text}");
        }
    }

    #[test]
    fn malformed_bitrates_say_what_is_wrong() {
        let unknown = |unit: &str| UnitError::UnknownUnit {
            unit: unit.to_owned(),
        };
        let cases: &[(&str, UnitError)] = &[
            ("", UnitError::Empty),
            ("   ", UnitError::Empty),
            ("fast", UnitError::NotANumber),
            (".", UnitError::NotANumber),
            ("1.2.3", UnitError::NotANumber),
            ("80,5", UnitError::NotANumber),
            ("80 000", UnitError::NotANumber),
            ("-", UnitError::NotANumber),
            ("80 kbits", unknown("kbits")),
            ("80 MiB", unknown("MiB")),
            ("80 bps", unknown("bps")),
            ("1e3", unknown("e3")),
            ("-5", UnitError::Negative),
            ("-5 Mbit/s", UnitError::Negative),
            ("4294967.296", UnitError::TooLarge),
            ("5000 Gbit/s", UnitError::TooLarge),
            (
                "999999999999999999999999999999999999999999",
                UnitError::TooLarge,
            ),
        ];

        for (text, error) in cases {
            assert_eq!(parse_bitrate_kbps(text).as_ref(), Err(error), "{text}");
        }
    }

    #[test]
    fn bitrates_format_exactly_and_drop_trailing_zeros() {
        let cases: &[(u32, &str)] = &[
            (0, "0 kbit/s"),
            (32, "32 kbit/s"),
            (256, "256 kbit/s"),
            (999, "999 kbit/s"),
            (1_000, "1 Mbit/s"),
            (1_500, "1.5 Mbit/s"),
            (80_000, "80 Mbit/s"),
            (80_500, "80.5 Mbit/s"),
            (80_050, "80.05 Mbit/s"),
            (123_456, "123.456 Mbit/s"),
            (2_500_000, "2500 Mbit/s"),
            (u32::MAX, "4294967.295 Mbit/s"),
        ];

        for (kbps, text) in cases {
            assert_eq!(bitrate_input_text(*kbps), *text, "{kbps}");
        }
    }

    #[test]
    fn every_formatted_bitrate_parses_back_to_itself() {
        let samples = [
            0,
            1,
            32,
            999,
            1_000,
            1_001,
            2_000,
            80_000,
            123_456,
            u32::MAX,
        ];

        for kbps in samples.into_iter().chain((0..5_000).step_by(7)) {
            assert_eq!(parse_bitrate_kbps(&bitrate_input_text(kbps)), Ok(kbps));
        }
    }

    #[test]
    fn sizes_parse_binary_and_decimal_units() {
        let cases: &[(&str, u64)] = &[
            ("0", 0),
            ("1500", 1_500),
            ("1500 bytes", 1_500),
            ("1500 B", 1_500),
            ("1 byte", 1),
            ("512 KiB", 512 * KIB),
            ("512k", 512 * KIB),
            ("512 Ki", 512 * KIB),
            ("512 kB", 512_000),
            ("8 MiB", 8 * MIB),
            ("8M", 8 * MIB),
            ("8 mib", 8 * MIB),
            ("8 MB", 8_000_000),
            ("1.5 MiB", 3 * MIB / 2),
            ("0.5 KiB", 512),
            ("2 GiB", 2 * GIB),
            ("2G", 2 * GIB),
            ("2 GB", 2_000_000_000),
        ];

        for (text, bytes) in cases {
            assert_eq!(parse_bytes(text), Ok(*bytes), "{text}");
        }
    }

    #[test]
    fn malformed_sizes_say_what_is_wrong() {
        let cases: &[(&str, UnitError)] = &[
            ("", UnitError::Empty),
            ("big", UnitError::NotANumber),
            (
                "8 Mbit/s",
                UnitError::UnknownUnit {
                    unit: "Mbit/s".to_owned(),
                },
            ),
            ("-1 KiB", UnitError::Negative),
            ("99999999999 GiB", UnitError::TooLarge),
        ];

        for (text, error) in cases {
            assert_eq!(parse_bytes(text).as_ref(), Err(error), "{text}");
        }
    }

    #[test]
    fn sizes_format_in_the_largest_exact_binary_unit() {
        let cases: &[(u64, &str)] = &[
            (0, "0 bytes"),
            (1, "1 byte"),
            (1_500, "1500 bytes"),
            (1_024, "1 KiB"),
            (65_536, "64 KiB"),
            (1_048_576, "1 MiB"),
            (8 * MIB, "8 MiB"),
            (3 * MIB / 2, "1536 KiB"),
            (GIB, "1 GiB"),
            (u64::from(u32::MAX), "4294967295 bytes"),
        ];

        for (bytes, text) in cases {
            assert_eq!(bytes_input_text(*bytes), *text, "{bytes}");
        }
    }

    #[test]
    fn every_formatted_size_parses_back_to_itself() {
        let samples = [
            0,
            1,
            1_023,
            1_024,
            65_536,
            8 * MIB,
            3 * MIB / 2,
            GIB,
            u64::from(u32::MAX),
        ];

        for bytes in samples {
            assert_eq!(parse_bytes(&bytes_input_text(bytes)), Ok(bytes));
        }
    }
}
