use std::{io, net::Ipv4Addr, path::PathBuf};

use thiserror::Error;

use crate::input::{HotkeyKey, ReleaseChord};

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}")]
    Read { path: PathBuf, source: io::Error },
    #[error("failed to parse config file {path}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("config file {path} is version {version}, which this build cannot read")]
    VersionUnsupported { path: PathBuf, version: i64 },
    #[error("config file {path} has a version that is not a whole number")]
    VersionNotInteger { path: PathBuf },
    #[error("video.auto_detect_wait_ms is {0}, outside 0 to 10000")]
    AutoDetectWaitOutOfRange(u32),
    #[error("failed to parse a host profile")]
    ProfileParse { source: Box<toml::de::Error> },
    #[error("frame rate {numerator}/{denominator} is not a valid rate")]
    InvalidFrameRate { numerator: u32, denominator: u32 },
    #[error("video bitrate must be greater than zero")]
    ZeroVideoBitrate,
    #[error("stream resolution {width}x{height} has a zero side")]
    EmptyStreamResolution { width: u32, height: u32 },
    #[error("hdr reference white {0} nits is outside 1..=10000")]
    ReferenceWhiteOutOfRange(u32),
    #[error("hdr peak luminance {0} nits is outside 1..=10000")]
    PeakLuminanceOutOfRange(u32),
    #[error("mastering display minimum {min_nits} cd/m² is not below its maximum {max_nits} cd/m²")]
    MasteringLuminanceInverted { min_nits: f64, max_nits: f64 },
    #[error("display target reference white {0} nits is outside 1..=10000")]
    TargetReferenceWhiteOutOfRange(u32),
    #[error("display target peak {0} nits is outside 1..=10000")]
    TargetPeakOutOfRange(u32),
    #[error("display target black {black_nits} cd/m² is not below its peak {peak_nits} nits")]
    TargetBlackNotBelowPeak { black_nits: f64, peak_nits: u32 },
    #[error("peak detection percentile {0} is outside 0..=100")]
    PeakPercentileOutOfRange(f32),
    #[error("peak detection must smooth over at least one frame")]
    ZeroSmoothingFrames,
    #[error("scene cut threshold {0} dB is not a positive number")]
    SceneThresholdOutOfRange(f32),
    #[error("gamut mapping knee {0} is outside 0.0..1.0")]
    GamutKneeOutOfRange(f32),
    #[error("colour lut size {0} is outside 17..=129")]
    LutSizeOutOfRange(u32),
    #[error("svt-av1 preset {0} is outside 0..=13")]
    SvtAv1PresetOutOfRange(u8),
    #[error("constant quality qp {0} is outside 0..=51")]
    QpOutOfRange(u8),
    #[error(
        "media foundation adapter {value:?} is not \"auto\", an adapter index or \"luid:\" with hex digits"
    )]
    InvalidMediaFoundationAdapter { value: String },
    #[error("audio bitrate must be greater than zero")]
    ZeroAudioBitrate,
    #[error("flac compression level {0} is outside 0..=8")]
    FlacCompressionOutOfRange(u8),
    #[error("audio decode queue must hold at least one packet")]
    ZeroAudioDecodeQueue,
    #[error("jitter buffer {0} ms is above 500 ms")]
    JitterBufferOutOfRange(u32),
    #[error("adaptive jitter buffer ceiling {0} ms is above 500 ms")]
    JitterBufferMaxOutOfRange(u32),
    #[error("audio rate matching limit {0} ppm is above 20000 ppm")]
    RateMatchOutOfRange(u32),
    #[error("flac block size {0} is outside 32..=32767")]
    FlacBlockSizeOutOfRange(u16),
    #[error("mtu {0} is outside 576..=9000")]
    MtuOutOfRange(u16),
    #[error("antiringing strength {0} is outside 0.0..=1.0")]
    AntiringingOutOfRange(f32),
    #[error("chroma antiringing strength {0} is outside 0.0..=1.0")]
    ChromaAntiringingOutOfRange(f32),
    #[error("deband iterations {0} are outside 1..=4")]
    DebandIterationsOutOfRange(u32),
    #[error("deband radius {0} is outside 1..=64")]
    DebandRadiusOutOfRange(u32),
    #[error("deband threshold {0} is outside 0.0..=16.0")]
    DebandThresholdOutOfRange(f32),
    #[error("deband chroma threshold {0} is outside 0.0..=16.0")]
    DebandChromaThresholdOutOfRange(f32),
    #[error("deband limit {0} is outside 0.0..=16.0")]
    DebandLimitOutOfRange(f32),
    #[error("reassembly timeout must be greater than zero")]
    ZeroReassemblyTimeout,
    #[error("reassembly pending frame limit must be greater than zero")]
    ZeroReassemblyPendingFrames,
    #[error("reassembly fragment limit must be greater than zero")]
    ZeroReassemblyFragments,
    #[error("control retransmit timeout must be greater than zero")]
    ZeroControlRetransmit,
    #[error("discovery port must be greater than zero")]
    ZeroDiscoveryPort,
    #[error("discovery scan time must be greater than zero")]
    ZeroDiscoveryScan,
    #[error("discovery group {0} is not a multicast address")]
    DiscoveryGroupNotMulticast(Ipv4Addr),
    #[error("pairing pin length {0} is outside 4..=12 digits")]
    PinDigitsOutOfRange(u8),
    #[error("pairing must allow at least one attempt")]
    ZeroPairingAttempts,
    #[error("pairing timeout must be greater than zero")]
    ZeroPairingTimeout,
    #[error("sigmoid center {0} is outside 0.0..=1.0")]
    SigmoidCenterOutOfRange(f32),
    #[error("sigmoid slope {0} is outside 1.0..=20.0")]
    SigmoidSlopeOutOfRange(f32),
    #[error("gamepad slot count {0} is outside 1..=16")]
    GamepadSlotsOutOfRange(u8),
    #[error("pointer sensitivity {0} is outside 0.05..=20.0")]
    PointerSensitivityOutOfRange(f32),
    #[error("gamepad deadzone {0} is outside 0.0..=0.9")]
    GamepadDeadzoneOutOfRange(f32),
    #[error("clipboard size limit {0} is outside 1..=1048576 bytes")]
    ClipboardMaxBytesOutOfRange(u32),
    #[error(
        "hotkey chord {hotkey:?} holds every modifier of the release chord {release:?}, which would release input first"
    )]
    HotkeyChordShadowsRelease {
        hotkey: ReleaseChord,
        release: ReleaseChord,
    },
    #[error("hotkey key {key:?} is bound to more than one action")]
    HotkeyKeyReused { key: HotkeyKey, field: &'static str },
    #[error("escape hold indicator delay of {delay_ms} ms is not below the {hold_ms} ms hold")]
    EscapeIndicatorNotBelowHold { delay_ms: u16, hold_ms: u16 },
    #[error("link test step of {0} ms is outside 200..=10000 ms")]
    LinkTestStepOutOfRange(u16),
    #[error("link test start of {start_mbps} Mbps is outside 1..={max_mbps} Mbps")]
    LinkTestStartOutOfRange { start_mbps: u32, max_mbps: u32 },
    #[error("link test maximum of {0} Mbps is above 100000 Mbps")]
    LinkTestMaxOutOfRange(u32),
    #[error("link test loss threshold {0}% is outside 1..=50%")]
    LinkTestLossOutOfRange(u8),
    #[error("link test headroom {0}% is above 90%")]
    LinkTestHeadroomOutOfRange(u8),
    #[error("reconnect timeout must be greater than zero")]
    ZeroReconnectTimeout,
    #[error("handshake timeout must be greater than zero")]
    ZeroHandshakeTimeout,
    #[error("peer timeout must be greater than zero")]
    ZeroPeerTimeout,
    #[error("keyframe request interval must be greater than zero")]
    ZeroKeyframeRequestInterval,
    #[error("pacing window {0}% is outside 1..=100%")]
    PacingWindowOutOfRange(u8),
    #[error("frame thread nice value {0} is outside -20..=19")]
    FrameThreadNiceOutOfRange(i8),
    #[error("rtkit priority {0} is outside 0..=99")]
    RtkitPriorityOutOfRange(u8),
    #[error("dscp {0} is outside 0..=63")]
    DscpOutOfRange(u8),
    #[error("keepalive interval must be greater than zero")]
    ZeroKeepaliveInterval,
    #[error(
        "keepalive interval {keepalive_ms} ms is not below the peer timeout {peer_timeout_ms} ms"
    )]
    KeepaliveNotBelowPeerTimeout {
        keepalive_ms: u32,
        peer_timeout_ms: u32,
    },
    #[error("adaptive bitrate floor must be greater than zero")]
    ZeroAdaptiveBitrateFloor,
    #[error("adaptive bitrate step must be greater than zero")]
    ZeroAdaptiveBitrateStep,
    #[error("adaptive bitrate window must be greater than zero")]
    ZeroAdaptiveBitrateWindow,
    #[error("adaptive bitrate backoff {0}% is outside 1..=90%")]
    AdaptiveBitrateBackoffOutOfRange(u8),
    #[error("bitrate hint minimum must be greater than zero")]
    ZeroBitrateHintMin,
    #[error("vbv buffer must hold at least one frame")]
    ZeroVbvFrames,
    #[error("convert queue {0} is outside 1..=8 frames")]
    ConvertQueueOutOfRange(u8),
    #[error("decode queue must hold at least one frame")]
    ZeroDecodeQueue,
    #[error("present frame latency {0} is outside 1..=3")]
    PresentFrameLatencyOutOfRange(u8),
    #[error("present margin {0} us is above 50000 us")]
    PresentMarginOutOfRange(u32),
    #[error("present jitter target {0} us is above 100000 us")]
    PresentJitterOutOfRange(u32),
    #[error("peers.host_file is set to an empty path")]
    EmptyHostPeersFile,
    #[error("peers.client_file is set to an empty path")]
    EmptyClientPeersFile,
    #[error("peers.pin_file is set to an empty path")]
    EmptyPinFile,
    #[error("peers.control_socket_path is set to an empty path")]
    EmptyControlSocketPath,
    #[error("peers.host_name is set to an empty name")]
    EmptyHostName,
    #[error("peers.host_name is {bytes} bytes, above 64")]
    HostNameTooLong { bytes: usize },
    #[error("peers.client_name is set to an empty name")]
    EmptyClientName,
    #[error("peers.client_name is {bytes} bytes, above 64")]
    ClientNameTooLong { bytes: usize },
    #[error("peers.client_name contains a control character")]
    ClientNameControlCharacter,
    #[error("audio fec overhead {0}% is above 100%")]
    AudioFecOverheadOutOfRange(u8),
    #[error("microphone bitrate must be greater than zero")]
    ZeroMicrophoneBitrate,
    #[error("microphone jitter buffer {0} ms is above 500 ms")]
    MicrophoneJitterBufferOutOfRange(u32),
    #[error("microphone fec overhead {0}% is above 100%")]
    MicrophoneFecOverheadOutOfRange(u8),
    #[error("an audio device name is empty")]
    EmptyDeviceName,
    #[error("an audio device name is {bytes} bytes, above 96")]
    DeviceNameTooLong { bytes: usize },
    #[error("software decoder thread count {0} is above 256")]
    DecoderThreadsOutOfRange(u32),
    #[error("fec overhead {0}% is above 100%")]
    FecOverheadOutOfRange(u8),
    #[error("capture.window names no window")]
    EmptyCaptureWindow,
    #[error("capture.restore_token_file is set to an empty path")]
    EmptyRestoreTokenFile,
    #[error("virtual output limit {width}x{height} has a zero side")]
    EmptyVirtualMaxResolution { width: u32, height: u32 },
    #[error("virtual output refresh limit {0} Hz is outside 1..=1000")]
    VirtualMaxRefreshOutOfRange(u32),
    #[error(
        "virtual output minimum {width}x{height} has a zero side or exceeds the virtual output limit"
    )]
    VirtualMinResolutionOutOfRange { width: u32, height: u32 },
    #[error("virtual output resize interval {0} ms is outside 10..=60000")]
    VirtualResizeIntervalOutOfRange(u32),
    #[error("virtual output first frame timeout {0} ms is above 10000")]
    VirtualFirstFrameTimeoutOutOfRange(u32),
    #[error("game capture idle time {0} ms is outside 50..=10000")]
    GameIdleOutOfRange(u32),
    #[error("capture.game.socket names no socket")]
    EmptyGameSocket,
    #[error("display announcement debounce {0} ms is above 5000")]
    DisplayDebounceOutOfRange(u32),
    #[error("quality sample interval {0} ms is above 60000")]
    QualityIntervalOutOfRange(u32),
    #[error("neither {variables} names an absolute directory for the config file")]
    NoConfigHome { variables: &'static str },
    #[error("failed to serialize the configuration")]
    Serialize { source: toml::ser::Error },
    #[error("failed to create config directory {path}")]
    CreateDirectory { path: PathBuf, source: io::Error },
    #[error("failed to write config file {path}")]
    Write { path: PathBuf, source: io::Error },
}

impl ConfigError {
    #[allow(clippy::too_many_lines)]
    pub const fn field(&self) -> Option<&'static str> {
        match self {
            Self::InvalidFrameRate { .. } => Some("video.frame_rate"),
            Self::ZeroVideoBitrate => Some("video.bitrate_kbps"),
            Self::EmptyStreamResolution { .. } => Some("video.resolution"),
            Self::ReferenceWhiteOutOfRange(_) => Some("video.color.hdr.reference_white_nits"),
            Self::PeakLuminanceOutOfRange(_) => Some("video.color.hdr.peak_nits"),
            Self::MasteringLuminanceInverted { .. } => Some("video.color.hdr.mastering.min_nits"),
            Self::TargetReferenceWhiteOutOfRange(_) => Some("color.target.reference_white_nits"),
            Self::TargetPeakOutOfRange(_) => Some("color.target.peak_nits"),
            Self::TargetBlackNotBelowPeak { .. } => Some("color.target.black_nits"),
            Self::GamutKneeOutOfRange(_) => Some("color.gamut_mapping.knee"),
            Self::LutSizeOutOfRange(_) => Some("color.processing.lut_size"),
            Self::PeakPercentileOutOfRange(_) => Some("color.tone_mapping.peak_percentile"),
            Self::ZeroSmoothingFrames => Some("color.tone_mapping.smoothing_frames"),
            Self::SceneThresholdOutOfRange(_) => Some("color.tone_mapping.scene_threshold_db"),
            Self::SvtAv1PresetOutOfRange(_) => Some("video.encoder.preset"),
            Self::QpOutOfRange(_) => Some("video.encoder.rate_control.qp"),
            Self::InvalidMediaFoundationAdapter { .. } => Some("video.encoder.adapter"),
            Self::ZeroAudioBitrate => Some("audio.opus.bitrate_kbps"),
            Self::FlacCompressionOutOfRange(_) => Some("audio.flac.compression_level"),
            Self::ZeroAudioDecodeQueue => Some("audio.decode_queue_packets"),
            Self::JitterBufferOutOfRange(_) => Some("audio.jitter_buffer_ms"),
            Self::JitterBufferMaxOutOfRange(_) => Some("audio.jitter_buffer_max_ms"),
            Self::RateMatchOutOfRange(_) => Some("audio.rate_match_max_ppm"),
            Self::FlacBlockSizeOutOfRange(_) => Some("audio.flac.block_size"),
            Self::MtuOutOfRange(_) => Some("network.mtu"),
            Self::AntiringingOutOfRange(_) => Some("scaling.upscale.antiringing"),
            Self::ChromaAntiringingOutOfRange(_) => Some("scaling.upscale.chroma_antiringing"),
            Self::DebandIterationsOutOfRange(_) => Some("scaling.deband.iterations"),
            Self::DebandRadiusOutOfRange(_) => Some("scaling.deband.radius"),
            Self::DebandThresholdOutOfRange(_) => Some("scaling.deband.threshold"),
            Self::DebandChromaThresholdOutOfRange(_) => Some("scaling.deband.chroma_threshold"),
            Self::DebandLimitOutOfRange(_) => Some("scaling.deband.limit"),
            Self::FecOverheadOutOfRange(_) => Some("network.fec_overhead_percent"),
            Self::EmptyCaptureWindow => Some("capture.window"),
            Self::EmptyRestoreTokenFile => Some("capture.restore_token_file"),
            Self::EmptyVirtualMaxResolution { .. } => Some("capture.virtual_max_resolution"),
            Self::VirtualMaxRefreshOutOfRange(_) => Some("capture.virtual_max_refresh_hz"),
            Self::VirtualMinResolutionOutOfRange { .. } => Some("capture.virtual_min_resolution"),

            Self::VirtualResizeIntervalOutOfRange(_) => {
                Some("capture.virtual_resize_min_interval_ms")
            }

            Self::VirtualFirstFrameTimeoutOutOfRange(_) => {
                Some("capture.virtual_first_frame_timeout_ms")
            }

            Self::GameIdleOutOfRange(_) => Some("capture.game.idle_ms"),
            Self::EmptyGameSocket => Some("capture.game.socket"),
            Self::DisplayDebounceOutOfRange(_) => Some("video.display_debounce_ms"),
            Self::QualityIntervalOutOfRange(_) => Some("video.quality_interval_ms"),
            Self::ZeroReassemblyTimeout => Some("network.reassembly_timeout_ms"),
            Self::ZeroReassemblyPendingFrames => Some("network.reassembly_max_pending_frames"),
            Self::ZeroReassemblyFragments => Some("network.reassembly_max_fragments"),
            Self::ZeroControlRetransmit => Some("network.control_retransmit_ms"),
            Self::ZeroDiscoveryPort => Some("network.discovery_port"),
            Self::ZeroDiscoveryScan => Some("network.discovery_scan_ms"),
            Self::DiscoveryGroupNotMulticast(_) => Some("network.discovery_group"),
            Self::PinDigitsOutOfRange(_) => Some("network.pairing_pin_digits"),
            Self::ZeroPairingAttempts => Some("network.pairing_max_attempts"),
            Self::ZeroPairingTimeout => Some("network.pairing_timeout_ms"),
            Self::ZeroReconnectTimeout => Some("network.reconnect_timeout_ms"),
            Self::ZeroHandshakeTimeout => Some("network.handshake_timeout_ms"),
            Self::ZeroPeerTimeout => Some("network.peer_timeout_ms"),
            Self::ZeroKeyframeRequestInterval => Some("network.keyframe_request_interval_ms"),
            Self::PacingWindowOutOfRange(_) => Some("network.pacing_window_percent"),
            Self::FrameThreadNiceOutOfRange(_) => Some("network.frame_thread_nice"),
            Self::RtkitPriorityOutOfRange(_) => Some("network.rtkit_priority"),
            Self::DscpOutOfRange(_) => Some("network.dscp"),

            Self::ZeroKeepaliveInterval | Self::KeepaliveNotBelowPeerTimeout { .. } => {
                Some("network.keepalive_interval_ms")
            }

            Self::ZeroAdaptiveBitrateFloor => Some("network.adaptive_bitrate_floor_kbps"),
            Self::ZeroAdaptiveBitrateStep => Some("network.adaptive_bitrate_step_kbps"),
            Self::ZeroAdaptiveBitrateWindow => Some("network.adaptive_bitrate_window_ms"),

            Self::AdaptiveBitrateBackoffOutOfRange(_) => {
                Some("network.adaptive_bitrate_backoff_percent")
            }

            Self::ZeroBitrateHintMin => Some("network.bitrate_hint_min_kbps"),
            Self::ZeroVbvFrames => Some("video.vbv_frames"),
            Self::ConvertQueueOutOfRange(_) => Some("video.convert_queue_frames"),
            Self::ZeroDecodeQueue => Some("video.decode_queue_frames"),
            Self::PresentFrameLatencyOutOfRange(_) => Some("video.present_frame_latency"),
            Self::PresentMarginOutOfRange(_) => Some("video.present_margin_us"),
            Self::PresentJitterOutOfRange(_) => Some("video.present_jitter_us"),
            Self::SigmoidCenterOutOfRange(_) => Some("scaling.upscale.sigmoid_center"),
            Self::SigmoidSlopeOutOfRange(_) => Some("scaling.upscale.sigmoid_slope"),
            Self::GamepadSlotsOutOfRange(_) => Some("input.max_gamepads"),
            Self::PointerSensitivityOutOfRange(_) => Some("input.pointer_sensitivity"),
            Self::GamepadDeadzoneOutOfRange(_) => Some("input.gamepad_deadzone"),
            Self::ClipboardMaxBytesOutOfRange(_) => Some("input.clipboard_max_bytes"),
            Self::HotkeyChordShadowsRelease { .. } => Some("input.hotkey_chord"),
            Self::HotkeyKeyReused { field, .. } => Some(*field),

            Self::EscapeIndicatorNotBelowHold { .. } => {
                Some("input.escape_hold_indicator_delay_ms")
            }

            Self::LinkTestStepOutOfRange(_) => Some("network.link_test_step_ms"),
            Self::LinkTestStartOutOfRange { .. } => Some("network.link_test_start_mbps"),
            Self::LinkTestMaxOutOfRange(_) => Some("network.link_test_max_mbps"),
            Self::LinkTestLossOutOfRange(_) => Some("network.link_test_loss_percent"),
            Self::LinkTestHeadroomOutOfRange(_) => Some("network.link_test_headroom_percent"),
            Self::EmptyHostPeersFile => Some("peers.host_file"),
            Self::EmptyPinFile => Some("peers.pin_file"),
            Self::EmptyControlSocketPath => Some("peers.control_socket_path"),
            Self::EmptyClientPeersFile => Some("peers.client_file"),
            Self::EmptyHostName | Self::HostNameTooLong { .. } => Some("peers.host_name"),
            Self::EmptyClientName
            | Self::ClientNameTooLong { .. }
            | Self::ClientNameControlCharacter => Some("peers.client_name"),
            Self::AudioFecOverheadOutOfRange(_) => Some("audio.fec_overhead_percent"),
            Self::ZeroMicrophoneBitrate => Some("audio.microphone.bitrate_kbps"),
            Self::MicrophoneJitterBufferOutOfRange(_) => Some("audio.microphone.jitter_buffer_ms"),

            Self::MicrophoneFecOverheadOutOfRange(_) => {
                Some("audio.microphone.fec_overhead_percent")
            }

            Self::EmptyDeviceName | Self::DeviceNameTooLong { .. } => {
                Some("audio.microphone.output_device")
            }

            Self::DecoderThreadsOutOfRange(_) => Some("video.decoder.threads"),
            Self::AutoDetectWaitOutOfRange(_) => Some("video.auto_detect_wait_ms"),
            Self::Read { .. }
            | Self::Parse { .. }
            | Self::VersionUnsupported { .. }
            | Self::VersionNotInteger { .. }
            | Self::NoConfigHome { .. }
            | Self::Serialize { .. }
            | Self::CreateDirectory { .. }
            | Self::Write { .. }
            | Self::ProfileParse { .. } => None,
        }
    }
}
