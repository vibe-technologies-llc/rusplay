use std::time::Duration;

#[cfg(all(feature = "pipewire", target_os = "linux"))]
mod capture;
mod error;
#[cfg(feature = "flac")]
mod flac;
#[cfg(all(test, windows, any(feature = "wasapi", feature = "cpal")))]
mod hardware;
#[cfg(any(all(feature = "wasapi", windows), all(test, feature = "wasapi")))]
mod mixdown;
mod multistream;
mod opus;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
mod playback;
mod player;
#[cfg(any(
    all(feature = "pipewire", target_os = "linux"),
    all(feature = "cpal", not(target_os = "linux"))
))]
mod playout;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
mod pw_common;
mod recovery;
mod resample;
#[cfg(any(
    all(feature = "pipewire", target_os = "linux"),
    all(feature = "cpal", not(target_os = "linux")),
    all(feature = "wasapi", windows)
))]
mod ring;
#[cfg(any(all(feature = "wasapi", windows), all(test, feature = "wasapi")))]
mod silence;
#[cfg(any(
    all(feature = "pipewire", target_os = "linux"),
    all(feature = "cpal", not(target_os = "linux")),
    all(feature = "wasapi", windows)
))]
mod source;
#[cfg(all(feature = "cpal", not(target_os = "linux")))]
mod system;
#[cfg(all(feature = "wasapi", windows))]
mod wasapi;

#[cfg(feature = "flac")]
pub use crate::flac::{FlacAudioDecoder, FlacAudioEncoder};
#[cfg(all(feature = "cpal", not(target_os = "linux")))]
pub use crate::system::{AudioCapture, AudioPlayback, PlaybackTarget};
#[cfg(all(feature = "wasapi", windows))]
pub use crate::wasapi::LoopbackCapture;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
pub use crate::{
    capture::{AudioCapture, CaptureTarget},
    playback::{AudioPlayback, PlaybackTarget},
};
pub use crate::{
    error::AudioError,
    opus::{OpusAudioDecoder, OpusAudioEncoder},
    player::{AudioOutput, AudioOutputStats, ConcealingPlayer, PlayerStats},
    recovery::{InputOpener, OutputOpener, RecoveringInput, RecoveringOutput},
    resample::PcmResampler,
};

pub const CODEC_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

pub trait AudioEncoder {
    fn frame_samples(&self) -> usize;

    fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize, AudioError>;
}

pub trait AudioDecoder {
    fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, AudioError>;

    fn conceal(&mut self, pcm: &mut [f32]) -> Result<usize, AudioError>;

    fn recover(&mut self, next_packet: &[u8], pcm: &mut [f32]) -> Result<usize, AudioError> {
        let _ = next_packet;
        self.conceal(pcm)
    }
}

pub trait AudioInput: Send + 'static {
    fn read_frame(&mut self, frame: &mut [f32], timeout: Duration) -> Result<bool, AudioError>;

    fn overruns(&self) -> u64 {
        0
    }
}
