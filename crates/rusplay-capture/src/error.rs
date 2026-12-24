use std::{io, path::PathBuf};

use rusplay_config::SourceKind;
use thiserror::Error;

use crate::DrmFourcc;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[cfg(target_os = "linux")]
    #[error("screencast portal request failed")]
    Portal(#[from] ashpd::Error),
    #[error("the portal returned no streams")]
    NoStreams,
    #[error("the portal does not offer {requested:?} sources")]
    SourceUnavailable { requested: SourceKind },
    #[error("the pipewire stream ended")]
    StreamEnded,
    #[cfg(all(feature = "pipewire", target_os = "linux"))]
    #[error("pipewire call failed")]
    PipeWire(#[from] pipewire::Error),
    #[error("the pipewire stream entered the error state: {message}")]
    StreamFailed { message: String },
    #[error("the pipewire thread could not be spawned")]
    ThreadSpawn(#[source] io::Error),
    #[error("the pipewire thread exited before the stream connected")]
    ThreadExited,
    #[cfg(target_os = "linux")]
    #[error("the game capture socket could not be opened")]
    GameListen(#[source] rusplay_gamecap::GamecapError),
    #[error("the game capture thread could not be spawned")]
    GameThreadSpawn(#[source] io::Error),
    #[error("the game capture listener stopped")]
    GameListenerEnded,
    #[error("failed to serialize the spa param {param}")]
    PodSerialize { param: u32 },
    #[error("neither XDG_STATE_HOME nor HOME names an absolute directory for the restore token")]
    NoStateDirectory,
    #[error("failed to read the restore token from {path}")]
    RestoreTokenRead { path: PathBuf, source: io::Error },
    #[error("failed to write the restore token to {path}")]
    RestoreTokenWrite { path: PathBuf, source: io::Error },
    #[error("the negotiated format pod could not be parsed")]
    FormatPodMalformed,
    #[error("the negotiated format lacks spa property {key}")]
    FormatPropertyMissing { key: u32 },
    #[error("spa video format {spa_format} has no drm fourcc mapping")]
    UnsupportedVideoFormat { spa_format: u32 },
    #[error("spa transfer function {spa_transfer} has no matching transfer function")]
    TransferUnsupported { spa_transfer: u32 },
    #[error("spa colour primaries {spa_primaries} have no matching primaries")]
    PrimariesUnsupported { spa_primaries: u32 },
    #[error("a frame arrived before the format was negotiated")]
    FormatNotNegotiated,
    #[error("buffer data of type {data_type} is not supported")]
    UnsupportedBufferData { data_type: u32 },
    #[error("buffer chunk at offset {offset} with size {size} exceeds the {mapped} mapped bytes")]
    ChunkOutOfBounds {
        offset: u32,
        size: u32,
        mapped: usize,
    },
    #[error("the buffer carries no planes")]
    NoPlanes,
    #[error("failed to duplicate a dma-buf fd")]
    DmaBufDup(#[source] io::Error),
    #[error("failed to stat a dma-buf fd")]
    DmaBufStat(#[source] io::Error),
    #[error("dma-buf plane {plane} lives in a different buffer than plane 0")]
    DmaBufPlanesSplit { plane: usize },
    #[error("buffer stride {stride} is invalid for width {width} of format {format:?}")]
    InvalidStride {
        stride: i32,
        width: u32,
        format: DrmFourcc,
    },
    #[cfg(windows)]
    #[error("the capture thread could not be spawned")]
    CaptureThreadSpawn(#[source] io::Error),
    #[cfg(windows)]
    #[error("the capture thread exited before the capture started")]
    CaptureThreadExited,
    #[cfg(windows)]
    #[error("CreateDXGIFactory1 failed")]
    DxgiFactory(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("reading a dxgi adapter description failed")]
    DxgiAdapter(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("reading a dxgi output description failed")]
    DxgiOutputDescription(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("display {name} is no longer attached")]
    DxgiOutputMissing { name: String },
    #[cfg(windows)]
    #[error("the desktop has no output to capture")]
    DesktopOutputsMissing,
    #[cfg(windows)]
    #[error("D3D11CreateDevice failed for the capture adapter")]
    D3d11Device(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("a d3d11 call returned no object")]
    D3d11DeviceMissing,
    #[cfg(windows)]
    #[error("desktop duplication could not start")]
    Duplicate(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("desktop duplication lost access to the display")]
    DuplicationLost,
    #[cfg(windows)]
    #[error("acquiring a duplicated frame failed")]
    AcquireFrame(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("creating a capture texture failed")]
    CaptureTexture(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("creating a shared handle for a capture texture failed")]
    CaptureSharedHandle(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("duplicating a capture texture handle failed")]
    CaptureHandleDuplicate(#[source] io::Error),
    #[cfg(windows)]
    #[error("mapping a capture staging texture failed")]
    CaptureMap(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("waiting for a capture copy failed")]
    CaptureSync(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("a capture copy did not finish within a second")]
    CaptureCopyTimeout,
    #[cfg(windows)]
    #[error("capture.source is window, but capture.window names no window")]
    CapturedWindowUnnamed,
    #[cfg(windows)]
    #[error("no open window has the program or title \"{wanted}\" that capture.window names")]
    CapturedWindowNotFound { wanted: String },
    #[cfg(windows)]
    #[error("the captured window closed")]
    CapturedWindowClosed,
    #[cfg(windows)]
    #[error("this version of windows cannot capture a window")]
    WindowCaptureUnsupported,
    #[cfg(windows)]
    #[error("the window capture could not be set up")]
    WindowCaptureSetup(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("windows refused to capture the window")]
    WindowCaptureRefused(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("resizing the window capture failed")]
    WindowCaptureResize(#[source] windows::core::Error),
    #[cfg(windows)]
    #[error("reading a captured window frame failed")]
    WindowFrame(#[source] windows::core::Error),
}
