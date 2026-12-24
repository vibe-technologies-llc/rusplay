use rusplay_core::{Chromaticity, ContentLightLevel, Luminance};

use super::St2086;

const AV1_CHROMATICITY_UNITS: u64 = 1 << 16;
const AV1_MAX_LUMINANCE_UNITS: u64 = 1 << 8;
const AV1_MIN_LUMINANCE_UNITS: u64 = 1 << 14;
const MASTERING_PAYLOAD_LEN: usize = 24;
const CONTENT_LIGHT_PAYLOAD_LEN: usize = 4;

impl St2086 {
    pub(crate) fn sei_payload(&self) -> [u8; MASTERING_PAYLOAD_LEN] {
        let mut payload = [0; MASTERING_PAYLOAD_LEN];
        let points = [self.green, self.blue, self.red, self.white];

        for (slot, [x, y]) in payload.as_chunks_mut::<4>().0.iter_mut().zip(points) {
            slot[..2].copy_from_slice(&x.to_be_bytes());
            slot[2..].copy_from_slice(&y.to_be_bytes());
        }

        payload[16..20].copy_from_slice(&self.max_luminance.to_be_bytes());
        payload[20..].copy_from_slice(&self.min_luminance.to_be_bytes());

        payload
    }

    pub(crate) fn av1_fixed_point(&self) -> Self {
        let point = |[x, y]: [u16; 2]| [av1_chromaticity(x), av1_chromaticity(y)];

        Self {
            green: point(self.green),
            blue: point(self.blue),
            red: point(self.red),
            white: point(self.white),
            max_luminance: av1_luminance(self.max_luminance, AV1_MAX_LUMINANCE_UNITS),
            min_luminance: av1_luminance(self.min_luminance, AV1_MIN_LUMINANCE_UNITS),
        }
    }

    #[cfg(any(
        all(feature = "vaapi", target_os = "linux"),
        all(feature = "mediafoundation", windows),
        test
    ))]
    pub(crate) fn av1_payload(&self) -> [u8; MASTERING_PAYLOAD_LEN] {
        let fixed = self.av1_fixed_point();
        let mut payload = [0; MASTERING_PAYLOAD_LEN];
        let points = [fixed.red, fixed.green, fixed.blue, fixed.white];

        for (slot, [x, y]) in payload.as_chunks_mut::<4>().0.iter_mut().zip(points) {
            slot[..2].copy_from_slice(&x.to_be_bytes());
            slot[2..].copy_from_slice(&y.to_be_bytes());
        }

        payload[16..20].copy_from_slice(&fixed.max_luminance.to_be_bytes());
        payload[20..].copy_from_slice(&fixed.min_luminance.to_be_bytes());

        payload
    }
}

pub(crate) fn content_light_payload(light: ContentLightLevel) -> [u8; CONTENT_LIGHT_PAYLOAD_LEN] {
    let [cll_high, cll_low] = light.max_cll_nits.to_be_bytes();
    let [fall_high, fall_low] = light.max_fall_nits.to_be_bytes();

    [cll_high, cll_low, fall_high, fall_low]
}

fn rescale(value: u64, to: u64, from: u64) -> u64 {
    (value * to + from / 2) / from
}

fn av1_chromaticity(units: u16) -> u16 {
    let scaled = rescale(
        u64::from(units),
        AV1_CHROMATICITY_UNITS,
        u64::from(Chromaticity::UNITS_PER_ONE),
    );

    u16::try_from(scaled).unwrap_or(u16::MAX)
}

fn av1_luminance(units: u32, fixed_point: u64) -> u32 {
    let scaled = rescale(
        u64::from(units),
        fixed_point,
        u64::from(Luminance::UNITS_PER_NIT),
    );

    u32::try_from(scaled).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hdr::tests::bt2020_display;

    #[test]
    fn sei_payload_orders_green_blue_red_white_then_luminance() {
        let payload = St2086::of(&bt2020_display()).sei_payload();

        assert_eq!(&payload[..4], &[0x21, 0x34, 0x9b, 0xaa]);
        assert_eq!(&payload[16..20], &[0x00, 0x98, 0x96, 0x80]);
        assert_eq!(&payload[20..], &[0, 0, 0, 50]);
    }

    #[test]
    fn av1_fixed_point_rescales_chromaticities_and_luminance() {
        let fixed = St2086::of(&bt2020_display()).av1_fixed_point();

        assert_eq!(
            fixed.red,
            [av1_chromaticity(35_400), av1_chromaticity(14_600)]
        );
        assert_eq!(fixed.green[0], av1_chromaticity(8_500));
        assert_eq!(fixed.max_luminance, 1000 << 8);
        assert_eq!(fixed.min_luminance, 82);
    }

    #[test]
    fn av1_payload_uses_av1_fixed_point_in_red_green_blue_order() {
        let payload = St2086::of(&bt2020_display()).av1_payload();

        assert_eq!(&payload[..2], &av1_chromaticity(35_400).to_be_bytes());
        assert_eq!(&payload[16..20], &(1000_u32 << 8).to_be_bytes());
        assert_eq!(&payload[20..], &82_u32.to_be_bytes());
    }

    #[test]
    fn content_light_payload_is_two_big_endian_words() {
        let light = ContentLightLevel {
            max_cll_nits: 1000,
            max_fall_nits: 400,
        };

        assert_eq!(content_light_payload(light), [0x03, 0xe8, 0x01, 0x90]);
    }

    #[test]
    fn av1_chromaticity_round_trips_through_st2086_units() {
        for units in [0_u16, 1, 6_550, 15_635, 35_400, 49_999] {
            let back = rescale(
                u64::from(av1_chromaticity(units)),
                u64::from(Chromaticity::UNITS_PER_ONE),
                AV1_CHROMATICITY_UNITS,
            );

            assert_eq!(back, u64::from(units));
        }
    }
}
