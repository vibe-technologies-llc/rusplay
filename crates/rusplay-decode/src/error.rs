use std::{fmt, io};

#[cfg(all(feature = "mediafoundation", windows))]
use rusplay_config::MediaFoundationAdapter;
use rusplay_core::{ChromaSubsampling, Codec};
#[cfg(feature = "nvdec")]
use rusplay_cuda::{CudaError, CudaStatus};
#[cfg(all(feature = "vaapi", target_os = "linux"))]
use rusplay_va::VaError;
use thiserror::Error;
#[cfg(all(feature = "mediafoundation", windows))]
use windows::core::Error as WindowsError;

use crate::Backend;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("the {backend} decoder backend is not compiled into this build")]
    BackendNotCompiled { backend: Backend },
    #[error(
        "no decoder on this machine works: no hardware decoder answered and no software decoder is compiled in"
    )]
    NoDecoderAvailable,
    #[error("the {backend} decoder cannot decode {codec}")]
    CodecUnsupported { backend: Backend, codec: Codec },
    #[error("received a frame of {found}, but the decoder was opened for {expected}")]
    CodecMismatch { expected: Codec, found: Codec },
    #[error("the {backend} decoder cannot output {codec} with {chroma} chroma")]
    ChromaUnsupported {
        backend: Backend,
        codec: Codec,
        chroma: ChromaSubsampling,
    },
    #[error("the {backend} decoder cannot output {codec} at {bits} bits per sample")]
    BitDepthUnsupported {
        backend: Backend,
        codec: Codec,
        bits: u8,
    },
    #[error(
        "the {backend} decoder received a monochrome {codec} stream, which has no chroma planes"
    )]
    Monochrome { backend: Backend, codec: Codec },
    #[error("{0} software decoder threads is more than rav1d accepts")]
    DecoderThreadsOutOfRange(u32),
    #[error("rav1d failed to open a decoder")]
    Rav1dOpen(#[source] io::Error),
    #[error("rav1d failed to allocate a {size} byte input buffer")]
    Rav1dDataAlloc { size: usize },
    #[error("rav1d rejected the input data")]
    Rav1dSendData(#[source] io::Error),
    #[error("rav1d failed to output a picture")]
    Rav1dGetPicture(#[source] io::Error),
    #[cfg(feature = "ffmpeg")]
    #[error("this build of libavcodec has no {codec} decoder")]
    FfmpegDecoderMissing { codec: Codec },
    #[cfg(feature = "ffmpeg")]
    #[error("{call} failed with status {status}")]
    Ffmpeg { call: FfmpegCall, status: i32 },
    #[cfg(feature = "ffmpeg")]
    #[error("{call} returned null")]
    FfmpegAlloc { call: FfmpegCall },
    #[cfg(feature = "ffmpeg")]
    #[error("libavcodec marked a {codec} picture corrupt")]
    FfmpegCorruptPicture { codec: Codec },
    #[cfg(feature = "ffmpeg")]
    #[error("libavcodec returned {codec} picture format {format}")]
    FfmpegPictureFormat { codec: Codec, format: i32 },
    #[cfg(feature = "ffmpeg")]
    #[error("a {codec} packet of {bytes} bytes does not fit a libavcodec packet")]
    FfmpegPacketTooLarge { codec: Codec, bytes: usize },
    #[cfg(feature = "ffmpeg")]
    #[error("libavcodec returned {codec} plane {plane} with stride {stride} over {height} rows")]
    FfmpegPlaneLayout {
        codec: Codec,
        plane: u8,
        stride: i32,
        height: u32,
    },
    #[cfg(all(feature = "vaapi", target_os = "linux"))]
    #[error(transparent)]
    Va(#[from] VaError),
    #[error("the vaapi driver has no decoder for {codec} profile {profile}")]
    ProfileUnsupported { codec: Codec, profile: u8 },
    #[error("malformed {codec} {unit}: {reason}")]
    Malformed {
        codec: Codec,
        unit: BitstreamUnit,
        reason: String,
    },
    #[error(
        "{codec} crops {left} columns from the left and {top} rows from the top, which the decoder cannot carry to the client"
    )]
    CropOriginUnsupported { codec: Codec, left: u64, top: u64 },
    #[error("{codec} {unit} {id} is referenced before it was received")]
    MissingParameterSet {
        codec: Codec,
        unit: BitstreamUnit,
        id: u8,
    },
    #[error("{codec} picture {poc} predicts from a picture the decoder does not hold")]
    ReferenceMissing { codec: Codec, poc: i32 },
    #[error("all {capacity} decode surfaces are in use")]
    SurfacePoolExhausted { capacity: usize },
    #[error("the vaapi driver exported a surface as {layers} layers instead of one")]
    ExportLayers { layers: u32 },
    #[error("vaapi CPU copy does not support image format {fourcc:#010x}")]
    ReadbackFormat { fourcc: u32 },
    #[error("vaapi CPU copy object {object} size {size} exceeds the import limit")]
    ReadbackObjectSize { object: usize, size: u64 },
    #[error("vaapi CPU copy plane {plane} object index {object} exceeds the import limit")]
    ReadbackObjectIndex { plane: usize, object: usize },
    #[error("vaapi CPU copy plane {plane} offset {offset} exceeds the import limit")]
    ReadbackPlaneOffset { plane: usize, offset: u64 },
    #[error("vaapi CPU copy plane {plane} pitch {pitch} exceeds the import limit")]
    ReadbackPlanePitch { plane: usize, pitch: u64 },
    #[error(
        "vaapi CPU copy plane {plane} row at {offset} with {bytes} bytes exceeds its {size} byte image"
    )]
    ReadbackPlane {
        plane: usize,
        offset: usize,
        bytes: usize,
        size: usize,
    },
    #[cfg(feature = "nvdec")]
    #[error(transparent)]
    Cuda(#[from] CudaError),
    #[cfg(feature = "nvdec")]
    #[error("{call} failed with {status}")]
    Cuvid { call: CuvidCall, status: CudaStatus },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("{call} failed")]
    MediaFoundation {
        call: MediaFoundationCall,
        #[source]
        source: WindowsError,
    },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("{call} succeeded without returning its object")]
    MediaFoundationNoObject { call: MediaFoundationCall },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("a {bytes} byte packet does not fit a media foundation buffer")]
    MediaFoundationPacketTooLarge { bytes: usize },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("there is no display adapter {adapter}")]
    AdapterMissing { adapter: MediaFoundationAdapter },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("no media foundation transform decodes {codec}")]
    MediaFoundationTransformMissing { codec: Codec },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("no media foundation {codec} decoder outputs d3d11 textures")]
    MediaFoundationNotD3d11Aware { codec: Codec },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the media foundation {codec} decoder offers neither nv12 nor p010 output")]
    MediaFoundationOutputTypeMissing { codec: Codec },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the media foundation {codec} decoder output a sample without a d3d11 texture")]
    MediaFoundationOutputNotTexture { codec: Codec },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error(
        "the media foundation {codec} decoder changed its output format {changes} times in a row"
    )]
    MediaFoundationStreamChangeLoop { codec: Codec, changes: u32 },
    #[cfg(all(feature = "mediafoundation", windows))]
    #[error("the gpu did not finish copying a decoded {codec} picture within {waited_ms} ms")]
    SharedTextureCopyTimeout { codec: Codec, waited_ms: u64 },
    #[error("the {backend} decoder cannot decode {codec} at {width}x{height}")]
    ResolutionUnsupported {
        backend: Backend,
        codec: Codec,
        width: u32,
        height: u32,
    },
    #[error("the nvdec parser delivered a {codec} picture before its sequence")]
    PictureBeforeSequence { codec: Codec },
    #[error(transparent)]
    Av1Syntax(#[from] Av1SyntaxError),
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum Av1SyntaxError {
    #[error("the av1 {unit} ends before its last syntax element")]
    Truncated { unit: BitstreamUnit },
    #[error("av1 sequence profile {0} is reserved")]
    ReservedProfile(u32),
    #[error("an av1 frame header arrived before any sequence header")]
    FrameBeforeSequenceHeader,
    #[error("the av1 frame header uses reference slot {slot}, which holds no known frame")]
    EmptyReferenceSlot { slot: u8 },
    #[error(
        "av1 short reference signalling names slot {slot}, which is not before the current frame"
    )]
    ShortSignalledReferenceNotPast { slot: u8 },
    #[error("the av1 frame uses superres on a {width} pixel wide frame without downscaling it")]
    SuperresWithoutDownscale { width: u32 },
    #[error("{0} av1 tile columns is more than the 64 the format allows")]
    TileColumnsOutOfRange(u32),
    #[error("{0} av1 tile rows is more than the 64 the format allows")]
    TileRowsOutOfRange(u32),
    #[error("av1 context_update_tile_id {tile} is not one of the frame's {tiles} tiles")]
    ContextUpdateTileOutOfRange { tile: u32, tiles: u32 },
    #[error("an av1 frame obu signals show_existing_frame")]
    ShowExistingFrameInFrameObu,
    #[error("a new av1 frame header arrived before the previous frame's last tile")]
    FrameHeaderDuringFrame,
    #[error("an av1 redundant frame header arrived without the frame it repeats")]
    RedundantFrameHeaderWithoutFrame,
    #[error("an av1 tile group arrived without a frame header")]
    TileGroupWithoutFrameHeader,
    #[error(
        "av1 tile group covers tiles {start} to {end}, but the frame expects tile {expected} next of {tiles}"
    )]
    TileGroupOutOfOrder {
        start: u32,
        end: u32,
        expected: u32,
        tiles: u32,
    },
    #[error("av1 tile {tile} claims {size} bytes, but only {remaining} remain in its tile group")]
    TileSizePastData {
        tile: u32,
        size: u64,
        remaining: u64,
    },
    #[error("av1 tile {tile} has no data")]
    EmptyTile { tile: u32 },
    #[error(
        "cros-codecs misreads the frame headers of av1 sequences that carry decoder model info"
    )]
    DecoderModelUnsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitstreamUnit {
    NalUnit,
    VideoParameterSet,
    SequenceParameterSet,
    PictureParameterSet,
    SliceHeader,
    Obu,
    SequenceHeader,
    FrameHeader,
    TileGroup,
}

impl fmt::Display for BitstreamUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NalUnit => "nal unit",
            Self::VideoParameterSet => "video parameter set",
            Self::SequenceParameterSet => "sequence parameter set",
            Self::PictureParameterSet => "picture parameter set",
            Self::SliceHeader => "slice header",
            Self::Obu => "obu",
            Self::SequenceHeader => "sequence header",
            Self::FrameHeader => "frame header",
            Self::TileGroup => "tile group",
        })
    }
}

#[cfg(feature = "ffmpeg")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfmpegCall {
    AllocContext,
    Open,
    SendPacket,
    ReceiveFrame,
    AllocPacket,
    AllocFrame,
}

#[cfg(feature = "ffmpeg")]
impl fmt::Display for FfmpegCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AllocContext => "avcodec_alloc_context3",
            Self::Open => "avcodec_open2",
            Self::SendPacket => "avcodec_send_packet",
            Self::ReceiveFrame => "avcodec_receive_frame",
            Self::AllocPacket => "av_packet_alloc",
            Self::AllocFrame => "av_frame_alloc",
        })
    }
}

#[cfg(feature = "nvdec")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CuvidCall {
    GetDecoderCaps,
    CreateDecoder,
    DecodePicture,
    MapVideoFrame,
    CreateVideoParser,
    ParseVideoData,
}

#[cfg(feature = "nvdec")]
impl fmt::Display for CuvidCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::GetDecoderCaps => "cuvidGetDecoderCaps",
            Self::CreateDecoder => "cuvidCreateDecoder",
            Self::DecodePicture => "cuvidDecodePicture",
            Self::MapVideoFrame => "cuvidMapVideoFrame64",
            Self::CreateVideoParser => "cuvidCreateVideoParser",
            Self::ParseVideoData => "cuvidParseVideoData",
        })
    }
}

#[cfg(all(feature = "mediafoundation", windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaFoundationCall {
    InitializeCom,
    Startup,
    CreateDxgiFactory,
    EnumAdapters,
    AdapterDescription,
    CreateDevice,
    DeviceInterface,
    CreateDeviceManager,
    ResetDevice,
    DecoderProfile,
    EnumTransforms,
    ActivateTransform,
    TransformAttributes,
    SetLowLatency,
    SetD3dManager,
    CreateMediaType,
    SetMediaTypeAttribute,
    SetInputType,
    OutputAvailableType,
    SetOutputType,
    OutputCurrentType,
    OutputTypeAttribute,
    OutputStreamInfo,
    BeginStreaming,
    CreateSample,
    CreateBuffer,
    LockBuffer,
    ProcessInput,
    ProcessOutput,
    Drain,
    SampleBuffer,
    TextureOfBuffer,
    CreateTexture,
    CreateSharedHandle,
    CreateQuery,
    QueryData,
}

#[cfg(all(feature = "mediafoundation", windows))]
impl fmt::Display for MediaFoundationCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InitializeCom => "CoInitializeEx",
            Self::Startup => "MFStartup",
            Self::CreateDxgiFactory => "CreateDXGIFactory1",
            Self::EnumAdapters => "IDXGIFactory1::EnumAdapters1",
            Self::AdapterDescription => "IDXGIAdapter1::GetDesc1",
            Self::CreateDevice => "D3D11CreateDevice",
            Self::DeviceInterface => "ID3D11Device::QueryInterface",
            Self::CreateDeviceManager => "MFCreateDXGIDeviceManager",
            Self::ResetDevice => "IMFDXGIDeviceManager::ResetDevice",
            Self::DecoderProfile => "ID3D11VideoDevice::GetVideoDecoderProfile",
            Self::EnumTransforms => "MFTEnumEx",
            Self::ActivateTransform => "IMFActivate::ActivateObject",
            Self::TransformAttributes => "IMFTransform::GetAttributes",
            Self::SetLowLatency => "IMFAttributes::SetUINT32(MF_LOW_LATENCY)",
            Self::SetD3dManager => "IMFTransform::ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER)",
            Self::CreateMediaType => "MFCreateMediaType",
            Self::SetMediaTypeAttribute => "IMFMediaType::SetGUID",
            Self::SetInputType => "IMFTransform::SetInputType",
            Self::OutputAvailableType => "IMFTransform::GetOutputAvailableType",
            Self::SetOutputType => "IMFTransform::SetOutputType",
            Self::OutputCurrentType => "IMFTransform::GetOutputCurrentType",
            Self::OutputTypeAttribute => "IMFMediaType::GetUINT64(MF_MT_FRAME_SIZE)",
            Self::OutputStreamInfo => "IMFTransform::GetOutputStreamInfo",

            Self::BeginStreaming => {
                "IMFTransform::ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING)"
            }

            Self::CreateSample => "MFCreateSample",
            Self::CreateBuffer => "MFCreateMemoryBuffer",
            Self::LockBuffer => "IMFMediaBuffer::Lock",
            Self::ProcessInput => "IMFTransform::ProcessInput",
            Self::ProcessOutput => "IMFTransform::ProcessOutput",
            Self::Drain => "IMFTransform::ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN)",
            Self::SampleBuffer => "IMFSample::GetBufferByIndex",
            Self::TextureOfBuffer => "IMFDXGIBuffer::GetResource",
            Self::CreateTexture => "ID3D11Device::CreateTexture2D",
            Self::CreateSharedHandle => "IDXGIResource1::CreateSharedHandle",
            Self::CreateQuery => "ID3D11Device::CreateQuery",
            Self::QueryData => "ID3D11DeviceContext::GetData",
        })
    }
}

#[cfg(all(feature = "mediafoundation", windows))]
pub(crate) fn media_foundation(
    call: MediaFoundationCall,
) -> impl FnOnce(WindowsError) -> DecodeError {
    move |source| DecodeError::MediaFoundation { call, source }
}

#[cfg(test)]
pub(crate) fn is_device_open(error: &DecodeError) -> bool {
    #[cfg(all(feature = "vaapi", target_os = "linux"))]
    {
        matches!(error, DecodeError::Va(VaError::DeviceOpen { .. }))
    }
    #[cfg(not(all(feature = "vaapi", target_os = "linux")))]
    {
        let _ = error;
        false
    }
}
