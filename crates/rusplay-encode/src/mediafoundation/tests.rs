use rusplay_config::{
    CodecChoice, MediaFoundationAdapter, MediaFoundationConfig, PixelFormatChoice, RateControl,
    SoftwareDecoderConfig, VideoConfig, VideoEncoderConfig,
};
use rusplay_core::{
    BitDepth, ChromaSiting, ChromaSubsampling, Chromaticities, Codec, ColorPrimaries, ColorSpace,
    EncodedFrame, FrameRate, PixelFormat, Resolution, Timestamp,
};
use rusplay_decode::{Rav1dDecoder, VideoDecoder};
use windows::{Win32::Foundation::E_FAIL, core::Error};

use super::{
    AdapterInfo, MediaFoundationEncoder, MediaFoundationParams, PROBE_RESOLUTION, Settings,
    adapter_luid, candidate_refusal, frame_duration, from_hundred_ns, hundred_ns, offered,
};
use crate::{
    Backend, EncodeError, MftStream, VideoEncoder,
    capabilities::Capabilities,
    hdr::{
        carries_hdr,
        fixtures::{hdr10_color, signalled},
    },
    input::fixtures::yuv_frame,
};

const BITRATE_KBPS: u32 = 20_000;
const FRAME_INTERVAL_MICROS: u64 = 16_666;
const RESOLUTION: Resolution = PROBE_RESOLUTION;

pub(super) fn settings(codec: Codec) -> Settings {
    Settings {
        codec,
        format: yuv420(BitDepth::Eight),
        color: ColorSpace::default(),
        siting: ChromaSiting::Left,
        frame_rate: FrameRate::new(60, 1),
        vbv_frames: 2,
        bitrate_kbps: BITRATE_KBPS,
        rate_control: RateControl::Cbr,
        params: MediaFoundationParams::default(),
    }
}

fn yuv420(depth: BitDepth) -> PixelFormat {
    PixelFormat {
        chroma: ChromaSubsampling::Yuv420,
        depth,
    }
}

fn adapter(luid: u64, vendor: u32, software: bool) -> AdapterInfo {
    AdapterInfo {
        luid,
        vendor,
        software,
    }
}

fn listed() -> Vec<AdapterInfo> {
    vec![
        adapter(0x0000_0001_0000_0a00, 0x1002, false),
        adapter(0x0000_0000_0000_0b00, 0x10de, false),
        adapter(0x0000_0000_0000_0c00, 0x1414, true),
    ]
}

fn video(codec: Codec, format: PixelFormat) -> VideoConfig {
    VideoConfig {
        resolution: Some(RESOLUTION),
        codec: CodecChoice::pinned(codec),
        pixel_format: PixelFormatChoice::pinned(format),
        bitrate_kbps: BITRATE_KBPS,
        encoder: VideoEncoderConfig::MediaFoundation(MediaFoundationConfig::default()),
        ..VideoConfig::default()
    }
}

fn hardware() -> Option<Capabilities> {
    let found = crate::capabilities(&VideoEncoderConfig::MediaFoundation(
        MediaFoundationConfig::default(),
    ))
    .ok()
    .filter(|found| !found.format_set().is_empty());

    crate::hardware::require(found, "a Media Foundation hardware encoder")
}

fn encode_frames(
    encoder: &mut dyn VideoEncoder,
    format: PixelFormat,
    first: u64,
    count: u64,
) -> Vec<EncodedFrame> {
    (first..first + count)
        .filter_map(|index| {
            let frame = yuv_frame(
                format,
                RESOLUTION,
                index,
                Timestamp::from_micros(index * FRAME_INTERVAL_MICROS),
            );

            encoder.encode(&frame).unwrap()
        })
        .collect()
}

#[test]
fn auto_takes_the_first_hardware_adapter_and_ignores_a_failed_listing() {
    let software_first = vec![adapter(7, 0x1414, true), adapter(9, 0x8086, false)];

    assert_eq!(
        adapter_luid(MediaFoundationAdapter::Auto, Ok(listed())).unwrap(),
        Some(0x0000_0001_0000_0a00)
    );
    assert_eq!(
        adapter_luid(MediaFoundationAdapter::Auto, Ok(software_first)).unwrap(),
        Some(9)
    );
    assert_eq!(
        adapter_luid(
            MediaFoundationAdapter::Auto,
            Err(EncodeError::AdapterEnumeration(Error::from(E_FAIL)))
        )
        .unwrap(),
        None
    );
    assert_eq!(
        adapter_luid(MediaFoundationAdapter::Auto, Ok(Vec::new())).unwrap(),
        None
    );
}

#[test]
fn an_index_or_luid_must_name_a_listed_adapter() {
    assert_eq!(
        adapter_luid(MediaFoundationAdapter::Index(1), Ok(listed())).unwrap(),
        Some(0x0b00)
    );
    assert_eq!(
        adapter_luid(MediaFoundationAdapter::Luid(0x0c00), Ok(listed())).unwrap(),
        Some(0x0c00)
    );
    assert!(matches!(
        adapter_luid(MediaFoundationAdapter::Index(3), Ok(listed())),
        Err(EncodeError::AdapterMissing {
            adapter: MediaFoundationAdapter::Index(3)
        })
    ));
    assert!(matches!(
        adapter_luid(MediaFoundationAdapter::Luid(0x0d00), Ok(listed())),
        Err(EncodeError::AdapterMissing { .. })
    ));
    assert!(matches!(
        adapter_luid(
            MediaFoundationAdapter::Index(0),
            Err(EncodeError::AdapterEnumeration(Error::from(E_FAIL)))
        ),
        Err(EncodeError::AdapterEnumeration(_))
    ));
}

#[test]
fn only_nvidia_adapters_defer_to_nvenc() {
    let flags: Vec<bool> = listed().into_iter().map(AdapterInfo::is_nvidia).collect();

    assert_eq!(flags, [false, true, false]);
}

#[test]
fn only_4_2_0_at_the_profiles_media_foundation_names_is_offered() {
    assert!(offered(Codec::H264, yuv420(BitDepth::Eight)).is_ok());
    assert!(offered(Codec::Hevc, yuv420(BitDepth::Ten)).is_ok());
    assert!(offered(Codec::Av1, yuv420(BitDepth::Ten)).is_ok());
    assert!(matches!(
        offered(Codec::H264, yuv420(BitDepth::Ten)),
        Err(EncodeError::BitDepthUnsupported {
            backend: Backend::MediaFoundation,
            depth: BitDepth::Ten
        })
    ));
    assert!(matches!(
        offered(Codec::Hevc, yuv420(BitDepth::Twelve)),
        Err(EncodeError::BitDepthUnsupported { .. })
    ));
    assert!(matches!(
        offered(
            Codec::Hevc,
            PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Eight
            }
        ),
        Err(EncodeError::ChromaUnsupported {
            chroma: ChromaSubsampling::Yuv444,
            ..
        })
    ));
}

#[test]
fn a_rejected_10_bit_type_is_a_missing_bit_depth() {
    let rejected = || EncodeError::MediaTypeRejected {
        stream: MftStream::Input,
        codec: Codec::Hevc,
        source: Error::from(E_FAIL),
    };
    let mut ten = settings(Codec::Hevc);

    ten.format.depth = BitDepth::Ten;

    assert!(matches!(
        candidate_refusal(rejected(), &ten),
        EncodeError::BitDepthUnsupported {
            depth: BitDepth::Ten,
            ..
        }
    ));
    assert!(matches!(
        candidate_refusal(rejected(), &settings(Codec::Hevc)),
        EncodeError::MediaTypeRejected { .. }
    ));
}

#[test]
fn sample_times_are_hundred_nanosecond_units_of_the_capture_timestamp() {
    let timestamp = Timestamp::from_micros(1_234_567);

    assert_eq!(hundred_ns(timestamp), 12_345_670);
    assert_eq!(from_hundred_ns(hundred_ns(timestamp)), timestamp);
    assert_eq!(from_hundred_ns(-5), Timestamp::from_micros(0));
    assert_eq!(frame_duration(FrameRate::new(60, 1)), 166_666);
    assert_eq!(frame_duration(FrameRate::new(60_000, 1_001)), 166_833);
    assert_eq!(frame_duration(FrameRate::new(0, 1)), 0);
}

#[test]
fn bad_parameters_colours_and_formats_fail_before_media_foundation_starts() {
    let mut media = MediaFoundationConfig::default();

    media.params.insert("quality-vs-speed".into(), "101".into());

    let config = video(Codec::Hevc, yuv420(BitDepth::Eight));

    assert!(matches!(
        MediaFoundationEncoder::new(&config, &media, ChromaSiting::default()),
        Err(EncodeError::InvalidParameterValue { .. })
    ));

    let custom = VideoConfig {
        color: ColorSpace {
            primaries: ColorPrimaries::Custom(Chromaticities::BT709),
            ..ColorSpace::default()
        },
        ..config.clone()
    };

    assert!(matches!(
        MediaFoundationEncoder::new(
            &custom,
            &MediaFoundationConfig::default(),
            ChromaSiting::default()
        ),
        Err(EncodeError::ColorPrimariesUnsignalable { .. })
    ));

    let display_p3 = VideoConfig {
        color: ColorSpace {
            primaries: ColorPrimaries::DisplayP3,
            ..ColorSpace::default()
        },
        ..config
    };

    assert!(matches!(
        MediaFoundationEncoder::new(
            &display_p3,
            &MediaFoundationConfig::default(),
            ChromaSiting::default()
        ),
        Err(EncodeError::ColorPrimariesUnsignalable { .. })
    ));
    assert!(matches!(
        MediaFoundationEncoder::new(
            &video(
                Codec::Hevc,
                PixelFormat {
                    chroma: ChromaSubsampling::Yuv422,
                    depth: BitDepth::Eight
                }
            ),
            &MediaFoundationConfig::default(),
            ChromaSiting::default()
        ),
        Err(EncodeError::ChromaUnsupported { .. })
    ));
}

#[test]
fn the_system_either_answers_or_names_what_failed() {
    match crate::capabilities(&VideoEncoderConfig::MediaFoundation(
        MediaFoundationConfig::default(),
    )) {
        Ok(found) => assert_eq!(found.backend(), Backend::MediaFoundation),
        Err(error) => assert!(
            matches!(
                error,
                EncodeError::ComApartment(_)
                    | EncodeError::MediaFoundationStartup(_)
                    | EncodeError::AdapterEnumeration(_)
                    | EncodeError::MftEnum(_)
            ),
            "{error}"
        ),
    }
}

#[test]
fn a_missing_adapter_index_is_refused() {
    let media = MediaFoundationConfig {
        adapter: MediaFoundationAdapter::Index(u32::MAX),
        ..MediaFoundationConfig::default()
    };

    match crate::capabilities(&VideoEncoderConfig::MediaFoundation(media)) {
        Err(EncodeError::AdapterMissing { .. } | EncodeError::AdapterEnumeration(_)) => {}
        Err(other) => assert!(
            matches!(
                other,
                EncodeError::ComApartment(_) | EncodeError::MediaFoundationStartup(_)
            ),
            "{other}"
        ),
        Ok(_) => panic!("an adapter index past the list was accepted"),
    }
}

#[test]
fn capabilities_match_what_opens() {
    let Some(found) = hardware() else {
        return;
    };

    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        for chroma in [
            ChromaSubsampling::Yuv420,
            ChromaSubsampling::Yuv422,
            ChromaSubsampling::Yuv444,
        ] {
            for depth in [BitDepth::Eight, BitDepth::Ten, BitDepth::Twelve] {
                let format = PixelFormat { chroma, depth };

                let opened = crate::open(&video(codec, format));

                assert_eq!(
                    opened.is_ok(),
                    found.supports(codec, format),
                    "{codec} {chroma} {}-bit: {:?}",
                    depth.bits(),
                    opened.err().map(|error| error.to_string())
                );
            }
        }
    }
}

#[test]
fn streams_start_on_a_keyframe_and_answer_requests() {
    let Some(found) = hardware() else {
        return;
    };
    let format = yuv420(BitDepth::Eight);

    for codec in found.codecs() {
        if !found.supports(codec, format) {
            continue;
        }

        let mut encoder = crate::open(&video(codec, format)).unwrap();

        let before = encode_frames(encoder.as_mut(), format, 0, 8);

        encoder.request_keyframe();
        encoder.set_bitrate(BITRATE_KBPS / 2).unwrap();

        let after = encode_frames(encoder.as_mut(), format, 8, 8);

        assert!(!before.is_empty(), "{codec}");
        assert!(before[0].keyframe, "{codec}");
        assert!(before[1..].iter().all(|frame| !frame.keyframe), "{codec}");
        assert!(after.iter().any(|frame| frame.keyframe), "{codec}");
        assert!(
            before
                .iter()
                .chain(&after)
                .map(|frame| frame.timestamp)
                .is_sorted(),
            "{codec}"
        );
    }
}

#[test]
fn hdr_levels_reach_every_keyframe() {
    let Some(found) = hardware() else {
        return;
    };
    let color = hdr10_color();

    for (codec, depth) in [
        (Codec::H264, BitDepth::Eight),
        (Codec::Hevc, BitDepth::Ten),
        (Codec::Av1, BitDepth::Ten),
    ] {
        let format = yuv420(depth);

        if !found.supports(codec, format) {
            continue;
        }

        let mut encoder = crate::open(&VideoConfig {
            color,
            ..video(codec, format)
        })
        .unwrap();

        let mut packets = encode_frames(encoder.as_mut(), format, 0, 4);

        encoder.request_keyframe();
        packets.extend(encode_frames(encoder.as_mut(), format, 4, 4));

        for packet in packets.iter().filter(|packet| packet.keyframe) {
            assert!(carries_hdr(codec, &color.hdr, &packet.data), "{codec}");
        }

        if codec == Codec::Av1 {
            let mut decoder = Rav1dDecoder::new(&SoftwareDecoderConfig::default()).unwrap();

            for packet in &packets {
                let picture = decoder.decode(packet).unwrap().unwrap();

                assert_eq!(picture.color, signalled(&color), "av1 through rav1d");
            }
        }
    }
}

#[test]
fn an_unset_resolution_opens_on_the_first_frame_and_holds_it() {
    let Some(found) = hardware() else {
        return;
    };
    let format = yuv420(BitDepth::Eight);

    let Some(codec) = found
        .codecs()
        .into_iter()
        .find(|&codec| found.supports(codec, format))
    else {
        return;
    };

    let mut encoder = crate::open(&VideoConfig {
        resolution: None,
        ..video(codec, format)
    })
    .unwrap();

    let first = yuv_frame(format, RESOLUTION, 0, Timestamp::from_micros(0));
    let other = yuv_frame(
        format,
        Resolution::new(640, 360),
        1,
        Timestamp::from_micros(FRAME_INTERVAL_MICROS),
    );

    encoder.encode(&first).unwrap();

    assert!(matches!(
        encoder.encode(&other),
        Err(EncodeError::FrameResolutionMismatch { .. })
    ));
}

#[test]
fn every_rate_control_mode_opens_where_the_codec_does() {
    let Some(found) = hardware() else {
        return;
    };
    let format = yuv420(BitDepth::Eight);

    for codec in found.codecs() {
        if !found.supports(codec, format) {
            continue;
        }

        for rate_control in [
            RateControl::Cbr,
            RateControl::Vbr {
                max_bitrate_kbps: BITRATE_KBPS * 2,
            },
            RateControl::ConstantQuality { qp: 28 },
        ] {
            let config = VideoConfig {
                encoder: VideoEncoderConfig::MediaFoundation(MediaFoundationConfig {
                    rate_control,
                    ..MediaFoundationConfig::default()
                }),
                ..video(codec, format)
            };

            match crate::open(&config) {
                Ok(mut encoder) => {
                    assert!(
                        !encode_frames(encoder.as_mut(), format, 0, 4).is_empty(),
                        "{codec} {rate_control:?}"
                    );
                }

                Err(EncodeError::RateControlUnsupported { .. }) => {
                    crate::hardware::unsupported(format_args!("{codec} {rate_control:?}"));
                }

                Err(error) => panic!("{codec} {rate_control:?}: {error}"),
            }
        }
    }
}
