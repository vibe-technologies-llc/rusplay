use rusplay_core::{ChromaPacking, ChromaSubsampling, PackedChroma, Resolution};

use crate::{ProtocolError, stream::read_resolution};

const SIZE_LEN: usize = 4;
pub(crate) const PACKED_CHROMA_LEN: usize = 2 * SIZE_LEN;

pub(crate) fn size_bytes(size: Option<Resolution>) -> [u8; SIZE_LEN] {
    let Resolution { width, height } = size.unwrap_or(Resolution::new(0, 0));
    let clamped = |length: u32| u16::try_from(length).unwrap_or(u16::MAX);

    ((u32::from(clamped(width)) << u16::BITS) | u32::from(clamped(height))).to_be_bytes()
}

fn read_limit([w0, w1, h0, h1]: [u8; SIZE_LEN]) -> Result<Option<Resolution>, ProtocolError> {
    match (u16::from_be_bytes([w0, w1]), u16::from_be_bytes([h0, h1])) {
        (0, 0) => Ok(None),

        (width, height) if width == 0 || height == 0 => {
            Err(ProtocolError::HalfPackedChromaLimit { width, height })
        }

        (width, height) => Ok(Some(Resolution::new(u32::from(width), u32::from(height)))),
    }
}

pub(crate) fn packed_chroma_bytes(packed: PackedChroma) -> [u8; PACKED_CHROMA_LEN] {
    let mut bytes = [0; PACKED_CHROMA_LEN];

    bytes[..SIZE_LEN].copy_from_slice(&size_bytes(packed.hevc));
    bytes[SIZE_LEN..].copy_from_slice(&size_bytes(packed.av1));

    bytes
}

pub(crate) fn read_packed_chroma(
    bytes: [u8; PACKED_CHROMA_LEN],
) -> Result<PackedChroma, ProtocolError> {
    let limit = |first: usize| read_limit(std::array::from_fn(|index| bytes[first + index]));

    Ok(PackedChroma {
        hevc: limit(0)?,
        av1: limit(SIZE_LEN)?,
    })
}

pub(crate) const fn packing_tag(packing: ChromaPacking) -> u8 {
    match packing {
        ChromaPacking::None => 0,
        ChromaPacking::Stacked => 1,
    }
}

pub(crate) fn read_packing(
    tag: u8,
    chroma: ChromaSubsampling,
) -> Result<ChromaPacking, ProtocolError> {
    match tag {
        0 => Ok(ChromaPacking::None),
        1 if chroma == ChromaSubsampling::Yuv444 => Ok(ChromaPacking::Stacked),
        1 => Err(ProtocolError::PackedChromaNotFull(chroma)),
        unknown => Err(ProtocolError::UnknownChromaPacking(unknown)),
    }
}

pub(crate) fn read_picture([w0, w1, h0, h1]: [u8; SIZE_LEN]) -> Result<Resolution, ProtocolError> {
    read_resolution(
        u32::from(u16::from_be_bytes([w0, w1])),
        u32::from(u16::from_be_bytes([h0, h1])),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_travel_as_big_endian_sides_and_absence_as_zero() {
        let packed = PackedChroma {
            hevc: Some(Resolution::new(8192, 4352)),
            av1: None,
        };

        let bytes = packed_chroma_bytes(packed);

        assert_eq!(bytes, [0x20, 0, 0x11, 0, 0, 0, 0, 0]);
        assert_eq!(read_packed_chroma(bytes), Ok(packed));
        assert_eq!(
            read_packed_chroma([0; PACKED_CHROMA_LEN]),
            Ok(PackedChroma::NONE)
        );
    }

    #[test]
    fn an_unlimited_decoder_is_cut_to_the_widest_side_the_wire_holds() {
        let packed = PackedChroma {
            hevc: None,
            av1: Some(Resolution::new(u32::MAX, u32::MAX)),
        };
        let widest = u32::from(u16::MAX);

        assert_eq!(
            read_packed_chroma(packed_chroma_bytes(packed)),
            Ok(PackedChroma {
                hevc: None,
                av1: Some(Resolution::new(widest, widest)),
            })
        );
    }

    #[test]
    fn a_limit_with_one_side_missing_is_rejected() {
        assert_eq!(
            read_packed_chroma([0x20, 0, 0, 0, 0, 0, 0, 0]),
            Err(ProtocolError::HalfPackedChromaLimit {
                width: 8192,
                height: 0,
            })
        );
        assert_eq!(
            read_packed_chroma([0, 0, 0, 0, 0, 0, 0, 9]),
            Err(ProtocolError::HalfPackedChromaLimit {
                width: 0,
                height: 9,
            })
        );
    }
}
