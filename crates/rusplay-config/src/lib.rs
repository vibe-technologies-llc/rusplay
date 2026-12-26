mod adapter;
mod audio;
mod capture;
mod choice;
mod color;
mod decoder;
mod device;
mod error;
mod input;
mod migrate;
mod network;
mod paths;
mod peers;
mod profile;
mod scaling;
mod video;

use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

pub use crate::{
    adapter::MediaFoundationAdapter,
    audio::{AudioConfig, FlacConfig, MicrophoneConfig, OpusConfig, OpusFrameDuration},
    capture::{
        CaptureConfig, CursorMode, GameCaptureConfig, InitialDisplay, PassThroughColor, SourceKind,
    },
    choice::{
        ChromaChoice, CodecChoice, DepthChoice, EightBitSourceDepth, FrameRateChoice,
        PixelFormatChoice, StreamColorMode, UNDETECTED_FRAME_RATE, UNNEGOTIATED_CODEC,
        UNNEGOTIATED_PIXEL_FORMAT, format_preference,
    },
    color::{
        ColorConfig, ColorMethod, ColorProcessingConfig, DisplayOutputConfig, DisplayTargetConfig,
        DitherMode, GamutMappingConfig, OutputColorSpace, OutputFormat, ToneMappingConfig,
    },
    decoder::{
        AutoDecoderConfig, MediaFoundationDecoderConfig, NvdecDecoderConfig, SoftwareDecoderConfig,
        VaapiDecoderConfig, VideoDecoderConfig,
    },
    device::{DEVICE_NAME_MAX_BYTES, DeviceName},
    error::ConfigError,
    input::{
        ChordModifiers, ClipboardDirection, GamepadPersonality, HotkeyKey, InputConfig,
        PointerMode, ReleaseChord,
    },
    network::{LossRecovery, NetworkConfig},
    paths::{ConfigEnvironment, ConfigRole, DirectoryConvention},
    peers::PeersConfig,
    profile::HostProfile,
    scaling::{ChromaUpscaleFilter, DebandConfig, DownscaleConfig, ScalingConfig, UpscaleConfig},
    video::{
        AutoEncoderConfig, EncoderParams, LEGACY_DEFAULT_RENDER_NODE, MediaFoundationConfig,
        NvencConfig, NvencPreset, NvencTuning, PresentMode, PresentPacing, RateControl,
        SoftwarePreset, SvtAv1Config, SvtAv1LogLevel, VaapiConfig, VideoConfig, VideoEncoderConfig,
        X264Config, X264Tune, X265Config, X265Tune,
    },
};

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub video: VideoConfig,
    pub audio: AudioConfig,
    pub network: NetworkConfig,
    pub peers: PeersConfig,
    pub input: InputConfig,
    pub capture: CaptureConfig,
    pub scaling: ScalingConfig,
    pub color: ColorConfig,
}

pub const CONFIG_VERSION: i64 = 6;
const FIRST_CONFIG_VERSION: i64 = 1;
const AUTO_DEFAULTS_VERSION: i64 = 2;
const BOUNDED_DEBAND_VERSION: i64 = 3;
const FAST_INPUT_REPAIR_VERSION: i64 = 4;
const GUIDED_CHROMA_VERSION: i64 = 5;
const AUTOMATIC_ANTIRINGING_VERSION: i64 = 6;
const VERSION_KEY: &str = "version";

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;

        let config = Self::parse(&text, path)?;

        config.validate()?;
        Ok(config)
    }

    fn parse(text: &str, path: &Path) -> Result<Self, ConfigError> {
        let parse_error = |source| ConfigError::Parse {
            path: path.to_owned(),
            source: Box::new(source),
        };

        let mut table: toml::Table = toml::from_str(text).map_err(parse_error)?;

        let version = match table.remove(VERSION_KEY) {
            None => FIRST_CONFIG_VERSION,
            Some(toml::Value::Integer(version)) => version,

            Some(_) => {
                return Err(ConfigError::VersionNotInteger {
                    path: path.to_owned(),
                });
            }
        };

        if !(FIRST_CONFIG_VERSION..=CONFIG_VERSION).contains(&version) {
            return Err(ConfigError::VersionUnsupported {
                path: path.to_owned(),
                version,
            });
        }

        if version < FAST_INPUT_REPAIR_VERSION {
            migrate::drop_retired_keys(&mut table);
        }

        let mut config: Self = table.try_into().map_err(parse_error)?;

        if version < AUTO_DEFAULTS_VERSION {
            migrate::unpin_legacy_defaults(&mut config);
        }

        if version < BOUNDED_DEBAND_VERSION {
            migrate::retune_legacy_deband(&mut config);
        }

        if version < FAST_INPUT_REPAIR_VERSION {
            migrate::retune_legacy_resend_delay(&mut config);
        }

        if version < GUIDED_CHROMA_VERSION {
            migrate::guide_legacy_chroma_filter(&mut config);
        }

        if version < AUTOMATIC_ANTIRINGING_VERSION {
            migrate::unpin_legacy_antiringing(&mut config);
        }

        Ok(config)
    }

    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        match Self::load(path) {
            Err(ConfigError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Ok(Self::default())
            }

            other => other,
        }
    }

    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        let body =
            toml::to_string_pretty(self).map_err(|source| ConfigError::Serialize { source })?;

        Ok(format!("{VERSION_KEY} = {CONFIG_VERSION}\n\n{body}"))
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;

        let text = self.to_toml_string()?;

        rusplay_core::write_owner_only(path, &text).map_err(|source| ConfigError::Write {
            path: path.to_owned(),
            source,
        })
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        self.video.validate()?;
        self.audio.validate()?;
        self.network.validate()?;
        self.peers.validate()?;
        self.capture.validate()?;
        self.input.validate()?;
        self.scaling.validate()?;
        self.color.validate()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rusplay_core::{ColorPrimaries, MatrixCoefficients, TransferFunction};

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("rusplay-config-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);

        directory
    }

    #[test]
    fn saved_config_loads_back_identical() {
        let directory = scratch("round-trip");
        let path = directory.join("nested").join("client.toml");

        let mut config = Config::default();

        config.video.bitrate_kbps = 42_000;
        config.scaling.upscale.antiringing = Some(0.35);
        config.video.encoder = VideoEncoderConfig::X264(X264Config {
            tune: vec![X264Tune::Film, X264Tune::Grain],
            threads: std::num::NonZeroU32::new(4),
            params: EncoderParams::from([("aq-mode".to_owned(), "3".to_owned())]),
            ..X264Config::default()
        });

        config.save(&path).unwrap();

        let loaded = Config::load(&path).unwrap();

        fs::remove_dir_all(&directory).unwrap();

        assert_eq!(loaded, config);
    }

    #[test]
    fn invalid_config_is_not_written() {
        let directory = scratch("invalid");
        let path = directory.join("client.toml");

        let mut config = Config::default();

        config.network.mtu = 100;

        let result = config.save(&path);

        assert!(matches!(result, Err(ConfigError::MtuOutOfRange(100))));
        assert!(!path.exists());
    }

    #[test]
    fn missing_file_loads_defaults() {
        let path = scratch("missing").join("client.toml");

        assert_eq!(Config::load_or_default(&path).unwrap(), Config::default());
    }

    #[test]
    fn malformed_file_is_still_an_error() {
        let directory = scratch("malformed");

        fs::create_dir_all(&directory).unwrap();

        let path = directory.join("client.toml");

        fs::write(&path, "video = [").unwrap();

        let result = Config::load_or_default(&path);

        fs::remove_dir_all(&directory).unwrap();

        assert!(matches!(result, Err(ConfigError::Parse { .. })));
    }

    #[test]
    fn every_validation_error_names_a_field() {
        let errors = [
            ConfigError::ZeroVideoBitrate,
            ConfigError::MtuOutOfRange(1),
            ConfigError::EmptyCaptureWindow,
            ConfigError::EmptyRestoreTokenFile,
            ConfigError::GameIdleOutOfRange(0),
            ConfigError::EmptyGameSocket,
            ConfigError::PresentFrameLatencyOutOfRange(0),
            ConfigError::PresentMarginOutOfRange(50_001),
            ConfigError::PresentJitterOutOfRange(100_001),
        ];

        for error in errors {
            assert!(error.field().is_some());
        }
    }

    #[test]
    fn empty_vbv_buffer_is_rejected() {
        let mut config = Config::default();

        assert_eq!(config.video.vbv_frames, 2);

        config.video.vbv_frames = 0;

        assert!(matches!(config.validate(), Err(ConfigError::ZeroVbvFrames)));
    }

    #[test]
    fn a_convert_queue_outside_its_range_is_rejected() {
        for frames in [0, 9] {
            let mut config = Config::default();

            config.video.convert_queue_frames = frames;

            assert!(matches!(
                config.validate(),
                Err(ConfigError::ConvertQueueOutOfRange(refused)) if refused == frames
            ));
        }
    }

    #[test]
    fn empty_decode_queue_is_rejected() {
        let mut config = Config::default();

        config.video.decode_queue_frames = 0;

        assert!(matches!(
            config.validate(),
            Err(ConfigError::ZeroDecodeQueue)
        ));
    }

    #[test]
    fn default_config_is_valid() {
        assert!(Config::default().validate().is_ok());
    }

    #[test]
    fn empty_document_yields_defaults() {
        let parsed: Config = toml::from_str("").unwrap();

        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn hdr_levels_are_configurable_and_range_checked() {
        let parsed: Config = toml::from_str(
            r"
            [video.color.hdr]
            reference_white_nits = 100
            peak_nits = 600
            ",
        )
        .unwrap();
        let too_bright: Config = toml::from_str(
            r"
            [video.color.hdr]
            peak_nits = 10001
            ",
        )
        .unwrap();
        let no_white: Config = toml::from_str(
            r"
            [video.color.hdr]
            reference_white_nits = 0
            ",
        )
        .unwrap();

        assert_eq!(parsed.video.color.hdr.reference_white_nits, 100);
        assert_eq!(parsed.video.color.hdr.peak_nits, 600);
        assert!(parsed.validate().is_ok());
        assert!(matches!(
            too_bright.validate(),
            Err(ConfigError::PeakLuminanceOutOfRange(10001))
        ));
        assert!(matches!(
            no_white.validate(),
            Err(ConfigError::ReferenceWhiteOutOfRange(0))
        ));
    }

    #[test]
    fn colour_description_parses_named_and_custom_primaries() {
        let named: Config = toml::from_str(
            r#"
            [video.color]
            primaries = "display-p3"
            transfer = "gamma22"
            matrix = "bt601"
            "#,
        )
        .unwrap();
        let custom: Config = toml::from_str(
            r"
            [video.color.primaries.custom]
            red = [0.68, 0.32]
            green = [0.265, 0.69]
            blue = [0.15, 0.06]
            white = [0.3127, 0.329]
            ",
        )
        .unwrap();

        assert_eq!(named.video.color.primaries, ColorPrimaries::DisplayP3);
        assert_eq!(named.video.color.transfer, TransferFunction::Gamma22);
        assert_eq!(
            named.video.color.matrix_coefficients(),
            MatrixCoefficients::Bt601
        );
        assert_eq!(
            custom.video.color.primaries.chromaticities(),
            ColorPrimaries::DisplayP3.chromaticities()
        );
        assert_eq!(
            Config::parse(&custom.to_toml_string().unwrap(), Path::new("custom.toml")).unwrap(),
            custom
        );
    }

    #[test]
    fn degenerate_custom_primaries_fail_to_parse() {
        let parsed = toml::from_str::<Config>(
            r"
            [video.color.primaries.custom]
            red = [0.1, 0.1]
            green = [0.2, 0.2]
            blue = [0.3, 0.3]
            white = [0.3127, 0.329]
            ",
        );

        assert!(parsed.is_err());
    }

    #[test]
    fn hdr_metadata_is_optional_and_validated() {
        let parsed: Config = toml::from_str(
            r#"
            [video.color.hdr.mastering]
            primaries = "bt2020"
            max_nits = 4000.0
            min_nits = 0.005

            [video.color.hdr.content_light]
            max_cll_nits = 1200
            max_fall_nits = 300
            "#,
        )
        .unwrap();
        let inverted: Config = toml::from_str(
            r"
            [video.color.hdr.mastering]
            max_nits = 0.001
            min_nits = 0.01
            ",
        )
        .unwrap();

        let mastering = parsed.video.color.hdr.mastering.unwrap();

        assert_eq!(mastering.primaries, ColorPrimaries::Bt2020);
        assert_eq!(mastering.min_nits.units(), 50);
        assert!((parsed.video.color.hdr.content_peak_nits() - 1200.0).abs() < f64::EPSILON);
        assert!(parsed.validate().is_ok());
        assert!(matches!(
            inverted.validate(),
            Err(ConfigError::MasteringLuminanceInverted { .. })
        ));
        assert_eq!(Config::default().video.color.hdr.mastering, None);
    }

    #[test]
    fn game_capture_reads_its_section_and_bounds_the_idle_time() {
        let parsed: Config = toml::from_str(
            r#"
            [capture.game]
            enabled = false
            socket = "/run/user/1000/rusplay/other.sock"
            idle_ms = 1000
            pass_through = "refuse"
            fullscreen_only = false
            "#,
        )
        .unwrap();

        let mut short = Config::default();

        short.capture.game.idle_ms = 10;

        let mut empty = Config::default();

        empty.capture.game.socket = Some(PathBuf::new());

        let mut unnamed = Config::default();

        unnamed.capture.game.socket = Some(PathBuf::from("@"));

        assert!(!parsed.capture.game.enabled);
        assert_eq!(parsed.capture.game.idle_ms, 1000);
        assert_eq!(parsed.capture.game.pass_through, PassThroughColor::Refuse);
        assert!(!parsed.capture.game.fullscreen_only);
        assert!(Config::default().capture.game.fullscreen_only);
        assert_eq!(
            Config::default().capture.game.pass_through,
            PassThroughColor::Wine
        );
        assert_eq!(
            parsed.capture.game.socket.as_deref(),
            Some(Path::new("/run/user/1000/rusplay/other.sock"))
        );
        assert!(Config::default().capture.game.enabled);
        assert!(matches!(
            short.validate(),
            Err(ConfigError::GameIdleOutOfRange(10))
        ));
        assert!(matches!(
            empty.validate(),
            Err(ConfigError::EmptyGameSocket)
        ));
        assert!(matches!(
            unnamed.validate(),
            Err(ConfigError::EmptyGameSocket)
        ));
    }

    #[test]
    fn the_captured_window_is_named_or_left_out_but_never_blank() {
        let named: Config = toml::from_str(
            r#"
            [capture]
            source = "window"
            window = "game.exe"
            "#,
        )
        .unwrap();
        let mut blank = named.clone();

        blank.capture.window = Some("  ".to_owned());

        assert_eq!(named.capture.source, SourceKind::Window);
        assert_eq!(named.capture.window.as_deref(), Some("game.exe"));
        assert!(named.validate().is_ok());
        assert_eq!(Config::default().capture.window, None);
        assert!(matches!(
            blank.validate(),
            Err(ConfigError::EmptyCaptureWindow)
        ));
    }

    #[test]
    fn restore_token_file_is_configurable() {
        let parsed: Config = toml::from_str(
            r#"
            [capture]
            restore_token_file = "/tmp/rusplay-token"
            "#,
        )
        .unwrap();

        assert_eq!(
            parsed.capture.restore_token_file,
            Some(std::path::PathBuf::from("/tmp/rusplay-token"))
        );
        assert!(parsed.validate().is_ok());
    }

    #[test]
    fn empty_restore_token_file_is_rejected() {
        let parsed: Config = toml::from_str(
            r#"
            [capture]
            restore_token_file = ""
            "#,
        )
        .unwrap();

        assert!(matches!(
            parsed.validate(),
            Err(ConfigError::EmptyRestoreTokenFile)
        ));
    }

    #[test]
    fn the_virtual_source_and_its_limits_parse() {
        let parsed: Config = toml::from_str(
            r#"
            [capture]
            source = "virtual"
            virtual_max_resolution = { width = 2560, height = 1440 }
            virtual_max_refresh_hz = 144
            "#,
        )
        .unwrap();

        assert_eq!(parsed.capture.source, SourceKind::Virtual);
        assert_eq!(
            parsed.capture.virtual_max_resolution,
            rusplay_core::Resolution::new(2560, 1440)
        );
        assert_eq!(parsed.capture.virtual_max_refresh_hz, 144);
        assert!(parsed.validate().is_ok());
    }

    #[test]
    fn the_default_source_stays_a_monitor() {
        assert_eq!(Config::default().capture.source, SourceKind::Monitor);
    }

    #[test]
    fn empty_virtual_limits_are_rejected() {
        let mut config = Config::default();

        config.capture.virtual_max_resolution = rusplay_core::Resolution::new(0, 1080);

        assert!(matches!(
            config.validate(),
            Err(ConfigError::EmptyVirtualMaxResolution { width: 0, .. })
        ));

        for hz in [0, 1001] {
            let mut config = Config::default();

            config.capture.virtual_max_refresh_hz = hz;

            assert!(matches!(
                config.validate(),
                Err(ConfigError::VirtualMaxRefreshOutOfRange(rejected)) if rejected == hz
            ));
        }
    }

    #[test]
    fn the_virtual_resize_options_have_defaults_and_are_range_checked() {
        let defaults = Config::default().capture;

        assert_eq!(
            defaults.virtual_min_resolution,
            rusplay_core::Resolution::new(200, 200)
        );
        assert_eq!(defaults.virtual_resize_min_interval_ms, 250);
        assert_eq!(defaults.virtual_first_frame_timeout_ms, 500);

        for (width, height) in [(0, 200), (200, 0), (8000, 200), (200, 4400)] {
            let mut config = Config::default();

            config.capture.virtual_min_resolution = rusplay_core::Resolution::new(width, height);

            assert!(matches!(
                config.validate(),
                Err(ConfigError::VirtualMinResolutionOutOfRange { .. })
            ));
        }

        for ms in [0, 9, 60_001] {
            let mut config = Config::default();

            config.capture.virtual_resize_min_interval_ms = ms;

            assert!(matches!(
                config.validate(),
                Err(ConfigError::VirtualResizeIntervalOutOfRange(rejected)) if rejected == ms
            ));
        }

        let mut config = Config::default();

        config.capture.virtual_first_frame_timeout_ms = 10_001;

        assert!(matches!(
            config.validate(),
            Err(ConfigError::VirtualFirstFrameTimeoutOutOfRange(10_001))
        ));

        config.capture.virtual_first_frame_timeout_ms = 0;

        assert!(config.validate().is_ok());
    }

    #[test]
    fn peer_files_are_configurable() {
        let parsed: Config = toml::from_str(
            r#"
            [peers]
            host_file = "/tmp/clients"
            client_file = "/tmp/hosts"
            "#,
        )
        .unwrap();

        assert_eq!(
            parsed.peers.host_file,
            Some(std::path::PathBuf::from("/tmp/clients"))
        );
        assert_eq!(
            parsed.peers.client_file,
            Some(std::path::PathBuf::from("/tmp/hosts"))
        );
        assert!(parsed.validate().is_ok());
    }

    #[test]
    fn empty_peer_files_are_rejected() {
        let host: Config = toml::from_str("[peers]\nhost_file = \"\"").unwrap();
        let client: Config = toml::from_str("[peers]\nclient_file = \"\"").unwrap();

        assert!(matches!(
            host.validate(),
            Err(ConfigError::EmptyHostPeersFile)
        ));
        assert!(matches!(
            client.validate(),
            Err(ConfigError::EmptyClientPeersFile)
        ));
    }

    #[test]
    fn svt_av1_log_level_defaults_to_warn_and_parses() {
        let defaults: Config = toml::from_str("[video.encoder]\nbackend = \"svt-av1\"").unwrap();
        let quiet: Config =
            toml::from_str("[video.encoder]\nbackend = \"svt-av1\"\nlog_level = \"off\"").unwrap();

        let VideoEncoderConfig::SvtAv1(defaults) = defaults.video.encoder else {
            panic!("expected the svt-av1 backend");
        };
        let VideoEncoderConfig::SvtAv1(quiet) = quiet.video.encoder else {
            panic!("expected the svt-av1 backend");
        };

        assert_eq!(defaults.log_level, SvtAv1LogLevel::Warn);
        assert_eq!(quiet.log_level, SvtAv1LogLevel::Off);
        assert!(SvtAv1LogLevel::Off < SvtAv1LogLevel::Debug);
    }

    #[test]
    fn software_encoder_params_pass_through() {
        let parsed: Config = toml::from_str(
            r#"
            [video.encoder]
            backend = "x264"
            preset = "veryfast"

            [video.encoder.params]
            aq-mode = "3"
            "#,
        )
        .unwrap();

        let VideoEncoderConfig::X264(x264) = parsed.video.encoder else {
            panic!("expected the x264 backend, got {:?}", parsed.video.encoder);
        };

        assert_eq!(x264.preset, SoftwarePreset::Veryfast);
        assert_eq!(x264.params.get("aq-mode").map(String::as_str), Some("3"));
    }

    #[test]
    fn a_media_foundation_encoder_reads_its_adapter_rate_control_and_params() {
        let parsed: Config = toml::from_str(
            r#"
            [video.encoder]
            backend = "media-foundation"
            adapter = "1"

            [video.encoder.rate_control]
            mode = "constant-quality"
            qp = 60

            [video.encoder.params]
            quality-vs-speed = "70"
            "#,
        )
        .unwrap();

        let VideoEncoderConfig::MediaFoundation(media) = &parsed.video.encoder else {
            panic!("expected media foundation, got {:?}", parsed.video.encoder);
        };

        assert_eq!(media.adapter, MediaFoundationAdapter::Index(1));
        assert_eq!(
            media.params.get("quality-vs-speed").map(String::as_str),
            Some("70")
        );
        assert!(parsed.video.encoder.is_hardware());
        assert!(parsed.video.encoder.is_constant_quality());
        assert!(matches!(
            parsed.validate(),
            Err(ConfigError::QpOutOfRange(60))
        ));
    }

    #[test]
    fn a_default_media_foundation_encoder_writes_an_automatic_adapter() {
        let mut config = Config::default();

        config.video.encoder =
            VideoEncoderConfig::MediaFoundation(MediaFoundationConfig::default());

        let written = config.to_toml_string().unwrap();
        let reloaded: Config = toml::from_str(
            written
                .lines()
                .filter(|line| !line.starts_with("version"))
                .collect::<Vec<_>>()
                .join("\n")
                .as_str(),
        )
        .unwrap();

        assert!(written.contains("backend = \"media-foundation\""));
        assert!(written.contains("adapter = \"auto\""));
        assert_eq!(reloaded, config);
    }
}
