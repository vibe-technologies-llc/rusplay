#[cfg(target_os = "linux")]
use ash::vk;
use rusplay_core::{ChromaSubsampling, PixelFormat, QualityError, Resolution, TransferFunction};
#[cfg(target_os = "linux")]
use rustix::io::Errno;
use thiserror::Error;
#[cfg(windows)]
use windows::core::Error as WindowsError;

#[cfg(target_os = "linux")]
use crate::{MemoryHandle, dmabuf::fourcc_name};
use crate::{PlaneLayout, TexelPacking};

#[derive(Clone, Debug, PartialEq, Error)]
pub enum ScaleError {
    #[error("source resolution {0} has no pixels")]
    EmptySource(Resolution),
    #[error("target resolution {0} has no pixels")]
    EmptyTarget(Resolution),
    #[error("antiringing strength {0} is outside 0.0..=1.0")]
    AntiringingOutOfRange(f32),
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
    #[error("sigmoid center {0} is outside 0.0..=1.0")]
    SigmoidCenterOutOfRange(f32),
    #[error("sigmoid slope {0} is outside 1.0..=20.0")]
    SigmoidSlopeOutOfRange(f32),
    #[error("decoding the {0:?} transfer function to linear light is not supported")]
    LinearOutputTransferUnsupported(TransferFunction),
    #[error("a {format:?} texture cannot be read as {packing:?} texels")]
    LineariseSourceFormat {
        format: wgpu::TextureFormat,
        packing: TexelPacking,
    },
    #[error("hdr reference white {0} nits is outside 1..=10000")]
    ReferenceWhiteOutOfRange(u32),
    #[error("hdr peak luminance {0} nits is outside 1..=10000")]
    PeakLuminanceOutOfRange(u32),
    #[error("row alignment {0} is not a power of two of at least 4 bytes")]
    RowAlignmentInvalid(u32),
    #[error("extent alignment {0} is not a power of two")]
    ExtentAlignmentInvalid(u32),
    #[error("a stacked frame carries 4:4:4 chroma, not {0}")]
    StackedChroma(ChromaSubsampling),
    #[error("a stacked frame pads its extent to at most 64 samples, not {0}")]
    StackedExtentAlignment(u32),
    #[error("a stacked picture is coded as 4:2:0, not {0}")]
    StackedCodedChroma(ChromaSubsampling),
    #[error("a stacked picture is {coded}, its layout needs {expected}")]
    StackedCodedSize {
        coded: Resolution,
        expected: Resolution,
    },
    #[error("a stacked picture could not be taken apart")]
    StackedSamples(#[source] QualityError),
    #[error("a frame of {bytes} bytes exceeds the addressable 16 GiB")]
    FrameTooLarge { bytes: u64 },
    #[error("reference white {0} cd/m² is outside 0..=10000")]
    ReferenceWhiteNitsOutOfRange(f64),
    #[error("peak luminance {0} cd/m² is outside 0..=10000")]
    PeakNitsOutOfRange(f64),
    #[error("black level {black_nits} cd/m² is not between 0 and the peak {peak_nits} cd/m²")]
    BlackNitsOutOfRange { black_nits: f64, peak_nits: f64 },
    #[error("gamut mapping knee {0} is outside 0.0..1.0")]
    GamutKneeOutOfRange(f64),
    #[error("peak detection percentile {0} is outside 0..=100")]
    PeakPercentileOutOfRange(f64),
    #[error("peak detection must smooth over at least one frame")]
    ZeroSmoothingFrames,
    #[error("scene cut threshold {0} dB is not a positive number")]
    SceneThresholdOutOfRange(f64),
    #[error("colour lut size {0} is outside the supported range or the device's 3d texture limit")]
    LutSizeOutOfRange(u32),
    #[error("dynamic peak detection cannot be fused into the unpack")]
    ChainDynamicPeak,
    #[error("a fused colour chain needs the unpack to output encoded values")]
    ChainInputNotEncoded,
    #[error("the colour chain decodes {chain:?} input, the frame is {frame:?}")]
    ChainTransferMismatch {
        chain: TransferFunction,
        frame: TransferFunction,
    },
    #[error("dynamic peak detection cannot be baked into a colour lut")]
    LutDynamicPeak,
    #[error("highlight gamut mapping is discontinuous and cannot be baked into a colour lut")]
    LutHighlightMapping,
    #[error("a colour lut lookup needs the unpack to output encoded values")]
    LutInputNotEncoded,
    #[error("the colour lut was baked for {lut:?} input, the frame is {frame:?}")]
    LutTransferMismatch {
        lut: TransferFunction,
        frame: TransferFunction,
    },
    #[error("a colour conversion matrix is singular")]
    SingularColorMatrix,
    #[error("the yuv frame was created for a different layout than the converter's")]
    FrameLayoutMismatch,
    #[cfg(target_os = "linux")]
    #[error(
        "the device was created without dma-buf import (VK_EXT_external_memory_dma_buf and VK_EXT_image_drm_format_modifier)"
    )]
    DmaBufImportUnavailable,
    #[cfg(target_os = "linux")]
    #[error("dma-buf import needs the vulkan backend")]
    DmaBufNeedsVulkan,
    #[cfg(target_os = "linux")]
    #[error("dma-buf format {} cannot be imported", fourcc_name(*.0))]
    DmaBufFormatUnsupported(u32),
    #[cfg(target_os = "linux")]
    #[error("dma-buf format {} with modifier {modifier:#018x} cannot be imported", fourcc_name(*fourcc))]
    DmaBufModifierUnsupported { fourcc: u32, modifier: u64 },
    #[cfg(target_os = "linux")]
    #[error(
        "dma-buf format {} with modifier {modifier:#018x} needs {expected} planes, the buffer has {found}",
        fourcc_name(*fourcc)
    )]
    DmaBufPlaneCount {
        fourcc: u32,
        modifier: u64,
        expected: usize,
        found: usize,
    },
    #[cfg(target_os = "linux")]
    #[error("dma-buf plane {plane} lives in another buffer than plane 0")]
    DmaBufPlanesSplit { plane: usize },
    #[cfg(target_os = "linux")]
    #[error("dma-buf plane {plane} starts at {offset}, past the buffer's {size} bytes")]
    DmaBufPlaneOutOfBounds {
        plane: usize,
        offset: u64,
        size: u64,
    },
    #[cfg(target_os = "linux")]
    #[error("a {width}x{height} dma-buf plane exceeds what the device can import")]
    DmaBufExtentUnsupported { width: u32, height: u32 },
    #[cfg(target_os = "linux")]
    #[error("failed to duplicate a dma-buf file descriptor")]
    DmaBufFdDup(#[source] Errno),
    #[cfg(target_os = "linux")]
    #[error("failed to stat a dma-buf file descriptor")]
    DmaBufFdStat(#[source] Errno),
    #[cfg(target_os = "linux")]
    #[error("waiting for a dma-buf's write fences failed")]
    DmaBufFencePoll(#[source] Errno),
    #[cfg(target_os = "linux")]
    #[error("exporting a dma-buf's write fences as a sync file failed")]
    DmaBufFenceExport(#[source] Errno),
    #[cfg(target_os = "linux")]
    #[error("the device was created without VK_KHR_external_semaphore_fd sync file import")]
    GpuFenceWaitUnavailable,
    #[cfg(target_os = "linux")]
    #[error("vkCreateSemaphore failed for a dma-buf fence")]
    GpuFenceSemaphoreCreate(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("vkImportSemaphoreFdKHR failed for a dma-buf fence")]
    GpuFenceSemaphoreImport(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("vkCreateImage failed for a dma-buf import")]
    DmaBufImageCreate(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("vkGetMemoryFdPropertiesKHR failed for a dma-buf")]
    DmaBufMemoryProperties(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("no memory type can hold both the image and the dma-buf")]
    DmaBufNoMemoryType,
    #[cfg(target_os = "linux")]
    #[error("vkAllocateMemory failed to import a dma-buf")]
    DmaBufMemoryImport(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("vkBindImageMemory failed for an imported dma-buf")]
    DmaBufMemoryBind(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error(
        "dma-buf format {} does not hold {format:?} frames in a {layout:?} layout",
        fourcc_name(*fourcc)
    )]
    DmaBufFormatMismatch {
        fourcc: u32,
        format: PixelFormat,
        layout: PlaneLayout,
    },
    #[error("{found:?} planes do not hold {format:?} frames in a {layout:?} layout")]
    NormalizedPlanesMismatch {
        found: PixelFormat,
        format: PixelFormat,
        layout: PlaneLayout,
    },
    #[error("{found} planes are smaller than the {needed} frame")]
    PlanesTooSmall {
        found: Resolution,
        needed: Resolution,
    },
    #[cfg(target_os = "linux")]
    #[error("a {found} dma-buf is smaller than the {needed} frame")]
    DmaBufTooSmall {
        found: Resolution,
        needed: Resolution,
    },
    #[cfg(target_os = "linux")]
    #[error("the device cannot export {0:?} memory")]
    MemoryExportUnavailable(MemoryHandle),
    #[cfg(target_os = "linux")]
    #[error("memory export needs the vulkan backend")]
    MemoryExportNeedsVulkan,
    #[cfg(target_os = "linux")]
    #[error("vkCreateBuffer failed for an exportable frame")]
    MemoryExportBufferCreate(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("no memory type can hold an exportable frame")]
    MemoryExportNoMemoryType,
    #[cfg(target_os = "linux")]
    #[error("vkAllocateMemory failed for an exportable frame")]
    MemoryExportAllocate(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("vkBindBufferMemory failed for an exportable frame")]
    MemoryExportBind(#[source] vk::Result),
    #[cfg(target_os = "linux")]
    #[error("vkGetMemoryFdKHR failed to export a frame")]
    MemoryExportFd(#[source] vk::Result),
    #[cfg(windows)]
    #[error("shared texture import needs the dx12 backend")]
    SharedMemoryNeedsDx12,
    #[cfg(windows)]
    #[error("ID3D12Device::OpenSharedHandle failed for a shared texture")]
    SharedTextureOpen(#[source] WindowsError),
    #[cfg(windows)]
    #[error("opening a shared texture returned no resource")]
    SharedTextureMissing,
    #[cfg(windows)]
    #[error("shared texture dxgi format {0} cannot be imported")]
    SharedTextureFormatUnsupported(i32),
    #[cfg(windows)]
    #[error("a {width}x{height} shared texture exceeds what the device can import")]
    SharedTextureExtentUnsupported { width: u64, height: u32 },
    #[cfg(windows)]
    #[error("memory export needs the dx12 backend")]
    MemoryExportNeedsDx12,
    #[cfg(windows)]
    #[error("ID3D12Device::CreateCommittedResource failed for an exportable frame")]
    MemoryExportCreate(#[source] WindowsError),
    #[cfg(windows)]
    #[error("creating an exportable frame returned no resource")]
    MemoryExportMissing,
    #[cfg(windows)]
    #[error("ID3D12Device::CreateSharedHandle failed for an exportable frame")]
    MemoryExportSharedHandle(#[source] WindowsError),
}
