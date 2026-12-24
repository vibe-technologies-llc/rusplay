use std::{fmt, io, net::SocketAddr, time::Duration};

use rusplay_audio::AudioError;
use rusplay_capture::{CaptureError, DrmFourcc};
use rusplay_core::{AudioCodec, Codec, FormatSet, QualityError, Resolution};
use rusplay_encode::{EncodeError, input::fourcc_text};
use rusplay_input::InputError;
use rusplay_net::NetError;
use rusplay_protocol::ProtocolError;
use rusplay_scale::{GpuFault, ScaleError};
use thiserror::Error;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Stage {
    Capture,
    Encode,
    Send,
    Control,
    Audio,
    Microphone,
    Cursor,
    Input,
    Probe,
}

impl Stage {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Encode => "encode",
            Self::Send => "send",
            Self::Control => "control",
            Self::Audio => "audio",
            Self::Microphone => "microphone",
            Self::Cursor => "cursor",
            Self::Input => "input",
            Self::Probe => "probe",
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Error)]
pub enum HostError {
    #[error(transparent)]
    Capture(#[from] CaptureError),
    #[error(transparent)]
    Encode(#[from] EncodeError),
    #[error(transparent)]
    Audio(#[from] AudioError),
    #[error(transparent)]
    Input(#[from] InputError),
    #[error(transparent)]
    Net(#[from] NetError),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Scale(#[from] ScaleError),
    #[error(transparent)]
    Gpu(#[from] GpuFault),
    #[error("no gpu adapter is available")]
    NoGpuAdapter,
    #[error("failed to open the gpu device")]
    GpuDevice(#[source] wgpu::RequestDeviceError),
    #[error("waiting for the gpu to finish the frame failed")]
    GpuPoll(#[source] wgpu::PollError),
    #[error("a dma-buf producer's fence was still unsignalled after {0:?}")]
    GpuFenceTimeout(Duration),
    #[error("reading the converted frame back from the gpu failed")]
    GpuReadback(#[source] wgpu::BufferAsyncError),
    #[error("the mapped readback buffer could not be viewed")]
    GpuMappedRange(#[source] wgpu::MapRangeError),
    #[error("the sampled encoder input could not be read")]
    QualitySourceUnreadable(#[source] QualityError),
    #[error("the encoder input has {planes} planes, which no sampled picture has")]
    QualitySourceLayout { planes: usize },
    #[error("a sampled frame could not be scored")]
    QualityMeasure(#[source] QualityError),
    #[error("a stacked frame was read back in {planes} planes")]
    StackedReadbackLayout { planes: usize },
    #[error("failed to duplicate the exported frame's file descriptor")]
    HandoffFdDup(#[source] io::Error),
    #[error("an exported frame plane starts at byte {0}, past what a frame plane can address")]
    HandoffPlaneOffset(u64),
    #[error("failed to spawn the {stage} thread")]
    SpawnStage {
        stage: Stage,
        #[source]
        source: io::Error,
    },
    #[error("the {stage} thread panicked")]
    StagePanicked { stage: Stage },
    #[error("failed to spawn the host service thread")]
    SpawnService(#[source] io::Error),
    #[error("the host service thread panicked")]
    ServicePanicked,
    #[error("a client is streaming, so no new pairing pin can be set")]
    StreamActive,
    #[error("failed to bind the discovery responder")]
    DiscoveryBind(#[source] NetError),
    #[error("failed to spawn the discovery thread")]
    SpawnDiscovery(#[source] io::Error),
    #[error("no client paired or reconnected within {0:?}")]
    AcceptTimeout(Duration),
    #[error("the pairing window was cancelled")]
    AcceptCancelled,
    #[error("failed to name the paired client at {address}")]
    PeerName {
        address: SocketAddr,
        #[source]
        source: NetError,
    },
    #[error("client speaks protocol version {theirs}, this host speaks {ours}")]
    VersionMismatch { ours: u16, theirs: u16 },
    #[error(
        "the encoder produces {encodable} and the client decodes {decodable}, with no format in common"
    )]
    NoCommonFormat {
        encodable: FormatSet,
        decodable: FormatSet,
    },
    #[error("the client taking over cannot unpack {codec} 4:4:4 chroma coded at up to {needed}")]
    TakeoverCannotUnpack { codec: Codec, needed: Resolution },
    #[error("client sent no hello within {0:?}")]
    HandshakeTimeout(Duration),
    #[error("client never acknowledged the hello")]
    HelloUndeliverable,
    #[error("nothing arrived from the client for {0:?}")]
    ClientSilent(Duration),
    #[error("captured frames in {} have no gpu upload format", fourcc_text(*fourcc))]
    CaptureFormatUnsupported { fourcc: DrmFourcc },
    #[error("captured frame holds {found} bytes, short of the {needed} its rows need")]
    CaptureBufferTooShort { found: usize, needed: usize },
    #[error("captured frame stride {stride} is narrower than its {width} pixel rows")]
    CaptureStrideTooSmall { stride: u32, width: u32 },
    #[error("captured frames cannot arrive as opaque gpu memory")]
    CaptureOpaqueFd,
    #[error("captured frames cannot arrive as shared gpu memory")]
    CaptureSharedMemory,
    #[error("a captured {found} shared texture is smaller than its {needed} frame")]
    CaptureSharedTextureTooSmall {
        found: rusplay_core::Resolution,
        needed: rusplay_core::Resolution,
    },
    #[error("screen capture needs the pipewire feature")]
    CaptureNotCompiled,
    #[error("remote input needs the input feature, or input.accept_remote turned off")]
    InputNotCompiled,
    #[error("audio codec {codec} is not compiled into this host")]
    AudioCodecNotCompiled { codec: AudioCodec },
    #[error(
        "the client microphone needs the pipewire feature, or audio.microphone.enabled turned off"
    )]
    MicrophoneNotCompiled,
    #[error("the {width}x{height} cursor image does not fit the wire format")]
    CursorImageTooLarge { width: u32, height: u32 },
    #[error("display {index} is not one of the {count} captured displays")]
    DisplayOutOfRange { index: u8, count: usize },
    #[error("showing every display needs more than the {count} captured")]
    CompositeNeedsDisplays { count: usize },
    #[error("this video pipeline cannot composite several displays")]
    CompositeUnsupported,
}

impl HostError {
    pub fn denies_input_permission(&self) -> bool {
        match self {
            Self::Input(error) => error.denies_input_permission(),
            _ => false,
        }
    }

    pub fn is_session_failure(&self) -> bool {
        matches!(
            self,
            Self::Net(_)
                | Self::AcceptTimeout(_)
                | Self::AcceptCancelled
                | Self::PeerName { .. }
                | Self::VersionMismatch { .. }
                | Self::HandshakeTimeout(_)
                | Self::NoCommonFormat { .. }
                | Self::HelloUndeliverable
                | Self::ClientSilent(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_failures_end_only_their_session() {
        assert!(HostError::ClientSilent(Duration::from_secs(1)).is_session_failure());
        assert!(HostError::Net(NetError::PairingLocked).is_session_failure());
        assert!(!HostError::NoGpuAdapter.is_session_failure());
        assert!(
            HostError::NoCommonFormat {
                encodable: FormatSet::EMPTY,
                decodable: FormatSet::ALL,
            }
            .is_session_failure()
        );
        assert!(!HostError::Capture(CaptureError::StreamEnded).is_session_failure());
        assert!(!HostError::NoGpuAdapter.denies_input_permission());
        assert!(!HostError::Input(InputError::SinkClosed).denies_input_permission());
    }
}
