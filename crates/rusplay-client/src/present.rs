mod mapping;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use parking_lot::Mutex;
use rusplay_config::{DebandConfig, ScalingConfig, UpscaleConfig};
use rusplay_core::{
    ChromaPacking, ChromaSiting, ChromaSubsampling, PixelFormat, Resolution, Timestamp,
};
#[cfg(target_os = "linux")]
use rusplay_decode::DmaBufImage;
use rusplay_decode::{CpuFrame, DecodedBuffer};
use rusplay_scale::{
    ColorVolume, DebandSettings, FrameLayout, IMPORT_CACHE_ENTRIES, LightCurve, OutputLight,
    PlaneLayout, PqCurve, RgbConvertSettings, RgbConverter, ScalePipelines, ScaleSettings, Scaler,
    Sigmoid, YuvFrame,
};
#[cfg(target_os = "linux")]
use rusplay_scale::{DmaBuf, DmaBufImporter, DmaBufPlane, DmaBufTexture};
#[cfg(windows)]
use rusplay_scale::{SharedPlanes, SharedTextureImporter};

#[cfg(all(test, feature = "window"))]
pub(crate) use crate::present::mapping::Processing;
pub(crate) use crate::present::mapping::{ColorStage, MappingOptions, whole_nits};
use crate::{
    ClientError, FrameColor, FrameSink, Gpu, PresentedFrame,
    decode::DecodedVideo,
    present::mapping::{ColorRoute, FusedColor},
    slot::{Slot, Taken},
    stats::Counters,
};

const OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const OUTPUT_TEXTURES: usize = 6;
const UPLOAD_ROW_ALIGNMENT: u32 = 4;
const DECODED_PLANES: usize = 3;
const SCRATCH_TEXTURES: usize = 2;
const FRAME_VIEW_CAPACITY: usize = IMPORT_CACHE_ENTRIES;

pub(crate) type SharedTarget = Arc<Mutex<Option<Resolution>>>;

#[derive(Clone, Copy, Debug)]
pub(crate) struct PresentOptions {
    pub scaling: ScalingConfig,
    pub mapping: MappingOptions,
    pub display: ColorVolume,
}

pub(crate) struct PresentLinks {
    pub input: Arc<Slot<DecodedVideo>>,
    pub target: SharedTarget,
    pub sink: Box<dyn FrameSink>,
    pub stop: Arc<AtomicBool>,
    pub counters: Arc<Counters>,
}

pub(crate) fn run(
    gpu: Gpu,
    options: PresentOptions,
    mut links: PresentLinks,
) -> Result<(), ClientError> {
    let mut stage = PresentStage::new(gpu, options);

    let guard = stage.gpu.clone();
    let result = loop {
        let step = match links.input.take_or_nudge() {
            Taken::Value(video) => guard.guard(|| stage.present(video, &mut links)),
            Taken::Nudged => guard.guard(|| stage.retarget(&mut links)),
            Taken::Closed => break Ok(()),
        };

        if let Err(error) = step {
            break Err(error);
        }
    };

    links.stop.store(true, Ordering::Relaxed);
    drop(links.input.close());
    result
}

struct Unpacker {
    converter: RgbConverter,
    upload: Option<YuvFrame>,
}

enum UnpackInput {
    Upload,
    #[cfg(target_os = "linux")]
    Planes(DmaBufTexture),
    #[cfg(windows)]
    Shared(SharedPlanes),
}

impl UnpackInput {
    #[cfg_attr(not(target_os = "linux"), expect(clippy::unnecessary_wraps))]
    fn submit(&self, gpu: &Gpu, encoder: wgpu::CommandEncoder) -> Result<(), ClientError> {
        match self {
            Self::Upload => {
                gpu.queue.submit([encoder.finish()]);
            }

            #[cfg(target_os = "linux")]
            Self::Planes(planes) => {
                let mut encoder = encoder;
                let acquire = planes.acquire(&gpu.device)?;
                let release = planes.release(&gpu.device, &mut encoder)?;

                gpu.queue
                    .submit(acquire.into_iter().chain([encoder.finish()]).chain(release));
            }

            #[cfg(windows)]
            Self::Shared(planes) => {
                let mut encoder = encoder;

                planes.release(&mut encoder);
                gpu.queue.submit([encoder.finish()]);
            }
        }

        Ok(())
    }
}

#[derive(Clone)]
struct Image {
    texture: Arc<wgpu::Texture>,
    view: wgpu::TextureView,
}

#[derive(Default)]
struct Scratch {
    resolution: Option<Resolution>,
    textures: Vec<Image>,
}

impl Scratch {
    fn ensure(&mut self, device: &wgpu::Device, resolution: Resolution, count: usize) -> &[Image] {
        if self.resolution != Some(resolution) {
            self.resolution = Some(resolution);
            self.textures.clear();
        }

        while self.textures.len() < count {
            let texture = Arc::new(create_texture(device, "rusplay-client-scratch", resolution));
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

            self.textures.push(Image { texture, view });
        }

        &self.textures
    }
}

struct Retained {
    image: Image,
    presented: Resolution,
    light: ColorVolume,
    frame: u32,
    keyframe: bool,
    source: Resolution,
    color: FrameColor,
    captured: Timestamp,
    received_at: Instant,
    decoded_at: Instant,
    captured_at: Option<Instant>,
}

impl Retained {
    fn frame(&self, submitted_at: Instant, texture: Arc<wgpu::Texture>) -> PresentedFrame {
        PresentedFrame {
            frame: self.frame,
            keyframe: self.keyframe,
            source: self.source,
            color: self.color,
            captured: self.captured,
            received_at: self.received_at,
            decoded_at: self.decoded_at,
            submitted_at,
            captured_at: self.captured_at,
            texture,
        }
    }
}

struct PresentStage {
    gpu: Gpu,
    options: PresentOptions,
    pipelines: ScalePipelines,
    unpacker: Option<Unpacker>,
    importer: Importer,
    scratch: Scratch,
    color: ColorStage,
    scaler: Option<Scaler>,
    outputs: OutputPool,
    retained: Option<Retained>,
}

impl PresentStage {
    fn new(gpu: Gpu, options: PresentOptions) -> Self {
        let pipelines = ScalePipelines::new(&gpu.device);
        let color = ColorStage::new(&pipelines, options.mapping);

        Self {
            gpu,
            options,
            pipelines,
            unpacker: None,
            importer: Importer::default(),
            scratch: Scratch::default(),
            color,
            scaler: None,
            outputs: OutputPool::default(),
            retained: None,
        }
    }

    fn retarget(&mut self, links: &mut PresentLinks) -> Result<(), ClientError> {
        let Some(retained) = &mut self.retained else {
            return Ok(());
        };
        let target = links.target.lock().unwrap_or(retained.source);

        if target == retained.presented {
            return Ok(());
        }

        self.gpu.check_extent(target)?;

        let device = &self.gpu.device;
        let Some(output) = self.outputs.acquire(device, target) else {
            links.counters.frames_unpresented.increment();
            return Ok(());
        };

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rusplay-client-retarget"),
        });

        if target == retained.source {
            encoder.copy_texture_to_texture(
                retained.image.texture.as_image_copy(),
                output.texture.as_image_copy(),
                wgpu::Extent3d {
                    width: target.width,
                    height: target.height,
                    depth_or_array_layers: 1,
                },
            );
        } else {
            let settings = scale_settings(
                &self.options.scaling,
                retained.source,
                target,
                &retained.light,
            );

            ensure_scaler(&self.pipelines, device, &mut self.scaler, settings)?.encode(
                device,
                &mut encoder,
                &retained.image.view,
                &output.view,
            );
        }

        self.gpu.queue.submit([encoder.finish()]);
        retained.presented = target;

        links
            .sink
            .present(retained.frame(Instant::now(), output.texture));

        Ok(())
    }

    fn decoded_picture(&self, video: &DecodedVideo) -> Result<DecodedPicture, ClientError> {
        let coded = &video.decoded;

        self.gpu.check_extent(coded.resolution)?;
        DecodedPicture::of(coded.resolution, coded.format, video.stacked)
    }

    fn present(
        &mut self,
        video: DecodedVideo,
        links: &mut PresentLinks,
    ) -> Result<(), ClientError> {
        let picture = self.decoded_picture(&video)?;
        let source = picture.resolution;

        let decoded = FrameColor::of_stream(video.color, picture.format);
        let display = links.sink.color_target().unwrap_or(self.options.display);
        let device = &self.gpu.device;

        let route = self.color.route(device, decoded, display)?;

        let (layout, input) = self.importer.unpack_input(device, &video.decoded.buffer)?;
        let settings = convert_settings(
            &self.options,
            source,
            decoded,
            route.unpack,
            picture.layout(layout)?,
            video.siting,
        );
        let unpacker = ensure_unpacker(&self.pipelines, device, &mut self.unpacker, settings)?;

        let lease: Option<rusplay_decode::DecodedFrame> = match &video.decoded.buffer {
            DecodedBuffer::Cpu(cpu) => {
                upload_planes(device, &self.gpu.queue, cpu, unpacker)?;
                drop(video.decoded);
                None
            }

            #[cfg(target_os = "linux")]
            DecodedBuffer::DmaBuf(_) => Some(video.decoded),
            #[cfg(windows)]
            DecodedBuffer::SharedTexture(_) => Some(video.decoded),
        };

        let target = links.target.lock().unwrap_or(source);

        self.gpu.check_extent(target)?;

        let Some(output) = self.outputs.acquire(device, target) else {
            links.counters.frames_unpresented.increment();
            return Ok(());
        };
        let scale = (target != source)
            .then(|| scale_settings(&self.options.scaling, source, target, &display));

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rusplay-client-present"),
        });
        let passes = 1 + route.passes() + usize::from(scale.is_some());
        let scratch = self
            .scratch
            .ensure(device, source, (passes - 1).min(SCRATCH_TEXTURES));

        let unscaled = scale
            .is_some()
            .then(|| scratch[(passes - 2) % SCRATCH_TEXTURES].clone());
        let chain = Chain {
            scratch,
            output: &output.view,
            passes,
        };
        let mut pass = 0;

        unpack(
            unpacker,
            device,
            &mut encoder,
            &input,
            self.color.fused(&route),
            chain.destination(pass),
        )?;
        pass += 1;
        encode_color(
            &mut self.color,
            device,
            &mut encoder,
            &route,
            &chain,
            &mut pass,
        )?;

        if let Some(settings) = scale {
            ensure_scaler(&self.pipelines, device, &mut self.scaler, settings)?.encode(
                device,
                &mut encoder,
                chain.source(pass),
                &output.view,
            );
        }

        input.submit(&self.gpu, encoder)?;

        if let Some(lease) = lease {
            rusplay_scale::release_after_submission(&self.gpu.queue, lease);
        }

        let submitted_at = Instant::now();
        let captured_at = record_presented(&links.counters, video.captured_micros, submitted_at);
        let retained = Retained {
            image: unscaled.unwrap_or_else(|| output.clone()),
            presented: target,
            light: display,
            frame: video.number,
            keyframe: video.keyframe,
            source,
            color: route.output,
            captured: Timestamp::from_micros(video.captured_micros),
            received_at: video.received_at,
            decoded_at: video.decoded_at,
            captured_at,
        };

        links
            .sink
            .present(retained.frame(submitted_at, output.texture));
        self.retained = Some(retained);

        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct DecodedPicture {
    resolution: Resolution,
    format: PixelFormat,
    packing: ChromaPacking,
}

impl DecodedPicture {
    fn of(
        decoded: Resolution,
        format: PixelFormat,
        stacked: Option<Resolution>,
    ) -> Result<Self, ClientError> {
        let Some(resolution) = stacked else {
            return Ok(Self {
                resolution: decoded,
                format,
                packing: ChromaPacking::None,
            });
        };
        let expected = PlaneLayout::Stacked.coded_resolution(resolution);

        if format.chroma != ChromaSubsampling::Yuv420 {
            return Err(ClientError::StackedChromaDecodedAs(format.chroma));
        }

        if decoded != expected {
            return Err(ClientError::StackedSizeMismatch {
                picture: resolution,
                decoded,
                expected,
            });
        }

        Ok(Self {
            resolution,
            format: ChromaPacking::Stacked.carried_by(format),
            packing: ChromaPacking::Stacked,
        })
    }

    const fn layout(self, decoded: PlaneLayout) -> Result<PlaneLayout, ClientError> {
        match (self.packing, decoded) {
            (ChromaPacking::None, decoded) => Ok(decoded),
            (ChromaPacking::Stacked, PlaneLayout::SemiPlanar) => Ok(PlaneLayout::Stacked),
            (ChromaPacking::Stacked, _) => Err(ClientError::StackedPlanesNotSemiPlanar),
        }
    }
}

#[derive(Default)]
struct Importer {
    #[cfg(target_os = "linux")]
    dmabuf: Option<DmaBufImporter>,
    #[cfg(windows)]
    shared: Option<SharedTextureImporter>,
}

impl Importer {
    #[cfg(target_os = "linux")]
    fn unpack_input(
        &mut self,
        device: &wgpu::Device,
        buffer: &DecodedBuffer,
    ) -> Result<(PlaneLayout, UnpackInput), ClientError> {
        match buffer {
            DecodedBuffer::Cpu(_) => Ok((PlaneLayout::Planar, UnpackInput::Upload)),

            DecodedBuffer::DmaBuf(frame) => {
                let importer = match &mut self.dmabuf {
                    Some(importer) => importer,
                    empty => empty.insert(DmaBufImporter::new(device)?),
                };
                let planes = importer.import_external(&describe(frame.image())?)?;
                Ok((PlaneLayout::SemiPlanar, UnpackInput::Planes(planes)))
            }
        }
    }

    #[cfg(windows)]
    fn unpack_input(
        &mut self,
        device: &wgpu::Device,
        buffer: &DecodedBuffer,
    ) -> Result<(PlaneLayout, UnpackInput), ClientError> {
        match buffer {
            DecodedBuffer::Cpu(_) => Ok((PlaneLayout::Planar, UnpackInput::Upload)),

            DecodedBuffer::SharedTexture(frame) => {
                let importer = match &mut self.shared {
                    Some(importer) => importer,
                    empty => empty.insert(SharedTextureImporter::new(device)?),
                };
                let planes = importer.import_planes(frame.handle(), frame.allocation())?;

                Ok((PlaneLayout::SemiPlanar, UnpackInput::Shared(planes)))
            }
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    #[expect(clippy::unnecessary_wraps, clippy::unused_self)]
    fn unpack_input(
        &mut self,
        _device: &wgpu::Device,
        _buffer: &DecodedBuffer,
    ) -> Result<(PlaneLayout, UnpackInput), ClientError> {
        Ok((PlaneLayout::Planar, UnpackInput::Upload))
    }
}

fn record_presented(
    counters: &Counters,
    captured_micros: u64,
    submitted_at: Instant,
) -> Option<Instant> {
    counters.frames_presented.increment();

    let latency = counters
        .clock
        .since_capture(captured_micros, submitted_at)?;

    counters.capture_to_present.record(latency);

    submitted_at.checked_sub(latency)
}

struct Chain<'a> {
    scratch: &'a [Image],
    output: &'a wgpu::TextureView,
    passes: usize,
}

impl Chain<'_> {
    fn destination(&self, pass: usize) -> &wgpu::TextureView {
        if pass + 1 == self.passes {
            self.output
        } else {
            &self.scratch[pass % SCRATCH_TEXTURES].view
        }
    }

    fn source(&self, pass: usize) -> &wgpu::TextureView {
        &self.scratch[(pass - 1) % SCRATCH_TEXTURES].view
    }
}

fn encode_color(
    color: &mut ColorStage,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    route: &ColorRoute,
    chain: &Chain<'_>,
    pass: &mut usize,
) -> Result<(), ClientError> {
    if route.linearise.is_some() {
        color.linearise(
            device,
            encoder,
            chain.source(*pass),
            chain.destination(*pass),
        )?;
        *pass += 1;
    }

    if route.map.is_some() {
        color.map(
            device,
            encoder,
            chain.source(*pass),
            chain.destination(*pass),
        );
        *pass += 1;
    }

    Ok(())
}

fn unpack(
    unpacker: &mut Unpacker,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    input: &UnpackInput,
    fused: Option<FusedColor<'_>>,
    target: &wgpu::TextureView,
) -> Result<(), ClientError> {
    let converter = &mut unpacker.converter;

    match (input, &unpacker.upload, fused) {
        (UnpackInput::Upload, None, _) => Ok(()),

        (UnpackInput::Upload, Some(upload), None) => {
            converter.encode(device, encoder, upload, target)
        }

        (UnpackInput::Upload, Some(upload), Some(FusedColor::Chain(chain))) => {
            converter.encode_with_chain(device, encoder, upload, chain, target)
        }

        (UnpackInput::Upload, Some(upload), Some(FusedColor::Lut(lut))) => {
            converter.encode_with_lut(device, encoder, upload, lut, target)
        }

        #[cfg(target_os = "linux")]
        (UnpackInput::Planes(planes), _, None) => {
            converter.encode_planes(device, encoder, planes, target)
        }

        #[cfg(target_os = "linux")]
        (UnpackInput::Planes(planes), _, Some(FusedColor::Chain(chain))) => {
            converter.encode_planes_with_chain(device, encoder, planes, chain, target)
        }

        #[cfg(target_os = "linux")]
        (UnpackInput::Planes(planes), _, Some(FusedColor::Lut(lut))) => {
            converter.encode_planes_with_lut(device, encoder, planes, lut, target)
        }

        #[cfg(windows)]
        (UnpackInput::Shared(planes), _, None) => {
            converter.encode_normalized_planes(device, encoder, planes.planes(), target)
        }

        #[cfg(windows)]
        (UnpackInput::Shared(planes), _, Some(FusedColor::Chain(chain))) => converter
            .encode_normalized_planes_with_chain(device, encoder, planes.planes(), chain, target),
        #[cfg(windows)]
        (UnpackInput::Shared(planes), _, Some(FusedColor::Lut(lut))) => converter
            .encode_normalized_planes_with_lut(device, encoder, planes.planes(), lut, target),
    }
    .map_err(ClientError::from)
}

#[cfg(target_os = "linux")]
fn describe(image: &DmaBufImage) -> Result<DmaBuf<'_>, ClientError> {
    let planes = image
        .planes
        .iter()
        .enumerate()
        .map(|(index, plane)| {
            let fd = image
                .plane_fd(index)
                .ok_or(ClientError::DmaBufObjectMissing {
                    plane: index,
                    object: plane.object,
                })?;
            Ok(DmaBufPlane {
                fd,
                offset: plane.offset,
                stride: plane.pitch,
            })
        })
        .collect::<Result<Vec<_>, ClientError>>()?;

    Ok(DmaBuf {
        fourcc: image.fourcc.as_u32(),
        modifier: image.modifier,
        width: image.width,
        height: image.height,
        planes,
    })
}

fn convert_settings(
    options: &PresentOptions,
    resolution: Resolution,
    color: FrameColor,
    output: OutputLight,
    layout: PlaneLayout,
    signalled_siting: Option<ChromaSiting>,
) -> RgbConvertSettings {
    RgbConvertSettings {
        resolution,
        format: color.coded,
        layout,
        matrix: color.matrix,
        range: color.space.range,
        transfer: color.space.transfer,
        output,
        chroma_filter: options.scaling.upscale.chroma_kernel(),
        chroma_siting: signalled_siting.unwrap_or(options.scaling.chroma_siting),
        chroma_antiringing: options.scaling.upscale.chroma_antiringing,
        chroma_from_luma: options.scaling.upscale.guides_chroma_by_luma(),
        deband: deband_settings(&options.scaling.deband),
        row_alignment: UPLOAD_ROW_ALIGNMENT,
    }
}

fn deband_settings(config: &DebandConfig) -> Option<DebandSettings> {
    config.enabled.then_some(DebandSettings {
        iterations: config.iterations,
        radius: config.radius,
        threshold: config.threshold,
        chroma_threshold: config.chroma_threshold,
        limit: config.limit,
    })
}

fn ensure_unpacker<'a>(
    pipelines: &ScalePipelines,
    device: &wgpu::Device,
    slot: &'a mut Option<Unpacker>,
    settings: RgbConvertSettings,
) -> Result<&'a mut Unpacker, ClientError> {
    let unpacker = match slot.take() {
        Some(unpacker) if unpacker.converter.settings() == settings => unpacker,

        Some(mut unpacker) => {
            unpacker.converter.configure(device, settings)?;
            unpacker.upload = None;
            unpacker
        }

        None => {
            let mut converter = RgbConverter::new(pipelines, device, settings)?;

            converter.set_frame_capacity(FRAME_VIEW_CAPACITY);
            Unpacker {
                converter,
                upload: None,
            }
        }
    };

    Ok(slot.insert(unpacker))
}

fn ensure_scaler<'a>(
    pipelines: &ScalePipelines,
    device: &wgpu::Device,
    slot: &'a mut Option<Scaler>,
    settings: ScaleSettings,
) -> Result<&'a mut Scaler, ClientError> {
    let scaler = if let Some(mut scaler) = slot.take() {
        scaler.configure(device, settings)?;
        scaler
    } else {
        let mut scaler = Scaler::new(pipelines, device, settings)?;

        scaler.set_frame_capacity(FRAME_VIEW_CAPACITY);
        scaler
    };

    Ok(slot.insert(scaler))
}

pub(crate) fn scale_settings(
    scaling: &ScalingConfig,
    source: Resolution,
    target: Resolution,
    light: &ColorVolume,
) -> ScaleSettings {
    let upscaling = target.width > source.width || target.height > source.height;

    if upscaling {
        let upscale = &scaling.upscale;
        ScaleSettings {
            filter: upscale.filter,
            source,
            target,
            antiringing: upscale.antiringing_strength(light.is_hdr()),
            curve: upscale.sigmoid.then(|| light_curve(upscale, light)),
        }
    } else {
        ScaleSettings {
            filter: scaling.downscale.filter,
            source,
            target,
            antiringing: 0.0,
            curve: None,
        }
    }
}

fn light_curve(upscale: &UpscaleConfig, light: &ColorVolume) -> LightCurve {
    if light.is_hdr() {
        LightCurve::Pq(PqCurve {
            reference_white_nits: light.reference_white_nits,
        })
    } else {
        LightCurve::Sigmoid(Sigmoid {
            center: upscale.sigmoid_center,
            slope: upscale.sigmoid_slope,
        })
    }
}

fn upload_planes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cpu: &CpuFrame,
    unpacker: &mut Unpacker,
) -> Result<(), ClientError> {
    let layout = unpacker.converter.layout();
    let found = cpu.plane_count();

    if found != DECODED_PLANES || layout.planes.len() != DECODED_PLANES {
        return Err(ClientError::PlaneCountMismatch {
            found,
            expected: layout.planes.len(),
        });
    }

    check_planes(cpu, layout)?;

    let Some(size) = wgpu::BufferSize::new(layout.size) else {
        return Ok(());
    };
    let upload = unpacker
        .upload
        .get_or_insert_with(|| unpacker.converter.create_frame(device));

    let Some(mut staging) = queue.write_buffer_with(upload.buffer(), 0, size) else {
        return Ok(());
    };

    for (plane, expected) in cpu.planes().zip(&layout.planes) {
        let row_bytes = expected.width as usize * usize::from(plane.bytes_per_sample);
        let offset = usize::try_from(expected.offset).unwrap_or(usize::MAX);
        let stride = expected.stride as usize;

        for row in 0..expected.height as usize {
            let source = &plane.data[row * plane.stride..row * plane.stride + row_bytes];
            let start = offset + row * stride;

            staging
                .slice(start..start + row_bytes)
                .copy_from_slice(source);
        }
    }

    Ok(())
}

fn check_planes(cpu: &CpuFrame, layout: &FrameLayout) -> Result<(), ClientError> {
    for (index, (plane, expected)) in cpu.planes().zip(&layout.planes).enumerate() {
        if (plane.width, plane.height) != (expected.width, expected.height)
            || u32::from(plane.bytes_per_sample) != layout.bytes_per_sample
        {
            return Err(ClientError::PlaneShapeMismatch {
                plane: index,
                found_width: plane.width,
                found_height: plane.height,
                expected_width: expected.width,
                expected_height: expected.height,
            });
        }

        let row_bytes = plane.width as usize * usize::from(plane.bytes_per_sample);
        let needed = (plane.height as usize).saturating_sub(1) * plane.stride + row_bytes;

        if plane.data.len() < needed {
            return Err(ClientError::PlaneTooShort {
                plane: index,
                found: plane.data.len(),
                needed,
            });
        }
    }

    Ok(())
}

#[derive(Default)]
struct OutputPool {
    resolution: Option<Resolution>,
    images: Vec<Image>,
}

impl OutputPool {
    fn acquire(&mut self, device: &wgpu::Device, resolution: Resolution) -> Option<Image> {
        if self.resolution != Some(resolution) {
            self.resolution = Some(resolution);
            self.images.clear();
        }

        if let Some(free) = self
            .images
            .iter()
            .find(|image| Arc::strong_count(&image.texture) == 1)
        {
            return Some(free.clone());
        }

        if self.images.len() < OUTPUT_TEXTURES {
            let texture = Arc::new(create_texture(device, "rusplay-client-output", resolution));
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

            let image = Image { texture, view };

            self.images.push(image.clone());
            return Some(image);
        }

        None
    }
}

fn create_texture(device: &wgpu::Device, label: &str, resolution: Resolution) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: resolution.width,
            height: resolution.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OUTPUT_FORMAT,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

#[cfg(test)]
mod stacked_tests {
    use rusplay_core::BitDepth;

    use super::*;

    const PICTURE: Resolution = Resolution::new(401, 225);
    const CODED: Resolution = Resolution::new(512, 482);

    const fn ten_bit(chroma: ChromaSubsampling) -> PixelFormat {
        PixelFormat {
            chroma,
            depth: BitDepth::Ten,
        }
    }

    #[test]
    fn a_stacked_frame_is_shown_at_its_picture_size_in_full_chroma() {
        let subsampled = ten_bit(ChromaSubsampling::Yuv420);

        let plain = DecodedPicture::of(CODED, subsampled, None).unwrap();
        let stacked = DecodedPicture::of(CODED, subsampled, Some(PICTURE)).unwrap();

        assert_eq!((plain.resolution, plain.format), (CODED, subsampled));
        assert_eq!(
            plain.layout(PlaneLayout::Planar).unwrap(),
            PlaneLayout::Planar
        );
        assert_eq!(stacked.resolution, PICTURE);
        assert_eq!(stacked.format, ten_bit(ChromaSubsampling::Yuv444));
        assert_eq!(
            stacked.layout(PlaneLayout::SemiPlanar).unwrap(),
            PlaneLayout::Stacked
        );
    }

    #[test]
    fn a_stacked_frame_that_cannot_be_taken_apart_is_refused() {
        let subsampled = ten_bit(ChromaSubsampling::Yuv420);

        let resized = DecodedPicture::of(PICTURE, subsampled, Some(PICTURE));
        let full = DecodedPicture::of(CODED, ten_bit(ChromaSubsampling::Yuv444), Some(PICTURE));
        let planar = DecodedPicture::of(CODED, subsampled, Some(PICTURE))
            .unwrap()
            .layout(PlaneLayout::Planar);

        assert!(matches!(
            resized,
            Err(ClientError::StackedSizeMismatch {
                picture: PICTURE,
                decoded: PICTURE,
                expected: CODED,
            })
        ));
        assert!(matches!(
            full,
            Err(ClientError::StackedChromaDecodedAs(
                ChromaSubsampling::Yuv444
            ))
        ));
        assert!(matches!(
            planar,
            Err(ClientError::StackedPlanesNotSemiPlanar)
        ));
    }
}

#[cfg(test)]
mod scale_settings_tests {
    use rusplay_core::TransferFunction;

    use super::*;

    const SOURCE: Resolution = Resolution::new(1920, 1080);
    const LARGER: Resolution = Resolution::new(3840, 2160);
    const SMALLER: Resolution = Resolution::new(1280, 720);
    const SDR: ColorVolume = ColorVolume::srgb_display();
    const HDR: ColorVolume = ColorVolume {
        transfer: TransferFunction::Pq,
        reference_white_nits: 300.0,
        peak_nits: 1000.0,
        ..SDR
    };

    fn shaping(
        upscale: UpscaleConfig,
        target: Resolution,
        light: &ColorVolume,
    ) -> (u32, Option<LightCurve>) {
        let scaling = ScalingConfig {
            upscale,
            ..ScalingConfig::default()
        };
        let settings = scale_settings(&scaling, SOURCE, target, light);

        (settings.antiringing.to_bits(), settings.curve)
    }

    #[test]
    fn an_hdr_target_is_upscaled_in_pq_with_full_antiringing() {
        let pq = LightCurve::Pq(PqCurve {
            reference_white_nits: 300.0,
        });

        let shaped = shaping(UpscaleConfig::default(), LARGER, &HDR);

        assert_eq!(shaped, (1.0_f32.to_bits(), Some(pq)));
    }

    #[test]
    fn an_sdr_target_keeps_the_sigmoid_without_antiringing() {
        let shaped = shaping(UpscaleConfig::default(), LARGER, &SDR);

        assert_eq!(
            shaped,
            (
                0.0_f32.to_bits(),
                Some(LightCurve::Sigmoid(Sigmoid::default()))
            )
        );
    }

    #[test]
    fn set_values_win_over_the_hdr_defaults() {
        let set = UpscaleConfig {
            sigmoid: false,
            antiringing: Some(0.0),
            ..UpscaleConfig::default()
        };

        assert_eq!(shaping(set, LARGER, &HDR), (0.0_f32.to_bits(), None));
    }

    #[test]
    fn a_downscale_is_never_shaped() {
        for light in [&SDR, &HDR] {
            let shaped = shaping(UpscaleConfig::default(), SMALLER, light);

            assert_eq!(shaped, (0.0_f32.to_bits(), None));
        }
    }
}

#[cfg(test)]
mod unpack_settings_tests {
    use rusplay_config::{ChromaUpscaleFilter, Config};
    use rusplay_core::{BitDepth, ChromaSubsampling, ColorSpace, PixelFormat, ScaleFilter};

    use super::*;

    fn settings_for(scaling: ScalingConfig, signalled: Option<ChromaSiting>) -> RgbConvertSettings {
        let options = PresentOptions {
            scaling,
            mapping: MappingOptions::from(&Config::default().color),
            display: ColorVolume::srgb_display(),
        };
        let color = FrameColor::of_stream(
            ColorSpace::default(),
            PixelFormat {
                chroma: ChromaSubsampling::Yuv420,
                depth: BitDepth::Eight,
            },
        );

        convert_settings(
            &options,
            Resolution::new(64, 64),
            color,
            OutputLight::Encoded,
            PlaneLayout::Planar,
            signalled,
        )
    }

    fn siting_for(configured: ChromaSiting, signalled: Option<ChromaSiting>) -> ChromaSiting {
        let scaling = ScalingConfig {
            chroma_siting: configured,
            ..ScalingConfig::default()
        };

        settings_for(scaling, signalled).chroma_siting
    }

    fn chroma_unpacking(upscale: UpscaleConfig) -> (ScaleFilter, bool) {
        let scaling = ScalingConfig {
            upscale,
            ..ScalingConfig::default()
        };
        let settings = settings_for(scaling, None);

        (settings.chroma_filter, settings.chroma_from_luma)
    }

    #[test]
    fn chroma_is_guided_by_luma_over_the_base_filter_until_a_plain_one_is_chosen() {
        let guided = UpscaleConfig {
            chroma_base_filter: ScaleFilter::EwaLanczos,
            ..UpscaleConfig::default()
        };
        let plain = UpscaleConfig {
            chroma_filter: ChromaUpscaleFilter::Plain(ScaleFilter::Mitchell),
            ..guided
        };

        assert_eq!(
            chroma_unpacking(UpscaleConfig::default()),
            (ScaleFilter::Lanczos3, true)
        );
        assert_eq!(chroma_unpacking(guided), (ScaleFilter::EwaLanczos, true));
        assert_eq!(chroma_unpacking(plain), (ScaleFilter::Mitchell, false));
    }

    #[test]
    fn the_signalled_siting_wins_over_the_configured_one() {
        assert_eq!(
            siting_for(ChromaSiting::Left, Some(ChromaSiting::Center)),
            ChromaSiting::Center
        );
        assert_eq!(
            siting_for(ChromaSiting::Center, Some(ChromaSiting::Left)),
            ChromaSiting::Left
        );
    }

    #[test]
    fn an_unsignalled_stream_uses_the_configured_siting() {
        assert_eq!(siting_for(ChromaSiting::Center, None), ChromaSiting::Center);
        assert_eq!(siting_for(ChromaSiting::Left, None), ChromaSiting::Left);
    }
}

#[cfg(all(test, feature = "software", feature = "vaapi", target_os = "linux"))]
mod tests {
    use std::{env, fs, path::PathBuf, thread};

    use rusplay_config::{Config, SoftwareDecoderConfig, VaapiDecoderConfig, VideoDecoderConfig};
    use rusplay_core::{Codec, ColorSpace, EncodedFrame};

    use super::*;
    use crate::stats::Counters;

    const IVF_HEADER_LEN: usize = 32;
    const IVF_FRAME_HEADER_LEN: usize = 12;
    const RGBA16F_BYTES: u32 = 8;
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    const SLOT_REPEATS: usize = 8;
    const REPORTED_FRAMES: usize = 8;

    fn gpu() -> Option<Gpu> {
        crate::hardware::require(open_gpu(), "a wgpu device with dma-buf import")
    }

    fn open_gpu() -> Option<Gpu> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..wgpu::RequestAdapterOptions::default()
        }))
        .ok()
        .filter(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu)?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&rusplay_scale::device_descriptor(&adapter)))
                .ok()?;

        rusplay_scale::supports_dmabuf_import(&device).then(|| Gpu::new(device, queue))
    }

    fn ivf_frames(name: &str) -> Vec<Vec<u8>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../rusplay-decode/tests/data")
            .join(name);
        let file = fs::read(path).unwrap();

        let mut frames = Vec::new();
        let mut cursor = IVF_HEADER_LEN;

        while cursor + IVF_FRAME_HEADER_LEN <= file.len() {
            let size = u32::from_le_bytes(file[cursor..cursor + 4].try_into().unwrap());
            let start = cursor + IVF_FRAME_HEADER_LEN;

            let end = start + usize::try_from(size).unwrap();

            frames.push(file[start..end].to_vec());
            cursor = end;
        }
        frames
    }

    fn read_texture(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<u8> {
        let (width, height) = (texture.width(), texture.height());
        let tight_row = (width * RGBA16F_BYTES) as usize;
        let row_bytes =
            (width * RGBA16F_BYTES).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);

        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rusplay-test-readback"),
            size: u64::from(row_bytes * height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        gpu.queue.submit([encoder.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();

        let bytes = staging
            .get_mapped_range(..)
            .unwrap()
            .chunks_exact(row_bytes as usize)
            .flat_map(|row| &row[..tight_row])
            .copied()
            .collect();

        staging.unmap();
        bytes
    }

    struct Playback {
        codec: Codec,
        decoder: Box<dyn rusplay_decode::VideoDecoder>,
        stage: PresentStage,
        links: PresentLinks,
        presented: Arc<Mutex<Vec<PresentedFrame>>>,
        color: ColorSpace,
    }

    impl Playback {
        fn open(
            gpu: &Gpu,
            backend: &VideoDecoderConfig,
            codec: Codec,
            target: Option<Resolution>,
        ) -> Option<Self> {
            let decoder = match rusplay_decode::open(codec, backend) {
                Ok(decoder) => decoder,

                Err(rusplay_decode::DecodeError::CodecUnsupported { .. }) => {
                    crate::hardware::unsupported(format_args!("a {codec:?} decoder"));
                    return None;
                }

                Err(error) => panic!("opening the {codec:?} decoder: {error}"),
            };
            let config = Config::default();
            let presented = Arc::new(Mutex::new(Vec::new()));
            let sink = {
                let presented = Arc::clone(&presented);
                move |frame: PresentedFrame| presented.lock().push(frame)
            };
            let links = PresentLinks {
                input: Arc::new(Slot::new()),
                target: Arc::new(Mutex::new(target)),
                sink: Box::new(sink),
                stop: Arc::new(AtomicBool::new(false)),
                counters: Arc::new(Counters::default()),
            };
            let stage = PresentStage::new(
                gpu.clone(),
                PresentOptions {
                    scaling: config.scaling,
                    mapping: MappingOptions::from(&config.color),
                    display: ColorVolume::srgb_display(),
                },
            );

            Some(Self {
                codec,
                decoder,
                stage,
                links,
                presented,
                color: config.video.color,
            })
        }

        fn play(&mut self, number: u32, data: Vec<u8>) {
            let frame = EncodedFrame {
                codec: self.codec,
                timestamp: Timestamp::ZERO,
                keyframe: number == 0,
                data: data.into(),
            };
            let Some(picture) = self.decoder.decode(&frame).unwrap() else {
                return;
            };
            let siting = picture.color.chroma_siting;

            let video = DecodedVideo {
                decoded: picture,
                number,
                keyframe: frame.keyframe,
                color: self.color,
                siting,
                stacked: None,
                captured_micros: 0,
                received_at: Instant::now(),
                decoded_at: Instant::now(),
            };

            self.stage.present(video, &mut self.links).unwrap();
        }

        fn take_presented(&self) -> Vec<PresentedFrame> {
            std::mem::take(&mut *self.presented.lock())
        }
    }

    fn present_clip(
        gpu: &Gpu,
        backend: &VideoDecoderConfig,
        clip: &str,
        target: Option<Resolution>,
    ) -> Option<Vec<Vec<u8>>> {
        let mut playback = Playback::open(gpu, backend, Codec::Av1, target)?;

        for (number, data) in (0..).zip(ivf_frames(clip)) {
            playback.play(number, data);
        }

        Some(
            playback
                .take_presented()
                .iter()
                .map(|frame| read_texture(gpu, &frame.texture))
                .collect(),
        )
    }

    fn motion_packets(name: &str) -> Vec<Vec<u8>> {
        let root = env::var_os("RUSPLAY_HEVC_FIXTURE_DIR").map_or_else(
            || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rusplay-decode/tests/data"),
            PathBuf::from,
        );
        let encoded = fs::read(root.join(format!("{name}.hevc"))).unwrap();
        let index = fs::read_to_string(root.join(format!("{name}.index"))).unwrap();
        let mut offset = 0;

        index
            .lines()
            .map(|line| {
                let length: usize = line.split_whitespace().next().unwrap().parse().unwrap();
                let packet = encoded[offset..offset + length].to_vec();

                offset += length;
                packet
            })
            .collect()
    }

    #[derive(Debug, Default)]
    struct TexelDifference {
        count: usize,
        columns: Option<(usize, usize)>,
        rows: Option<(usize, usize)>,
    }

    fn widen(range: Option<(usize, usize)>, value: usize) -> (usize, usize) {
        range.map_or((value, value), |(low, high)| {
            (low.min(value), high.max(value))
        })
    }

    fn texel_difference(actual: &[u8], expected: &[u8], width: usize) -> TexelDifference {
        let texel = RGBA16F_BYTES as usize;
        let mut difference = TexelDifference::default();

        for (index, (left, right)) in actual
            .chunks_exact(texel)
            .zip(expected.chunks_exact(texel))
            .enumerate()
        {
            if left != right {
                difference.count += 1;
                difference.columns = Some(widen(difference.columns, index % width));
                difference.rows = Some(widen(difference.rows, index / width));
            }
        }

        difference
    }

    #[test]
    fn vaapi_dmabuf_frames_present_like_software_frames() {
        let Some(gpu) = gpu() else {
            return;
        };
        let vaapi_config = VaapiDecoderConfig::default();

        if !crate::hardware::device_present(&vaapi_config.device) {
            return;
        }

        let vaapi = VideoDecoderConfig::Vaapi(vaapi_config);
        let software = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());

        for clip in ["av1-420-8bit.ivf", "av1-420-10bit.ivf"] {
            for target in [None, Some(Resolution::new(400, 224))] {
                let Some(hardware) = present_clip(&gpu, &vaapi, clip, target) else {
                    return;
                };
                let reference = present_clip(&gpu, &software, clip, target).unwrap();

                assert!(!hardware.is_empty(), "{clip}");
                assert_eq!(hardware.len(), reference.len(), "{clip}");

                for (index, (actual, expected)) in hardware.iter().zip(&reference).enumerate() {
                    assert!(
                        actual == expected,
                        "{clip} {target:?} frame {index} differs"
                    );
                }
            }
        }
    }

    #[test]
    fn vaapi_dmabuf_hevc_motion_presents_like_copied_frames() {
        let Some(gpu) = gpu() else {
            return;
        };
        let direct_config = VaapiDecoderConfig::default();

        if !crate::hardware::device_present(&direct_config.device) {
            return;
        }

        let copied_config = VaapiDecoderConfig {
            copy_output: true,
            ..direct_config.clone()
        };
        let direct = VideoDecoderConfig::Vaapi(direct_config);
        let copied = VideoDecoderConfig::Vaapi(copied_config);

        let clips = env::var("RUSPLAY_HEVC_FIXTURE_NAME").map_or_else(
            |_| {
                vec![
                    "hevc-rusplay-motion-8bit".to_owned(),
                    "hevc-rusplay-motion-10bit".to_owned(),
                ]
            },
            |name| vec![name],
        );

        for target in [None, Some(Resolution::new(3072, 1728))] {
            for clip in &clips {
                let Some(mut imported) = Playback::open(&gpu, &direct, Codec::Hevc, target) else {
                    return;
                };
                let mut uploaded = Playback::open(&gpu, &copied, Codec::Hevc, target).unwrap();
                let mut wrong_frames = 0;
                let packets = motion_packets(clip);
                let total = packets.len();

                for (number, packet) in (0..).zip(packets) {
                    imported.play(number, packet.clone());
                    uploaded.play(number, packet);

                    let left = imported.take_presented();
                    let right = uploaded.take_presented();

                    assert_eq!(left.len(), right.len(), "{clip} frame {number}");

                    for (left, right) in left.iter().zip(&right) {
                        let difference = texel_difference(
                            &read_texture(&gpu, &left.texture),
                            &read_texture(&gpu, &right.texture),
                            left.texture.width() as usize,
                        );

                        if difference.count > 0 {
                            wrong_frames += 1;
                            eprintln!("{clip} frame {number}: {difference:?}");
                        }
                    }
                }

                eprintln!("{clip}: {total} frames, {wrong_frames} differ");

                assert_eq!(wrong_frames, 0, "{clip}");
            }
        }
    }

    fn checksum(bytes: &[u8]) -> u64 {
        bytes.iter().fold(FNV_OFFSET, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
        })
    }

    fn copied_checksums(gpu: &Gpu, backend: &VideoDecoderConfig, clip: &str) -> Option<Vec<u64>> {
        let mut playback = Playback::open(gpu, backend, Codec::Hevc, None)?;

        Some(
            (0..)
                .zip(motion_packets(clip))
                .map(|(number, packet)| {
                    playback.play(number, packet);

                    let frames = playback.take_presented();
                    checksum(&read_texture(gpu, &frames[0].texture))
                })
                .collect(),
        )
    }

    fn feed_slot(backend: &VideoDecoderConfig, clip: &str, slot: &Slot<DecodedVideo>) {
        let mut decoder = rusplay_decode::open(Codec::Hevc, backend).unwrap();
        let color = Config::default().video.color;
        let packets = motion_packets(clip);

        for _ in 0..SLOT_REPEATS {
            for (number, packet) in (0..).zip(&packets) {
                let frame = EncodedFrame {
                    codec: Codec::Hevc,
                    timestamp: Timestamp::ZERO,
                    keyframe: number == 0,
                    data: packet.clone().into(),
                };
                let picture = decoder.decode(&frame).unwrap().unwrap();
                let siting = picture.color.chroma_siting;

                let video = DecodedVideo {
                    decoded: picture,
                    number,
                    keyframe: frame.keyframe,
                    color,
                    siting,
                    stacked: None,
                    captured_micros: 0,
                    received_at: Instant::now(),
                    decoded_at: Instant::now(),
                };

                drop(slot.put(video).unwrap());
            }
        }

        drop(slot.close());
    }

    #[test]
    fn vaapi_dmabuf_hevc_motion_survives_the_latest_frame_slot() {
        let Some(gpu) = gpu() else {
            return;
        };
        let direct_config = VaapiDecoderConfig::default();

        if !crate::hardware::device_present(&direct_config.device) {
            return;
        }

        let copied = VideoDecoderConfig::Vaapi(VaapiDecoderConfig {
            copy_output: true,
            ..direct_config.clone()
        });
        let direct = VideoDecoderConfig::Vaapi(direct_config);

        for clip in ["hevc-rusplay-motion-8bit", "hevc-rusplay-motion-10bit"] {
            let Some(expected) = copied_checksums(&gpu, &copied, clip) else {
                return;
            };
            let Some(mut playback) = Playback::open(&gpu, &direct, Codec::Hevc, None) else {
                return;
            };
            let slot = Arc::new(Slot::new());
            let feeder = {
                let slot = Arc::clone(&slot);
                let backend = direct.clone();
                let clip = clip.to_owned();
                thread::spawn(move || feed_slot(&backend, &clip, &slot))
            };
            let mut compared = 0;
            let mut wrong = 0;

            while let Some(video) = slot.take() {
                playback.stage.present(video, &mut playback.links).unwrap();

                for frame in playback.take_presented() {
                    compared += 1;

                    let actual = checksum(&read_texture(&gpu, &frame.texture));

                    if actual != expected[frame.frame as usize] {
                        wrong += 1;

                        if wrong <= REPORTED_FRAMES {
                            eprintln!("{clip} frame {} differs", frame.frame);
                        }
                    }
                }
            }

            feeder.join().unwrap();

            eprintln!("{clip}: {compared} frames through the slot, {wrong} differ");

            assert_eq!(wrong, 0, "{clip}");
        }
    }
}
