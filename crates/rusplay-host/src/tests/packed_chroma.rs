use std::sync::{Arc, atomic::AtomicU32};

use rusplay_config::{ChromaChoice, Config};
use rusplay_core::{
    BitDepth, ChromaPacking, ChromaSubsampling, Codec, CodecFormat, FormatOffer, FormatSet,
    PackedChroma, PixelFormat, Resolution,
};
use rusplay_protocol::ControlMessage;

use super::{
    FRAME_SIZE, Fixture, TestClient, encoding_factory, feed, host_config, latest_size, pin,
    wait_for_end,
};
use crate::HostError;

const EXACTLY_ENOUGH: Resolution = Resolution::new(128, 96);
const TOO_BIG_TO_STACK: Resolution = Resolution::new(96, 48);
const FULL_CHROMA: PixelFormat = PixelFormat {
    chroma: ChromaSubsampling::Yuv444,
    depth: BitDepth::Eight,
};

fn automatic_chroma() -> Config {
    let mut config = host_config();

    config.video.pixel_format.chroma = ChromaChoice::Auto;
    config
}

fn subsampled() -> FormatSet {
    CodecFormat::all()
        .filter(|format| format.format.chroma == ChromaSubsampling::Yuv420)
        .collect()
}

fn packing_up_to(largest: Resolution) -> FormatOffer {
    FormatOffer {
        formats: subsampled(),
        packed: PackedChroma {
            hevc: Some(largest),
            av1: Some(largest),
        },
    }
}

#[test]
fn full_chroma_streams_stacked_when_both_ends_offer_it() {
    let fixture = Fixture::new(automatic_chroma());
    let bitrate = Arc::new(AtomicU32::new(0));
    let offer = packing_up_to(EXACTLY_ENOUGH);

    let serving = fixture.serve(Some(pin()), feed(3), encoding_factory(&bitrate, offer));
    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello_decoding(offer);

    let (_, stream) = serving.join().unwrap().unwrap();
    let complete =
        client.pump_until(|client| !client.frames.is_empty() && !client.formats.is_empty());
    let negotiated = stream.format().unwrap();

    stream.stop().unwrap();

    let (_, announced) = client.formats[0];

    assert!(complete);
    assert_eq!(announced.packing, ChromaPacking::Stacked);
    assert_eq!(announced.resolution, FRAME_SIZE);
    assert_eq!(announced.format, FULL_CHROMA);
    assert_eq!(client.stacked[0], Some(FRAME_SIZE));
    assert_eq!(negotiated.packed, Some(EXACTLY_ENOUGH));
    assert_eq!(negotiated.chosen.codec, Codec::Av1);
    assert_eq!(negotiated.carried().format, FULL_CHROMA);
}

#[test]
fn a_size_past_the_limit_streams_subsampled_and_a_smaller_one_packs_again() {
    let fixture = Fixture::new(automatic_chroma());
    let bitrate = Arc::new(AtomicU32::new(0));
    let offer = packing_up_to(EXACTLY_ENOUGH);

    let serving = fixture.serve(Some(pin()), feed(2_000), encoding_factory(&bitrate, offer));
    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello_decoding(offer);

    let (_, stream) = serving.join().unwrap().unwrap();

    client.send(ControlMessage::RequestResolution(Some(TOO_BIG_TO_STACK)));

    let grew = client.pump_until(|client| {
        latest_size(client) == Some(TOO_BIG_TO_STACK) && client.stacked.last() == Some(&None)
    });
    let grown = client.formats.last().unwrap().1;
    let fallen_back = stream.format().unwrap();

    client.send(ControlMessage::RequestResolution(None));

    let shrank = client.pump_until(|client| client.stacked.last() == Some(&Some(FRAME_SIZE)));
    let packed_again = stream.format().unwrap();

    stream.stop().unwrap();

    assert!(grew);
    assert_eq!(grown.packing, ChromaPacking::None);
    assert_eq!(grown.format.chroma, ChromaSubsampling::Yuv420);
    assert!(fallen_back.is_fallback());
    assert_eq!(fallen_back.packed, None);
    assert!(shrank);
    assert_eq!(packed_again.packed, Some(EXACTLY_ENOUGH));
}

#[test]
fn a_client_that_cannot_unpack_does_not_take_over_a_packed_stream() {
    let fixture = Fixture::new(automatic_chroma());
    let bitrate = Arc::new(AtomicU32::new(0));
    let offer = packing_up_to(EXACTLY_ENOUGH);

    let serving = fixture.serve(Some(pin()), feed(2_000), encoding_factory(&bitrate, offer));
    let (mut client, record) = TestClient::pair(fixture.address);

    client.hello_decoding(offer);

    let (_, stream) = serving.join().unwrap().unwrap();
    let streaming = client.pump_until(|client| !client.frames.is_empty());

    let mut restarted = TestClient::reconnect(fixture.address, &record);

    restarted.hello_decoding(subsampled());

    let told = restarted.pump_until(|client| client.has(ControlMessage::Goodbye));

    assert!(streaming);
    assert!(told);
    assert!(matches!(
        wait_for_end(stream),
        Err(HostError::TakeoverCannotUnpack {
            codec: Codec::Av1,
            needed: EXACTLY_ENOUGH
        })
    ));
}
