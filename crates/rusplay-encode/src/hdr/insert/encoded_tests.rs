use std::num::NonZeroU32;

use rusplay_config::{
    CodecChoice, PixelFormatChoice, SoftwareDecoderConfig, SvtAv1Config, VaapiConfig,
    VaapiDecoderConfig, VideoConfig, VideoEncoderConfig, X264Config, X265Config,
};
use rusplay_core::{
    BitDepth, ChromaSubsampling, Codec, ColorSpace, EncodedFrame, HdrLevels, PixelFormat,
    Resolution, SignalledColor, Timestamp,
};
use rusplay_decode::{
    DecodedBuffer, DecodedFrame, FfmpegDecoder, Rav1dDecoder, VaapiDecoder, VideoDecoder,
};

use super::insert_hdr;
use crate::{
    bitstream::leb128,
    hardware,
    hdr::{
        fixtures::hdr10_color,
        message::{SeiNal, metadata_obus, sei},
    },
    input::fixtures::yuv_frame,
    testing::params,
    units::{nal_end, nal_starts},
    vaapi::tests::{av1_obus, h264_nal_types, hevc_nal_types, try_open},
};

const RESOLUTION: Resolution = Resolution::new(400, 216);
const FRAMES: u64 = 6;
const REQUESTED_KEYFRAME: u64 = 3;
const START_CODE: [u8; 3] = [0, 0, 1];
const OBU_HAS_SIZE_FLAG: u8 = 0b010;
const PADDED_SIZE_BYTES: usize = 5;

fn levels() -> HdrLevels {
    hdr10_color().hdr
}

fn config(codec: Codec, encoder: VideoEncoderConfig, hdr: HdrLevels) -> VideoConfig {
    let depth = if codec == Codec::H264 {
        BitDepth::Eight
    } else {
        BitDepth::Ten
    };

    VideoConfig {
        resolution: Some(RESOLUTION),
        codec: CodecChoice::pinned(codec),
        pixel_format: PixelFormatChoice::pinned(PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth,
        }),
        bitrate_kbps: 8_000,
        color: ColorSpace {
            hdr,
            ..hdr10_color()
        },
        encoder,
        ..VideoConfig::default()
    }
}

fn x264(pairs: &[(&str, &str)]) -> VideoEncoderConfig {
    VideoEncoderConfig::X264(X264Config {
        params: params(pairs),
        ..X264Config::default()
    })
}

fn x265(pairs: &[(&str, &str)]) -> VideoEncoderConfig {
    VideoEncoderConfig::X265(X265Config {
        params: params(pairs),
        ..X265Config::default()
    })
}

fn software_encoders() -> Vec<(Codec, VideoEncoderConfig)> {
    vec![
        (Codec::H264, x264(&[])),
        (
            Codec::H264,
            x264(&[("aud", "1"), ("slices", "3"), ("nal-hrd", "cbr")]),
        ),
        (Codec::Hevc, x265(&[])),
        (Codec::Hevc, x265(&[("aud", "1"), ("hrd", "1")])),
        (
            Codec::Av1,
            VideoEncoderConfig::SvtAv1(SvtAv1Config::default()),
        ),
    ]
}

fn every_encoder() -> Vec<(Codec, VideoEncoderConfig)> {
    let hardware = [Codec::H264, Codec::Hevc, Codec::Av1]
        .map(|codec| (codec, VideoEncoderConfig::Vaapi(VaapiConfig::default())));

    software_encoders().into_iter().chain(hardware).collect()
}

fn encode(config: &VideoConfig) -> Option<Vec<EncodedFrame>> {
    let mut encoder = if matches!(config.encoder, VideoEncoderConfig::Vaapi(_)) {
        try_open(config)?
    } else {
        crate::open(config).unwrap()
    };

    let packets: Vec<_> = (0..FRAMES)
        .map(|index| {
            if index == REQUESTED_KEYFRAME {
                encoder.request_keyframe();
            }

            let frame = yuv_frame(
                config.stream_pixel_format(),
                RESOLUTION,
                index,
                Timestamp::from_micros(index * 16_666),
            );

            encoder
                .encode(&frame)
                .unwrap()
                .unwrap_or_else(|| panic!("no packet for frame {index} of {:?}", config.encoder))
        })
        .collect();
    let keyframes: Vec<_> = packets.iter().map(|packet| packet.keyframe).collect();

    assert_eq!(keyframes, [true, false, false, true, false, false]);

    Some(packets)
}

fn on_keyframes(packets: &[EncodedFrame], edit: impl Fn(&mut Vec<u8>)) -> Vec<EncodedFrame> {
    packets
        .iter()
        .map(|packet| {
            let mut data = packet.data.to_vec();

            if packet.keyframe {
                edit(&mut data);
            }

            EncodedFrame {
                data: data.into(),
                ..packet.clone()
            }
        })
        .collect()
}

fn with_hdr(codec: Codec, packets: &[EncodedFrame]) -> Vec<EncodedFrame> {
    on_keyframes(packets, |data| insert_hdr(codec, &levels(), data))
}

#[derive(Debug, PartialEq)]
struct Shown {
    color: SignalledColor,
    samples: Vec<Vec<u8>>,
}

impl Shown {
    fn of(frame: &DecodedFrame) -> Self {
        let DecodedBuffer::Cpu(cpu) = &frame.buffer else {
            panic!("a software decoder gave no cpu frame");
        };

        let samples = cpu
            .planes()
            .flat_map(|plane| {
                let row = plane.width as usize * usize::from(plane.bytes_per_sample);

                (0..plane.height as usize)
                    .map(|y| plane.data[y * plane.stride..][..row].to_vec())
                    .collect::<Vec<_>>()
            })
            .collect();

        Self {
            color: frame.color,
            samples,
        }
    }
}

fn decode(codec: Codec, packets: &[EncodedFrame]) -> Vec<Shown> {
    let config = SoftwareDecoderConfig {
        threads: NonZeroU32::new(1),
    };
    let mut decoder: Box<dyn VideoDecoder> = if codec == Codec::Av1 {
        Box::new(Rav1dDecoder::new(&config).unwrap())
    } else {
        Box::new(FfmpegDecoder::new(codec, &config).unwrap())
    };

    packets
        .iter()
        .map(|packet| Shown::of(&decoder.decode(packet).unwrap().unwrap()))
        .collect()
}

const fn libavcodec_repeats_levels_between_keyframes(codec: Codec) -> bool {
    !matches!(codec, Codec::H264)
}

fn shown_levels(codec: Codec, packet: &EncodedFrame, base: SignalledColor) -> SignalledColor {
    let hdr = if packet.keyframe || libavcodec_repeats_levels_between_keyframes(codec) {
        levels()
    } else {
        HdrLevels::default()
    };

    SignalledColor {
        mastering: hdr.mastering,
        content_light: hdr.content_light,
        ..base
    }
}

fn assert_shows_the_levels(codec: Codec, plain: &[EncodedFrame], signalled: &[EncodedFrame]) {
    let before = decode(codec, plain);
    let after = decode(codec, signalled);

    assert_eq!(after.len(), before.len());

    for ((packet, before), after) in signalled.iter().zip(before).zip(after) {
        let expected = shown_levels(codec, packet, before.color);

        assert_eq!(after.color, expected, "{codec} {:?}", packet.timestamp);
        assert!(
            after.samples == before.samples,
            "{codec} {:?} decodes to other samples",
            packet.timestamp
        );
    }
}

fn vaapi_colors(codec: Codec, packets: &[EncodedFrame]) -> Option<Vec<SignalledColor>> {
    let mut decoder = match VaapiDecoder::new(codec, &VaapiDecoderConfig::default()) {
        Ok(decoder) => decoder,

        Err(error) => {
            hardware::unsupported(&error);
            return None;
        }
    };

    let colors = packets
        .iter()
        .map(|packet| decoder.decode(packet).unwrap().unwrap().color)
        .collect();

    Some(colors)
}

fn unit_names(codec: Codec, data: &[u8]) -> Vec<String> {
    match codec {
        Codec::H264 => debug_names(h264_nal_types(data)),
        Codec::Hevc => debug_names(hevc_nal_types(data)),
        Codec::Av1 => debug_names(av1_obus(data).into_iter().map(|(kind, _)| kind)),
    }
}

fn debug_names(kinds: impl IntoIterator<Item = impl std::fmt::Debug>) -> Vec<String> {
    kinds.into_iter().map(|kind| format!("{kind:?}")).collect()
}

fn messages(codec: Codec, hdr: &HdrLevels) -> Vec<u8> {
    match codec {
        Codec::H264 => sei(SeiNal::H264, hdr),
        Codec::Hevc => sei(SeiNal::Hevc, hdr),
        Codec::Av1 => metadata_obus(hdr),
    }
    .unwrap()
}

fn occurrences(data: &[u8], needle: &[u8]) -> usize {
    data.windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

fn first_picture(codec: Codec, names: &[String]) -> usize {
    names
        .iter()
        .position(|name| match codec {
            Codec::H264 => name.starts_with("Slice"),
            Codec::Hevc => name.starts_with("Idr") || name.starts_with("Cra"),
            Codec::Av1 => name == "3" || name == "6",
        })
        .unwrap()
}

#[test]
fn inserted_levels_reach_the_decoder_and_leave_the_picture_alone() {
    for (codec, encoder) in every_encoder() {
        let Some(plain) = encode(&config(codec, encoder, HdrLevels::default())) else {
            continue;
        };

        let signalled = with_hdr(codec, &plain);

        assert_shows_the_levels(codec, &plain, &signalled);

        for color in vaapi_colors(codec, &signalled).into_iter().flatten() {
            assert_eq!(color.mastering, levels().mastering, "{codec}");
            assert_eq!(color.content_light, levels().content_light, "{codec}");
        }
    }
}

#[test]
fn inserted_messages_sit_between_the_headers_and_the_first_picture() {
    for (codec, encoder) in every_encoder() {
        let Some(plain) = encode(&config(codec, encoder, HdrLevels::default())) else {
            continue;
        };

        let written = messages(codec, &levels());
        let added = if codec == Codec::Av1 { 2 } else { 1 };

        for (before, after) in plain.iter().zip(with_hdr(codec, &plain)) {
            if !before.keyframe {
                assert_eq!(after.data[..], before.data[..], "{codec}");

                continue;
            }

            let names = unit_names(codec, &before.data);
            let picture = first_picture(codec, &names);
            let mut signalled_names = unit_names(codec, &after.data);

            let inserted: Vec<_> = signalled_names.drain(picture..picture + added).collect();

            assert_eq!(signalled_names, names, "{codec}");
            assert!(
                inserted
                    .iter()
                    .all(|name| name.contains("Sei") || name == "5"),
                "{codec} {inserted:?}"
            );
            assert_eq!(after.data.len(), before.data.len() + written.len());
            assert_eq!(occurrences(&after.data, &written), 1, "{codec}");
        }
    }
}

#[test]
fn levels_an_encoder_wrote_itself_are_not_repeated() {
    for (codec, encoder) in every_encoder() {
        let Some(packets) = encode(&config(codec, encoder, levels())) else {
            continue;
        };

        for (before, after) in packets.iter().zip(with_hdr(codec, &packets)) {
            assert_eq!(after.data[..], before.data[..], "{codec}");
        }
    }
}

const fn adds_an_unknown_content_light(encoder: &VideoEncoderConfig, written: &HdrLevels) -> bool {
    matches!(encoder, VideoEncoderConfig::X265(_)) && written.content_light.is_none()
}

#[test]
fn only_the_level_an_encoder_left_out_is_added() {
    let only_mastering = HdrLevels {
        content_light: None,
        ..levels()
    };
    let only_content_light = HdrLevels {
        mastering: None,
        ..levels()
    };

    for (written, left_out) in [
        (only_mastering, only_content_light),
        (only_content_light, only_mastering),
    ] {
        for (codec, encoder) in every_encoder() {
            if adds_an_unknown_content_light(&encoder, &written) {
                continue;
            }

            let Some(packets) = encode(&config(codec, encoder, written)) else {
                continue;
            };

            let completed = with_hdr(codec, &packets);
            let added = messages(codec, &left_out);

            for (before, after) in packets.iter().zip(&completed) {
                let grown = if before.keyframe { added.len() } else { 0 };

                assert_eq!(after.data.len(), before.data.len() + grown, "{codec}");
            }

            for (packet, shown) in completed.iter().zip(decode(codec, &completed)) {
                assert_eq!(
                    shown.color,
                    shown_levels(codec, packet, shown.color),
                    "{codec}"
                );
            }
        }
    }
}

fn reframed_nals(data: &[u8], zeros_before: usize) -> Vec<u8> {
    let starts: Vec<_> = nal_starts(data).collect();
    let mut reframed = Vec::new();

    for start in starts {
        reframed.resize(reframed.len() + zeros_before, 0);
        reframed.extend(START_CODE);
        reframed.extend_from_slice(&data[start..nal_end(data, start)]);
    }

    reframed
}

#[test]
fn every_start_code_length_takes_the_sei() {
    for (codec, encoder) in every_encoder() {
        if codec == Codec::Av1 {
            continue;
        }

        let Some(plain) = encode(&config(codec, encoder, HdrLevels::default())) else {
            continue;
        };

        for zeros_before in [0, 1, 4] {
            let reframed = on_keyframes(&plain, |data| {
                *data = reframed_nals(data, zeros_before);
            });

            assert_shows_the_levels(codec, &plain, &with_hdr(codec, &reframed));
        }
    }
}

fn with_padded_sizes(data: &[u8]) -> Vec<u8> {
    av1_obus(data)
        .into_iter()
        .flat_map(|(kind, payload)| {
            [
                &[(kind << 3) | OBU_HAS_SIZE_FLAG][..],
                &leb128(payload.len(), PADDED_SIZE_BYTES),
                payload,
            ]
            .concat()
        })
        .collect()
}

#[test]
fn padded_obu_sizes_take_the_metadata() {
    for (codec, encoder) in every_encoder() {
        if codec != Codec::Av1 {
            continue;
        }

        let Some(plain) = encode(&config(codec, encoder, HdrLevels::default())) else {
            continue;
        };

        let reframed = on_keyframes(&plain, |data| *data = with_padded_sizes(data));

        assert_shows_the_levels(codec, &plain, &with_hdr(codec, &reframed));
    }
}
