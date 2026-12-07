use std::{fmt, io};

#[cfg(all(feature = "mediafoundation", windows))]
use rusplay_config::MediaFoundationAdapter;
use rusplay_config::RateControl;
use rusplay_core::{
    BitDepth, ChromaSubsampling, Codec, ColorPrimaries, DrmFourcc, QualityError, Resolution,
};
#[cfg(feature = "nvenc")]
use rusplay_cuda::CudaError;
#[cfg(all(feature = "vaapi", target_os = "linux"))]
use rusplay_va::VaError;
use thiserror::Error;

use crate::{Backend, input::fourcc_text};

#[derive(Debug, Error)]
pub enum EncodeError {
    #[error("the {backend} encoder backend is not compiled into this build")]
    BackendNotCompiled { backend: Backend },
    #[error(
        "no encoder on this machine works: no hardware encoder answered and no software encoder is compiled in"
    )]
    NoEncoderAvailable,
    #[error("the {backend} encoder cannot produce {codec}")]
    CodecUnsupported { backend: Backend, codec: Codec },
    #[error("the {backend} encoder cannot produce {chroma} chroma")]
    ChromaUnsupported {
        backend: Backend,
        chroma: ChromaSubsampling,
    },
    #[error("the {backend} encoder cannot produce {}-bit video", .depth.bits())]
    BitDepthUnsupported { backend: Backend, depth: BitDepth },
    #[error("the {backend} encoder cannot signal {primaries} colour primaries")]
    ColorPrimariesUnsignalable {
        backend: Backend,
        primaries: ColorPrimaries,
    },
    #[error("bitrate of {kbps} kbps is rejected by the {backend} encoder")]
    BitrateRejected { backend: Backend, kbps: u32 },
    #[error("the {backend} encoder does not know the parameter {key}")]
    UnknownParameter { backend: Backend, key: String },
    #[error("the {backend} encoder rejects the value {value:?} for parameter {key}")]
    InvalidParameterValue {
        backend: Backend,
        key: String,
        value: String,
    },
    #[error("the {backend} encoder takes the parameter {first} or {second}, not both")]
    ConflictingParameters {
        backend: Backend,
        first: String,
        second: String,
    },
    #[error("the {backend} driver in use does not take the parameter {key}")]
    DriverParameterUnsupported { backend: Backend, key: String },
    #[error("the {backend} encoder rejects the tune {tune:?}")]
    TuneRejected { backend: Backend, tune: String },
    #[error("the {backend} encoder could not open at {resolution}")]
    OpenFailed {
        backend: Backend,
        resolution: Resolution,
    },
    #[error("the installed {backend} library does not match the headers rusplay was built against")]
    LibraryIncompatible { backend: Backend },
    #[error("the {backend} encoder failed with code {code}")]
    EncodeFailed { backend: Backend, code: i32 },
    #[error("the encoder does not take borrowed planes")]
    PlanesUnsupported,
    #[error("the {backend} encoder takes CPU frames, not GPU memory")]
    CpuFrameRequired { backend: Backend },
    #[error(
        "the {backend} encoder expects {} frames, got {}",
        fourcc_text(*.expected),
        fourcc_text(*.actual)
    )]
    FrameFormatMismatch {
        backend: Backend,
        expected: DrmFourcc,
        actual: DrmFourcc,
    },
    #[error("the {backend} encoder is open at {expected}, got a {actual} frame")]
    FrameResolutionMismatch {
        backend: Backend,
        expected: Resolution,
        actual: Resolution,
    },
    #[error("frame stride of {actual} bytes is below the {minimum} bytes a row needs")]
    FrameStrideTooSmall { minimum: usize, actual: usize },
    #[error("frame stride of {stride} bytes is not a multiple of the {alignment} byte sample size")]
    FrameStrideMisaligned { stride: usize, alignment: usize },
    #[error("frame buffer holds {actual} bytes but its planes need {needed}")]
    FrameBufferTooShort { needed: usize, actual: usize },
    #[error("the {backend} encoder does not support {rate_control:?} rate control")]
    RateControlUnsupported {
        backend: Backend,
        rate_control: RateControl,
    },
    #[error("the {backend} encoder cannot encode at {resolution}")]
    ResolutionUnsupported {
        backend: Backend,
        resolution: Resolution,
    },
    #[cfg(all(feature = "vaapi", target_os = "linux"))]
    #[error(transparent)]
    Va(#[from] VaError),
    #[error("the {backend} reconstruction could not be read")]
    ReconstructionUnreadable {
        backend: Backend,
        #[source]
        source: QualityError,
    },
    #[error("the {backend} encoder returned no reconstruction for the output")]
    ReconstructionMissing { backend: Backend },
    #[error("the {backend} reconstruction could not be read, status {code}")]
    ReconstructionFailed { backend: Backend, code: i32 },
    #[error("the vaapi reconstructed surface is not one the session created")]
    ReconstructionSurfaceMissing,
    #[error("the {backend} reconstruction has the unknown layout {code}")]
    ReconstructionLayoutUnknown { backend: Backend, code: i32 },
    #[error("a {} DMA-BUF needs {expected} planes, the frame has {actual}", fourcc_text(*.fourcc))]
    DmaBufPlaneCount {
        fourcc: DrmFourcc,
        expected: usize,
        actual: usize,
    },
    #[error("could not inspect the frame's DMA-BUF")]
    DmaBufInspect(#[source] io::Error),
    #[error("the encoded frame did not fit the {capacity} byte coded buffer")]
    CodedBufferOverflow { capacity: usize },
    #[cfg(feature = "nvenc")]
    #[error(transparent)]
    Cuda(#[from] CudaError),
    #[error("the {backend} driver supports API {supported}, rusplay needs {required}")]
    DriverTooOld {
        backend: Backend,
        required: ApiVersion,
        supported: ApiVersion,
    },
    #[error("the {backend} driver left {function} out of its function table")]
    DriverFunctionMissing {
        backend: Backend,
        function: &'static str,
    },
    #[error("{call} failed with {status}")]
    Nvenc {
        call: NvencCall,
        status: NvencStatus,
    },
    #[error("the {backend} encoder takes only linear DMA-BUFs, got modifier {modifier:#x}")]
    DmaBufModifierUnsupported { backend: Backend, modifier: u64 },
    #[error(
        "plane {plane} of the DMA-BUF has stride {actual}, the {backend} encoder needs {expected}"
    )]
    DmaBufPlaneStride {
        backend: Backend,
        plane: usize,
        expected: u32,
        actual: u32,
    },
    #[error(
        "plane {plane} of the DMA-BUF starts at {actual}, the {backend} encoder needs {expected}"
    )]
    DmaBufPlaneOffset {
        backend: Backend,
        plane: usize,
        expected: u64,
        actual: u32,
    },
    #[error("the DMA-BUF stride {stride} is not a multiple of {alignment}")]
    DmaBufStrideUnaligned { stride: u32, alignment: u32 },
    #[error("the DMA-BUF holds {actual} bytes but its planes need {needed}")]
    DmaBufTooShort { needed: u64, actual: u64 },
    #[error("the {backend} encoder cannot import an opaque Vulkan memory fd")]
    OpaqueFdUnsupported { backend: Backend },
    #[error("the opaque memory holds {actual} bytes but its planes need {needed}")]
    OpaqueFdTooShort { needed: u64, actual: u64 },
    #[error("the {backend} encoder cannot read a shared texture; it takes shared memory")]
    SharedTextureUnsupported { backend: Backend },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("this thread could not join the COM multithreaded apartment")]
    ComApartment(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("media foundation did not start")]
    MediaFoundationStartup(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the DXGI adapters could not be listed")]
    AdapterEnumeration(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("no DXGI adapter matches the media foundation adapter {adapter}")]
    AdapterMissing { adapter: MediaFoundationAdapter },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transforms could not be listed")]
    MftEnum(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform could not be activated")]
    MftActivate(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform is synchronous, which hardware transforms never are")]
    MftNotAsync,
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform's attributes could not be read or set")]
    MftAttributes(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform has no ICodecAPI")]
    CodecApiMissing(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform refused {property}")]
    CodecApiValue {
        property: &'static str,
        #[source]
        source: windows::core::Error,
    },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("a media type could not be built")]
    MediaTypeBuild(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the {codec} encoder transform refused the {stream} media type")]
    MediaTypeRejected {
        stream: MftStream,
        codec: Codec,
        #[source]
        source: windows::core::Error,
    },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform refused the {message} message")]
    MftMessage {
        message: MftMessage,
        #[source]
        source: windows::core::Error,
    },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform's event queue failed")]
    MftEvent(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform reported an error")]
    MftFailed(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform refused an input sample")]
    MftInput(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the hardware encoder transform's output could not be read")]
    MftOutput(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("an input sample could not be built")]
    SampleBuild(#[source] windows::core::Error),
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("an output sample could not be read")]
    SampleRead(#[source] windows::core::Error),
}

#[cfg(all(feature = "mediafoundation", windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MftStream {
    Input,
    Output,
}

#[cfg(all(feature = "mediafoundation", windows))]
impl fmt::Display for MftStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Input => "input",
            Self::Output => "output",
        })
    }
}

#[cfg(all(feature = "mediafoundation", windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MftMessage {
    BeginStreaming,
    StartOfStream,
}

#[cfg(all(feature = "mediafoundation", windows))]
impl fmt::Display for MftMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BeginStreaming => "begin streaming",
            Self::StartOfStream => "start of stream",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApiVersion {
    pub major: u32,
    pub minor: u32,
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NvencCall {
    CreateInstance,
    GetMaxSupportedVersion,
    OpenEncodeSessionEx,
    GetEncodeGuids,
    GetInputFormats,
    GetEncodeCaps,
    GetEncodePresetConfigEx,
    InitializeEncoder,
    ReconfigureEncoder,
    CreateInputBuffer,
    LockInputBuffer,
    CreateBitstreamBuffer,
    LockBitstream,
    RegisterResource,
    MapInputResource,
    EncodePicture,
}

impl fmt::Display for NvencCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CreateInstance => "NvEncodeAPICreateInstance",
            Self::GetMaxSupportedVersion => "NvEncodeAPIGetMaxSupportedVersion",
            Self::OpenEncodeSessionEx => "nvEncOpenEncodeSessionEx",
            Self::GetEncodeGuids => "nvEncGetEncodeGUIDs",
            Self::GetInputFormats => "nvEncGetInputFormats",
            Self::GetEncodeCaps => "nvEncGetEncodeCaps",
            Self::GetEncodePresetConfigEx => "nvEncGetEncodePresetConfigEx",
            Self::InitializeEncoder => "nvEncInitializeEncoder",
            Self::ReconfigureEncoder => "nvEncReconfigureEncoder",
            Self::CreateInputBuffer => "nvEncCreateInputBuffer",
            Self::LockInputBuffer => "nvEncLockInputBuffer",
            Self::CreateBitstreamBuffer => "nvEncCreateBitstreamBuffer",
            Self::LockBitstream => "nvEncLockBitstream",
            Self::RegisterResource => "nvEncRegisterResource",
            Self::MapInputResource => "nvEncMapInputResource",
            Self::EncodePicture => "nvEncEncodePicture",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvencStatus(pub i32);

impl NvencStatus {
    const NAMES: [&'static str; 27] = [
        "success",
        "no encode device",
        "unsupported device",
        "invalid encoder device",
        "invalid device",
        "device does not exist",
        "invalid pointer",
        "invalid event",
        "invalid parameter",
        "invalid call",
        "out of memory",
        "encoder not initialized",
        "unsupported parameter",
        "lock busy",
        "not enough buffer",
        "invalid version",
        "map failed",
        "need more input",
        "encoder busy",
        "event not registered",
        "generic error",
        "incompatible client key",
        "unimplemented",
        "resource register failed",
        "resource not registered",
        "resource not mapped",
        "need more output",
    ];
}

impl fmt::Display for NvencStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = usize::try_from(self.0)
            .ok()
            .and_then(|index| Self::NAMES.get(index));
        match name {
            Some(name) => write!(f, "{name} ({})", self.0),
            None => write!(f, "nvenc status {}", self.0),
        }
    }
}
