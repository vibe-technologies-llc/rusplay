mod game_rate;
mod hevc;
mod quality;

use std::{
    num::NonZeroU32,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

use rusplay_capture::{BufferLease, DRM_FORMAT_MOD_LINEAR, DrmFourcc};
use rusplay_config::{SoftwareDecoderConfig, VaapiConfig, VideoEncoderConfig};
use rusplay_core::{BitDepth, ChromaSubsampling, Codec};
use rusplay_decode::{DecodedBuffer, Rav1dDecoder, VideoDecoder};
use rusplay_scale::udmabuf;

use super::{dmabuf::dmabuf_pipeline, *};

const FRAMES: u32 = 12;
const BITRATE_KBPS: u32 = 8_000;
const BENCH_RESOLUTION: Resolution = Resolution::new(3840, 2160);
const BENCH_WARMUP_FRAMES: u32 = 30;
const BENCH_FRAMES: u32 = 240;
const BENCH_SOURCES: u32 = 3;
const GAME_SLOTS: u8 = 8;

fn vaapi_config(codec: Codec, depth: BitDepth, handoff: bool) -> Config {
    let mut config = Config::default();

    config.video.codec = rusplay_config::CodecChoice::pinned(codec);
    config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(PixelFormat {
        chroma: ChromaSubsampling::Yuv420,
        depth,
    });
    config.video.color = ColorSpace {
        transfer: TransferFunction::Bt709,
        ..ColorSpace::default()
    };
    config.video.bitrate_kbps = BITRATE_KBPS;
    config.video.encoder = VideoEncoderConfig::Vaapi(VaapiConfig::default());
    config.video.encoder_gpu_handoff = handoff;
    config
}

fn supported(config: &Config) -> bool {
    hardware::encoder_supports_configured_format(config)
}

fn pattern(resolution: Resolution, index: u32, stride: u32) -> Vec<u8> {
    let row_padding = (stride - resolution.width * 4) as usize;

    (0..resolution.height)
        .flat_map(|y| {
            (0..resolution.width)
                .map(move |x| {
                    let shifted = x + 3 * index;
                    let red = (shifted * 255 / resolution.width.max(1)) % 256;
                    let green = (y * 255 / resolution.height.max(1) + index * 5) % 256;
                    let blue = (((shifted / 16) + (y / 16)) % 2) * 160 + 40;
                    (0xff << 24) | (red << 16) | (green << 8) | blue
                })
                .flat_map(u32::to_le_bytes)
                .chain(std::iter::repeat_n(0, row_padding))
                .collect::<Vec<u8>>()
        })
        .collect()
}

fn shm_frame(resolution: Resolution, index: u32) -> Frame {
    let stride = resolution.width * 4;

    Frame {
        resolution,
        format: DrmFourcc::from_code(*b"XR24"),
        color: ColorSpace {
            transfer: TransferFunction::Srgb,
            ..ColorSpace::default()
        },
        timestamp: Timestamp::from_micros(u64::from(index) * 16_667),
        buffer: FrameBuffer::Shm {
            data: pattern(resolution, index, stride).into(),
            stride,
        },
    }
}

fn encode_stream(config: Config, resolution: Resolution) -> Option<(Vec<EncodedFrame>, bool)> {
    let mut pipeline = pipeline(config)?;

    let handed_off = pipeline.hands_off();

    let encoded = (0..FRAMES)
        .filter_map(|index| {
            pipeline
                .encode(&shm_frame(resolution, index), index == 0)
                .unwrap()
        })
        .collect();

    Some((encoded, handed_off && pipeline.hands_off()))
}

fn decode_stream(encoded: &[EncodedFrame]) -> Vec<Vec<Vec<u8>>> {
    let mut decoder = Rav1dDecoder::new(&SoftwareDecoderConfig {
        threads: NonZeroU32::new(1),
    })
    .unwrap();

    encoded
        .iter()
        .filter_map(|frame| decoder.decode(frame).unwrap())
        .map(|decoded| {
            let DecodedBuffer::Cpu(cpu) = decoded.buffer else {
                unreachable!("rav1d decodes to memory");
            };
            cpu.planes()
                .map(|plane| {
                    let row_bytes = plane.width as usize * usize::from(plane.bytes_per_sample);
                    (0..plane.height as usize)
                        .flat_map(|row| &plane.data[row * plane.stride..][..row_bytes])
                        .copied()
                        .collect()
                })
                .collect()
        })
        .collect()
}

fn assert_handoff_matches_readback(resolution: Resolution) {
    for depth in [BitDepth::Eight, BitDepth::Ten] {
        let config = vaapi_config(Codec::Av1, depth, true);

        if !supported(&config) {
            continue;
        }

        let Some((handed_off, used_handoff)) = encode_stream(config, resolution) else {
            return;
        };
        let (read_back, used_readback) =
            encode_stream(vaapi_config(Codec::Av1, depth, false), resolution).unwrap();

        let from_handoff = decode_stream(&handed_off);
        let from_readback = decode_stream(&read_back);

        assert!(used_handoff, "{depth:?} {resolution}: the dma-buf path ran");
        assert!(!used_readback);
        assert_eq!(handed_off.len(), FRAMES as usize);
        assert!(handed_off[0].keyframe);
        assert_eq!(from_handoff.len(), FRAMES as usize);
        assert!(
            from_handoff == from_readback,
            "{depth:?} {resolution}: the handed-off stream decodes to other samples"
        );
    }
}

#[test]
fn handed_off_frames_decode_like_read_back_frames() {
    assert_handoff_matches_readback(Resolution::new(640, 360));
}

#[test]
fn handed_off_frames_of_an_odd_size_decode_like_read_back_frames() {
    assert_handoff_matches_readback(Resolution::new(402, 226));
}

#[test]
fn a_refused_handoff_falls_back_to_the_readback() {
    let config = vaapi_config(Codec::Av1, BitDepth::Eight, true);

    if !supported(&config) {
        return;
    }

    let Some(mut pipeline) = pipeline(config) else {
        return;
    };

    if !pipeline.hands_off() {
        return;
    }

    pipeline.config.video.color_mode = rusplay_config::StreamColorMode::Configured;
    pipeline.encoder = Some(OpenEncoder {
        picture: CodedPicture::new(Resolution::new(640, 360), None),
        color: pipeline.config.video.color,
        encoder: Box::new(RejectHandoff),
        epoch: 0,
        next_output: OutputIndex(0),
    });

    let encoded = pipeline
        .encode(&shm_frame(Resolution::new(640, 360), 0), true)
        .unwrap();

    assert!(encoded.is_some());
    assert!(!pipeline.hands_off());
    assert_eq!(pipeline.take_notices().handoff_disabled, 1);
}

fn software_config(depth: BitDepth) -> Config {
    let mut config = vaapi_config(Codec::Hevc, depth, false);

    config.video.color_mode = rusplay_config::StreamColorMode::Configured;
    config.video.encoder = VideoEncoderConfig::X265(rusplay_config::X265Config::default());
    config
}

fn discarding_pipeline(depth: BitDepth, resolution: Resolution) -> Option<GpuPipeline> {
    let mut pipeline = dmabuf_pipeline(software_config(depth))?;

    pipeline.encoder = Some(OpenEncoder {
        picture: CodedPicture::new(resolution, None),
        color: pipeline.config.video.color,
        encoder: Box::new(Discard),
        epoch: 0,
        next_output: OutputIndex(0),
    });

    Some(pipeline)
}

#[test]
#[ignore = "measures the readback of an 8-bit capture for a software encoder at both depths"]
fn software_readback_depth_times() {
    for resolution in [Resolution::new(1920, 1080), BENCH_RESOLUTION] {
        let (Some(mut eight), Some(mut ten)) = (
            discarding_pipeline(BitDepth::Eight, resolution),
            discarding_pipeline(BitDepth::Ten, resolution),
        ) else {
            return;
        };
        let sources: Vec<OwnedFd> = (0..BENCH_SOURCES)
            .filter_map(|index| dmabuf_source(resolution, index))
            .collect();
        let mut eight_times = Vec::new();
        let mut ten_times = Vec::new();

        for index in 0..BENCH_WARMUP_FRAMES + BENCH_FRAMES {
            let fd = &sources[(index % BENCH_SOURCES) as usize];
            let mut order = [(&mut eight, &mut eight_times), (&mut ten, &mut ten_times)];

            if index % 2 == 1 {
                order.reverse();
            }

            for (pipeline, times) in order {
                let frame = dmabuf_capture(fd, resolution, index);
                let started = Instant::now();

                let encoded = pipeline.encode(&frame, false).unwrap();

                assert!(encoded.is_none(), "the discarding encoder stayed open");

                if index >= BENCH_WARMUP_FRAMES {
                    times.push(started.elapsed());
                }
            }
        }

        println!(
            "{resolution} readback for a software encoder: 8-bit {:.2} ms, 10-bit {:.2} ms per frame (median of {BENCH_FRAMES})",
            median(&mut eight_times).as_secs_f64() * 1000.0,
            median(&mut ten_times).as_secs_f64() * 1000.0,
        );
    }
}

struct Discard;

impl VideoEncoder for Discard {
    fn encode(&mut self, _: &Frame) -> Result<Option<EncodedFrame>, rusplay_encode::EncodeError> {
        Ok(None)
    }
    fn request_keyframe(&mut self) {}
    fn set_bitrate(&mut self, _: u32) -> Result<(), rusplay_encode::EncodeError> {
        Ok(())
    }
}

struct RejectHandoff;

impl VideoEncoder for RejectHandoff {
    fn encode(&mut self, _: &Frame) -> Result<Option<EncodedFrame>, rusplay_encode::EncodeError> {
        Err(rusplay_encode::EncodeError::PlanesUnsupported)
    }
    fn request_keyframe(&mut self) {}
    fn set_bitrate(&mut self, _: u32) -> Result<(), rusplay_encode::EncodeError> {
        Ok(())
    }
}

fn dmabuf_source(resolution: Resolution, index: u32) -> Option<OwnedFd> {
    let stride = (resolution.width * 4).next_multiple_of(256);
    udmabuf::create(&pattern(resolution, index, stride))
}

fn dmabuf_capture(fd: &OwnedFd, resolution: Resolution, index: u32) -> Frame {
    Frame {
        resolution,
        format: DrmFourcc::from_code(*b"XR24"),
        color: ColorSpace {
            transfer: TransferFunction::Srgb,
            ..ColorSpace::default()
        },
        timestamp: Timestamp::from_micros(u64::from(index) * 16_667),
        buffer: FrameBuffer::DmaBuf {
            fd: fd.try_clone().unwrap(),
            modifier: DRM_FORMAT_MOD_LINEAR,
            planes: vec![Plane {
                offset: 0,
                stride: (resolution.width * 4).next_multiple_of(256),
            }],
            lease: BufferLease::detached(),
        },
    }
}

fn median(times: &mut [Duration]) -> Duration {
    times.sort_unstable();
    times[times.len() / 2]
}

#[test]
#[ignore = "measures 4K encode latency on the VAAPI device"]
fn handoff_frame_times() {
    for (codec, depth) in [
        (Codec::Av1, BitDepth::Eight),
        (Codec::Av1, BitDepth::Ten),
        (Codec::Hevc, BitDepth::Eight),
        (Codec::Hevc, BitDepth::Ten),
    ] {
        let config = vaapi_config(codec, depth, true);

        if !supported(&config) {
            continue;
        }

        let (Some(mut handoff), Some(mut readback)) = (
            dmabuf_pipeline(config),
            dmabuf_pipeline(vaapi_config(codec, depth, false)),
        ) else {
            return;
        };
        let sources: Vec<OwnedFd> = (0..BENCH_SOURCES)
            .filter_map(|index| dmabuf_source(BENCH_RESOLUTION, index))
            .collect();
        let mut handoff_times = Vec::new();
        let mut readback_times = Vec::new();

        for index in 0..BENCH_WARMUP_FRAMES + BENCH_FRAMES {
            let fd = &sources[(index % BENCH_SOURCES) as usize];
            let mut order = [
                (&mut handoff, &mut handoff_times),
                (&mut readback, &mut readback_times),
            ];

            if index % 2 == 1 {
                order.reverse();
            }

            for (pipeline, times) in order {
                let frame = dmabuf_capture(fd, BENCH_RESOLUTION, index);
                let started = Instant::now();

                pipeline.encode(&frame, index == 0).unwrap();

                if index >= BENCH_WARMUP_FRAMES {
                    times.push(started.elapsed());
                }
            }
        }

        assert!(handoff.hands_off());
        assert!(!readback.hands_off());

        println!(
            "{codec:?} {depth:?} {BENCH_RESOLUTION}: handoff {:.2} ms, readback {:.2} ms per frame (median of {BENCH_FRAMES})",
            median(&mut handoff_times).as_secs_f64() * 1000.0,
            median(&mut readback_times).as_secs_f64() * 1000.0,
        );
    }
}

#[test]
#[ignore = "measures 4K hand-off latency of an 8-bit capture at both stream depths"]
fn handoff_depth_frame_times() {
    for codec in [Codec::Av1, Codec::Hevc] {
        let depths = [BitDepth::Eight, BitDepth::Ten];

        if !depths
            .iter()
            .all(|&depth| supported(&vaapi_config(codec, depth, true)))
        {
            continue;
        }

        let (Some(mut eight), Some(mut ten)) = (
            dmabuf_pipeline(vaapi_config(codec, BitDepth::Eight, true)),
            dmabuf_pipeline(vaapi_config(codec, BitDepth::Ten, true)),
        ) else {
            return;
        };
        let sources: Vec<OwnedFd> = (0..BENCH_SOURCES)
            .filter_map(|index| dmabuf_source(BENCH_RESOLUTION, index))
            .collect();
        let mut eight_times = Vec::new();
        let mut ten_times = Vec::new();

        for index in 0..BENCH_WARMUP_FRAMES + BENCH_FRAMES {
            let fd = &sources[(index % BENCH_SOURCES) as usize];
            let mut order = [(&mut eight, &mut eight_times), (&mut ten, &mut ten_times)];

            if index % 2 == 1 {
                order.reverse();
            }

            for (pipeline, times) in order {
                let frame = dmabuf_capture(fd, BENCH_RESOLUTION, index);
                let started = Instant::now();

                pipeline.encode(&frame, index == 0).unwrap();

                if index >= BENCH_WARMUP_FRAMES {
                    times.push(started.elapsed());
                }
            }
        }

        assert!(eight.hands_off());
        assert!(ten.hands_off());

        println!(
            "{codec:?} {BENCH_RESOLUTION} from an 8-bit capture: 8-bit {:.2} ms, 10-bit {:.2} ms per frame (median of {BENCH_FRAMES})",
            median(&mut eight_times).as_secs_f64() * 1000.0,
            median(&mut ten_times).as_secs_f64() * 1000.0,
        );
    }
}

fn lent(fd: &OwnedFd, resolution: Resolution, index: u32) -> Frame {
    let mut frame = dmabuf_capture(fd, resolution, index);

    if let FrameBuffer::DmaBuf { lease, .. } = &mut frame.buffer {
        *lease = BufferLease::detached().from_pool_of(GAME_SLOTS);
    }

    frame
}

fn finish_next(pipeline: &mut GpuPipeline) -> Option<EncodedFrame> {
    let started = Instant::now();

    loop {
        match pipeline.finish(false, Duration::from_millis(20)).unwrap() {
            Finished::Encoded(encoded) => return encoded,
            Finished::Superseded => return None,
            Finished::Pending => assert!(started.elapsed() < Duration::from_secs(5)),
        }
    }
}

#[test]
fn the_convert_queue_leaves_slots_for_the_game_and_the_other_stages() {
    assert_eq!(convert_queue_limit(3, 8), 3);
    assert_eq!(convert_queue_limit(8, 8), 4);
    assert_eq!(convert_queue_limit(1, 8), 1);
    assert_eq!(convert_queue_limit(3, 4), 0);
}

#[test]
fn overlapping_conversions_encode_the_same_stream_as_one_at_a_time() {
    let resolution = Resolution::new(640, 360);
    let config = vaapi_config(Codec::Av1, BitDepth::Ten, true);

    if !supported(&config) {
        return;
    }

    let (Some(mut overlapping), Some(mut single)) =
        (dmabuf_pipeline(config.clone()), dmabuf_pipeline(config))
    else {
        return;
    };

    let sources: Vec<OwnedFd> = (0..FRAMES)
        .filter_map(|index| dmabuf_source(resolution, index))
        .collect();
    let expected: Vec<EncodedFrame> = sources
        .iter()
        .zip(0..)
        .filter_map(|(fd, index)| {
            single
                .encode(&lent(fd, resolution, index), index == 0)
                .unwrap()
        })
        .collect();

    let first = lent(&sources[0], resolution, 0);
    let refused_before_the_encoder_is_open = !overlapping.begin(&first).unwrap();
    let mut encoded: Vec<EncodedFrame> = overlapping
        .encode(&first, true)
        .unwrap()
        .into_iter()
        .collect();

    for (pair, index) in sources[1..].chunks(2).zip((1..).step_by(2)) {
        for (fd, index) in pair.iter().zip(index..) {
            assert!(overlapping.begin(&lent(fd, resolution, index)).unwrap());
        }

        encoded.extend(pair.iter().filter_map(|_| finish_next(&mut overlapping)));
    }

    let same_samples = decode_stream(&encoded) == decode_stream(&expected);
    let unpooled = dmabuf_capture(&sources[0], resolution, FRAMES);

    assert!(refused_before_the_encoder_is_open);
    assert_eq!(encoded.len(), FRAMES as usize);
    assert!(same_samples);
    assert!(!overlapping.begin(&unpooled).unwrap());
}
