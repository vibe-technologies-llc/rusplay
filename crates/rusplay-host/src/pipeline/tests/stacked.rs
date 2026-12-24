mod guided;
mod scenes;
mod session;

use std::{fs, thread, time::Instant};

use rusplay_config::{FrameRateChoice, VaapiConfig, VaapiDecoderConfig, VideoEncoderConfig};
use rusplay_core::{
    Decibels, PlaneBytes, QualityScore, SamplePicture, SamplePlane, ScaleFilter, TemporalOrder,
    measure,
};
use rusplay_decode::{DecodedBuffer, DecodedFrame, VaapiDecoder, VideoDecoder};
use rusplay_scale::{
    DmaBuf, DmaBufImporter, DmaBufPlane, DmaBufTexture, OutputLight, RgbConvertSettings,
    RgbConverter,
};
use scenes::{Content, Motion, Scene};

use super::*;

const FULL_CHROMA: PixelFormat = PixelFormat {
    chroma: ChromaSubsampling::Yuv444,
    depth: BitDepth::Ten,
};
const SUBSAMPLED: PixelFormat = PixelFormat {
    chroma: ChromaSubsampling::Yuv420,
    depth: BitDepth::Ten,
};
const LUMA_SAMPLE_BYTES: u32 = 2;
const P010_SHIFT: u32 = 6;
const ROW_ALIGNMENT: u32 = 256;
const CODED_ALIGNMENT: u32 = 16;
const STREAM_FPS: u32 = 60;
const WARMUP_FRAMES: u32 = 60;
const MEASURED_FRAMES: u32 = 144;
const SAMPLE_INTERVAL: u32 = 12;
const SAMPLE_PHASE: u32 = 5;
const HISTORY_FRAMES: u32 = 2;
const QUAD_HD: Resolution = Resolution::new(2560, 1440);
const ULTRA_HD: Resolution = Resolution::new(3840, 2160);
const ARMS: [(&str, PlaneLayout, bool); 3] = [
    ("4:2:0", PlaneLayout::SemiPlanar, false),
    ("4:2:0 guided", PlaneLayout::SemiPlanar, true),
    ("stacked", PlaneLayout::Stacked, false),
];

const SCENES: [(Content, Motion); 7] = [
    (Content::Text, Motion::Static),
    (Content::Text, Motion::Flip),
    (Content::Text, Motion::Scroll),
    (Content::Ui, Motion::Static),
    (Content::Ui, Motion::Scroll),
    (Content::Game, Motion::Static),
    (Content::Game, Motion::Scroll),
];

fn stream_color() -> ColorSpace {
    ColorSpace {
        transfer: TransferFunction::Srgb,
        ..ColorSpace::default()
    }
}

fn pack_settings(resolution: Resolution, layout: PlaneLayout) -> ConvertSettings {
    let color = stream_color();

    ConvertSettings {
        resolution,
        format: if layout == PlaneLayout::SemiPlanar {
            SUBSAMPLED
        } else {
            FULL_CHROMA
        },
        layout,
        matrix: color.matrix_coefficients(),
        range: color.range,
        transfer: color.transfer,
        hdr: color.hdr,
        input: InputLight::Linear,
        chroma_filter: ScaleFilter::Hermite,
        chroma_siting: ChromaSiting::Left,
        row_alignment: ROW_ALIGNMENT,
        extent_alignment: CODED_ALIGNMENT,
    }
}

fn unpack_settings(pack: &ConvertSettings) -> RgbConvertSettings {
    RgbConvertSettings {
        resolution: pack.resolution,
        format: pack.format,
        layout: pack.layout,
        matrix: pack.matrix,
        range: pack.range,
        transfer: pack.transfer,
        output: OutputLight::Encoded,
        chroma_filter: ScaleFilter::Lanczos3,
        chroma_siting: pack.chroma_siting,
        chroma_antiringing: 0.0,
        chroma_from_luma: false,
        deband: None,
        row_alignment: ROW_ALIGNMENT,
    }
}

fn wait(gpu: &Gpu) {
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
}

fn submit(gpu: &Gpu, record: impl FnOnce(&mut wgpu::CommandEncoder)) {
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    record(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    wait(gpu);
}

fn view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

struct Scorer {
    converter: ColorConverter,
    frame: YuvFrame,
    staging: wgpu::Buffer,
}

impl Scorer {
    fn new(
        gpu: &Gpu,
        pipelines: &ScalePipelines,
        resolution: Resolution,
        input: InputLight,
    ) -> Self {
        Self::for_settings(
            gpu,
            pipelines,
            ConvertSettings {
                input,
                ..pack_settings(resolution, PlaneLayout::Planar)
            },
        )
    }

    fn for_settings(gpu: &Gpu, pipelines: &ScalePipelines, settings: ConvertSettings) -> Self {
        let settings = ConvertSettings {
            format: FULL_CHROMA,
            layout: PlaneLayout::Planar,
            extent_alignment: 1,
            ..settings
        };

        let converter = ColorConverter::new(pipelines, &gpu.device, settings).unwrap();
        let frame = converter.create_frame(&gpu.device);
        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rusplay-measured-planes"),
            size: converter.layout().size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            converter,
            frame,
            staging,
        }
    }

    fn picture(&mut self, gpu: &Gpu, source: &wgpu::TextureView) -> SamplePicture {
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

        self.converter
            .encode(&gpu.device, &mut encoder, source, &self.frame)
            .unwrap();
        encoder.copy_buffer_to_buffer(
            self.frame.buffer(),
            0,
            &self.staging,
            0,
            self.staging.size(),
        );
        gpu.queue.submit([encoder.finish()]);
        self.staging
            .map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        wait(gpu);

        let bytes = self.staging.get_mapped_range(..).unwrap().to_vec();

        self.staging.unmap();

        let planes = [0, 1, 2].map(|index| {
            let plane = self.frame.layout().planes[index];
            let start = usize::try_from(plane.offset).unwrap();

            SamplePlane::read(
                PlaneBytes {
                    data: &bytes[start..],
                    stride: plane.stride as usize,
                    bytes_per_sample: 2,
                    shift: 0,
                },
                plane.width as usize,
                plane.height as usize,
            )
            .unwrap()
        });

        SamplePicture::new(FULL_CHROMA, planes).unwrap()
    }
}

fn read_luma(gpu: &Gpu, surface: &DmaBufTexture, resolution: Resolution) -> SamplePlane {
    let texture = surface.texture(0).unwrap();
    let stride =
        (resolution.width * LUMA_SAMPLE_BYTES).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rusplay-measured-luma"),
        size: u64::from(stride) * u64::from(resolution.height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    let acquire = surface.acquire(&gpu.device).unwrap();

    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        extent(resolution),
    );

    let release = surface.release(&gpu.device, &mut encoder).unwrap();

    gpu.queue
        .submit(acquire.into_iter().chain([encoder.finish()]).chain(release));
    staging.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    wait(gpu);

    let bytes = staging.get_mapped_range(..).unwrap().to_vec();

    SamplePlane::read(
        PlaneBytes {
            data: &bytes,
            stride: stride as usize,
            bytes_per_sample: LUMA_SAMPLE_BYTES as usize,
            shift: P010_SHIFT,
        },
        resolution.width as usize,
        resolution.height as usize,
    )
    .unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Warmup,
    Timed,
    Sampled,
}

impl Stage {
    const fn of(frame: u32) -> Self {
        if frame < WARMUP_FRAMES {
            Self::Warmup
        } else if frame % SAMPLE_INTERVAL == SAMPLE_PHASE {
            Self::Sampled
        } else {
            Self::Timed
        }
    }
}

struct Arm {
    name: &'static str,
    handoff: Handoff,
    coded: Resolution,
    pack: ColorConverter,
    exported: ExportedFrame,
    encoder: Box<dyn VideoEncoder>,
    decoder: VaapiDecoder,
    importer: DmaBufImporter,
    unpack: RgbConverter,
    restored: wgpu::TextureView,
    decoded_luma: Option<SamplePlane>,
    tally: Tally,
}

#[derive(Default)]
struct Tally {
    pack: Vec<Duration>,
    encode: Vec<Duration>,
    decode: Vec<Duration>,
    unpack: Vec<Duration>,
    total: Vec<Duration>,
    bytes: usize,
    scores: Vec<Sampled>,
}

struct Sampled {
    shown: QualityScore,
    decoded: QualityScore,
}

fn median_ms(times: &[Duration]) -> f64 {
    let mut times = times.to_vec();

    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1000.0
}

fn stream_config(coded: Resolution, bitrate_kbps: u32) -> Config {
    let mut config = Config::default();

    config.video.resolution = Some(coded);
    config.video.frame_rate = FrameRateChoice::Fixed(FrameRate::integer(STREAM_FPS));
    config.video.codec = rusplay_config::CodecChoice::pinned(Codec::Hevc);
    config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(SUBSAMPLED);
    config.video.color = stream_color();
    config.video.bitrate_kbps = bitrate_kbps;
    config.video.encoder = VideoEncoderConfig::Vaapi(VaapiConfig::default());
    config
}

fn restored_target(gpu: &Gpu, resolution: Resolution) -> wgpu::TextureView {
    view(&gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rusplay-measured-restored"),
        size: extent(resolution),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }))
}

fn unpack_decoded(
    gpu: &Gpu,
    importer: &mut DmaBufImporter,
    converter: &mut RgbConverter,
    restored: &wgpu::TextureView,
    decoded: &DecodedFrame,
) -> DmaBufTexture {
    let DecodedBuffer::DmaBuf(buffer) = &decoded.buffer else {
        unreachable!("the vaapi decoder exports dma-bufs");
    };
    let image = buffer.image();
    let planes = image
        .planes
        .iter()
        .enumerate()
        .map(|(index, plane)| DmaBufPlane {
            fd: image.plane_fd(index).unwrap(),
            offset: plane.offset,
            stride: plane.pitch,
        })
        .collect();

    let surface = importer
        .import_external(&DmaBuf {
            fourcc: image.fourcc.as_u32(),
            modifier: image.modifier,
            width: image.width,
            height: image.height,
            planes,
        })
        .unwrap();
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    let acquire = surface.acquire(&gpu.device).unwrap();

    converter
        .encode_planes(&gpu.device, &mut encoder, &surface, restored)
        .unwrap();

    let release = surface.release(&gpu.device, &mut encoder).unwrap();

    gpu.queue
        .submit(acquire.into_iter().chain([encoder.finish()]).chain(release));
    wait(gpu);
    surface
}

impl Arm {
    fn new(
        gpu: &Gpu,
        pipelines: &ScalePipelines,
        (name, layout, chroma_from_luma): (&'static str, PlaneLayout, bool),
        resolution: Resolution,
        bitrate_kbps: u32,
    ) -> Self {
        let settings = pack_settings(resolution, layout);
        let coded = settings.coded_resolution();
        let config = stream_config(coded, bitrate_kbps);
        let handoff = Handoff::plan(&config).unwrap();

        let pack = ColorConverter::new(pipelines, &gpu.device, settings).unwrap();
        let exported = pack
            .create_exported_frame(&gpu.device, handoff.handle())
            .unwrap();

        Self {
            name,
            handoff,
            coded,
            pack,
            exported,
            encoder: rusplay_encode::open(&config.video).unwrap(),
            decoder: VaapiDecoder::new(Codec::Hevc, &VaapiDecoderConfig::default()).unwrap(),
            importer: DmaBufImporter::new(&gpu.device).unwrap(),
            unpack: RgbConverter::new(
                pipelines,
                &gpu.device,
                RgbConvertSettings {
                    chroma_from_luma,
                    ..unpack_settings(&settings)
                },
            )
            .unwrap(),
            restored: restored_target(gpu, resolution),
            decoded_luma: None,
            tally: Tally::default(),
        }
    }

    fn unpack(&mut self, gpu: &Gpu, decoded: &DecodedFrame) -> DmaBufTexture {
        unpack_decoded(
            gpu,
            &mut self.importer,
            &mut self.unpack,
            &self.restored,
            decoded,
        )
    }

    fn run(&mut self, gpu: &Gpu, source: &wgpu::TextureView, frame: u32, stage: Stage) {
        let started = Instant::now();

        submit(gpu, |encoder| {
            self.pack
                .encode(&gpu.device, encoder, source, self.exported.frame())
                .unwrap();
        });

        let packed_at = started.elapsed();
        let input = self
            .handoff
            .frame(
                &self.exported,
                self.coded,
                stream_color(),
                Timestamp::from_micros(u64::from(frame) * 16_667),
            )
            .unwrap();
        let packet = self.encoder.encode(&input).unwrap().unwrap();
        let encoded_at = started.elapsed();
        let decoded = self.decoder.decode(&packet).unwrap().unwrap();
        let decoded_at = started.elapsed();

        assert_eq!(decoded.resolution, self.coded);

        let surface = self.unpack(gpu, &decoded);

        let unpacked_at = started.elapsed();

        if stage == Stage::Sampled {
            self.decoded_luma = Some(read_luma(gpu, &surface, self.pack.settings().resolution));
        }

        if stage != Stage::Warmup {
            self.tally.pack.push(packed_at);
            self.tally
                .encode
                .push(encoded_at.checked_sub(packed_at).unwrap());
            self.tally
                .decode
                .push(decoded_at.checked_sub(encoded_at).unwrap());
            self.tally
                .unpack
                .push(unpacked_at.checked_sub(decoded_at).unwrap());
            self.tally.total.push(unpacked_at);
            self.tally.bytes += packet.data.len();
        }
    }
}

fn mean(scores: &[Sampled], decibels: impl Fn(&Sampled) -> Decibels) -> f64 {
    let total: f64 = scores
        .iter()
        .map(|score| f64::from(decibels(score).value()))
        .sum();
    total / f64::from(u32::try_from(scores.len()).unwrap())
}

fn print_row(arm: &Arm) {
    let tally = &arm.tally;
    let bits = f64::from(u32::try_from(tally.bytes).unwrap()) * 8.0;
    let mbps = bits * f64::from(STREAM_FPS) / f64::from(MEASURED_FRAMES) / 1e6;

    print!("{:<14} {mbps:>6.1} |", arm.name);

    let columns: [fn(&Sampled) -> Decibels; 8] = [
        |score| score.decoded.psnr.luma,
        |score| score.shown.psnr.luma,
        |score| score.shown.psnr.cb,
        |score| score.shown.psnr.cr,
        |score| score.decoded.xpsnr.luma,
        |score| score.shown.xpsnr.luma,
        |score| score.shown.xpsnr.cb,
        |score| score.shown.xpsnr.cr,
    ];

    for column in columns {
        print!(" {:>6.2}", mean(&tally.scores, column));
    }

    print!(" |");

    for times in [
        &tally.pack,
        &tally.encode,
        &tally.decode,
        &tally.unpack,
        &tally.total,
    ] {
        print!(" {:>5.2}", median_ms(times));
    }

    println!();
}

fn decoded_luma_score(
    reference: &SamplePicture,
    decoded: SamplePlane,
    history: &[&SamplePlane],
    order: TemporalOrder,
) -> QualityScore {
    let [_, cb, cr] = reference.planes().clone();

    let picture = SamplePicture::new(FULL_CHROMA, [decoded, cb, cr]).unwrap();

    measure(reference, &picture, history, order).unwrap()
}

fn background_load() -> String {
    let load = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let gpu = ["card0", "card1"]
        .iter()
        .find_map(|card| {
            fs::read_to_string(format!("/sys/class/drm/{card}/device/gpu_busy_percent")).ok()
        })
        .unwrap_or_default();

    format!("load {} gpu busy {}%", load.trim(), gpu.trim())
}

fn compare(
    gpu: &Gpu,
    (content, motion): (Content, Motion),
    resolution: Resolution,
    bitrate_kbps: u32,
) {
    let load = background_load();
    let pipelines = ScalePipelines::new(&gpu.device);
    let scene = Scene::new(gpu, content, motion, resolution);
    let source = view(&scene.picture);

    let mut arms = ARMS.map(|arm| Arm::new(gpu, &pipelines, arm, resolution, bitrate_kbps));
    let mut original = Scorer::new(gpu, &pipelines, resolution, InputLight::Linear);
    let mut restored = Scorer::new(gpu, &pipelines, resolution, InputLight::Encoded);
    let order = TemporalOrder::for_rate(FrameRate::integer(STREAM_FPS));

    for frame in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        let stage = Stage::of(frame);
        let sampled = stage == Stage::Sampled;

        let history: Vec<SamplePlane> = (1..=HISTORY_FRAMES)
            .filter(|_| sampled)
            .map(|back| {
                submit(gpu, |encoder| scene.compose(encoder, frame - back));
                original.picture(gpu, &source).into_luma()
            })
            .collect();

        submit(gpu, |encoder| scene.compose(encoder, frame));

        for turn in 0..arms.len() {
            let arm = &mut arms[(turn + frame as usize) % ARMS.len()];

            arm.run(gpu, &source, frame, stage);
        }

        if sampled {
            let reference = original.picture(gpu, &source);
            let history: Vec<&SamplePlane> = history.iter().collect();
            let pictures = arms
                .each_ref()
                .map(|arm| restored.picture(gpu, &arm.restored));

            thread::scope(|scope| {
                for (arm, shown) in arms.iter_mut().zip(&pictures) {
                    let (reference, history) = (&reference, &history);
                    let decoded = arm.decoded_luma.take().unwrap();
                    let scores = &mut arm.tally.scores;

                    scope.spawn(move || {
                        scores.push(Sampled {
                            shown: measure(reference, shown, history, order).unwrap(),
                            decoded: decoded_luma_score(reference, decoded, history, order),
                        });
                    });
                }
            });
        }
    }

    println!(
        "\n{content:?} {motion:?} {resolution} hevc main10 cbr {bitrate_kbps} kbps ({load})\n{:<14} {:>6} | {:^27} | {:^27} | {:^29}\n{:<14} {:>6} | {:>6} {:>6} {:>6} {:>6}  {:>6} {:>6} {:>6} {:>6} | {:>5} {:>5} {:>5} {:>5} {:>5}",
        "",
        "",
        "PSNR",
        "XPSNR",
        "median ms",
        "layout",
        "Mbps",
        "Y",
        "shownY",
        "Cb",
        "Cr",
        "Y",
        "shownY",
        "Cb",
        "Cr",
        "pack",
        "enc",
        "dec",
        "unpck",
        "sum"
    );

    for arm in &arms {
        print_row(arm);
    }
}

fn compare_every_scene(resolution: Resolution, bitrates_kbps: [u32; 3]) {
    let coded = PlaneLayout::Stacked.coded_resolution(resolution);

    if !hardware::encoder_supports_configured_format(&stream_config(coded, bitrates_kbps[0])) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };

    for bitrate_kbps in bitrates_kbps {
        for scene in SCENES {
            compare(&gpu, scene, resolution, bitrate_kbps);
        }
    }
}

#[test]
#[ignore = "measures 4:4:4 stacked in a 4:2:0 picture on the VAAPI device"]
fn stacked_chroma_scores_and_times_at_1440p() {
    compare_every_scene(QUAD_HD, [20_000, 40_000, 80_000]);
}

#[test]
#[ignore = "measures 4:4:4 stacked in a 4:2:0 picture on the VAAPI device"]
fn stacked_chroma_scores_and_times_at_2160p() {
    compare_every_scene(ULTRA_HD, [40_000, 80_000, 150_000]);
}
