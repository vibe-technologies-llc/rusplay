use rusplay_client::StreamDescription;
use rusplay_config::Config;
use rusplay_core::Resolution;
use thiserror::Error;

pub const NATIVE_LABEL: &str = "Native";
const RESOLUTION_SEPARATORS: [char; 3] = ['x', 'X', '×'];

pub const RESOLUTION_PRESETS: [Resolution; 4] = [
    Resolution::new(3840, 2160),
    Resolution::new(2560, 1440),
    Resolution::new(1920, 1080),
    Resolution::new(1280, 720),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ResolutionTextError {
    #[error("expected WIDTHxHEIGHT")]
    NotAResolution,
    #[error("each side must be at most {max} pixels")]
    TooLarge { max: u32 },
}

pub fn parse_resolution(text: &str) -> Result<Resolution, ResolutionTextError> {
    let (width, height) = text
        .split_once(RESOLUTION_SEPARATORS)
        .ok_or(ResolutionTextError::NotAResolution)?;
    let side = |text: &str| {
        text.trim()
            .parse::<u32>()
            .ok()
            .filter(|side| *side > 0)
            .ok_or(ResolutionTextError::NotAResolution)
    };

    let resolution = Resolution::new(side(width)?, side(height)?);
    let max = StreamDescription::MAX_DIMENSION;

    if resolution.width > max || resolution.height > max {
        return Err(ResolutionTextError::TooLarge { max });
    }

    Ok(resolution)
}

pub fn resolution_input_text(resolution: Resolution) -> String {
    format!("{}×{}", resolution.width, resolution.height)
}

pub fn preset_label(preset: Resolution) -> String {
    format!("{}p", preset.height)
}

pub fn resolution_summary(requested: Option<Resolution>) -> String {
    match ResolutionChoice::of(requested) {
        ResolutionChoice::Native => NATIVE_LABEL.to_owned(),
        ResolutionChoice::Preset(preset) => preset_label(preset),
        ResolutionChoice::Custom(resolution) => resolution_input_text(resolution),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolutionChoice {
    Native,
    Preset(Resolution),
    Custom(Resolution),
}

impl ResolutionChoice {
    pub fn of(requested: Option<Resolution>) -> Self {
        match requested {
            None => Self::Native,

            Some(resolution) if RESOLUTION_PRESETS.contains(&resolution) => {
                Self::Preset(resolution)
            }

            Some(resolution) => Self::Custom(resolution),
        }
    }

    pub const fn custom(self) -> Option<Resolution> {
        match self {
            Self::Custom(resolution) => Some(resolution),
            Self::Native | Self::Preset(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running {
    pub preferred_kbps: u32,
    pub resolution: Option<Resolution>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamResolution(pub Option<Resolution>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveChanges {
    pub preferred_kbps: Option<u32>,
    pub resolution: Option<StreamResolution>,
    pub deferred: bool,
}

pub fn live_changes(previous: &Config, saved: &Config, running: Running) -> LiveChanges {
    let wanted_kbps = saved.video.bitrate_kbps;
    let wanted_resolution = saved.video.resolution;
    let mut unchanged_live = previous.clone();

    unchanged_live.video.bitrate_kbps = wanted_kbps;
    unchanged_live.video.resolution = wanted_resolution;

    LiveChanges {
        preferred_kbps: (wanted_kbps != previous.video.bitrate_kbps
            && wanted_kbps != running.preferred_kbps)
            .then_some(wanted_kbps),
        resolution: (wanted_resolution != previous.video.resolution
            && wanted_resolution != running.resolution)
            .then_some(StreamResolution(wanted_resolution)),
        deferred: unchanged_live != *saved,
    }
}

impl LiveChanges {
    pub fn notice(&self) -> Option<String> {
        let applied = match (self.preferred_kbps, self.resolution) {
            (Some(_), Some(_)) => Some("Preferred bitrate and resolution"),
            (Some(_), None) => Some("Preferred bitrate"),
            (None, Some(_)) => Some("Resolution"),
            (None, None) => None,
        };

        match (applied, self.deferred) {
            (Some(applied), true) => Some(format!(
                "{applied} applied now; other changes apply on the next connect"
            )),
            (Some(applied), false) => Some(format!("{applied} applied now")),
            (None, true) => Some("Saved; the changes apply on the next connect".to_owned()),
            (None, false) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UHD: Resolution = Resolution::new(3840, 2160);

    fn running() -> Running {
        Running {
            preferred_kbps: Config::default().video.bitrate_kbps,
            resolution: None,
        }
    }

    #[test]
    fn a_saved_bitrate_and_resolution_apply_now_and_nothing_else_is_owed() {
        let previous = Config::default();
        let mut saved = previous.clone();

        saved.video.bitrate_kbps = 50_000;
        saved.video.resolution = Some(UHD);

        let changes = live_changes(&previous, &saved, running());

        assert_eq!(changes.preferred_kbps, Some(50_000));
        assert_eq!(changes.resolution, Some(StreamResolution(Some(UHD))));
        assert!(!changes.deferred);
        assert_eq!(
            changes.notice().as_deref(),
            Some("Preferred bitrate and resolution applied now")
        );
    }

    #[test]
    fn other_changes_are_named_as_waiting_for_the_next_connect() {
        let previous = Config::default();
        let mut with_bitrate = previous.clone();
        let mut only_other = previous.clone();

        with_bitrate.video.bitrate_kbps = 50_000;
        with_bitrate.input.hotkeys = !previous.input.hotkeys;
        only_other.input.hotkeys = !previous.input.hotkeys;

        let both = live_changes(&previous, &with_bitrate, running());
        let deferred = live_changes(&previous, &only_other, running());

        assert_eq!(
            both.notice().as_deref(),
            Some("Preferred bitrate applied now; other changes apply on the next connect")
        );
        assert_eq!(deferred.preferred_kbps, None);
        assert_eq!(deferred.resolution, None);
        assert_eq!(
            deferred.notice().as_deref(),
            Some("Saved; the changes apply on the next connect")
        );
    }

    #[test]
    fn a_value_already_in_force_or_left_unchanged_in_the_file_is_not_pushed() {
        let previous = Config::default();
        let mut saved = previous.clone();

        saved.video.bitrate_kbps = 50_000;
        saved.video.resolution = Some(UHD);

        let in_force = live_changes(
            &previous,
            &saved,
            Running {
                preferred_kbps: 50_000,
                resolution: Some(UHD),
            },
        );
        let set_live = live_changes(
            &previous,
            &previous,
            Running {
                preferred_kbps: 20_000,
                resolution: Some(UHD),
            },
        );

        assert_eq!(in_force, LiveChanges::default());
        assert_eq!(set_live, LiveChanges::default());
        assert_eq!(in_force.notice(), None);
    }

    #[test]
    fn clearing_the_resolution_asks_for_the_hosts_own_size() {
        let mut previous = Config::default();

        previous.video.resolution = Some(UHD);

        let saved = Config::default();
        let changes = live_changes(
            &previous,
            &saved,
            Running {
                resolution: Some(UHD),
                ..running()
            },
        );

        assert_eq!(changes.resolution, Some(StreamResolution(None)));
        assert_eq!(changes.notice().as_deref(), Some("Resolution applied now"));
    }

    #[test]
    fn a_typed_resolution_is_two_positive_sides_within_the_protocol() {
        assert_eq!(
            parse_resolution("3440x1440"),
            Ok(Resolution::new(3440, 1440))
        );
        assert_eq!(
            parse_resolution(" 1920 X 1080 "),
            Ok(Resolution::new(1920, 1080))
        );
        assert_eq!(
            parse_resolution(&resolution_input_text(Resolution::new(2560, 1440))),
            Ok(Resolution::new(2560, 1440))
        );
        assert_eq!(
            parse_resolution("1920"),
            Err(ResolutionTextError::NotAResolution)
        );
        assert_eq!(
            parse_resolution("0x1080"),
            Err(ResolutionTextError::NotAResolution)
        );
        assert_eq!(
            parse_resolution("wide x 1"),
            Err(ResolutionTextError::NotAResolution)
        );
        assert_eq!(
            parse_resolution("20000x1080"),
            Err(ResolutionTextError::TooLarge {
                max: StreamDescription::MAX_DIMENSION
            })
        );
    }

    #[test]
    fn a_request_is_native_a_preset_or_custom() {
        assert_eq!(ResolutionChoice::of(None), ResolutionChoice::Native);
        assert_eq!(
            ResolutionChoice::of(Some(UHD)),
            ResolutionChoice::Preset(UHD)
        );
        assert_eq!(
            ResolutionChoice::of(Some(Resolution::new(3440, 1440))).custom(),
            Some(Resolution::new(3440, 1440))
        );
        assert_eq!(ResolutionChoice::of(Some(UHD)).custom(), None);
    }

    #[test]
    fn presets_read_as_their_height_and_a_custom_size_in_full() {
        let labels: Vec<String> = RESOLUTION_PRESETS.into_iter().map(preset_label).collect();

        assert_eq!(labels, ["2160p", "1440p", "1080p", "720p"]);
        assert_eq!(resolution_summary(None), "Native");
        assert_eq!(resolution_summary(Some(UHD)), "2160p");
        assert_eq!(
            resolution_summary(Some(Resolution::new(3440, 1440))),
            "3440×1440"
        );
    }
}
