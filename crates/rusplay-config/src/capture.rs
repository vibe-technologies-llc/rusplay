use std::{ops::RangeInclusive, path::PathBuf};

use rusplay_core::Resolution;
use serde::{Deserialize, Serialize};

use crate::ConfigError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorMode {
    Hidden,
    Embedded,
    #[default]
    Metadata,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    #[default]
    Monitor,
    Window,
    Any,
    Virtual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InitialDisplay {
    #[default]
    First,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct CaptureConfig {
    pub source: SourceKind,
    pub window: Option<String>,
    pub multiple_displays: bool,
    pub initial_display: InitialDisplay,
    pub cursor: CursorMode,
    pub prefer_dmabuf: bool,
    pub dmabuf_gpu_fence_wait: bool,
    pub dmabuf_fence_timeout_ms: u32,
    pub persist_session: bool,
    pub restore_token: Option<String>,
    pub restore_token_file: Option<PathBuf>,
    pub virtual_max_resolution: Resolution,
    pub virtual_max_refresh_hz: u32,
    pub virtual_min_resolution: Resolution,
    pub virtual_resize_min_interval_ms: u32,
    pub virtual_first_frame_timeout_ms: u32,
    pub game: GameCaptureConfig,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            source: SourceKind::default(),
            window: None,
            multiple_displays: true,
            initial_display: InitialDisplay::default(),
            cursor: CursorMode::default(),
            prefer_dmabuf: true,
            dmabuf_gpu_fence_wait: true,
            dmabuf_fence_timeout_ms: 100,
            persist_session: true,
            restore_token: None,
            restore_token_file: None,
            virtual_max_resolution: Resolution::new(7680, 4320),
            virtual_max_refresh_hz: 240,
            virtual_min_resolution: Resolution::new(200, 200),
            virtual_resize_min_interval_ms: 250,
            virtual_first_frame_timeout_ms: 500,
            game: GameCaptureConfig::default(),
        }
    }
}

impl CaptureConfig {
    pub const MAX_VIRTUAL_REFRESH_HZ: u32 = 1000;
    pub const VIRTUAL_RESIZE_INTERVAL_RANGE_MS: RangeInclusive<u32> = 10..=60_000;
    pub const MAX_VIRTUAL_FIRST_FRAME_TIMEOUT_MS: u32 = 10_000;

    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if self
            .window
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Err(ConfigError::EmptyCaptureWindow);
        }

        if self.virtual_max_resolution.pixel_count() == 0 {
            return Err(ConfigError::EmptyVirtualMaxResolution {
                width: self.virtual_max_resolution.width,
                height: self.virtual_max_resolution.height,
            });
        }

        if !(1..=Self::MAX_VIRTUAL_REFRESH_HZ).contains(&self.virtual_max_refresh_hz) {
            return Err(ConfigError::VirtualMaxRefreshOutOfRange(
                self.virtual_max_refresh_hz,
            ));
        }

        if self.virtual_min_resolution.pixel_count() == 0
            || self.virtual_min_resolution.width > self.virtual_max_resolution.width
            || self.virtual_min_resolution.height > self.virtual_max_resolution.height
        {
            return Err(ConfigError::VirtualMinResolutionOutOfRange {
                width: self.virtual_min_resolution.width,
                height: self.virtual_min_resolution.height,
            });
        }

        if !Self::VIRTUAL_RESIZE_INTERVAL_RANGE_MS.contains(&self.virtual_resize_min_interval_ms) {
            return Err(ConfigError::VirtualResizeIntervalOutOfRange(
                self.virtual_resize_min_interval_ms,
            ));
        }

        if self.virtual_first_frame_timeout_ms > Self::MAX_VIRTUAL_FIRST_FRAME_TIMEOUT_MS {
            return Err(ConfigError::VirtualFirstFrameTimeoutOutOfRange(
                self.virtual_first_frame_timeout_ms,
            ));
        }

        match &self.restore_token_file {
            Some(path) if path.as_os_str().is_empty() => Err(ConfigError::EmptyRestoreTokenFile),
            _ => self.game.validate(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PassThroughColor {
    #[default]
    Wine,
    Refuse,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GameCaptureConfig {
    pub enabled: bool,
    pub socket: Option<PathBuf>,
    pub idle_ms: u32,
    pub pass_through: PassThroughColor,
    pub fullscreen_only: bool,
}

impl Default for GameCaptureConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            socket: None,
            idle_ms: 500,
            pass_through: PassThroughColor::default(),
            fullscreen_only: true,
        }
    }
}

impl GameCaptureConfig {
    pub const IDLE_RANGE_MS: RangeInclusive<u32> = 50..=10_000;

    fn validate(&self) -> Result<(), ConfigError> {
        if !Self::IDLE_RANGE_MS.contains(&self.idle_ms) {
            return Err(ConfigError::GameIdleOutOfRange(self.idle_ms));
        }

        match &self.socket {
            Some(path) if matches!(path.as_os_str().as_encoded_bytes(), b"" | b"@") => {
                Err(ConfigError::EmptyGameSocket)
            }

            _ => Ok(()),
        }
    }
}
