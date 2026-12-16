#![cfg(all(feature = "mediafoundation", windows))]

mod common;
#[path = "../src/hardware.rs"]
mod hardware;

use rusplay_config::MediaFoundationDecoderConfig;
use rusplay_core::{BitDepth, ChromaSubsampling, Codec, EncodedFrame, PixelFormat, Resolution};
use rusplay_decode::{
    DecodeError, DecodedBuffer, DecodedFrame, MediaFoundationCall, MediaFoundationDecoder,
    VideoDecoder,
};

const FIXTURE_RESOLUTION: Resolution = Resolution::new(256, 144);
const FIXTURE_FRAMES: usize = 8;
const HELD_PACKETS_LIMIT: usize = 3;

fn format(depth: BitDepth) -> PixelFormat {
    PixelFormat {
        chroma: ChromaSubsampling::Yuv420,
        depth,
    }
}

fn open(codec: Codec) -> Option<MediaFoundationDecoder> {
    match MediaFoundationDecoder::new(codec, &MediaFoundationDecoderConfig::default()) {
        Ok(decoder) => Some(decoder),

        Err(
            error @ (DecodeError::AdapterMissing { .. }
            | DecodeError::MediaFoundation {
                call:
                    MediaFoundationCall::InitializeCom
                    | MediaFoundationCall::Startup
                    | MediaFoundationCall::CreateDxgiFactory
                    | MediaFoundationCall::EnumAdapters
                    | MediaFoundationCall::CreateDevice,
                ..
            }),
        ) => {
            hardware::missing(&error);
            None
        }

        Err(
            error @ (DecodeError::CodecUnsupported { .. }
            | DecodeError::MediaFoundationTransformMissing { .. }
            | DecodeError::MediaFoundationNotD3d11Aware { .. }),
        ) => {
            hardware::unsupported(&error);
            None
        }

        Err(error) => panic!("opening the {codec} media foundation decoder: {error}"),
    }
}

fn check(output: &DecodedFrame, expected: PixelFormat) -> u64 {
    assert_eq!(output.resolution, FIXTURE_RESOLUTION);
    assert_eq!(output.format, expected);

    let DecodedBuffer::SharedTexture(shared) = &output.buffer else {
        panic!(
            "media foundation produced a non-texture buffer: {:?}",
            output.buffer
        );
    };

    shared.allocation()
}

fn decode_every_packet(codec: Codec, frames: &[EncodedFrame], depth: BitDepth) {
    let Some(mut decoder) = open(codec) else {
        return;
    };
    let expected = format(depth);
    let mut held = Vec::new();
    let mut waiting = 0;

    assert_eq!(frames.len(), FIXTURE_FRAMES);

    for frame in frames {
        match decoder.decode(frame) {
            Ok(Some(output)) => {
                check(&output, expected);
                held.push(output);
            }

            Ok(None) => {
                waiting += 1;

                assert!(
                    waiting <= HELD_PACKETS_LIMIT,
                    "{codec} holds too many packets"
                );
            }

            Err(
                error @ (DecodeError::ChromaUnsupported { .. }
                | DecodeError::BitDepthUnsupported { .. }),
            ) => {
                hardware::unsupported(&error);
                return;
            }

            Err(error) => panic!("decoding the packet at {:?}: {error}", frame.timestamp),
        }
    }

    for output in decoder.flush().unwrap() {
        check(&output, expected);
        held.push(output);
    }

    let mut allocations: Vec<u64> = held.iter().map(|output| check(output, expected)).collect();

    allocations.sort_unstable();
    allocations.dedup();

    assert_eq!(held.len(), FIXTURE_FRAMES);
    assert_eq!(allocations.len(), FIXTURE_FRAMES);
}

#[test]
fn h264_decodes_into_shared_nv12_textures() {
    let frames = common::annexb_access_units(Codec::H264, &common::fixture("h264-420-8bit.h264"));

    decode_every_packet(Codec::H264, &frames, BitDepth::Eight);
}

#[test]
fn hevc_decodes_into_shared_nv12_textures() {
    let frames = common::annexb_access_units(Codec::Hevc, &common::fixture("hevc-420-8bit.hevc"));

    decode_every_packet(Codec::Hevc, &frames, BitDepth::Eight);
}

#[test]
fn ten_bit_hevc_decodes_into_shared_p010_textures() {
    let frames = common::annexb_access_units(Codec::Hevc, &common::fixture("hevc-420-10bit.hevc"));

    decode_every_packet(Codec::Hevc, &frames, BitDepth::Ten);
}

#[test]
fn av1_decodes_into_shared_nv12_textures() {
    let frames = common::ivf_frames(Codec::Av1, &common::fixture("av1-420-8bit.ivf"));

    decode_every_packet(Codec::Av1, &frames, BitDepth::Eight);
}

#[test]
fn ten_bit_av1_decodes_into_shared_p010_textures() {
    let frames = common::ivf_frames(Codec::Av1, &common::fixture("av1-420-10bit.ivf"));

    decode_every_packet(Codec::Av1, &frames, BitDepth::Ten);
}
