use std::time::Instant;

use rusplay_config::{FrameRateChoice, SvtAv1Config, VideoEncoderConfig, X265Config};
use rusplay_core::{BitDepth, Codec, Frame, FrameRate, Resolution, SamplePicture};

use super::{
    Content, FRAME_RATE, FULL_HD, FULL_HD_KBPS, LOOP_FRAMES, MEASURED_FRAMES, SAMPLE_INTERVAL,
    Scene, Shuffler, Tally, ULTRA_HD, ULTRA_HD_KBPS, WARMUP_FRAMES, score_all, timestamp, widened,
    yuv420,
};
use crate::{VideoEncoder, input::YuvFrame, open, testing};

const DEPTHS: [BitDepth; 2] = [BitDepth::Eight, BitDepth::Ten];
const SCENES: [Content; 2] = [Content::Game, Content::Text];
const SIZES: [(Resolution, u32); 2] = [(FULL_HD, FULL_HD_KBPS), (ULTRA_HD, ULTRA_HD_KBPS)];
const TIMED_REPEATS: usize = 3;
const TIMED_FRAMES: usize = 240;

#[derive(Clone, Copy, Debug)]
enum Software {
    X265,
    SvtAv1,
}

impl Software {
    const ALL: [Self; 2] = [Self::X265, Self::SvtAv1];

    fn open(
        self,
        depth: BitDepth,
        resolution: Resolution,
        bitrate_kbps: u32,
        reconstruction: bool,
    ) -> Box<dyn VideoEncoder> {
        let (codec, encoder) = match self {
            Self::X265 => (Codec::Hevc, VideoEncoderConfig::X265(X265Config::default())),
            Self::SvtAv1 => (
                Codec::Av1,
                VideoEncoderConfig::SvtAv1(SvtAv1Config {
                    reconstruction,
                    ..SvtAv1Config::default()
                }),
            ),
        };

        let config = rusplay_config::VideoConfig {
            resolution: Some(resolution),
            bitrate_kbps,
            frame_rate: FrameRateChoice::Fixed(FrameRate::integer(FRAME_RATE)),
            ..testing::video(codec, yuv420(depth), encoder)
        };

        open(&config).unwrap()
    }
}

struct Loop {
    frames: [Vec<Frame>; 2],
    references: Vec<SamplePicture>,
}

impl Loop {
    fn new(scene: &Scene) -> Self {
        let frames = DEPTHS.map(|depth| {
            (0..LOOP_FRAMES)
                .map(|index| scene.frame(index, depth))
                .collect::<Vec<_>>()
        });

        let references = frames[0]
            .iter()
            .map(|frame| {
                let view =
                    YuvFrame::from_frame(frame, crate::Backend::X265, yuv420(BitDepth::Eight))
                        .unwrap();

                widened(view.sample_picture().unwrap(), BitDepth::Ten)
            })
            .collect();

        Self { frames, references }
    }

    fn frame(&mut self, depth: usize, index: usize) -> &Frame {
        let frame = &mut self.frames[depth][index % LOOP_FRAMES];

        frame.timestamp = timestamp(index as u64);
        frame
    }
}

fn timed_pass(
    software: Software,
    resolution: Resolution,
    bitrate_kbps: u32,
    loops: &mut Loop,
) -> [Tally; 2] {
    let mut encoders = DEPTHS.map(|depth| software.open(depth, resolution, bitrate_kbps, false));
    let mut tallies = [Tally::default(), Tally::default()];
    let mut shuffler = Shuffler(0x2545_f491_4f6c_dd1d);

    for index in 0..WARMUP_FRAMES + TIMED_FRAMES {
        for depth in shuffler.order(DEPTHS.len()) {
            let frame = loops.frame(depth, index);
            let started = Instant::now();
            let packet = encoders[depth].encode(frame).unwrap().unwrap();
            let elapsed = started.elapsed();

            if index >= WARMUP_FRAMES {
                tallies[depth].bytes += packet.data.len();
                tallies[depth].frames += 1;
                tallies[depth].times.push(elapsed);
            }
        }
    }

    tallies
}

fn scored_pass(
    software: Software,
    resolution: Resolution,
    bitrate_kbps: u32,
    loops: &mut Loop,
) -> [Tally; 2] {
    let mut encoders = DEPTHS.map(|depth| software.open(depth, resolution, bitrate_kbps, true));
    let mut tallies = [Tally::default(), Tally::default()];

    for index in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        let position = index % LOOP_FRAMES;
        let measured = index >= WARMUP_FRAMES;
        let sampled = measured && index % SAMPLE_INTERVAL == 0;
        let mut reconstructions = Vec::new();

        for depth in 0..DEPTHS.len() {
            let encoder = &mut encoders[depth];

            if sampled {
                assert!(encoder.capture_reconstruction());
            }

            let packet = encoder.encode(loops.frame(depth, index)).unwrap().unwrap();

            if !measured {
                continue;
            }

            tallies[depth].bytes += packet.data.len();
            tallies[depth].frames += 1;

            if sampled {
                let reconstruction = encoder.take_reconstruction().unwrap().unwrap();

                reconstructions.push(widened(reconstruction, BitDepth::Ten));
            }
        }

        if sampled {
            let history = [1, 2]
                .map(|back| loops.references[(index + LOOP_FRAMES - back) % LOOP_FRAMES].luma());
            let scores = score_all(&loops.references[position], history, &reconstructions);

            for (tally, score) in tallies.iter_mut().zip(scores) {
                tally.scores.push(score);
            }
        }
    }

    tallies
}

#[test]
#[ignore = "measures 8-bit against 10-bit software encoding times of an 8-bit source"]
fn software_eight_bit_source_depth_times() {
    for (resolution, bitrate_kbps) in SIZES {
        for content in SCENES {
            let mut loops = Loop::new(&Scene::new(content, resolution));

            for software in Software::ALL {
                let mut pooled = [Tally::default(), Tally::default()];

                for repeat in 0..TIMED_REPEATS {
                    let tallies = timed_pass(software, resolution, bitrate_kbps, &mut loops);

                    println!(
                        "{software:?} {content:?} {resolution} repeat {repeat}: median 8-bit {:.3} ms, 10-bit {:.3} ms",
                        tallies[0].percentile_ms(50),
                        tallies[1].percentile_ms(50),
                    );

                    for (all, tally) in pooled.iter_mut().zip(tallies) {
                        all.times.extend(tally.times);
                        all.bytes += tally.bytes;
                        all.frames += tally.frames;
                    }
                }

                for (depth, tally) in DEPTHS.iter().zip(&pooled) {
                    println!(
                        "{software:?} {content:?} {resolution} {}-bit all repeats: median {:.3} ms, p95 {:.3} ms, {:.0} kbps",
                        depth.bits(),
                        tally.percentile_ms(50),
                        tally.percentile_ms(95),
                        tally.kbps(),
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "scores 8-bit against 10-bit software encoding of an 8-bit source"]
fn software_eight_bit_source_depth_scores() {
    for (resolution, bitrate_kbps) in SIZES {
        for content in SCENES {
            let mut loops = Loop::new(&Scene::new(content, resolution));

            for software in Software::ALL {
                let tallies = scored_pass(software, resolution, bitrate_kbps, &mut loops);

                for (depth, tally) in DEPTHS.iter().zip(&tallies) {
                    println!(
                        "{software:?} {content:?} {resolution} {}-bit: {:.0} kbps, PSNR-Y {:.3}, XPSNR-Y {:.3}, XPSNR-C {:.3} over {} samples",
                        depth.bits(),
                        tally.kbps(),
                        tally.mean(|score| score.psnr.luma.value()),
                        tally.mean(|score| score.xpsnr.luma.value()),
                        tally.mean(|score| f32::midpoint(
                            score.xpsnr.cb.value(),
                            score.xpsnr.cr.value()
                        )),
                        tally.scores.len(),
                    );
                }
            }
        }
    }
}
