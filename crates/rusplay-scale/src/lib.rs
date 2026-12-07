#![recursion_limit = "256"]

#[cfg(test)]
mod bench;
mod bessel;
mod color;
mod convert;
#[cfg(windows)]
mod d3d12;
mod deband;
mod device;
#[cfg(target_os = "linux")]
mod dmabuf;
mod error;
#[cfg(any(target_os = "linux", windows))]
mod export;
mod fault;
mod gpu;
#[cfg(test)]
mod hardware;
mod kernel;
mod linearise;
mod polar;
#[cfg(test)]
mod reference;
mod scaler;
mod scrgb;
mod shaping;
mod sigmoid;
mod table;
mod taps;
#[cfg(test)]
mod testing;
#[cfg(all(target_os = "linux", any(test, feature = "udmabuf")))]
pub mod udmabuf;
mod unpack;

#[cfg(windows)]
pub use crate::d3d12::{
    SharedPlanarFormat, SharedPlanes, SharedTexture, SharedTextureFormat, SharedTextureImporter,
    adapter_luid,
};
#[cfg(not(target_os = "linux"))]
pub use crate::device::request_fence_wait_device;
#[cfg(any(target_os = "linux", windows))]
pub use crate::export::{ExportedFrame, MemoryHandle, can_export};
pub use crate::{
    color::{
        ColorChain, ColorChainSettings, ColorLut, ColorLutSettings, ColorMapSettings, ColorMapper,
        ColorPlan, ColorVolume, DEFAULT_LUT_SIZE, DynamicPeak, GamutMapping, LUT_SIZES,
        MappingPath, ToneCurve, ToneMapping, ToneStage, WorkingSpace,
    },
    convert::{
        ChromaSiting, ColorConverter, ConvertSettings, DEFAULT_ROW_ALIGNMENT, FrameLayout,
        InputLight, Plane, PlaneContent, PlaneLayout, Quantization, SampleAlignment, YuvFrame,
    },
    deband::{DEBAND_ITERATIONS, DEBAND_LIMIT, DEBAND_RADIUS, DEBAND_THRESHOLD, DebandSettings},
    device::{IMPORT_CACHE_ENTRIES, device_descriptor, release_after_submission},
    error::ScaleError,
    fault::{GpuFault, GpuFaults, check_extent},
    gpu::ScalePipelines,
    kernel::{Geometry, Kernel},
    linearise::{ChannelOrder, LineariseSettings, Lineariser, SourceChannels, TexelPacking},
    scaler::{Reconfigured, ScaleSettings, Scaler},
    scrgb::{SCRGB_UNIT_NITS, ScrgbEncoder, scrgb_to_bt2020_nits},
    sigmoid::Sigmoid,
    table::TapTable,
    taps::Taps,
    unpack::{NormalizedPlanes, OutputLight, RgbConvertSettings, RgbConverter},
};
#[cfg(target_os = "linux")]
pub use crate::{
    device::DMABUF_FEATURES,
    dmabuf::{
        DmaBuf, DmaBufFormat, DmaBufImporter, DmaBufPlane, DmaBufTexture, GpuFenceWait,
        GpuFenceWaiter, WriteFence, request_fence_wait_device, wait_for_writes,
    },
};
