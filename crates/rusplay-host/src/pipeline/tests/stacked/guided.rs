use rusplay_core::ColorPrimaries;

use super::*;

const HDR_WHITE_NITS: u32 = 800;
const WARMUP: u32 = 60;
const FRAMES: u32 = 96;
const BITRATES_KBPS: [u32; 2] = [20_000, 50_000];
const FILTERS: [(ScaleFilter, bool); 7] = [
    (ScaleFilter::Lanczos3, false),
    (ScaleFilter::Lanczos4, false),
    (ScaleFilter::CatmullRom, false),
    (ScaleFilter::EwaLanczos, false),
    (ScaleFilter::EwaLanczosSharp, false),
    (ScaleFilter::Lanczos3, true),
    (ScaleFilter::EwaLanczos, true),
];
const GUIDED_SCENES: [(Content, Motion); 8] = [
    (Content::Text, Motion::Static),
    (Content::Text, Motion::Scroll),
    (Content::SubpixelText, Motion::Static),
    (Content::SubpixelText, Motion::Scroll),
    (Content::Ui, Motion::Static),
    (Content::Ui, Motion::Scroll),
    (Content::Game, Motion::Static),
    (Content::Game, Motion::Scroll),
];

fn hdr_color() -> ColorSpace {
    let color = ColorSpace::default();

    ColorSpace {
        primaries: ColorPrimaries::Bt2020,
        transfer: TransferFunction::Pq,
        hdr: rusplay_core::HdrLevels {
            reference_white_nits: HDR_WHITE_NITS,
            ..color.hdr
        },
        ..color
    }
}

fn colored(settings: ConvertSettings, color: ColorSpace) -> ConvertSettings {
    ConvertSettings {
        matrix: color.matrix_coefficients(),
        range: color.range,
        transfer: color.transfer,
        hdr: color.hdr,
        ..settings
    }
}

struct Upsampler {
    name: String,
    unpack: RgbConverter,
    restored: wgpu::TextureView,
    scores: Vec<QualityScore>,
}

impl Upsampler {
    fn new(
        gpu: &Gpu,
        pipelines: &ScalePipelines,
        pack: &ConvertSettings,
        (chroma_filter, chroma_from_luma): (ScaleFilter, bool),
    ) -> Self {
        let settings = RgbConvertSettings {
            chroma_filter,
            chroma_from_luma,
            ..unpack_settings(pack)
        };
        let prefix = if chroma_from_luma { "guided " } else { "" };

        Self {
            name: format!("{prefix}{chroma_filter}"),
            unpack: RgbConverter::new(pipelines, &gpu.device, settings).unwrap(),
            restored: restored_target(gpu, pack.resolution),
            scores: Vec::new(),
        }
    }
}

struct Stage {
    pipelines: ScalePipelines,
    scene: Scene,
    source: wgpu::TextureView,
    color: ColorSpace,
    pack: ConvertSettings,
    original: Scorer,
    shown: Scorer,
    upsamplers: Vec<Upsampler>,
}

impl Stage {
    fn new(gpu: &Gpu, (content, motion): (Content, Motion), color: ColorSpace) -> Self {
        let pipelines = ScalePipelines::new(&gpu.device);
        let scene = Scene::new(gpu, content, motion, QUAD_HD);
        let pack = colored(pack_settings(QUAD_HD, PlaneLayout::SemiPlanar), color);
        let encoded = ConvertSettings {
            input: InputLight::Encoded,
            ..pack
        };

        Self {
            source: view(&scene.picture),
            original: Scorer::for_settings(gpu, &pipelines, pack),
            shown: Scorer::for_settings(gpu, &pipelines, encoded),
            upsamplers: Vec::new(),
            pipelines,
            scene,
            color,
            pack,
        }
    }

    fn compare(&mut self, gpu: &Gpu, pack: &ConvertSettings) {
        self.upsamplers = FILTERS
            .map(|filter| Upsampler::new(gpu, &self.pipelines, pack, filter))
            .into();
    }

    fn score(&mut self, gpu: &Gpu, frame: u32) {
        let order = TemporalOrder::for_rate(FrameRate::integer(STREAM_FPS));
        let history: Vec<SamplePlane> = (1..=HISTORY_FRAMES)
            .map(|back| {
                submit(gpu, |encoder| self.scene.compose(encoder, frame - back));
                self.original.picture(gpu, &self.source).into_luma()
            })
            .collect();
        let history: Vec<&SamplePlane> = history.iter().collect();

        submit(gpu, |encoder| self.scene.compose(encoder, frame));

        let reference = self.original.picture(gpu, &self.source);

        for upsampler in &mut self.upsamplers {
            let shown = self.shown.picture(gpu, &upsampler.restored);

            upsampler
                .scores
                .push(measure(&reference, &shown, &history, order).unwrap());
        }
    }

    fn uncoded(&mut self, gpu: &Gpu, format: PixelFormat) {
        let pack = ConvertSettings {
            format,
            ..self.pack
        };
        let mut converter = ColorConverter::new(&self.pipelines, &gpu.device, pack).unwrap();

        let frame = converter.create_frame(&gpu.device);

        self.compare(gpu, &pack);
        submit(gpu, |encoder| {
            self.scene.compose(encoder, WARMUP);
        });
        submit(gpu, |encoder| {
            converter
                .encode(&gpu.device, encoder, &self.source, &frame)
                .unwrap();

            for upsampler in &mut self.upsamplers {
                upsampler
                    .unpack
                    .encode(&gpu.device, encoder, &frame, &upsampler.restored)
                    .unwrap();
            }
        });
        self.score(gpu, WARMUP);
        self.print(&format!(
            "{} {}-bit, no codec",
            format.chroma,
            format.depth.bits()
        ));
    }

    fn coded(&mut self, gpu: &Gpu, bitrate_kbps: u32) {
        let mut config = stream_config(QUAD_HD, bitrate_kbps);

        config.video.color = self.color;

        let handoff = Handoff::plan(&config).unwrap();
        let mut converter = ColorConverter::new(&self.pipelines, &gpu.device, self.pack).unwrap();

        let exported = converter
            .create_exported_frame(&gpu.device, handoff.handle())
            .unwrap();
        let mut encoder = rusplay_encode::open(&config.video).unwrap();
        let mut decoder = VaapiDecoder::new(Codec::Hevc, &VaapiDecoderConfig::default()).unwrap();
        let mut importer = DmaBufImporter::new(&gpu.device).unwrap();
        let pack = self.pack;

        self.compare(gpu, &pack);

        for frame in 0..FRAMES {
            submit(gpu, |encoder| self.scene.compose(encoder, frame));
            submit(gpu, |encoder| {
                converter
                    .encode(&gpu.device, encoder, &self.source, exported.frame())
                    .unwrap();
            });

            let input = handoff
                .frame(
                    &exported,
                    QUAD_HD,
                    self.color,
                    Timestamp::from_micros(u64::from(frame) * 16_667),
                )
                .unwrap();
            let packet = encoder.encode(&input).unwrap().unwrap();
            let picture = decoder.decode(&packet).unwrap().unwrap();

            if frame >= WARMUP && frame % SAMPLE_INTERVAL == SAMPLE_PHASE {
                for upsampler in &mut self.upsamplers {
                    unpack_decoded(
                        gpu,
                        &mut importer,
                        &mut upsampler.unpack,
                        &upsampler.restored,
                        &picture,
                    );
                }

                self.score(gpu, frame);
            }
        }

        self.print(&format!("4:2:0 10-bit, hevc cbr {bitrate_kbps} kbps"));
    }

    fn print(&self, stream: &str) {
        println!(
            "\n{} {} {stream}\n{:<24} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}",
            self.scene.name(),
            self.color.transfer,
            "",
            "PSNR Y",
            "PSNR Cb",
            "PSNR Cr",
            "XPS Y",
            "XPS Cb",
            "XPS Cr"
        );

        for upsampler in &self.upsamplers {
            let columns: [fn(&QualityScore) -> Decibels; 6] = [
                |score| score.psnr.luma,
                |score| score.psnr.cb,
                |score| score.psnr.cr,
                |score| score.xpsnr.luma,
                |score| score.xpsnr.cb,
                |score| score.xpsnr.cr,
            ];

            print!("{:<24}", upsampler.name);

            for column in columns {
                let total: f64 = upsampler
                    .scores
                    .iter()
                    .map(|score| f64::from(column(score).value()))
                    .sum();
                let count = f64::from(u32::try_from(upsampler.scores.len()).unwrap());

                print!(" {:>7.2}", total / count);
            }

            println!();
        }
    }
}

fn compare_every_picture(color: ColorSpace) {
    let config = stream_config(QUAD_HD, BITRATES_KBPS[0]);

    if !hardware::encoder_supports_configured_format(&config) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };

    for scene in GUIDED_SCENES {
        let mut stage = Stage::new(&gpu, scene, color);

        for chroma in [ChromaSubsampling::Yuv420, ChromaSubsampling::Yuv422] {
            for depth in [BitDepth::Eight, BitDepth::Ten] {
                stage.uncoded(&gpu, PixelFormat { chroma, depth });
            }
        }

        for bitrate_kbps in BITRATES_KBPS {
            stage.coded(&gpu, bitrate_kbps);
        }
    }
}

#[test]
#[ignore = "measures the client's chroma filters on pictures from the VAAPI encoder"]
fn chroma_filters_score_on_coded_sdr_pictures() {
    compare_every_picture(stream_color());
}

#[test]
#[ignore = "measures the client's chroma filters on pictures from the VAAPI encoder"]
fn chroma_filters_score_on_coded_hdr_pictures() {
    compare_every_picture(hdr_color());
}
