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
    #[error("pipewire thread has stopped")]
    PipeWireStopped,
    #[cfg(any(
        all(feature = "pipewire", target_os = "linux"),
        all(feature = "cpal", not(target_os = "linux"))
    ))]
    #[error("audio thread could not be spawned")]
    ThreadSpawn(#[source] std::io::Error),
    #[cfg(any(
        all(feature = "pipewire", target_os = "linux"),
        all(feature = "cpal", not(target_os = "linux"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_cross_threads() {
        fn assert_send_and_sync<T: Send + Sync>() {}

        assert_send_and_sync::<AudioError>();
    }
}
