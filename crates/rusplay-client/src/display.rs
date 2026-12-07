#[cfg(any(windows, test))]
mod advanced;
#[cfg(windows)]
mod dxgi;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod wire;

use rusplay_config::DisplayTargetConfig;
use rusplay_core::{ColorPrimaries, HdrLevels, Luminance, TransferFunction};
use rusplay_scale::ColorVolume;

use crate::ClientError;
#[cfg(all(feature = "window", windows))]
pub(crate) use crate::display::dxgi::window_display;
#[cfg(all(feature = "window", target_os = "linux"))]
pub(crate) use crate::display::wayland::{MANAGER_VERSIONS, apply_information};
#[cfg(target_os = "linux")]
pub use crate::display::wayland::{OutputDisplay, query_display, query_outputs, query_target};
#[cfg(target_os = "linux")]
pub(crate) use crate::display::wire::{
    luminances_from_wire, primaries_from_chromaticity, primaries_from_named,
    target_luminance_from_wire, transfer_from_named, transfer_from_power,
};

#[cfg(target_os = "linux")]
pub fn current_display() -> Option<DisplayImage> {
    query_display(None).ok()
}

#[cfg(windows)]
pub fn current_display() -> Option<DisplayImage> {
    dxgi::primary_display()
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn current_display() -> Option<DisplayImage> {
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Luminances {
    pub min_nits: f64,
    pub max_nits: f64,
    pub reference_nits: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LuminanceRange {
    pub min_nits: f64,
    pub max_nits: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DisplayImage {
    pub primaries: Option<ColorPrimaries>,
    pub target_primaries: Option<ColorPrimaries>,
    pub transfer: Option<TransferFunction>,
    pub luminances: Option<Luminances>,
    pub target_luminance: Option<LuminanceRange>,
}

pub fn resolve_target(
    image: &DisplayImage,
    overrides: &DisplayTargetConfig,
) -> Result<ColorVolume, ClientError> {
    let transfer = overrides
        .transfer
        .or(image.transfer)
        .unwrap_or(TransferFunction::Srgb);
    let primaries = overrides
        .primaries
        .or(image.target_primaries)
        .or(image.primaries)
        .unwrap_or(ColorPrimaries::Bt709);
    let reference_white_nits = overrides
        .reference_white_nits
        .map(f64::from)
        .or(image.luminances.map(|levels| levels.reference_nits))
        .unwrap_or(ColorVolume::SDR_REFERENCE_WHITE_NITS);

    let peak_nits = overrides
        .peak_nits
        .map(f64::from)
        .or(image.target_luminance.map(|range| range.max_nits))
        .or(image.luminances.map(|levels| levels.max_nits))
        .unwrap_or_else(|| default_peak_nits(transfer, reference_white_nits));
    let black_nits = overrides
        .black_nits
        .map(Luminance::nits)
        .or(image.target_luminance.map(|range| range.min_nits))
        .or(image.luminances.map(|levels| levels.min_nits))
        .unwrap_or(0.0);

    if black_nits >= peak_nits {
        return Err(ClientError::TargetBlackNotBelowPeak {
            black_nits,
            peak_nits,
        });
    }

    Ok(ColorVolume {
        primaries,
        transfer,
        reference_white_nits,
        peak_nits,
        black_nits,
    })
}

fn default_peak_nits(transfer: TransferFunction, reference_white_nits: f64) -> f64 {
    if transfer.is_hdr() {
        f64::from(HdrLevels::default().peak_nits)
    } else {
        reference_white_nits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr_display() -> DisplayImage {
        DisplayImage {
            primaries: Some(ColorPrimaries::Bt2020),
            target_primaries: Some(ColorPrimaries::DisplayP3),
            transfer: Some(TransferFunction::Pq),
            luminances: Some(Luminances {
                min_nits: 0.0,
                max_nits: 10_000.0,
                reference_nits: 203.0,
            }),
            target_luminance: Some(LuminanceRange {
                min_nits: 0.0005,
                max_nits: 1000.0,
            }),
        }
    }

    fn sdr_display() -> DisplayImage {
        DisplayImage {
            primaries: Some(ColorPrimaries::Bt709),
            target_primaries: Some(ColorPrimaries::Bt709),
            transfer: Some(TransferFunction::Gamma22),
            luminances: Some(Luminances {
                min_nits: 0.2,
                max_nits: 250.0,
                reference_nits: 80.0,
            }),
            target_luminance: None,
        }
    }

    #[test]
    fn nothing_reported_and_nothing_overridden_is_the_srgb_display() {
        let target = resolve_target(&DisplayImage::default(), &DisplayTargetConfig::default());

        assert_eq!(target.unwrap(), ColorVolume::srgb_display());
    }

    #[test]
    fn an_hdr_output_resolves_to_its_target_volume() {
        let target = resolve_target(&hdr_display(), &DisplayTargetConfig::default()).unwrap();

        assert_eq!(target.primaries, ColorPrimaries::DisplayP3);
        assert_eq!(target.transfer, TransferFunction::Pq);
        assert!((target.peak_nits - 1000.0).abs() < f64::EPSILON);
        assert!((target.black_nits - 0.0005).abs() < 1e-12);
        assert!((target.reference_white_nits - 203.0).abs() < f64::EPSILON);
        assert!(target.is_hdr());
    }

    #[test]
    fn an_sdr_output_keeps_its_reported_white_and_gamma() {
        let target = resolve_target(&sdr_display(), &DisplayTargetConfig::default()).unwrap();

        assert_eq!(target.transfer, TransferFunction::Gamma22);
        assert!((target.reference_white_nits - 80.0).abs() < f64::EPSILON);
        assert!((target.peak_nits - 250.0).abs() < f64::EPSILON);
        assert!((target.black_nits - 0.2).abs() < 1e-12);
        assert!(!target.is_hdr());
    }

    #[test]
    fn overrides_win_field_by_field() {
        let overrides = DisplayTargetConfig {
            primaries: Some(ColorPrimaries::Bt2020),
            reference_white_nits: Some(160),
            peak_nits: Some(600),
            ..DisplayTargetConfig::default()
        };

        let target = resolve_target(&hdr_display(), &overrides).unwrap();

        assert_eq!(target.primaries, ColorPrimaries::Bt2020);
        assert_eq!(target.transfer, TransferFunction::Pq);
        assert!((target.reference_white_nits - 160.0).abs() < f64::EPSILON);
        assert!((target.peak_nits - 600.0).abs() < f64::EPSILON);
        assert!((target.black_nits - 0.0005).abs() < 1e-12);
    }

    #[test]
    fn overrides_alone_describe_a_display_that_reports_nothing() {
        let overrides = DisplayTargetConfig {
            primaries: Some(ColorPrimaries::DisplayP3),
            transfer: Some(TransferFunction::Pq),
            peak_nits: Some(800),
            black_nits: Some(Luminance::from_nits(0.01).unwrap()),
            ..DisplayTargetConfig::default()
        };

        let target = resolve_target(&DisplayImage::default(), &overrides).unwrap();

        assert_eq!(target.primaries, ColorPrimaries::DisplayP3);
        assert!(target.is_hdr());
        assert!((target.peak_nits - 800.0).abs() < f64::EPSILON);
        assert!((target.black_nits - 0.01).abs() < 1e-12);
        assert!((target.reference_white_nits - 203.0).abs() < f64::EPSILON);
    }

    #[test]
    fn an_hdr_transfer_override_without_levels_assumes_the_default_peak() {
        let overrides = DisplayTargetConfig {
            transfer: Some(TransferFunction::Hlg),
            ..DisplayTargetConfig::default()
        };

        let target = resolve_target(&DisplayImage::default(), &overrides).unwrap();

        assert!((target.peak_nits - f64::from(HdrLevels::default().peak_nits)).abs() < 1e-9);
    }

    #[test]
    fn the_primary_volume_is_used_when_no_target_volume_is_reported() {
        let image = DisplayImage {
            target_primaries: None,
            ..hdr_display()
        };

        let target = resolve_target(&image, &DisplayTargetConfig::default()).unwrap();

        assert_eq!(target.primaries, ColorPrimaries::Bt2020);
    }

    #[test]
    fn a_black_level_at_or_above_the_peak_is_an_error() {
        let overrides = DisplayTargetConfig {
            peak_nits: Some(1),
            ..DisplayTargetConfig::default()
        };
        let image = DisplayImage {
            target_luminance: Some(LuminanceRange {
                min_nits: 2.0,
                max_nits: 100.0,
            }),
            ..hdr_display()
        };

        assert!(matches!(
            resolve_target(&image, &overrides),
            Err(ClientError::TargetBlackNotBelowPeak { .. })
        ));
    }
}
