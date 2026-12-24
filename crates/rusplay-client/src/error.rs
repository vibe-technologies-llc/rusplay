use std::{fmt, io, path::PathBuf, time::Duration};

use rusplay_audio::AudioError;
use rusplay_config::{
    ConfigError, MediaFoundationAdapter, OutputColorSpace, OutputFormat, PresentMode,
};
use rusplay_core::{AudioCodec, ChromaSubsampling, FormatSet, Resolution};
use rusplay_decode::DecodeError;
use rusplay_input::InputError;
use rusplay_net::NetError;
use rusplay_protocol::ProtocolError;
use rusplay_scale::{GpuFault, ScaleError};
use thiserror::Error;
#[cfg(target_os = "linux")]
use wayland_client::{
    ConnectError, DispatchError,
    backend::WaylandError,
    globals::{BindError, GlobalError},
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Stage {
    Receive,
    Decode,
    Present,
    Audio,
    Microphone,
    Input,
    Gamepad,
    Window,
}

impl Stage {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Receive => "receive",
            Self::Decode => "decode",
            Self::Present => "present",
            Self::Audio => "audio",
            Self::Microphone => "microphone",
            Self::Input => "input",
            Self::Gamepad => "gamepad",
            Self::Window => "window",
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Error)]
pub enum ClientError {
    #[error(transparent)]
    Decode(#[from] DecodeError),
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
    #[error("failed to spawn the {stage} thread")]
    SpawnStage {
        stage: Stage,
        #[source]
        source: io::Error,
    },
    #[error("the {stage} thread panicked")]
    StagePanicked { stage: Stage },
    #[error("the {stage} thread ended before it was ready")]
    StageNotReady { stage: Stage },
    #[error("host speaks protocol version {theirs}, this client speaks {ours}")]
    VersionMismatch { ours: u16, theirs: u16 },
    #[error("host did not answer the hello within {0:?}")]
    HandshakeTimeout(Duration),
    #[error(
        "the host encodes {encodable} and this client decodes {decodable}, with no format in common"
    )]
    NoCommonFormat {
        decodable: FormatSet,
        encodable: FormatSet,
    },
    #[error("host ended the session before answering the hello")]
    HandshakeAborted,
    #[error("host never acknowledged the hello")]
    HelloUndeliverable,
    #[error("nothing arrived from the host for {0:?}")]
    HostSilent(Duration),
    #[error("the link test was cancelled")]
    LinkTestCancelled,
    #[error("the host never reported what it sent for link test step {step}")]
    LinkTestUnanswered { step: u16 },
    #[error("the host sent {sent} probe datagrams for the first link test step and none arrived")]
    LinkTestNoProbes { sent: u32 },
    #[error("the host sent no probe datagrams for link test step {step}")]
    LinkTestNothingSent { step: u16 },
    #[error("the host ended the session during the link test")]
    LinkTestEndedByHost,
    #[error("audio codec {codec} is not compiled into this client")]
    AudioCodecNotCompiled { codec: AudioCodec },
    #[error("the microphone needs the pipewire feature, or audio.microphone.enabled turned off")]
    MicrophoneNotCompiled,
    #[error("failed to read the host book {path}")]
    HostBookRead {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to write the host book {path}")]
    HostBookWrite {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("host book {path} is corrupt at line {line}")]
    HostBookCorrupt { path: PathBuf, line: usize },
    #[error("failed to render a host profile for the host book")]
    HostProfileRender(#[source] ConfigError),
    #[cfg(target_os = "linux")]
    #[error("failed to connect to the wayland compositor")]
    WaylandConnect(#[source] ConnectError),
    #[cfg(target_os = "linux")]
    #[error("failed to list the wayland globals")]
    WaylandRegistry(#[source] GlobalError),
    #[cfg(target_os = "linux")]
    #[error("the wayland connection failed while querying the display")]
    WaylandDispatch(#[source] DispatchError),
    #[error("the compositor does not implement wp_color_manager_v1")]
    ColorManagementUnsupported,
    #[error("the compositor advertises no outputs")]
    NoOutputs,
    #[error("no output is named {name}")]
    OutputNotFound { name: String },
    #[error("the compositor could not describe the output (cause {cause}): {message}")]
    ImageDescriptionFailed { cause: u32, message: String },
    #[error("the compositor ended the output description without all of its information")]
    ImageInformationIncomplete,
    #[error("the target black level {black_nits} cd/m² is not below the peak {peak_nits} cd/m²")]
    TargetBlackNotBelowPeak { black_nits: f64, peak_nits: f64 },
    #[error("decoded dma-buf plane {plane} names object {object}, which the frame does not have")]
    DmaBufObjectMissing { plane: usize, object: usize },
    #[error("a frame with stacked chroma was decoded as {0}, not 4:2:0")]
    StackedChromaDecodedAs(ChromaSubsampling),
    #[error("a {picture} picture with stacked chroma was decoded at {decoded}, not {expected}")]
    StackedSizeMismatch {
        picture: Resolution,
        decoded: Resolution,
        expected: Resolution,
    },
    #[error("a frame with stacked chroma was decoded into planes that are not semi-planar")]
    StackedPlanesNotSemiPlanar,
    #[error("decoded frame has {found} planes, presentation needs {expected}")]
    PlaneCountMismatch { found: usize, expected: usize },
    #[error(
        "decoded plane {plane} is {found_width}x{found_height}, the frame layout expects {expected_width}x{expected_height}"
    )]
    PlaneShapeMismatch {
        plane: usize,
        found_width: u32,
        found_height: u32,
        expected_width: u32,
        expected_height: u32,
    },
    #[error("decoded plane {plane} holds {found} bytes, short of the {needed} its rows need")]
    PlaneTooShort {
        plane: usize,
        found: usize,
        needed: usize,
    },
    #[error("the window handle does not name a live native surface")]
    WindowHandleInvalid,
    #[error("the window handle is not one this platform's stream window can present into")]
    WindowHandleUnsupported,
    #[cfg(target_os = "macos")]
    #[error("{call} must run on the main thread, where appkit views live")]
    NotOnMainThread { call: &'static str },
    #[cfg(target_os = "macos")]
    #[error("the window handle's view is not in a window")]
    ParentViewWithoutWindow,
    #[cfg(target_os = "macos")]
    #[error("appkit refused the local event monitor that input capture needs")]
    EventMonitorRefused,
    #[cfg(target_os = "macos")]
    #[error("failed to spawn the input capture thread")]
    InputCaptureSpawn(#[source] io::Error),
    #[cfg(target_os = "macos")]
    #[error("the input capture thread panicked")]
    InputCapturePanicked,
    #[cfg(windows)]
    #[error("the win32 call {call} failed")]
    Win32Call {
        call: &'static str,
        #[source]
        source: io::Error,
    },
    #[cfg(windows)]
    #[error("failed to register the {class} window class")]
    WindowClassRegistration {
        class: &'static str,
        #[source]
        source: io::Error,
    },
    #[cfg(windows)]
    #[error("failed to subclass the app window to hide its cursor while input is captured")]
    WindowSubclass,
    #[cfg(target_os = "linux")]
    #[error("the compositor does not offer {interface}, which the stream surface needs")]
    WindowGlobalMissing {
        interface: &'static str,
        #[source]
        source: BindError,
    },
    #[cfg(target_os = "linux")]
    #[error("the wayland connection failed while managing the stream surface")]
    WindowDispatch(#[source] DispatchError),
    #[cfg(target_os = "linux")]
    #[error("the wayland connection failed while following the stream surface's output")]
    OutputFollowRead(#[source] WaylandError),
    #[cfg(target_os = "linux")]
    #[error("waiting on the wayland connection failed while following the stream surface's output")]
    OutputFollowPoll(#[source] io::Error),
    #[error("failed to create a gpu surface for the stream")]
    WindowSurface(#[source] wgpu::CreateSurfaceError),
    #[error("no gpu adapter can present to the stream surface")]
    WindowAdapter(#[source] wgpu::RequestAdapterError),
    #[error(
        "the vaapi decoder device {device} is on gpu {decoder_pci} but the stream surface presents on gpu {adapter_pci}"
    )]
    DecoderAdapterMismatch {
        device: PathBuf,
        decoder_pci: String,
        adapter_pci: String,
    },
    #[error(
        "the media foundation decoder adapter {adapter} ({decoder_luid:#x}) cannot present the stream surface"
    )]
    MediaFoundationAdapterMismatch {
        adapter: MediaFoundationAdapter,
        decoder_luid: u64,
    },
    #[error("failed to open the gpu device for the stream")]
    WindowDevice(#[source] wgpu::RequestDeviceError),
    #[error(
        "the stream surface offers no {format:?} swapchain in the {color_space:?} colour space"
    )]
    SurfaceOutputUnsupported {
        color_space: OutputColorSpace,
        format: OutputFormat,
    },
    #[error("the stream surface does not offer the {mode:?} present mode")]
    PresentModeUnsupported { mode: PresentMode },
    #[error("the stream surface was lost")]
    SurfaceLost,
    #[error("the gpu rejected the stream surface texture")]
    SurfaceValidation,
}
