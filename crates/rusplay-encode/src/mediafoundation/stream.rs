use rusplay_core::{Codec, HdrLevels};

use crate::{
    hdr::insert_hdr,
    units::{nal_starts, obus},
};

const H264_IDR: u8 = 5;
const HEVC_IRAP: std::ops::RangeInclusive<u8> = 16..=21;
const AV1_SEQUENCE_HEADER: u8 = 1;

pub(super) fn complete(
    codec: Codec,
    hdr: &HdrLevels,
    clean_point: bool,
    data: &mut Vec<u8>,
) -> bool {
    let keyframe = clean_point || is_keyframe(codec, data);

    if keyframe {
        insert_hdr(codec, hdr, data);
    }

    keyframe
}

fn is_keyframe(codec: Codec, data: &[u8]) -> bool {
    match codec {
        Codec::H264 => nal_headers(data).any(|header| header & 0x1f == H264_IDR),
        Codec::Hevc => nal_headers(data).any(|header| HEVC_IRAP.contains(&((header >> 1) & 0x3f))),
        Codec::Av1 => obus(data).any(|obu| obu.kind == AV1_SEQUENCE_HEADER),
    }
}

fn nal_headers(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    nal_starts(data).filter_map(|start| data.get(start).copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hdr::fixtures::hdr10_color;

    #[test]
    fn h264_idr_slices_are_keyframes_and_p_slices_are_not() {
        let idr = [
            0, 0, 0, 1, 0x67, 0x64, 0, 0, 1, 0x68, 0xee, 0, 0, 1, 0x65, 0x88,
        ];
        let p = [0, 0, 0, 1, 0x41, 0x9a];

        assert!(is_keyframe(Codec::H264, &idr));
        assert!(!is_keyframe(Codec::H264, &p));
    }

    #[test]
    fn hevc_irap_pictures_are_keyframes() {
        let idr = [0, 0, 1, 0x40, 0x01, 0, 0, 1, 0x26, 0x01, 0xaf];
        let cra = [0, 0, 1, 0x2a, 0x01];
        let trail = [0, 0, 1, 0x02, 0x01, 0xd0];

        assert!(is_keyframe(Codec::Hevc, &idr));
        assert!(is_keyframe(Codec::Hevc, &cra));
        assert!(!is_keyframe(Codec::Hevc, &trail));
    }

    #[test]
    fn an_av1_temporal_unit_with_a_sequence_header_is_a_keyframe() {
        let key = [0x12, 0x00, 0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x01, 0xff];
        let inter = [0x12, 0x00, 0x32, 0x02, 0x01, 0x02];
        let truncated = [0x12, 0x00, 0x32, 0x80];

        assert!(is_keyframe(Codec::Av1, &key));
        assert!(!is_keyframe(Codec::Av1, &inter));
        assert!(!is_keyframe(Codec::Av1, &truncated));
    }

    #[test]
    fn only_keyframes_receive_the_hdr_messages() {
        let hdr = hdr10_color().hdr;
        let slice = [0, 0, 0, 1, 0x65, 0x88];
        let trail = [0, 0, 0, 1, 0x41, 0x9a];
        let sei = [0, 0, 0, 1, 0x06, 137, 24];

        let mut key = slice.to_vec();
        let mut flagged = trail.to_vec();
        let mut inter = trail.to_vec();
        let mut sdr = slice.to_vec();

        assert!(complete(Codec::H264, &hdr, false, &mut key));
        assert!(complete(Codec::H264, &hdr, true, &mut flagged));
        assert!(!complete(Codec::H264, &hdr, false, &mut inter));
        assert!(complete(Codec::H264, &HdrLevels::default(), true, &mut sdr));

        assert!(key.starts_with(&sei) && key.ends_with(&slice));
        assert!(flagged.starts_with(&sei) && flagged.ends_with(&trail));
        assert_eq!(inter, trail);
        assert_eq!(sdr, slice);
    }
}
