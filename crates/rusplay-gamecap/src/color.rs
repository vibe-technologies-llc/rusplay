#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceColor {
    SrgbNonlinear,
    DisplayP3Nonlinear,
    DisplayP3Linear,
    ExtendedSrgbLinear,
    Bt709Linear,
    Bt709Nonlinear,
    Bt2020Linear,
    Hdr10St2084,
    Hdr10Hlg,
    PassThrough,
    Other(i32),
}

impl SurfaceColor {
    const SRGB_NONLINEAR: i32 = 0;
    const DISPLAY_P3_NONLINEAR: i32 = 1_000_104_001;
    const EXTENDED_SRGB_LINEAR: i32 = 1_000_104_002;
    const DISPLAY_P3_LINEAR: i32 = 1_000_104_003;
    const BT709_LINEAR: i32 = 1_000_104_005;
    const BT709_NONLINEAR: i32 = 1_000_104_006;
    const BT2020_LINEAR: i32 = 1_000_104_007;
    const HDR10_ST2084: i32 = 1_000_104_008;
    const HDR10_HLG: i32 = 1_000_104_010;
    const PASS_THROUGH: i32 = 1_000_104_013;

    pub const fn from_vulkan(raw: i32) -> Self {
        match raw {
            Self::SRGB_NONLINEAR => Self::SrgbNonlinear,
            Self::DISPLAY_P3_NONLINEAR => Self::DisplayP3Nonlinear,
            Self::EXTENDED_SRGB_LINEAR => Self::ExtendedSrgbLinear,
            Self::DISPLAY_P3_LINEAR => Self::DisplayP3Linear,
            Self::BT709_LINEAR => Self::Bt709Linear,
            Self::BT709_NONLINEAR => Self::Bt709Nonlinear,
            Self::BT2020_LINEAR => Self::Bt2020Linear,
            Self::HDR10_ST2084 => Self::Hdr10St2084,
            Self::HDR10_HLG => Self::Hdr10Hlg,
            Self::PASS_THROUGH => Self::PassThrough,
            other => Self::Other(other),
        }
    }

    pub const fn to_vulkan(self) -> i32 {
        match self {
            Self::SrgbNonlinear => Self::SRGB_NONLINEAR,
            Self::DisplayP3Nonlinear => Self::DISPLAY_P3_NONLINEAR,
            Self::ExtendedSrgbLinear => Self::EXTENDED_SRGB_LINEAR,
            Self::DisplayP3Linear => Self::DISPLAY_P3_LINEAR,
            Self::Bt709Linear => Self::BT709_LINEAR,
            Self::Bt709Nonlinear => Self::BT709_NONLINEAR,
            Self::Bt2020Linear => Self::BT2020_LINEAR,
            Self::Hdr10St2084 => Self::HDR10_ST2084,
            Self::Hdr10Hlg => Self::HDR10_HLG,
            Self::PassThrough => Self::PASS_THROUGH,
            Self::Other(raw) => raw,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HdrMetadata {
    pub red: [u16; 2],
    pub green: [u16; 2],
    pub blue: [u16; 2],
    pub white: [u16; 2],
    pub max_luminance: u32,
    pub min_luminance: u32,
    pub max_cll: u16,
    pub max_fall: u16,
}

impl HdrMetadata {
    pub const CHROMATICITY_UNITS: f32 = 50_000.0;
    pub const LUMINANCE_UNITS: f32 = 10_000.0;

    pub fn chromaticity(value: f32) -> u16 {
        quantise(value, Self::CHROMATICITY_UNITS, u16::MAX.into())
            .try_into()
            .unwrap_or(u16::MAX)
    }

    pub fn luminance(nits: f32) -> u32 {
        quantise(nits, Self::LUMINANCE_UNITS, u32::MAX.into())
            .try_into()
            .unwrap_or(u32::MAX)
    }

    pub fn light_level(nits: f32) -> u16 {
        quantise(nits, 1.0, u16::MAX.into())
            .try_into()
            .unwrap_or(u16::MAX)
    }
}

fn quantise(value: f32, units: f32, max: u64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }

    let scaled = (f64::from(value) * f64::from(units)).round();

    #[allow(clippy::cast_precision_loss)]
    let limit = max as f64;

    if scaled >= limit {
        max
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole = scaled as u64;
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_colour_spaces_round_trip_through_their_vulkan_value() {
        let spaces = [
            SurfaceColor::SrgbNonlinear,
            SurfaceColor::DisplayP3Nonlinear,
            SurfaceColor::ExtendedSrgbLinear,
            SurfaceColor::DisplayP3Linear,
            SurfaceColor::Bt709Linear,
            SurfaceColor::Bt709Nonlinear,
            SurfaceColor::Bt2020Linear,
            SurfaceColor::Hdr10St2084,
            SurfaceColor::Hdr10Hlg,
            SurfaceColor::PassThrough,
            SurfaceColor::Other(1_000_213_000),
        ];

        for space in spaces {
            assert_eq!(SurfaceColor::from_vulkan(space.to_vulkan()), space);
        }

        assert_eq!(
            SurfaceColor::from_vulkan(1_000_104_008),
            SurfaceColor::Hdr10St2084
        );
    }

    #[test]
    fn metadata_values_are_quantised_and_clamped() {
        assert_eq!(HdrMetadata::chromaticity(0.708), 35_400);
        assert_eq!(HdrMetadata::chromaticity(0.3127), 15_635);
        assert_eq!(HdrMetadata::chromaticity(-1.0), 0);
        assert_eq!(HdrMetadata::chromaticity(f32::NAN), 0);
        assert_eq!(HdrMetadata::chromaticity(5.0), u16::MAX);
        assert_eq!(HdrMetadata::luminance(1000.0), 10_000_000);
        assert_eq!(HdrMetadata::luminance(0.005), 50);
        assert_eq!(HdrMetadata::light_level(1e9), u16::MAX);
        assert_eq!(HdrMetadata::light_level(400.4), 400);
    }
}
