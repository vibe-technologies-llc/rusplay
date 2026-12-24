use std::ops::RangeInclusive;

use rusplay_core::{ChromaSiting, ScaleFilter};
use serde::{Deserialize, Serialize};

use crate::ConfigError;

const ANTIRINGING_RANGE: RangeInclusive<f32> = 0.0..=1.0;
const SIGMOID_CENTER_RANGE: RangeInclusive<f32> = 0.0..=1.0;
const SIGMOID_SLOPE_RANGE: RangeInclusive<f32> = 1.0..=20.0;
const DEBAND_ITERATIONS_RANGE: RangeInclusive<u32> = 1..=4;
const DEBAND_RADIUS_RANGE: RangeInclusive<u32> = 1..=64;
const DEBAND_THRESHOLD_RANGE: RangeInclusive<f32> = 0.0..=16.0;
const DEBAND_LIMIT_RANGE: RangeInclusive<f32> = 0.0..=16.0;
const SDR_ANTIRINGING: f32 = 0.0;
const HDR_ANTIRINGING: f32 = 1.0;
pub(crate) const LEGACY_DEBAND_THRESHOLD: f32 = 3.0;
pub(crate) const LEGACY_CHROMA_FILTER: ScaleFilter = ScaleFilter::Lanczos3;
pub(crate) const LEGACY_ANTIRINGING: f32 = 0.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScalingConfig {
    pub chroma_siting: ChromaSiting,
    pub downscale: DownscaleConfig,
    pub upscale: UpscaleConfig,
    pub deband: DebandConfig,
}

impl ScalingConfig {
    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if let Some(strength) = self.upscale.antiringing
            && !ANTIRINGING_RANGE.contains(&strength)
        {
            return Err(ConfigError::AntiringingOutOfRange(strength));
        }

        if !ANTIRINGING_RANGE.contains(&self.upscale.chroma_antiringing) {
            return Err(ConfigError::ChromaAntiringingOutOfRange(
                self.upscale.chroma_antiringing,
            ));
        }

        if !SIGMOID_CENTER_RANGE.contains(&self.upscale.sigmoid_center) {
            return Err(ConfigError::SigmoidCenterOutOfRange(
                self.upscale.sigmoid_center,
            ));
        }

        if !SIGMOID_SLOPE_RANGE.contains(&self.upscale.sigmoid_slope) {
            return Err(ConfigError::SigmoidSlopeOutOfRange(
                self.upscale.sigmoid_slope,
            ));
        }

        self.deband.validate()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DebandConfig {
    pub enabled: bool,
    pub iterations: u32,
    pub radius: u32,
    pub threshold: f32,
    pub chroma_threshold: f32,
    pub limit: f32,
}

impl DebandConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        if !DEBAND_ITERATIONS_RANGE.contains(&self.iterations) {
            return Err(ConfigError::DebandIterationsOutOfRange(self.iterations));
        }

        if !DEBAND_RADIUS_RANGE.contains(&self.radius) {
            return Err(ConfigError::DebandRadiusOutOfRange(self.radius));
        }

        if !DEBAND_THRESHOLD_RANGE.contains(&self.threshold) {
            return Err(ConfigError::DebandThresholdOutOfRange(self.threshold));
        }

        if !DEBAND_THRESHOLD_RANGE.contains(&self.chroma_threshold) {
            return Err(ConfigError::DebandChromaThresholdOutOfRange(
                self.chroma_threshold,
            ));
        }

        if !DEBAND_LIMIT_RANGE.contains(&self.limit) {
            return Err(ConfigError::DebandLimitOutOfRange(self.limit));
        }

        Ok(())
    }
}

impl Default for DebandConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            iterations: 2,
            radius: 16,
            threshold: 2.0,
            chroma_threshold: 2.0,
            limit: 0.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DownscaleConfig {
    pub filter: ScaleFilter,
    pub chroma_filter: ScaleFilter,
    pub linear_light: bool,
}

impl Default for DownscaleConfig {
    fn default() -> Self {
        Self {
            filter: ScaleFilter::Hermite,
            chroma_filter: ScaleFilter::Hermite,
            linear_light: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChromaUpscaleFilter {
    LumaGuided,

    #[serde(untagged)]
    Plain(ScaleFilter),
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpscaleConfig {
    pub filter: ScaleFilter,
    pub chroma_filter: ChromaUpscaleFilter,
    pub chroma_base_filter: ScaleFilter,
    pub sigmoid: bool,
    pub sigmoid_center: f32,
    pub sigmoid_slope: f32,
    pub antiringing: Option<f32>,
    pub chroma_antiringing: f32,
}

impl UpscaleConfig {
    pub const fn chroma_kernel(&self) -> ScaleFilter {
        match self.chroma_filter {
            ChromaUpscaleFilter::LumaGuided => self.chroma_base_filter,
            ChromaUpscaleFilter::Plain(filter) => filter,
        }
    }

    pub const fn guides_chroma_by_luma(&self) -> bool {
        matches!(self.chroma_filter, ChromaUpscaleFilter::LumaGuided)
    }

    pub const fn antiringing_strength(&self, hdr: bool) -> f32 {
        match self.antiringing {
            Some(strength) => strength,
            None if hdr => HDR_ANTIRINGING,
            None => SDR_ANTIRINGING,
        }
    }
}

impl Default for UpscaleConfig {
    fn default() -> Self {
        Self {
            filter: ScaleFilter::Lanczos3,
            chroma_filter: ChromaUpscaleFilter::LumaGuided,
            chroma_base_filter: ScaleFilter::Lanczos3,
            sigmoid: true,
            sigmoid_center: 0.75,
            sigmoid_slope: 6.5,
            antiringing: None,
            chroma_antiringing: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upscale(sigmoid_center: f32, sigmoid_slope: f32) -> ScalingConfig {
        ScalingConfig {
            upscale: UpscaleConfig {
                sigmoid_center,
                sigmoid_slope,
                ..UpscaleConfig::default()
            },
            ..ScalingConfig::default()
        }
    }

    #[test]
    fn sigmoid_defaults_follow_libplacebo() {
        let defaults = UpscaleConfig::default();

        assert!(defaults.sigmoid);
        assert!((defaults.sigmoid_center - 0.75).abs() < f32::EPSILON);
        assert!((defaults.sigmoid_slope - 6.5).abs() < f32::EPSILON);
    }

    #[test]
    fn chroma_siting_defaults_to_left_and_parses_kebab_case() {
        let centred: ScalingConfig = toml::from_str("chroma_siting = \"center\"").unwrap();

        assert_eq!(ScalingConfig::default().chroma_siting, ChromaSiting::Left);
        assert_eq!(centred.chroma_siting, ChromaSiting::Center);
        assert!(toml::from_str::<ScalingConfig>("chroma_siting = \"top\"").is_err());
    }

    #[test]
    fn every_filter_is_accepted_for_upscale_chroma() {
        for kernel in [ScaleFilter::EwaLanczosSharp, ScaleFilter::Mitchell] {
            let config = ScalingConfig {
                upscale: UpscaleConfig {
                    chroma_filter: ChromaUpscaleFilter::Plain(kernel),
                    ..UpscaleConfig::default()
                },
                ..ScalingConfig::default()
            };

            assert!(config.validate().is_ok());
            assert_eq!(config.upscale.chroma_kernel(), kernel);
            assert!(!config.upscale.guides_chroma_by_luma());
        }
    }

    #[test]
    fn luma_guided_chroma_is_the_default_over_a_base_filter() {
        let parse = |text: &str| toml::from_str::<ScalingConfig>(text);

        let guided = parse(
            "[upscale]\nchroma_filter = \"luma-guided\"\nchroma_base_filter = \"ewa-lanczos\"",
        )
        .unwrap();
        let plain = parse("[upscale]\nchroma_filter = \"ewa-lanczos\"").unwrap();
        let written = toml::to_string(&ScalingConfig::default()).unwrap();

        assert_eq!(guided.upscale.chroma_kernel(), ScaleFilter::EwaLanczos);
        assert!(guided.upscale.guides_chroma_by_luma());
        assert_eq!(
            plain.upscale.chroma_filter,
            ChromaUpscaleFilter::Plain(ScaleFilter::EwaLanczos)
        );
        assert!(written.contains("chroma_filter = \"luma-guided\""));
        assert_eq!(parse(&written).unwrap(), ScalingConfig::default());
        assert!(parse("[upscale]\nchroma_filter = \"cubic\"").is_err());
        assert!(parse("[upscale]\nchroma_base_filter = \"luma-guided\"").is_err());
    }

    #[test]
    fn chroma_antiringing_is_validated_and_parsed() {
        let parsed: ScalingConfig = toml::from_str(
            "[upscale]\nchroma_filter = \"ewa-lanczos-sharp\"\nchroma_antiringing = 0.6",
        )
        .unwrap();
        let excessive = ScalingConfig {
            upscale: UpscaleConfig {
                chroma_antiringing: 1.5,
                ..UpscaleConfig::default()
            },
            ..ScalingConfig::default()
        };

        assert!(UpscaleConfig::default().chroma_antiringing.abs() < f32::EPSILON);
        assert_eq!(parsed.upscale.chroma_kernel(), ScaleFilter::EwaLanczosSharp);
        assert!((parsed.upscale.chroma_antiringing - 0.6).abs() < f32::EPSILON);
        assert!(parsed.validate().is_ok());
        assert!(matches!(
            excessive.validate(),
            Err(ConfigError::ChromaAntiringingOutOfRange(strength)) if (strength - 1.5).abs() < f32::EPSILON
        ));
    }

    #[test]
    fn unset_antiringing_is_full_for_hdr_alone_and_a_set_one_wins() {
        let upscale = |text: &str| toml::from_str::<ScalingConfig>(text).unwrap().upscale;
        let strengths = |upscale: UpscaleConfig| {
            [false, true].map(|hdr| upscale.antiringing_strength(hdr).to_bits())
        };

        let unset = upscale("");
        let off = upscale("[upscale]\nantiringing = 0.0");
        let partial = upscale("[upscale]\nantiringing = 0.4");

        assert_eq!(unset.antiringing, None);
        assert_eq!(strengths(unset), [0.0_f32, 1.0].map(f32::to_bits));
        assert_eq!(strengths(off), [0.0_f32, 0.0].map(f32::to_bits));
        assert_eq!(strengths(partial), [0.4_f32, 0.4].map(f32::to_bits));
    }

    #[test]
    fn a_set_antiringing_is_validated() {
        let set = |strength: f32| ScalingConfig {
            upscale: UpscaleConfig {
                antiringing: Some(strength),
                ..UpscaleConfig::default()
            },
            ..ScalingConfig::default()
        };

        assert!(set(1.0).validate().is_ok());
        assert!(matches!(
            set(1.5).validate(),
            Err(ConfigError::AntiringingOutOfRange(strength)) if (strength - 1.5).abs() < f32::EPSILON
        ));
    }

    #[test]
    fn deband_defaults_on_and_parses() {
        let parsed: ScalingConfig = toml::from_str(
            "[deband]\nenabled = false\niterations = 3\nradius = 24\nthreshold = 4.5\nchroma_threshold = 0.0\nlimit = 1.5",
        )
        .unwrap();
        let defaults = DebandConfig::default();

        assert!(defaults.enabled);
        assert_eq!((defaults.iterations, defaults.radius), (2, 16));
        assert!((defaults.threshold - 2.0).abs() < f32::EPSILON);
        assert!((defaults.chroma_threshold - 2.0).abs() < f32::EPSILON);
        assert!((defaults.limit - 0.5).abs() < f32::EPSILON);
        assert!((parsed.deband.limit - 1.5).abs() < f32::EPSILON);
        assert!(!parsed.deband.enabled);
        assert_eq!((parsed.deband.iterations, parsed.deband.radius), (3, 24));
        assert!((parsed.deband.threshold - 4.5).abs() < f32::EPSILON);
        assert!(parsed.deband.chroma_threshold.abs() < f32::EPSILON);
        assert!(parsed.validate().is_ok());
        assert!(toml::from_str::<ScalingConfig>("[deband]\nstrength = 1.0").is_err());
    }

    #[test]
    fn deband_ranges_are_validated() {
        let deband = |deband: DebandConfig| ScalingConfig {
            deband,
            ..ScalingConfig::default()
        };
        let base = DebandConfig::default();

        assert!(matches!(
            deband(DebandConfig {
                iterations: 5,
                ..base
            })
            .validate(),
            Err(ConfigError::DebandIterationsOutOfRange(5))
        ));
        assert!(matches!(
            deband(DebandConfig { radius: 0, ..base }).validate(),
            Err(ConfigError::DebandRadiusOutOfRange(0))
        ));
        assert!(matches!(
            deband(DebandConfig {
                threshold: 16.5,
                ..base
            })
            .validate(),
            Err(ConfigError::DebandThresholdOutOfRange(_))
        ));
        assert!(matches!(
            deband(DebandConfig {
                chroma_threshold: -0.5,
                ..base
            })
            .validate(),
            Err(ConfigError::DebandChromaThresholdOutOfRange(_))
        ));
        assert!(matches!(
            deband(DebandConfig {
                limit: 16.5,
                ..base
            })
            .validate(),
            Err(ConfigError::DebandLimitOutOfRange(_))
        ));
    }

    #[test]
    fn sigmoid_parameters_are_validated() {
        assert!(upscale(0.0, 1.0).validate().is_ok());
        assert!(upscale(1.0, 20.0).validate().is_ok());
        assert!(matches!(
            upscale(1.25, 6.5).validate(),
            Err(ConfigError::SigmoidCenterOutOfRange(center)) if (center - 1.25).abs() < f32::EPSILON
        ));
        assert!(matches!(
            upscale(0.75, 0.5).validate(),
            Err(ConfigError::SigmoidSlopeOutOfRange(slope)) if (slope - 0.5).abs() < f32::EPSILON
        ));
    }
}
