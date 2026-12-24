use rusplay_core::{ChannelLayout, SampleRate};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("{0:?} is not a multistream layout")]
    OpusNotMultistream(ChannelLayout),
    #[error("opus stream {stream} produced a packet that cannot be self-delimited")]
    OpusSubPacketMalformed { stream: usize },
    #[error("opus packet needs {needed} bytes but the buffer holds {capacity}")]
    OpusPacketBufferTooSmall { needed: usize, capacity: usize },
    #[error("opus cannot run at {} Hz", .0.hz())]
    OpusSampleRateUnsupported(SampleRate),
    #[error("opus encoder setup failed: {0}")]
    OpusEncoderInit(&'static str),
    #[error("opus decoder setup failed: {0}")]
    OpusDecoderInit(&'static str),
    #[error("opus encode failed: {0}")]
    OpusEncode(&'static str),
    #[error("opus decode failed: {0}")]
    OpusDecode(&'static str),
    #[error("expected {expected} interleaved samples, got {found}")]
    FrameLengthMismatch { expected: usize, found: usize },
    #[error("resampler setup rejected")]
    ResamplerInit(#[source] rubato::ResamplerConstructionError),
    #[error("resampling failed")]
    Resample(#[source] rubato::ResampleError),
    #[error("resampler buffers have inconsistent sizes")]
    ResampleBuffer(#[source] rubato::audioadapter_buffers::SizeError),
    #[error("{samples} samples do not divide into {channels} channels")]
    UnalignedSamples { channels: usize, samples: usize },
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire call failed")]
    PipeWire(#[from] pipewire::Error),
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire audio format could not be encoded")]
    PipeWireFormatEncode,
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire did not negotiate a format within {waited:?}")]
    PipeWireStartupTimeout { waited: std::time::Duration },
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire stream entered the error state: {reason}")]
    PipeWireStream { reason: String },
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire negotiated {found} channels, expected {expected}")]
    PipeWireChannelMismatch { expected: usize, found: usize },
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire closed the connection")]
    PipeWireDisconnected,
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire thread has stopped")]
    PipeWireStopped,
    #[error("audio thread could not be spawned")]
    ThreadSpawn(#[source] std::io::Error),
    #[error("the thread opening the audio device ended without a result")]
    DeviceOpenAborted,
    #[cfg(any(
        all(feature = "pipewire", target_os = "linux"),
        all(feature = "cpal", not(target_os = "linux")),
        all(feature = "wasapi", windows)
    ))]
    #[error("sample ring lost data between a length check and the read")]
    RingUnderflow,
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("the system has no default audio output device")]
    OutputDeviceMissing,
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("the system has no default audio input device")]
    InputDeviceMissing,
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("audio device configurations could not be queried")]
    DeviceQuery(#[source] cpal::Error),
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("the audio device has no 32-bit float format with {channels} channels")]
    DeviceFormatUnsupported { channels: u16 },
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("audio stream could not be opened")]
    StreamOpen(#[source] cpal::Error),
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("audio stream failed")]
    StreamFailed(#[source] cpal::Error),
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("audio stream did not start within {waited:?}")]
    StreamStartupTimeout { waited: std::time::Duration },
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("audio stream thread has stopped")]
    StreamStopped,
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error(
        "no virtual audio cable was found for the microphone: install one such as VB-Audio \
         Virtual Cable, or name its playback device in audio.microphone.output_device"
    )]
    VirtualMicrophoneMissing,
    #[cfg(all(feature = "cpal", not(target_os = "linux")))]
    #[error("no audio output device name contains {0}")]
    OutputDeviceNotFound(rusplay_config::DeviceName),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("com could not be initialised on the loopback thread")]
    ComInit(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the audio endpoint enumerator could not be created")]
    EndpointEnumerator(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the system has no default audio output to capture")]
    RenderEndpointMissing(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the audio output could not be activated")]
    EndpointActivate(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the audio output's mix format could not be read")]
    MixFormat(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error(
        "the audio output mixes in format tag {tag:#06x} at {bits} bits, which is not supported"
    )]
    MixFormatUnsupported { tag: u16, bits: u16 },
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the loopback stream could not be initialised")]
    LoopbackInit(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the loopback wake-up event could not be set up")]
    LoopbackEvent(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the loopback stream could not be started")]
    LoopbackStart(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("reading the loopback stream failed")]
    LoopbackRead(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("waiting for the loopback stream failed")]
    LoopbackWait(#[source] windows::core::Error),
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the loopback stream did not start within {waited:?}")]
    LoopbackStartupTimeout { waited: std::time::Duration },
    #[cfg(all(feature = "wasapi", windows))]
    #[error("the loopback thread has stopped")]
    LoopbackStopped,
    #[cfg(feature = "flac")]
    #[error("flac encoder settings rejected")]
    FlacSettings(#[source] flacenc::error::VerifyError),
    #[cfg(feature = "flac")]
    #[error("flac encoder rejected the sample buffer")]
    FlacSampleIntake,
    #[cfg(feature = "flac")]
    #[error("flac frame could not be serialised")]
    FlacWrite(#[source] flacenc::error::OutputError<flacenc::bitsink::ByteSink>),
    #[cfg(feature = "flac")]
    #[error("flac frame needs {needed} bytes but the packet buffer holds {capacity}")]
    FlacPacketBufferTooSmall { needed: usize, capacity: usize },
    #[cfg(feature = "flac")]
    #[error("flac decode failed")]
    FlacDecode(#[source] claxon::Error),
    #[cfg(feature = "flac")]
    #[error("flac packet holds no frame")]
    FlacEmptyPacket,
    #[cfg(feature = "flac")]
    #[error("flac frame has {found} channels, expected {expected}")]
    FlacChannelMismatch { expected: usize, found: usize },
}

impl AudioError {
    pub fn is_recoverable(&self) -> bool {
        match self {
            Self::OpusNotMultistream(_)
            | Self::OpusSubPacketMalformed { .. }
            | Self::OpusPacketBufferTooSmall { .. }
            | Self::OpusSampleRateUnsupported(_)
            | Self::OpusEncoderInit(_)
            | Self::OpusDecoderInit(_)
            | Self::OpusEncode(_)
            | Self::OpusDecode(_)
            | Self::FrameLengthMismatch { .. }
            | Self::UnalignedSamples { .. } => false,
            #[cfg(all(feature = "pipewire", target_os = "linux"))]
            Self::PipeWireFormatEncode => false,
            #[cfg(all(feature = "cpal", not(target_os = "linux")))]
            Self::VirtualMicrophoneMissing | Self::OutputDeviceNotFound(_) => false,
            #[cfg(feature = "flac")]
            Self::FlacSettings(_)
            | Self::FlacSampleIntake
            | Self::FlacWrite(_)
            | Self::FlacPacketBufferTooSmall { .. }
            | Self::FlacDecode(_)
            | Self::FlacEmptyPacket
            | Self::FlacChannelMismatch { .. } => false,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[test]
    fn a_missing_sink_is_recoverable_and_a_refused_codec_is_not() {
        let no_sink = AudioError::PipeWireStream {
            reason: "no target node available".to_owned(),
        };

        assert!(no_sink.is_recoverable());
        assert!(AudioError::PipeWireDisconnected.is_recoverable());
        assert!(!AudioError::OpusEncoderInit("rejected").is_recoverable());
    }

    #[test]
    fn errors_cross_threads() {
        fn assert_send_and_sync<T: Send + Sync>() {}

        assert_send_and_sync::<AudioError>();
    }
}
