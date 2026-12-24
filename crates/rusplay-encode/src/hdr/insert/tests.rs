use rusplay_core::{Codec, HdrLevels};

use super::{carries_hdr, insert_hdr};
use crate::hdr::{
    fixtures::hdr10_color,
    message::{SeiNal, metadata_obus, sei},
};

const LONG: [u8; 4] = [0, 0, 0, 1];
const SHORT: [u8; 3] = [0, 0, 1];

const H264_AUD: [u8; 2] = [0x09, 0x10];
const H264_IDR: [u8; 3] = [0x65, 0x88, 0x84];
const H264_PPS: [u8; 3] = [0x68, 0xee, 0x3c];
const H264_PREFIX: [u8; 5] = [0x6e, 0x40, 0x80, 0x01, 0x07];
const H264_SPS: [u8; 5] = [0x67, 0x64, 0x00, 0x1f, 0xac];
const H264_USER_DATA_SEI: [u8; 5] = [0x06, 0x05, 0x01, 0xaa, 0x80];

const HEVC_AUD: [u8; 3] = [0x46, 0x01, 0x10];
const HEVC_CRA: [u8; 4] = [0x2a, 0x01, 0xaf, 0x12];
const HEVC_IDR: [u8; 4] = [0x26, 0x01, 0xaf, 0x12];
const HEVC_PPS: [u8; 4] = [0x44, 0x01, 0xc1, 0x72];
const HEVC_SPS: [u8; 4] = [0x42, 0x01, 0x01, 0x60];
const HEVC_SUFFIX_SEI: [u8; 6] = [0x50, 0x01, 0x84, 0x01, 0xaa, 0x80];
const HEVC_UNSPECIFIED: [u8; 3] = [0x7c, 0x01, 0x55];
const HEVC_VPS: [u8; 4] = [0x40, 0x01, 0x0c, 0x01];

const DELIMITER: [u8; 2] = [0x12, 0x00];
const FRAME: [u8; 4] = [0x32, 0x02, 0x10, 0x20];
const FRAME_HEADER: [u8; 3] = [0x1a, 0x01, 0x10];
const PADDING: [u8; 3] = [0x7a, 0x01, 0x80];
const SEQUENCE: [u8; 4] = [0x0a, 0x02, 0x00, 0x80];
const TILE_GROUP: [u8; 3] = [0x22, 0x01, 0x20];
const UNSIZED_FRAME: [u8; 3] = [0x30, 0x10, 0x20];

fn hdr() -> HdrLevels {
    hdr10_color().hdr
}

fn only_mastering() -> HdrLevels {
    HdrLevels {
        content_light: None,
        ..hdr()
    }
}

fn only_content_light() -> HdrLevels {
    HdrLevels {
        mastering: None,
        ..hdr()
    }
}

fn inserted(codec: Codec, unit: &[u8]) -> Vec<u8> {
    let mut unit = unit.to_vec();

    insert_hdr(codec, &hdr(), &mut unit);

    unit
}

fn assert_split(codec: Codec, before: &[&[u8]], messages: &[u8], after: &[&[u8]]) {
    let (before, after) = (before.concat(), after.concat());

    assert_eq!(
        inserted(codec, &[&before[..], &after].concat()),
        [&before[..], messages, &after].concat()
    );
    assert!(carries_hdr(
        codec,
        &hdr(),
        &[&before[..], messages, &after].concat()
    ));
}

#[test]
fn the_h264_sei_follows_the_parameter_sets_and_the_sei_already_there() {
    let messages = sei(SeiNal::H264, &hdr()).unwrap();

    assert_split(
        Codec::H264,
        &[&LONG, &H264_SPS, &LONG, &H264_PPS],
        &messages,
        &[&LONG, &H264_IDR, &SHORT, &H264_IDR],
    );
    assert_split(
        Codec::H264,
        &[
            &LONG,
            &H264_AUD,
            &LONG,
            &H264_SPS,
            &SHORT,
            &H264_PPS,
            &SHORT,
            &H264_USER_DATA_SEI,
        ],
        &messages,
        &[&SHORT, &H264_IDR],
    );
    assert_split(
        Codec::H264,
        &[
            &LONG,
            &H264_USER_DATA_SEI,
            &LONG,
            &H264_SPS,
            &LONG,
            &H264_PPS,
        ],
        &messages,
        &[&LONG, &H264_IDR],
    );
}

#[test]
fn an_h264_prefix_nal_stays_next_to_its_slice() {
    let messages = sei(SeiNal::H264, &hdr()).unwrap();

    assert_split(
        Codec::H264,
        &[&LONG, &H264_SPS, &LONG, &H264_PPS],
        &messages,
        &[&SHORT, &H264_PREFIX, &SHORT, &H264_IDR],
    );
}

#[test]
fn the_hevc_sei_follows_every_parameter_set() {
    let messages = sei(SeiNal::Hevc, &hdr()).unwrap();

    for picture in [HEVC_IDR, HEVC_CRA] {
        assert_split(
            Codec::Hevc,
            &[
                &LONG, &HEVC_AUD, &LONG, &HEVC_VPS, &LONG, &HEVC_SPS, &SHORT, &HEVC_PPS,
            ],
            &messages,
            &[&SHORT, &picture, &SHORT, &HEVC_SUFFIX_SEI],
        );
    }

    assert_split(
        Codec::Hevc,
        &[&LONG, &HEVC_UNSPECIFIED, &LONG, &HEVC_VPS],
        &messages,
        &[&LONG, &HEVC_UNSPECIFIED, &LONG, &HEVC_IDR],
    );
}

#[test]
fn zeros_after_a_nal_stay_in_front_of_the_next_start_code() {
    let messages = sei(SeiNal::H264, &hdr()).unwrap();

    assert_split(
        Codec::H264,
        &[&[0, 0], &LONG, &H264_SPS, &[0, 0, 0], &SHORT, &H264_PPS],
        &messages,
        &[&[0, 0, 0], &LONG, &H264_IDR, &[0, 0]],
    );
}

#[test]
fn a_keyframe_without_parameter_sets_starts_with_the_sei() {
    assert_split(
        Codec::H264,
        &[],
        &sei(SeiNal::H264, &hdr()).unwrap(),
        &[&SHORT, &H264_IDR],
    );
    assert_split(
        Codec::H264,
        &[&LONG, &H264_AUD],
        &sei(SeiNal::H264, &hdr()).unwrap(),
        &[&SHORT, &H264_IDR],
    );
    assert_split(
        Codec::Hevc,
        &[],
        &sei(SeiNal::Hevc, &hdr()).unwrap(),
        &[&LONG, &HEVC_IDR],
    );
}

#[test]
fn messages_the_transform_wrote_are_kept_and_not_repeated() {
    for (codec, nal, slice) in [
        (Codec::H264, SeiNal::H264, &H264_IDR[..]),
        (Codec::Hevc, SeiNal::Hevc, &HEVC_IDR[..]),
    ] {
        let mastering = sei(nal, &only_mastering()).unwrap();
        let light = sei(nal, &only_content_light()).unwrap();
        let both = sei(nal, &hdr()).unwrap();
        let slice = [&SHORT[..], slice].concat();

        let complete = [&both[..], &slice].concat();
        let separate = [&light[..], &mastering, &slice].concat();

        assert_eq!(inserted(codec, &complete), complete);
        assert_eq!(inserted(codec, &separate), separate);

        assert_split(codec, &[&mastering], &light, &[&slice]);
        assert_split(codec, &[&light], &mastering, &[&slice]);
    }
}

#[test]
fn a_message_behind_a_long_one_in_the_same_nal_is_found() {
    let long_message = [&[5, 0xff, 45][..], &[0xaa; 300]].concat();
    let content_light = [144, 4, 0x03, 0xe8, 0x01, 0x90, 0x80];

    let nal = [&LONG[..], &[0x06], &long_message, &content_light].concat();

    assert_split(
        Codec::H264,
        &[&nal],
        &sei(SeiNal::H264, &only_mastering()).unwrap(),
        &[&LONG, &H264_IDR],
    );
}

#[test]
fn a_cut_short_sei_counts_only_the_messages_it_holds() {
    let cut = [&LONG[..], &[0x06, 137, 24, 0x21, 0x34]].concat();

    assert_split(
        Codec::H264,
        &[&cut],
        &sei(SeiNal::H264, &hdr()).unwrap(),
        &[&LONG, &H264_IDR],
    );
}

#[test]
fn the_av1_metadata_goes_between_the_sequence_header_and_the_frame() {
    let messages = metadata_obus(&hdr()).unwrap();

    assert_split(
        Codec::Av1,
        &[&DELIMITER, &SEQUENCE],
        &messages,
        &[&FRAME, &FRAME],
    );
    assert_split(
        Codec::Av1,
        &[&DELIMITER, &SEQUENCE],
        &messages,
        &[&FRAME_HEADER, &TILE_GROUP],
    );
    assert_split(
        Codec::Av1,
        &[&DELIMITER, &SEQUENCE],
        &messages,
        &[&PADDING, &FRAME],
    );
    assert_split(Codec::Av1, &[&DELIMITER], &messages, &[&FRAME]);
}

#[test]
fn av1_size_fields_are_followed_whatever_their_form() {
    let messages = metadata_obus(&hdr()).unwrap();
    let padded_sequence = [0x0a, 0x82, 0x80, 0x80, 0x00, 0x00, 0x80];
    let extended_sequence = [0x0e, 0x08, 0x02, 0x00, 0x80];

    for sequence in [&padded_sequence[..], &extended_sequence] {
        assert_split(
            Codec::Av1,
            &[&DELIMITER, sequence],
            &messages,
            &[&UNSIZED_FRAME],
        );
    }
}

#[test]
fn av1_metadata_the_transform_wrote_is_kept_and_not_repeated() {
    let mastering = metadata_obus(&only_mastering()).unwrap();
    let light = metadata_obus(&only_content_light()).unwrap();
    let scalability = [0x2a, 0x03, 0x03, 0x00, 0x80];
    let start = [&DELIMITER[..], &SEQUENCE].concat();

    let complete = [&start[..], &light, &mastering, &FRAME].concat();

    assert_eq!(inserted(Codec::Av1, &complete), complete);

    assert_split(Codec::Av1, &[&start, &mastering], &light, &[&FRAME]);
    assert_split(Codec::Av1, &[&start, &light], &mastering, &[&FRAME]);
    assert_split(
        Codec::Av1,
        &[&start, &scalability],
        &metadata_obus(&hdr()).unwrap(),
        &[&FRAME],
    );
}

#[test]
fn a_unit_without_a_picture_is_left_alone() {
    let parameter_sets = [&LONG[..], &H264_SPS, &LONG, &H264_PPS].concat();
    let length_prefixed = [&[0, 0, 0, 3][..], &H264_IDR].concat();
    let sequence_only = [&DELIMITER[..], &SEQUENCE].concat();
    let overrun = [&DELIMITER[..], &SEQUENCE, &[0x32, 0x40, 0x10]].concat();

    for (codec, unit) in [
        (Codec::H264, &parameter_sets[..]),
        (Codec::H264, &length_prefixed),
        (Codec::H264, &[]),
        (Codec::H264, &LONG),
        (Codec::Hevc, &[]),
        (Codec::Hevc, &LONG),
        (Codec::Av1, &sequence_only),
        (Codec::Av1, &overrun),
        (Codec::Av1, &[]),
    ] {
        assert_eq!(inserted(codec, unit), unit, "{codec}");
    }
}

#[test]
fn a_stream_without_levels_is_left_alone() {
    for (codec, unit) in [
        (Codec::H264, [&LONG[..], &H264_IDR].concat()),
        (Codec::Hevc, [&LONG[..], &HEVC_IDR].concat()),
        (Codec::Av1, [&DELIMITER[..], &SEQUENCE, &FRAME].concat()),
    ] {
        let mut untouched = unit.clone();

        insert_hdr(codec, &HdrLevels::default(), &mut untouched);

        assert_eq!(untouched, unit, "{codec}");
    }
}

#[test]
fn a_buffer_with_room_is_extended_in_place() {
    let unit = [&LONG[..], &H264_SPS, &LONG, &H264_IDR].concat();
    let mut pooled = Vec::with_capacity(unit.len() + 256);

    pooled.extend_from_slice(&unit);

    let address = pooled.as_ptr();

    insert_hdr(Codec::H264, &hdr(), &mut pooled);

    assert!(pooled.len() > unit.len());
    assert_eq!(pooled.as_ptr(), address);
}
