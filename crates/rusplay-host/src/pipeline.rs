mod place;
mod sample;
#[cfg(test)]
mod tests;

#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, BorrowedFd};
#[cfg(windows)]
use std::os::windows::io::{AsHandle, BorrowedHandle};
use std::{
    collections::VecDeque,
    sync::mpsc,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
use rusplay_capture::Plane;
use rusplay_capture::{Frame, FrameBuffer, OutputRequest, SCRGB_FOURCC, ShmFallback};
use rusplay_config::{Config, StreamColorMode, VideoConfig};
use rusplay_core::{
    ChromaPacking, ChromaSiting, Codec, CodecFormat, ColorPrimaries, ColorSpace, EncodedFrame,
    FormatOffer, FrameRate, PackedChroma, PixelFormat, Resolution, Timestamp, TransferFunction,
};
use rusplay_encode::{OutputIndex, Recovery, VideoEncoder, input::fourcc_for};
use rusplay_protocol::StreamDescription;
#[cfg(windows)]
use rusplay_scale::SharedTextureImporter;
use rusplay_scale::{
    ColorConverter, ColorMapSettings, ColorMapper, ConvertSettings, ExportedFrame, InputLight,
    LineariseSettings, Lineariser, PlaneLayout, ScaleError, ScalePipelines, ScaleSettings, Scaler,
    ScrgbEncoder, SourceChannels, YuvFrame, can_export,
};
#[cfg(target_os = "linux")]
use rusplay_scale::{
    DmaBuf, DmaBufImporter, DmaBufPlane, GpuFenceWait, GpuFenceWaiter, WriteFence, wait_for_writes,
};

use self::{
    place::{Canvas, PlaceConversion, Placement, Placer},
    sample::SampledPicture,
};
use crate::{
    Gpu, HostError,
    canvas::DisplayConversion,
    encode::PipelineFactory,
    formats::encoder_formats,
    handoff::{HANDOFF_ROW_ALIGNMENT, Handoff},
    negotiate::{NegotiatedFormat, packing_for},
    picture::Composite,
    quality::{Sample, SampleKind},
    route::{Route, RouteKey, SourceRead, linearise_settings},
    upload::{EncoderPlanes, UploadFormat, check_shm_frame, upload_format_for},
};

const CONVERT_ROW_ALIGNMENT: u32 = 4;
const UNPADDED_EXTENT: u32 = 1;
const LINEAR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const CANVAS_UPLOAD: UploadFormat = UploadFormat {
    texture: LINEAR_FORMAT,
    srgb_view: None,
    channels: SourceChannels::RGBA,
};
const CONSECUTIVE_IMPORT_FAILURES: u32 = 60;
const POOL_SLOTS_HELD_ELSEWHERE: u8 = 4;
const CONVERTED_BACKLOG: usize = 3;
const GPU_FENCE_POLL_ALLOWANCE: Duration = Duration::from_millis(500);

#[cfg(not(target_os = "linux"))]
enum GpuFenceWait {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StreamFormat {
    pub codec: Codec,
    pub resolution: Resolution,
    pub format: PixelFormat,
    pub color: ColorSpace,
    pub siting: ChromaSiting,
    pub packing: ChromaPacking,
}

impl StreamFormat {
    pub(crate) fn stacked(self) -> Option<Resolution> {
        self.packing.is_packed().then_some(self.resolution)
    }

    pub(crate) const fn describe(
        self,
        generation: u32,
        configured: CodecFormat,
    ) -> StreamDescription {
        StreamDescription {
            generation,
            codec: self.codec,
            resolution: self.resolution,
            format: self.format,
            color: self.color,
            configured,
            siting: self.siting,
            packing: self.packing,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CodedPicture {
    picture: Resolution,
    packing: ChromaPacking,
}

impl CodedPicture {
    fn new(picture: Resolution, largest_packed: Option<Resolution>) -> Self {
        Self {
            picture,
            packing: packing_for(largest_packed, picture),
        }
    }

    fn of(settings: ConvertSettings) -> Self {
        Self {
            picture: settings.resolution,
            packing: match settings.layout {
                PlaneLayout::Stacked => ChromaPacking::Stacked,
                _ => ChromaPacking::None,
            },
        }
    }

    fn coded(self) -> Resolution {
        match self.packing {
            ChromaPacking::None => self.picture,
            ChromaPacking::Stacked => PlaneLayout::Stacked.coded_resolution(self.picture),
        }
    }

    fn stacked(self) -> Option<Resolution> {
        self.packing.is_packed().then_some(self.picture)
    }

    const fn siting(self, configured: ChromaSiting) -> ChromaSiting {
        match self.packing {
            ChromaPacking::None => configured,
            ChromaPacking::Stacked => ChromaSiting::Center,
        }
    }
}

struct EncoderInput {
    frame: Frame,
    picture: CodedPicture,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PipelineNotices {
    pub dmabuf_fallbacks: u64,
    pub dmabuf_import_failures: u64,
    pub handoff_disabled: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputRef {
    pub epoch: u32,
    pub index: OutputIndex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StreamSize {
    #[default]
    Configured,
    Requested(Resolution),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PipelineRecovery {
    Reference(OutputRef),
    Keyframe,
}

#[derive(Debug)]
pub(crate) enum Finished {
    Pending,
    Superseded,
    Encoded(Option<EncodedFrame>),
}

pub(crate) trait VideoPipeline {
    fn begin(&mut self, _frame: &Frame) -> Result<bool, HostError> {
        Ok(false)
    }

    fn accepts_more(&self) -> bool {
        false
    }

    fn finish(&mut self, _keyframe: bool, _patience: Duration) -> Result<Finished, HostError> {
        Ok(Finished::Pending)
    }

    fn encode(&mut self, frame: &Frame, keyframe: bool) -> Result<Option<EncodedFrame>, HostError>;

    fn encode_composite(
        &mut self,
        _composite: &Composite,
        _keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        Err(HostError::CompositeUnsupported)
    }

    fn repeat(
        &mut self,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError>;

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), HostError>;

    fn resize(&mut self, size: StreamSize) -> bool;

    fn stream_format(&self) -> Option<StreamFormat>;

    fn take_notices(&mut self) -> PipelineNotices {
        PipelineNotices::default()
    }

    fn last_output(&self) -> Option<OutputRef> {
        None
    }

    fn acknowledge(&mut self, _output: OutputRef) {}

    fn recover(&mut self, _last_good: OutputRef) -> PipelineRecovery {
        PipelineRecovery::Keyframe
    }

    fn sample_next(&mut self, _kind: SampleKind) {}

    fn take_sample(&mut self) -> Option<Sample> {
        None
    }
}

fn carries_scrgb(frame: &Frame) -> bool {
    frame.format == SCRGB_FOURCC && frame.color.transfer != TransferFunction::Linear
}

struct Upload {
    resolution: Resolution,
    format: UploadFormat,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    srgb_view: Option<wgpu::TextureView>,
}

struct Source {
    key: RouteKey,
    view: wgpu::TextureView,
    srgb_view: Option<wgpu::TextureView>,
    fence: Option<GpuFenceWait>,
    linear: bool,
    fenced_upstream: bool,
}

struct Linear {
    resolution: Resolution,
    view: wgpu::TextureView,
}

#[derive(Default)]
struct DisplayStages {
    preparer: Option<Lineariser>,
    linear: Option<Linear>,
    canvas_stage: Option<CanvasStage>,
    mapped: Option<Linear>,
}

struct CanvasStage {
    display: ColorPrimaries,
    canvas: ColorSpace,
    step: CanvasStep,
}

enum CanvasStep {
    Copy,
    Convert(PlaceConversion),
    Map(Box<ColorMapper>),
}

struct Readback {
    output: YuvFrame,
    buffer: wgpu::Buffer,
    planes: EncoderPlanes,
}

enum Target {
    Readback(Readback),
    Handoff(ExportedFrame),
}

impl Target {
    const fn hands_off(&self) -> bool {
        matches!(self, Self::Handoff(_))
    }

    fn frame(&self) -> &YuvFrame {
        match self {
            Self::Readback(readback) => &readback.output,
            Self::Handoff(exported) => exported.frame(),
        }
    }
}

struct Conversion {
    converter: ColorConverter,
    target: Target,
    spares: Vec<ExportedFrame>,
}

impl Conversion {
    fn take_exported(&mut self, device: &wgpu::Device) -> Result<Option<ExportedFrame>, HostError> {
        let Target::Handoff(written) = &self.target else {
            return Ok(None);
        };

        let spare = match self.spares.pop() {
            Some(spare) => spare,
            None => self
                .converter
                .create_exported_frame(device, written.handle())?,
        };

        Ok(
            match std::mem::replace(&mut self.target, Target::Handoff(spare)) {
                Target::Handoff(written) => Some(written),
                Target::Readback(_) => None,
            },
        )
    }

    fn give_back(&mut self, exported: ExportedFrame) {
        if exported.frame().layout() == self.converter.layout() {
            self.spares.push(exported);
        }
    }
}

struct Converting {
    target: ExportedFrame,
    settings: ConvertSettings,
    submission: Option<wgpu::SubmissionIndex>,
    timestamp: Timestamp,
    sampling: Option<SampleKind>,
    timeout: Duration,
    deadline: Instant,
}

const fn convert_queue_limit(configured: u8, pool_slots: u8) -> usize {
    let spare = pool_slots.saturating_sub(POOL_SLOTS_HELD_ELSEWHERE);

    if spare < configured {
        spare as usize
    } else {
        configured as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandoffState {
    Off,
    Trying(Handoff),
    Proven(Handoff),
}

impl HandoffState {
    const fn active(self) -> Option<Handoff> {
        match self {
            Self::Off => None,
            Self::Trying(handoff) | Self::Proven(handoff) => Some(handoff),
        }
    }
}

struct OpenEncoder {
    picture: CodedPicture,
    color: ColorSpace,
    encoder: Box<dyn VideoEncoder>,
    epoch: u32,
    next_output: OutputIndex,
}

impl OpenEncoder {
    fn holds(&self, output: OutputRef) -> bool {
        output.epoch == self.epoch && output.index < self.next_output
    }
}

pub(crate) struct GpuPipeline {
    gpu: Gpu,
    config: Config,
    configured_resolution: Option<Resolution>,
    largest_packed: Option<Resolution>,
    pipelines: ScalePipelines,
    fallback: Option<ShmFallback>,
    #[cfg(target_os = "linux")]
    importer: Option<DmaBufImporter>,
    #[cfg(target_os = "linux")]
    fence_waiter: Option<GpuFenceWaiter>,
    #[cfg(windows)]
    shared_importer: Option<SharedTextureImporter>,
    scrgb: Option<ScrgbEncoder>,
    scrgb_targets: Vec<Option<Linear>>,
    uploads: Vec<Option<Upload>>,
    route: Option<(RouteKey, Route)>,
    composite_route: Option<(RouteKey, Route)>,
    display_stages: Vec<DisplayStages>,
    canvas: Option<Canvas>,
    canvas_color: Option<ColorSpace>,
    placer: Option<Placer>,
    prepared: Option<Linear>,
    scaled: Option<Linear>,
    relinearised: Option<Linear>,
    mapped: Option<Linear>,
    preparer: Option<Lineariser>,
    scaler: Option<Scaler>,
    relineariser: Option<Lineariser>,
    mapper: Option<ColorMapper>,
    conversion: Option<Conversion>,
    converting: VecDeque<Converting>,
    convert_limit: usize,
    handoff: HandoffState,
    encoder: Option<OpenEncoder>,
    encoder_epoch: u32,
    last_output: Option<OutputRef>,
    input: Option<EncoderInput>,
    readback_held: bool,
    bitrate_kbps: Option<u32>,
    import_failures: u32,
    poll_timeout: Option<Duration>,
    notices: PipelineNotices,
    sampling: Option<SampleKind>,
    captured_source: Option<sample::CapturedSource>,
    sample: Option<Sample>,
}

pub(crate) struct GpuPipelineFactory {
    gpu: Gpu,
    config: Config,
    fallback: Option<ShmFallback>,
}

impl GpuPipelineFactory {
    pub(crate) fn new(gpu: Gpu, config: Config, fallback: Option<ShmFallback>) -> Self {
        Self {
            gpu,
            config,
            fallback,
        }
    }
}

impl PipelineFactory for GpuPipelineFactory {
    fn encodable(&mut self) -> Result<FormatOffer, HostError> {
        let video = &self.config.video;
        let offer = encoder_formats(&video.encoder)?;

        Ok(if video.pixel_format.packed_chroma {
            offer
        } else {
            FormatOffer {
                packed: PackedChroma::NONE,
                ..offer
            }
        })
    }

    fn use_frame_rate(&mut self, rate: FrameRate) {
        self.config.video.frame_rate = rusplay_config::FrameRateChoice::Fixed(rate);
    }

    fn use_output(&mut self, request: OutputRequest) {
        self.config.video.frame_rate = rusplay_config::FrameRateChoice::Fixed(request.frame_rate);
        self.config.video.resolution = None;
    }

    fn build(
        self: Box<Self>,
        format: NegotiatedFormat,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        let Self {
            gpu,
            mut config,
            fallback,
        } = *self;

        config.video.codec = rusplay_config::CodecChoice::pinned(format.chosen.codec);
        config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(format.chosen.format);

        let pipelines = ScalePipelines::new(&gpu.device);

        Ok(Box::new(
            GpuPipeline::with_pipelines(gpu, config, fallback, pipelines)
                .packing_up_to(format.packed),
        ))
    }
}

impl GpuPipeline {
    #[cfg(test)]
    pub(crate) fn new(gpu: Gpu, config: Config, fallback: Option<ShmFallback>) -> Self {
        let pipelines = ScalePipelines::new(&gpu.device);

        Self::with_pipelines(gpu, config, fallback, pipelines)
    }

    fn with_pipelines(
        gpu: Gpu,
        config: Config,
        fallback: Option<ShmFallback>,
        pipelines: ScalePipelines,
    ) -> Self {
        #[cfg(target_os = "linux")]
        let fence_waiter = config
            .capture
            .dmabuf_gpu_fence_wait
            .then(|| GpuFenceWaiter::new(&gpu.device).ok())
            .flatten();
        let handoff = Handoff::plan(&config)
            .filter(|handoff| can_export(&gpu.device, handoff.handle()))
            .map_or(HandoffState::Off, HandoffState::Trying);

        Self {
            gpu,
            configured_resolution: config.video.resolution,
            largest_packed: None,
            config,
            pipelines,
            fallback,
            #[cfg(target_os = "linux")]
            importer: None,
            #[cfg(target_os = "linux")]
            fence_waiter,
            #[cfg(windows)]
            shared_importer: None,
            scrgb: None,
            scrgb_targets: Vec::new(),
            uploads: Vec::new(),
            route: None,
            composite_route: None,
            display_stages: Vec::new(),
            canvas: None,
            canvas_color: None,
            placer: None,
            prepared: None,
            scaled: None,
            relinearised: None,
            mapped: None,
            preparer: None,
            scaler: None,
            relineariser: None,
            mapper: None,
            conversion: None,
            converting: VecDeque::new(),
            convert_limit: 0,
            handoff,
            encoder: None,
            encoder_epoch: 0,
            last_output: None,
            input: None,
            readback_held: false,
            bitrate_kbps: None,
            import_failures: 0,
            poll_timeout: None,
            notices: PipelineNotices::default(),
            sampling: None,
            captured_source: None,
            sample: None,
        }
    }

    fn packing_up_to(self, largest_packed: Option<Resolution>) -> Self {
        Self {
            largest_packed,
            ..self
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn hands_off(&self) -> bool {
        self.handoff.active().is_some()
    }

    fn upload(&mut self, slot: usize, frame: &Frame) -> Result<Option<Source>, HostError> {
        match &frame.buffer {
            FrameBuffer::Shm { data, stride } => {
                self.upload_shm(slot, frame, data, *stride).map(Some)
            }

            #[cfg(target_os = "linux")]
            FrameBuffer::DmaBuf {
                fd,
                modifier,
                planes,
                ..
            } => {
                let imported = self
                    .import(frame, fd.as_fd(), *modifier, planes)
                    .map(|source| self.scrgb_import(slot, frame, source));
                self.imported(imported)
            }

            #[cfg(target_os = "linux")]
            FrameBuffer::OpaqueFd { .. } => Err(HostError::CaptureOpaqueFd),

            #[cfg(windows)]
            FrameBuffer::SharedTexture {
                handle, allocation, ..
            } => {
                let imported = self.import_shared(slot, frame, handle.as_handle(), *allocation);
                self.imported(imported)
            }

            #[cfg(windows)]
            FrameBuffer::SharedMemory { .. } => Err(HostError::CaptureSharedMemory),
        }
    }

    fn imported(
        &mut self,
        imported: Result<Source, HostError>,
    ) -> Result<Option<Source>, HostError> {
        match imported {
            Ok(source) => {
                self.import_failures = 0;
                Ok(Some(source))
            }

            Err(error) => self.import_failed(error),
        }
    }

    fn import_failed(&mut self, error: HostError) -> Result<Option<Source>, HostError> {
        if rejects_dmabuf(&error) {
            let Some(fallback) = &self.fallback else {
                return Err(error);
            };

            if !fallback.is_requested() {
                self.notices.dmabuf_fallbacks += 1;
            }

            fallback.request();
            return Ok(None);
        }

        self.import_failures += 1;

        if self.import_failures >= CONSECUTIVE_IMPORT_FAILURES {
            return Err(error);
        }

        self.notices.dmabuf_import_failures += 1;

        Ok(None)
    }

    fn upload_shm(
        &mut self,
        slot: usize,
        frame: &Frame,
        data: &[u8],
        stride: u32,
    ) -> Result<Source, HostError> {
        check_shm_frame(data, stride, frame.format, frame.resolution)?;

        let format = upload_format_for(frame.format)?;

        if self.uploads.len() <= slot {
            self.uploads.resize_with(slot + 1, || None);
        }

        let upload = ensure_upload(
            &self.gpu.device,
            &mut self.uploads[slot],
            frame.resolution,
            format,
        );

        self.gpu.queue.write_texture(
            upload.texture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(frame.resolution.height),
            },
            extent(frame.resolution),
        );

        if carries_scrgb(frame) {
            let mut commands =
                self.gpu
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("rusplay-host-scrgb"),
                    });
            let view = upload.view.clone();

            let source = self.encode_scrgb(slot, frame, &view, &mut commands);

            self.gpu.queue.submit([commands.finish()]);
            return Ok(source);
        }

        Ok(Source {
            key: RouteKey {
                upload: format,
                color: frame.color,
                capture: frame.resolution,
            },
            view: upload.view.clone(),
            srgb_view: upload.srgb_view.clone(),
            fence: None,
            linear: false,
            fenced_upstream: false,
        })
    }

    fn encode_scrgb(
        &mut self,
        slot: usize,
        frame: &Frame,
        view: &wgpu::TextureView,
        commands: &mut wgpu::CommandEncoder,
    ) -> Source {
        let device = &self.gpu.device;
        let pass = self.scrgb.get_or_insert_with(|| ScrgbEncoder::new(device));

        if self.scrgb_targets.len() <= slot {
            self.scrgb_targets.resize_with(slot + 1, || None);
        }

        let target = ensure_linear(
            device,
            &mut self.scrgb_targets[slot],
            frame.resolution,
            "rusplay-host-scrgb",
        );

        pass.encode(device, commands, view, &target.view);

        Source {
            key: RouteKey {
                upload: CANVAS_UPLOAD,
                color: frame.color,
                capture: frame.resolution,
            },
            view: target.view.clone(),
            srgb_view: None,
            fence: None,
            linear: false,
            fenced_upstream: false,
        }
    }

    #[cfg(target_os = "linux")]
    fn scrgb_import(&mut self, slot: usize, frame: &Frame, mut imported: Source) -> Source {
        if !carries_scrgb(frame) {
            return imported;
        }

        let mut commands =
            self.gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("rusplay-host-scrgb-import"),
                });

        let mut source = self.encode_scrgb(slot, frame, &imported.view, &mut commands);

        self.gpu.queue.submit([commands.finish()]);
        source.fenced_upstream = imported.fence.take().is_some();
        source
    }

    #[cfg(windows)]
    fn import_shared(
        &mut self,
        slot: usize,
        frame: &Frame,
        handle: BorrowedHandle<'_>,
        allocation: u64,
    ) -> Result<Source, HostError> {
        let importer = match &mut self.shared_importer {
            Some(importer) => importer,
            None => self
                .shared_importer
                .insert(SharedTextureImporter::new(&self.gpu.device)?),
        };
        let shared = importer.import(handle, allocation)?;
        let (Some(texture), Some(view)) = (shared.texture(0), shared.view(0)) else {
            return Err(HostError::CaptureFormatUnsupported {
                fourcc: frame.format,
            });
        };
        let size = shared.resolution();

        if size.width < frame.resolution.width || size.height < frame.resolution.height {
            return Err(HostError::CaptureSharedTextureTooSmall {
                found: size,
                needed: frame.resolution,
            });
        }

        let mut commands =
            self.gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("rusplay-host-shared-import"),
                });

        let source = if carries_scrgb(frame) {
            self.encode_scrgb(slot, frame, view, &mut commands)
        } else {
            let format = shared.format();
            let upload_format = UploadFormat {
                texture: format.texture_format(),
                srgb_view: format.linear_format(),
                channels: format.channels(),
            };

            if self.uploads.len() <= slot {
                self.uploads.resize_with(slot + 1, || None);
            }

            let upload = ensure_upload(
                &self.gpu.device,
                &mut self.uploads[slot],
                frame.resolution,
                upload_format,
            );

            commands.copy_texture_to_texture(
                texture.as_image_copy(),
                upload.texture.as_image_copy(),
                extent(frame.resolution),
            );

            Source {
                key: RouteKey {
                    upload: upload_format,
                    color: frame.color,
                    capture: frame.resolution,
                },
                view: upload.view.clone(),
                srgb_view: upload.srgb_view.clone(),
                fence: None,
                linear: false,
                fenced_upstream: false,
            }
        };

        shared.release(&mut commands);
        self.gpu.queue.submit([commands.finish()]);
        Ok(source)
    }

    #[cfg(target_os = "linux")]
    fn import(
        &mut self,
        frame: &Frame,
        fd: BorrowedFd<'_>,
        modifier: u64,
        planes: &[Plane],
    ) -> Result<Source, HostError> {
        let importer = match &mut self.importer {
            Some(importer) => importer,
            None => self.importer.insert(DmaBufImporter::new(&self.gpu.device)?),
        };
        let dmabuf = importer.import(&DmaBuf {
            fourcc: frame.format.0,
            modifier,
            width: frame.resolution.width,
            height: frame.resolution.height,
            planes: planes
                .iter()
                .map(|plane| DmaBufPlane {
                    fd,
                    offset: u64::from(plane.offset),
                    stride: u64::from(plane.stride),
                })
                .collect(),
        })?;

        let unsupported = HostError::CaptureFormatUnsupported {
            fourcc: frame.format,
        };
        let (Some(channels), Some(texture), Some(view)) =
            (dmabuf.channels(), dmabuf.texture(0), dmabuf.view(0))
        else {
            return Err(unsupported);
        };
        let srgb_view = dmabuf.linear_view().cloned();

        let upload = UploadFormat {
            texture: texture.format(),
            srgb_view: srgb_view
                .as_ref()
                .map(|_| texture.format().add_srgb_suffix()),
            channels,
        };

        Ok(Source {
            key: RouteKey {
                upload,
                color: frame.color,
                capture: frame.resolution,
            },
            view: view.clone(),
            srgb_view,
            fence: self.gate_on_writes(fd)?,
            linear: false,
            fenced_upstream: false,
        })
    }

    #[cfg(target_os = "linux")]
    fn gate_on_writes(&self, fd: BorrowedFd<'_>) -> Result<Option<GpuFenceWait>, HostError> {
        let timeout = Duration::from_millis(u64::from(self.config.capture.dmabuf_fence_timeout_ms));
        let Some(waiter) = &self.fence_waiter else {
            wait_for_writes(fd, timeout)?;
            return Ok(None);
        };

        if wait_for_writes(fd, Duration::ZERO)? == WriteFence::Signalled {
            return Ok(None);
        }

        if let Ok(wait) = waiter.stage(&self.gpu.queue, fd) {
            return Ok(Some(wait));
        }

        wait_for_writes(fd, timeout)?;
        Ok(None)
    }

    fn follow_source_color(&mut self, source: ColorSpace) {
        let color = source.perceptually_coded();

        if self.config.video.color_mode == StreamColorMode::Source
            && self.config.video.color != color
        {
            self.config.video.color = color;
            self.route = None;
        }
    }

    fn route(&mut self, key: RouteKey) -> Result<Route, HostError> {
        if let Some((cached, route)) = &self.route
            && *cached == key
        {
            return Ok(*route);
        }

        let route = Route::plan(&self.config, &key)?;

        self.route = Some((key, route));
        Ok(route)
    }

    fn linear_route(&mut self, key: RouteKey) -> Result<Route, HostError> {
        if let Some((cached, route)) = &self.composite_route
            && *cached == key
        {
            return Ok(*route);
        }

        let route = Route::plan_linear(&self.config, &key.color, key.capture)?;

        self.composite_route = Some((key, route));
        Ok(route)
    }

    fn convert(&mut self, source: &mut Source) -> Result<Option<wgpu::SubmissionIndex>, HostError> {
        let route = if source.linear {
            self.linear_route(source.key)?
        } else {
            self.route(source.key)?
        };
        let capture = source.key.capture;
        let stream = self.config.video.resolution.unwrap_or(capture);
        let device = &self.gpu.device;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rusplay-host-convert"),
        });

        let mut current = match route.read {
            SourceRead::Raw => &source.view,
            SourceRead::Srgb => source.srgb_view.as_ref().unwrap_or(&source.view),
        };

        if let Some(settings) = route.prepare {
            let preparer =
                ensure_lineariser(&self.pipelines, device, &mut self.preparer, settings)?;
            let target =
                ensure_linear(device, &mut self.prepared, capture, "rusplay-host-prepared");

            preparer.encode(device, &mut encoder, current, &target.view)?;
            current = &target.view;
        }

        if let Some(settings) = route.scale {
            let scaler = ensure_scaler(&self.pipelines, device, &mut self.scaler, settings)?;
            let target = ensure_linear(device, &mut self.scaled, stream, "rusplay-host-scaled");

            scaler.encode(device, &mut encoder, current, &target.view);
            current = &target.view;
        }

        if let Some(settings) = route.relinearise {
            let relineariser =
                ensure_lineariser(&self.pipelines, device, &mut self.relineariser, settings)?;
            let target = ensure_linear(
                device,
                &mut self.relinearised,
                stream,
                "rusplay-host-relinearised",
            );

            relineariser.encode(device, &mut encoder, current, &target.view)?;
            current = &target.view;
        }

        if let Some(settings) = route.map {
            let mapper = ensure_mapper(&self.pipelines, device, &mut self.mapper, settings)?;
            let target = ensure_linear(device, &mut self.mapped, stream, "rusplay-host-mapped");

            mapper.encode(device, &mut encoder, current, &target.view);
            current = &target.view;
        }

        let picture = CodedPicture::new(stream, self.largest_packed);
        let settings = convert_settings(&self.config, picture, route.input, self.handoff.active());
        let conversion = match ensure_conversion(
            &self.pipelines,
            device,
            &mut self.conversion,
            settings,
            &self.config,
            self.handoff,
        ) {
            Err(_) if matches!(self.handoff, HandoffState::Trying(_)) => {
                self.notices.handoff_disabled += 1;
                self.handoff = HandoffState::Off;

                let settings = convert_settings(&self.config, picture, route.input, None);
                ensure_conversion(
                    &self.pipelines,
                    device,
                    &mut self.conversion,
                    settings,
                    &self.config,
                    HandoffState::Off,
                )?
            }

            result => result?,
        };
        let frame = conversion.target.frame();

        conversion
            .converter
            .encode(device, &mut encoder, current, frame)?;

        if let Target::Readback(readback) = &conversion.target {
            encoder.copy_buffer_to_buffer(
                readback.output.buffer(),
                0,
                &readback.buffer,
                0,
                readback.output.layout().size,
            );
        }

        let submission = self.gpu.queue.submit([encoder.finish()]);

        let fenced = source.fence.take().is_some() || source.fenced_upstream;

        self.poll_timeout = fenced.then(|| self.fence_poll_timeout());

        Ok(submission)
    }

    fn poll_gpu(&self, submission: Option<wgpu::SubmissionIndex>) -> Result<(), HostError> {
        let timeout = self.poll_timeout;
        self.gpu
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: submission,
                timeout,
            })
            .map(drop)
            .map_err(|error| poll_failure(error, timeout))
    }

    fn hand_off(
        &mut self,
        handoff: Handoff,
        submission: Option<wgpu::SubmissionIndex>,
        timestamp: Timestamp,
    ) -> Result<(), HostError> {
        let Some(Conversion {
            converter,
            target: Target::Handoff(exported),
            ..
        }) = &self.conversion
        else {
            return Ok(());
        };

        let settings = converter.settings();
        let frame = handoff.frame(
            exported,
            settings.coded_resolution(),
            self.config.video.color,
            timestamp,
        )?;
        let picture = CodedPicture::of(settings);

        self.poll_gpu(submission)?;

        if let Some(kind) = self.sampling {
            self.captured_source = Some(sample::read_exported(
                &self.gpu,
                exported,
                sampled(settings),
                kind,
            ));
        }

        self.input = Some(EncoderInput { frame, picture });
        self.readback_held = false;

        Ok(())
    }

    fn encode_handed_off(
        &mut self,
        handoff: Handoff,
        source: &mut Source,
        submission: Option<wgpu::SubmissionIndex>,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let handed_off = self
            .hand_off(handoff, submission, timestamp)
            .and_then(|()| self.encode_input(keyframe));

        match (handed_off, self.handoff) {
            (Ok(encoded), HandoffState::Trying(handoff)) => {
                self.handoff = HandoffState::Proven(handoff);
                Ok(encoded)
            }

            (Err(error), HandoffState::Trying(_)) if !is_fence_timeout(&error) => {
                self.handoff = HandoffState::Off;
                self.notices.handoff_disabled += 1;
                self.input = None;
                self.encoder = None;
                self.convert(source)?;
                self.encode_read_back(timestamp, keyframe)
            }

            (result, _) => result,
        }
    }

    fn map_readback(&self, readback: &Readback) -> Result<(), HostError> {
        let (done, mapped) = mpsc::channel();

        readback
            .buffer
            .map_async(wgpu::MapMode::Read, .., move |result| {
                done.send(result).ok();
            });
        self.poll_gpu(None)?;

        if let Ok(result) = mapped.recv() {
            result.map_err(HostError::GpuReadback)?;
        }

        Ok(())
    }

    fn reads_planes(&mut self) -> Result<bool, HostError> {
        let Some(Conversion { converter, .. }) = &self.conversion else {
            return Ok(false);
        };

        let picture = CodedPicture::of(converter.settings());

        if picture.packing.is_packed() {
            return Ok(false);
        }

        let open = open_encoder(
            &mut self.encoder,
            &mut self.encoder_epoch,
            &self.config,
            self.bitrate_kbps,
            picture,
        )?;

        Ok(open.encoder.reads_planes())
    }

    fn encode_read_back(
        &mut self,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        if self.reads_planes()? {
            return self.encode_mapped(timestamp, keyframe);
        }

        self.read_back(timestamp)?;
        self.readback_held = false;
        self.encode_input(keyframe)
    }

    fn encode_mapped(
        &mut self,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let Some(Conversion {
            converter,
            target: Target::Readback(readback),
            ..
        }) = &self.conversion
        else {
            return Ok(None);
        };

        self.map_readback(readback)?;

        let Some(open) = &mut self.encoder else {
            readback.buffer.unmap();
            return Ok(None);
        };

        if keyframe {
            open.encoder.request_keyframe();
        }

        let settings = converter.settings();
        let mut captured = None;
        let mut armed = false;

        let encoded = match readback.buffer.get_mapped_range(..) {
            Ok(mapped) => {
                captured = self.sampling.map(|kind| {
                    sample::read_source(converter.layout(), &mapped, sampled(settings), kind)
                });
                armed = sample::arm(&mut *open.encoder, captured.as_ref());

                let planes = EncoderPlanes::view(
                    converter.layout(),
                    &mapped,
                    settings.resolution,
                    settings.format,
                );
                open.encoder
                    .encode_planes(&planes, timestamp)
                    .map_err(HostError::from)
            }

            Err(error) => Err(HostError::GpuMappedRange(error)),
        };

        readback.buffer.unmap();

        if encoded.is_ok() {
            self.sample = sample::finish(&mut *open.encoder, captured, armed, None);
        }

        if let Ok(Some(_)) = &encoded {
            self.last_output = Some(OutputRef {
                epoch: open.epoch,
                index: open.next_output,
            });
            open.next_output = open.next_output.next();
        }

        self.input = None;
        self.readback_held = true;

        encoded
    }

    fn read_back(&mut self, timestamp: Timestamp) -> Result<(), HostError> {
        let Some(Conversion {
            converter,
            target: Target::Readback(readback),
            ..
        }) = &self.conversion
        else {
            return Ok(());
        };

        self.map_readback(readback)?;

        let layout = converter.layout();
        let settings = converter.settings();
        let stride = u32::try_from(readback.planes.luma_stride).unwrap_or(u32::MAX);
        let color = self.config.video.color;

        if self
            .input
            .as_ref()
            .is_some_and(|input| !matches!(input.frame.buffer, FrameBuffer::Shm { .. }))
        {
            self.input = None;
        }

        let picture = CodedPicture::of(settings);
        let resolution = settings.coded_resolution();
        let format = fourcc_for(settings.coded_format());

        let input = self.input.get_or_insert_with(|| EncoderInput {
            frame: Frame {
                resolution,
                format,
                color,
                timestamp,
                buffer: FrameBuffer::Shm {
                    data: Vec::new().into(),
                    stride,
                },
            },
            picture,
        });

        input.picture = picture;
        input.frame.resolution = resolution;
        input.frame.format = format;
        input.frame.timestamp = timestamp;

        let repacked = {
            let view = readback
                .buffer
                .get_mapped_range(..)
                .map_err(HostError::GpuMappedRange)?;

            let repacked = match &mut input.frame.buffer {
                FrameBuffer::Shm { data, stride: held } => {
                    *held = stride;
                    match picture.packing {
                        ChromaPacking::None => {
                            readback.planes.repack(layout, &view, data);
                            Ok(())
                        }

                        ChromaPacking::Stacked => {
                            readback.planes.repack_semi_planar(layout, &view, data)
                        }
                    }
                }

                _ => Ok(()),
            };

            if let Some(kind) = self.sampling {
                self.captured_source =
                    Some(sample::read_source(layout, &view, sampled(settings), kind));
            }
            repacked
        };

        readback.buffer.unmap();

        repacked
    }

    fn encode_input(&mut self, keyframe: bool) -> Result<Option<EncodedFrame>, HostError> {
        let Some(input) = &self.input else {
            return Ok(None);
        };

        let encoder = open_encoder(
            &mut self.encoder,
            &mut self.encoder_epoch,
            &self.config,
            self.bitrate_kbps,
            input.picture,
        )?;

        if keyframe {
            encoder.encoder.request_keyframe();
        }

        let captured = self.captured_source.take();
        let armed = sample::arm(&mut *encoder.encoder, captured.as_ref());
        let output = encoder.encoder.encode(&input.frame)?;

        self.sample = sample::finish(
            &mut *encoder.encoder,
            captured,
            armed,
            input.picture.stacked(),
        );

        if output.is_some() {
            self.last_output = Some(OutputRef {
                epoch: encoder.epoch,
                index: encoder.next_output,
            });
            encoder.next_output = encoder.next_output.next();
        }

        Ok(output)
    }

    fn encode_frame(
        &mut self,
        frame: &Frame,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        self.gpu.check_extent(frame.resolution)?;
        self.gpu
            .check_extent(self.config.video.resolution.unwrap_or(frame.resolution))?;
        self.follow_source_color(frame.color);

        let Some(source) = self.upload(0, frame)? else {
            return Ok(None);
        };

        self.encode_source(source, frame.timestamp, keyframe)
    }

    fn encode_source(
        &mut self,
        mut source: Source,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let submission = self.convert(&mut source)?;

        if let Some(handoff) = self.handoff.active() {
            return self.encode_handed_off(handoff, &mut source, submission, timestamp, keyframe);
        }
        self.encode_read_back(timestamp, keyframe)
    }

    #[cfg(target_os = "linux")]
    fn import_from_pool(&mut self, frame: &Frame) -> Option<Source> {
        let FrameBuffer::DmaBuf {
            fd,
            modifier,
            planes,
            ..
        } = &frame.buffer
        else {
            return None;
        };

        let imported = self.import(frame, fd.as_fd(), *modifier, planes).ok()?;

        self.import_failures = 0;
        Some(self.scrgb_import(0, frame, imported))
    }

    #[cfg(windows)]
    fn import_from_pool(&mut self, _frame: &Frame) -> Option<Source> {
        None
    }

    fn encodes_unchanged(&self, frame: &Frame) -> bool {
        let video = &self.config.video;
        let picture = CodedPicture::new(
            video.resolution.unwrap_or(frame.resolution),
            self.largest_packed,
        );
        let color = match video.color_mode {
            StreamColorMode::Source => frame.color.perceptually_coded(),
            StreamColorMode::Configured => video.color,
        };

        color == video.color
            && self
                .encoder
                .as_ref()
                .is_some_and(|open| open.picture == picture && open.color == color)
    }

    fn begin_conversion(&mut self, frame: &Frame) -> Result<bool, HostError> {
        self.convert_limit = self.lent_slots(frame).map_or(0, |slots| {
            convert_queue_limit(self.config.video.convert_queue_frames, slots)
        });

        if self.convert_limit < 2
            || !self.accepts_more()
            || !matches!(self.handoff, HandoffState::Proven(_))
            || !self.encodes_unchanged(frame)
        {
            return Ok(false);
        }

        self.gpu.check_extent(frame.resolution)?;

        let Some(mut source) = self.import_from_pool(frame) else {
            return Ok(false);
        };

        let submission = self.convert(&mut source)?;
        let timeout = self.fence_poll_timeout();

        let Some(conversion) = &mut self.conversion else {
            return Ok(false);
        };
        let settings = conversion.converter.settings();
        let Some(target) = conversion.take_exported(&self.gpu.device)? else {
            return Ok(false);
        };

        self.converting.push_back(Converting {
            target,
            settings,
            submission,
            timestamp: frame.timestamp,
            sampling: self.sampling.take(),
            timeout,
            deadline: Instant::now() + timeout,
        });

        Ok(true)
    }

    #[cfg(target_os = "linux")]
    fn lent_slots(&self, frame: &Frame) -> Option<u8> {
        match &frame.buffer {
            FrameBuffer::DmaBuf { lease, .. } if self.fence_waiter.is_some() => lease.pool_slots(),
            _ => None,
        }
    }

    #[cfg(windows)]
    const fn lent_slots(&self, _frame: &Frame) -> Option<u8> {
        None
    }

    fn converted(&self, conversion: &Converting, patience: Duration) -> Result<bool, HostError> {
        let polled = self.gpu.device.poll(wgpu::PollType::Wait {
            submission_index: conversion.submission.clone(),
            timeout: Some(patience),
        });

        match polled {
            Ok(_) => Ok(true),

            Err(wgpu::PollError::Timeout) if Instant::now() < conversion.deadline => Ok(false),

            Err(error) => Err(poll_failure(error, Some(conversion.timeout))),
        }
    }

    fn encoder_is_behind(&self) -> Result<bool, HostError> {
        match self.converting.back() {
            Some(newest) if self.converting.len() >= CONVERTED_BACKLOG => {
                self.converted(newest, Duration::ZERO)
            }

            _ => Ok(false),
        }
    }

    fn finish_oldest(&mut self, keyframe: bool, patience: Duration) -> Result<Finished, HostError> {
        let HandoffState::Proven(handoff) = self.handoff else {
            return Ok(Finished::Pending);
        };
        let ready = match self.converting.front() {
            Some(oldest) => self.converted(oldest, patience)?,
            None => false,
        };

        if !ready {
            return Ok(Finished::Pending);
        }

        let superseded = self.encoder_is_behind()?;

        let Some(oldest) = self.converting.pop_front() else {
            return Ok(Finished::Pending);
        };

        let finished = if superseded {
            Ok(Finished::Superseded)
        } else {
            self.encode_converted(handoff, &oldest, keyframe)
                .map(Finished::Encoded)
        };

        if let Some(conversion) = &mut self.conversion {
            conversion.give_back(oldest.target);
        }

        finished
    }

    fn encode_converted(
        &mut self,
        handoff: Handoff,
        converted: &Converting,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let settings = converted.settings;
        let frame = handoff.frame(
            &converted.target,
            settings.coded_resolution(),
            self.config.video.color,
            converted.timestamp,
        )?;

        self.captured_source = converted.sampling.map(|kind| {
            sample::read_exported(&self.gpu, &converted.target, sampled(settings), kind)
        });
        self.input = Some(EncoderInput {
            frame,
            picture: CodedPicture::of(settings),
        });
        self.readback_held = false;

        self.encode_input(keyframe)
    }

    fn fence_poll_timeout(&self) -> Duration {
        Duration::from_millis(u64::from(self.config.capture.dmabuf_fence_timeout_ms))
            + GPU_FENCE_POLL_ALLOWANCE
    }

    fn hold_canvas_color(&mut self, composite: &Composite) -> ColorSpace {
        let color = composite
            .color(self.canvas_color)
            .unwrap_or(self.config.video.color);

        *self.canvas_color.insert(color)
    }

    fn compose(
        &mut self,
        composite: &Composite,
        color: ColorSpace,
    ) -> Result<Option<Source>, HostError> {
        let mut sources = Vec::with_capacity(composite.frames.len());

        for (display, placed) in composite.frames.iter().enumerate() {
            let Some(source) = self.upload(display, &placed.frame)? else {
                return Ok(None);
            };

            sources.push(source);
        }

        if self.display_stages.len() < sources.len() {
            self.display_stages
                .resize_with(sources.len(), DisplayStages::default);
        }

        let device = &self.gpu.device;
        let queue = &self.gpu.queue;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rusplay-host-compose"),
        });
        let canvas = match self.canvas.take() {
            Some(canvas) if canvas.resolution == composite.canvas => canvas,
            _ => Canvas::new(device, composite.canvas),
        };
        let canvas = self.canvas.insert(canvas);
        let placer = self.placer.get_or_insert_with(|| Placer::new(device));
        let origins: Vec<(u32, u32)> = composite
            .frames
            .iter()
            .map(|placed| placed.origin)
            .collect();

        canvas.clear_if_moved(&mut encoder, &origins);

        let knee = f64::from(self.config.color.gamut_mapping.knee);

        for (display, (source, placed)) in sources.iter().zip(&composite.frames).enumerate() {
            let stages = &mut self.display_stages[display];
            let size = placed.frame.resolution;
            let lineariser = ensure_lineariser(
                &self.pipelines,
                device,
                &mut stages.preparer,
                linearise_settings(&source.key),
            )?;

            let linear = ensure_linear(device, &mut stages.linear, size, "rusplay-host-display");

            lineariser.encode(device, &mut encoder, &source.view, &linear.view)?;

            let step = ensure_canvas_step(
                &self.pipelines,
                device,
                placer,
                &mut stages.canvas_stage,
                source.key.color.primaries,
                &color,
                knee,
            )?;

            let (view, conversion) = match step {
                CanvasStep::Copy => (&linear.view, None),
                CanvasStep::Convert(conversion) => (&linear.view, Some(&*conversion)),

                CanvasStep::Map(mapper) => {
                    let in_gamut =
                        ensure_linear(device, &mut stages.mapped, size, "rusplay-host-in-gamut");

                    mapper.encode(device, &mut encoder, &linear.view, &in_gamut.view);
                    (&in_gamut.view, None)
                }
            };

            placer.encode(
                device,
                queue,
                &mut encoder,
                &canvas.view,
                &Placement {
                    display,
                    source: view,
                    origin: placed.origin,
                    size,
                    conversion,
                },
            );
        }

        queue.submit([encoder.finish()]);

        let fenced_upstream = sources.iter().any(|source| source.fence.is_some());

        drop(sources);

        Ok(Some(Source {
            key: RouteKey {
                upload: CANVAS_UPLOAD,
                color,
                capture: composite.canvas,
            },
            view: canvas.view.clone(),
            srgb_view: None,
            fence: None,
            linear: true,
            fenced_upstream,
        }))
    }

    fn encode_composite_frames(
        &mut self,
        composite: &Composite,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        self.gpu.check_extent(composite.canvas)?;
        self.gpu
            .check_extent(self.config.video.resolution.unwrap_or(composite.canvas))?;

        let color = self.hold_canvas_color(composite);

        self.follow_source_color(color);

        let timestamp = composite
            .frames
            .iter()
            .map(|placed| placed.frame.timestamp)
            .max()
            .unwrap_or(Timestamp::ZERO);
        let Some(source) = self.compose(composite, color)? else {
            return Ok(None);
        };

        self.encode_source(source, timestamp, keyframe)
    }
}

impl VideoPipeline for GpuPipeline {
    fn begin(&mut self, frame: &Frame) -> Result<bool, HostError> {
        let gpu = self.gpu.clone();

        gpu.guard(|| self.begin_conversion(frame))
    }

    fn accepts_more(&self) -> bool {
        self.converting.len() < self.convert_limit
    }

    fn finish(&mut self, keyframe: bool, patience: Duration) -> Result<Finished, HostError> {
        let gpu = self.gpu.clone();

        self.sample = None;

        let finished = gpu.guard(|| self.finish_oldest(keyframe, patience));

        self.captured_source = None;

        finished
    }

    fn encode(&mut self, frame: &Frame, keyframe: bool) -> Result<Option<EncodedFrame>, HostError> {
        let gpu = self.gpu.clone();

        self.sample = None;
        self.captured_source = None;

        let encoded = gpu.guard(|| self.encode_frame(frame, keyframe));

        self.sampling = None;
        self.captured_source = None;

        encoded
    }

    fn encode_composite(
        &mut self,
        composite: &Composite,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let gpu = self.gpu.clone();

        self.sample = None;
        self.captured_source = None;

        let encoded = gpu.guard(|| self.encode_composite_frames(composite, keyframe));

        self.sampling = None;
        self.captured_source = None;

        encoded
    }

    fn repeat(
        &mut self,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        self.gpu.faults.check()?;

        if self.readback_held {
            return self.encode_mapped(timestamp, keyframe);
        }

        if let Some(input) = &mut self.input {
            input.frame.timestamp = timestamp;
        }
        self.encode_input(keyframe)
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), HostError> {
        self.bitrate_kbps = Some(kbps);

        if let Some(open) = &mut self.encoder {
            open.encoder.set_bitrate(kbps)?;
        }
        Ok(())
    }

    fn resize(&mut self, size: StreamSize) -> bool {
        let wanted = match size {
            StreamSize::Configured => self.configured_resolution,
            StreamSize::Requested(resolution) => Some(resolution),
        };

        if self.config.video.resolution == wanted {
            return false;
        }

        self.config.video.resolution = wanted;
        self.route = None;
        self.composite_route = None;
        true
    }

    fn take_notices(&mut self) -> PipelineNotices {
        std::mem::take(&mut self.notices)
    }

    fn last_output(&self) -> Option<OutputRef> {
        self.last_output
    }

    fn acknowledge(&mut self, output: OutputRef) {
        if let Some(open) = self.encoder.as_mut().filter(|open| open.holds(output)) {
            open.encoder.acknowledge(output.index);
        }
    }

    fn recover(&mut self, last_good: OutputRef) -> PipelineRecovery {
        let Some(open) = self.encoder.as_mut().filter(|open| open.holds(last_good)) else {
            return PipelineRecovery::Keyframe;
        };

        match open.encoder.recover(last_good.index) {
            Recovery::Reference(index) => PipelineRecovery::Reference(OutputRef {
                epoch: open.epoch,
                index,
            }),
            Recovery::Keyframe => PipelineRecovery::Keyframe,
        }
    }

    fn sample_next(&mut self, kind: SampleKind) {
        self.sampling = Some(kind);
    }

    fn take_sample(&mut self) -> Option<Sample> {
        self.sample.take()
    }

    fn stream_format(&self) -> Option<StreamFormat> {
        let video = &self.config.video;

        self.encoder.as_ref().map(|open| StreamFormat {
            codec: video.stream_codec(),
            resolution: open.picture.picture,
            format: open.picture.packing.carried_by(video.stream_pixel_format()),
            color: video.color,
            siting: open.picture.siting(self.config.scaling.chroma_siting),
            packing: open.picture.packing,
        })
    }
}

fn open_encoder<'a>(
    slot: &'a mut Option<OpenEncoder>,
    epoch: &mut u32,
    config: &Config,
    bitrate_kbps: Option<u32>,
    picture: CodedPicture,
) -> Result<&'a mut OpenEncoder, HostError> {
    let encoder = match slot.take() {
        Some(open) if open.picture == picture && open.color == config.video.color => open,

        _ => {
            let siting = picture.siting(config.scaling.chroma_siting);
            let mut encoder = match picture.packing {
                ChromaPacking::None => rusplay_encode::open_sited(&config.video, siting)?,

                ChromaPacking::Stacked => rusplay_encode::open_sited(
                    &VideoConfig {
                        resolution: Some(picture.coded()),
                        ..config.video.clone()
                    },
                    siting,
                )?,
            };

            if let Some(kbps) = bitrate_kbps {
                encoder.set_bitrate(kbps)?;
            }

            *epoch = epoch.wrapping_add(1);
            OpenEncoder {
                picture,
                color: config.video.color,
                encoder,
                epoch: *epoch,
                next_output: OutputIndex(0),
            }
        }
    };

    Ok(slot.insert(encoder))
}

fn poll_failure(error: wgpu::PollError, timeout: Option<Duration>) -> HostError {
    match (error, timeout) {
        (wgpu::PollError::Timeout, Some(timeout)) => HostError::GpuFenceTimeout(timeout),
        (error, _) => HostError::GpuPoll(error),
    }
}

const fn is_fence_timeout(error: &HostError) -> bool {
    matches!(error, HostError::GpuFenceTimeout(_))
}

#[cfg(windows)]
fn rejects_dmabuf(error: &HostError) -> bool {
    match error {
        HostError::CaptureFormatUnsupported { .. }
        | HostError::CaptureSharedTextureTooSmall { .. } => true,
        HostError::Scale(error) => matches!(
            error,
            ScaleError::SharedMemoryNeedsDx12
                | ScaleError::SharedTextureOpen(_)
                | ScaleError::SharedTextureMissing
                | ScaleError::SharedTextureFormatUnsupported(_)
                | ScaleError::SharedTextureExtentUnsupported { .. }
        ),
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn rejects_dmabuf(error: &HostError) -> bool {
    match error {
        HostError::CaptureFormatUnsupported { .. } => true,
        HostError::Scale(error) => matches!(
            error,
            ScaleError::DmaBufImportUnavailable
                | ScaleError::DmaBufNeedsVulkan
                | ScaleError::DmaBufFormatUnsupported(_)
                | ScaleError::DmaBufModifierUnsupported { .. }
                | ScaleError::DmaBufPlaneCount { .. }
                | ScaleError::DmaBufPlanesSplit { .. }
                | ScaleError::DmaBufPlaneOutOfBounds { .. }
                | ScaleError::DmaBufExtentUnsupported { .. }
                | ScaleError::DmaBufFormatMismatch { .. }
                | ScaleError::DmaBufTooSmall { .. }
        ),
        _ => false,
    }
}

fn extent(resolution: Resolution) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: resolution.width,
        height: resolution.height,
        depth_or_array_layers: 1,
    }
}

fn ensure_upload<'a>(
    device: &wgpu::Device,
    slot: &'a mut Option<Upload>,
    resolution: Resolution,
    format: UploadFormat,
) -> &'a Upload {
    let upload = slot
        .take()
        .filter(|upload| upload.resolution == resolution && upload.format == format)
        .unwrap_or_else(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rusplay-host-capture"),
                size: extent(resolution),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: format.texture,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: format.srgb_view.as_slice(),
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let srgb_view = format.srgb_view.map(|srgb| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(srgb),
                    ..wgpu::TextureViewDescriptor::default()
                })
            });
            Upload {
                resolution,
                format,
                texture,
                view,
                srgb_view,
            }
        });

    slot.insert(upload)
}

fn ensure_linear<'a>(
    device: &wgpu::Device,
    slot: &'a mut Option<Linear>,
    resolution: Resolution,
    label: &str,
) -> &'a Linear {
    let linear = slot
        .take()
        .filter(|linear| linear.resolution == resolution)
        .unwrap_or_else(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent(resolution),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: LINEAR_FORMAT,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            Linear {
                resolution,
                view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            }
        });

    slot.insert(linear)
}

fn ensure_scaler<'a>(
    pipelines: &ScalePipelines,
    device: &wgpu::Device,
    slot: &'a mut Option<Scaler>,
    settings: ScaleSettings,
) -> Result<&'a mut Scaler, HostError> {
    let scaler = match slot.take() {
        Some(mut scaler) => {
            scaler.configure(device, settings)?;
            scaler
        }

        None => Scaler::new(pipelines, device, settings)?,
    };

    Ok(slot.insert(scaler))
}

fn ensure_lineariser<'a>(
    pipelines: &ScalePipelines,
    device: &wgpu::Device,
    slot: &'a mut Option<Lineariser>,
    settings: LineariseSettings,
) -> Result<&'a mut Lineariser, HostError> {
    let lineariser = match slot.take() {
        Some(mut lineariser) => {
            lineariser.configure(device, settings)?;
            lineariser
        }

        None => Lineariser::new(pipelines, device, settings)?,
    };

    Ok(slot.insert(lineariser))
}

fn ensure_mapper<'a>(
    pipelines: &ScalePipelines,
    device: &wgpu::Device,
    slot: &'a mut Option<ColorMapper>,
    settings: ColorMapSettings,
) -> Result<&'a mut ColorMapper, HostError> {
    let mapper = match slot.take() {
        Some(mut mapper) => {
            mapper.configure(device, settings)?;
            mapper
        }

        None => ColorMapper::new(pipelines, device, settings)?,
    };

    Ok(slot.insert(mapper))
}

fn ensure_canvas_step<'a>(
    pipelines: &ScalePipelines,
    device: &wgpu::Device,
    placer: &mut Placer,
    slot: &'a mut Option<CanvasStage>,
    display: ColorPrimaries,
    canvas: &ColorSpace,
    knee: f64,
) -> Result<&'a mut CanvasStep, HostError> {
    let stage = match slot.take() {
        Some(stage) if stage.display == display && stage.canvas == *canvas => stage,

        _ => CanvasStage {
            display,
            canvas: *canvas,
            step: match DisplayConversion::plan(display, canvas, knee)? {
                DisplayConversion::Unchanged => CanvasStep::Copy,

                DisplayConversion::Matrix(matrix) => {
                    CanvasStep::Convert(placer.conversion(device, &matrix))
                }

                DisplayConversion::GamutMapped(settings) => {
                    CanvasStep::Map(Box::new(ColorMapper::new(pipelines, device, settings)?))
                }
            },
        },
    };

    Ok(&mut slot.insert(stage).step)
}

fn ensure_conversion<'a>(
    pipelines: &ScalePipelines,
    device: &wgpu::Device,
    slot: &'a mut Option<Conversion>,
    settings: ConvertSettings,
    config: &Config,
    handoff: HandoffState,
) -> Result<&'a mut Conversion, HostError> {
    let handoff = handoff.active();
    let conversion = if let Some(Conversion {
        mut converter,
        target,
        spares,
    }) = slot.take()
    {
        converter.configure(device, settings)?;
        if target.frame().layout() == converter.layout() && target.hands_off() == handoff.is_some()
        {
            Conversion {
                converter,
                target,
                spares,
            }
        } else {
            drop((target, spares));
            conversion_target(device, converter, settings, config, handoff)?
        }
    } else {
        let converter = ColorConverter::new(pipelines, device, settings)?;
        conversion_target(device, converter, settings, config, handoff)?
    };

    Ok(slot.insert(conversion))
}

fn conversion_target(
    device: &wgpu::Device,
    converter: ColorConverter,
    settings: ConvertSettings,
    config: &Config,
    handoff: Option<Handoff>,
) -> Result<Conversion, HostError> {
    let target = if let Some(handoff) = handoff {
        handoff.accepts(config, settings.coded_resolution(), converter.layout())?;
        Target::Handoff(converter.create_exported_frame(device, handoff.handle())?)
    } else {
        let output = converter.create_frame(device);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rusplay-host-readback"),
            size: converter.layout().size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let planes = EncoderPlanes::of(converter.layout(), settings.coded_format().chroma);
        Target::Readback(Readback {
            output,
            buffer,
            planes,
        })
    };

    Ok(Conversion {
        converter,
        target,
        spares: Vec::new(),
    })
}

fn sampled(settings: ConvertSettings) -> SampledPicture {
    SampledPicture {
        format: settings.coded_format(),
        resolution: settings.resolution,
    }
}

fn convert_settings(
    config: &Config,
    picture: CodedPicture,
    input: InputLight,
    handoff: Option<Handoff>,
) -> ConvertSettings {
    let video = &config.video;
    let (layout, row_alignment, extent_alignment) = handoff.map_or(
        (PlaneLayout::Planar, CONVERT_ROW_ALIGNMENT, UNPADDED_EXTENT),
        |handoff| {
            (
                handoff.layout(),
                HANDOFF_ROW_ALIGNMENT,
                handoff.input.extent_alignment,
            )
        },
    );

    ConvertSettings {
        resolution: picture.picture,
        format: picture.packing.carried_by(video.stream_pixel_format()),
        layout: match picture.packing {
            ChromaPacking::None => layout,
            ChromaPacking::Stacked => PlaneLayout::Stacked,
        },
        matrix: video.color.matrix_coefficients(),
        range: video.color.range,
        transfer: video.color.transfer,
        hdr: video.color.hdr,
        input,
        chroma_filter: config.scaling.downscale.chroma_filter,
        chroma_siting: picture.siting(config.scaling.chroma_siting),
        row_alignment,
        extent_alignment,
    }
}
