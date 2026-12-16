use rusplay_core::Codec;

const H264_IDR: u8 = 5;
const HEVC_IRAP: std::ops::RangeInclusive<u8> = 16..=21;
const AV1_SEQUENCE_HEADER: u8 = 1;
const AV1_EXTENSION_FLAG: u8 = 0b100;
const AV1_HAS_SIZE_FLAG: u8 = 0b010;
const LEB128_MAX_BYTES: usize = 8;

pub(super) fn is_keyframe(codec: Codec, data: &[u8]) -> bool {
    match codec {
        Codec::H264 => nal_headers(data).any(|header| header & 0x1f == H264_IDR),
        Codec::Hevc => nal_headers(data).any(|header| HEVC_IRAP.contains(&((header >> 1) & 0x3f))),
        Codec::Av1 => obu_types(data).any(|kind| kind == AV1_SEQUENCE_HEADER),
    }
}

fn nal_headers(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    data.windows(4)
        .filter(|window| window[..3] == [0, 0, 1])
        .map(|window| window[3])
}

fn leb128(data: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0_usize;

    for (index, &byte) in data.iter().take(LEB128_MAX_BYTES).enumerate() {
        value |= usize::from(byte & 0x7f).checked_shl(7 * u32::try_from(index).ok()?)?;

        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }

    None
}

fn obu_types(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut rest = data;

    std::iter::from_fn(move || {
        let &header = rest.first()?;
        let kind = (header >> 3) & 0x0f;
        let header_len = 1 + usize::from(header & AV1_EXTENSION_FLAG != 0);

        if header & AV1_HAS_SIZE_FLAG == 0 {
            rest = &[];
            return Some(kind);
        }

        let (size, size_len) = leb128(rest.get(header_len..)?)?;

        let end = header_len.checked_add(size_len)?.checked_add(size)?;

        rest = rest.get(end..).unwrap_or(&[]);
        Some(kind)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
