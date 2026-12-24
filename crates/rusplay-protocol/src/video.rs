use rusplay_core::Resolution;

use crate::{
    ProtocolError,
    packing::{read_picture, size_bytes},
};

const FLAG_RECOVERY: u8 = 1;
const FLAG_STACKED: u8 = 1 << 1;
const KNOWN_FLAGS: u8 = FLAG_RECOVERY | FLAG_STACKED;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFrameHeader {
    pub captured_micros: u64,
    pub recovers_from: Option<u32>,
    pub stacked: Option<Resolution>,
}

impl VideoFrameHeader {
    pub const SIZE: usize = 17;

    pub fn write(&self, out: &mut Vec<u8>) {
        let (recovery, reference) = match self.recovers_from {
            Some(reference) => (FLAG_RECOVERY, reference),
            None => (0, 0),
        };
        let stacked = if self.stacked.is_some() {
            FLAG_STACKED
        } else {
            0
        };

        out.extend_from_slice(&self.captured_micros.to_be_bytes());
        out.push(recovery | stacked);
        out.extend_from_slice(&reference.to_be_bytes());
        out.extend_from_slice(&size_bytes(self.stacked));
    }

    pub fn parse(frame: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        let Some((head, body)) = frame.split_first_chunk::<{ Self::SIZE }>() else {
            return Err(ProtocolError::BufferTooShort {
                needed: Self::SIZE,
                available: frame.len(),
            });
        };
        let [
            m0,
            m1,
            m2,
            m3,
            m4,
            m5,
            m6,
            m7,
            flags,
            r0,
            r1,
            r2,
            r3,
            w0,
            w1,
            h0,
            h1,
        ] = *head;

        let captured = [m0, m1, m2, m3, m4, m5, m6, m7];
        let reference = u32::from_be_bytes([r0, r1, r2, r3]);

        let picture = [w0, w1, h0, h1];

        if flags & !KNOWN_FLAGS != 0 {
            return Err(ProtocolError::UnknownVideoFrameFlags(flags));
        }

        let recovers_from = match (flags & FLAG_RECOVERY, reference) {
            (0, 0) => None,
            (0, _) => return Err(ProtocolError::ReferenceWithoutRecovery(reference)),
            _ => Some(reference),
        };

        let stacked = match (flags & FLAG_STACKED, picture) {
            (0, [0, 0, 0, 0]) => None,

            (0, _) => {
                return Err(ProtocolError::PictureWithoutPacking {
                    width: u16::from_be_bytes([w0, w1]),
                    height: u16::from_be_bytes([h0, h1]),
                });
            }

            _ => Some(read_picture(picture)?),
        };

        Ok((
            Self {
                captured_micros: u64::from_be_bytes(captured),
                recovers_from,
                stacked,
            },
            body,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: VideoFrameHeader = VideoFrameHeader {
        captured_micros: 0x0102_0304_0506_0708,
        recovers_from: None,
        stacked: None,
    };

    const RECOVERY: VideoFrameHeader = VideoFrameHeader {
        captured_micros: 7,
        recovers_from: Some(0x0A0B_0C0D),
        stacked: None,
    };

    const STACKED: VideoFrameHeader = VideoFrameHeader {
        captured_micros: 9,
        recovers_from: Some(4),
        stacked: Some(Resolution::new(2560, 1440)),
    };

    #[test]
    fn the_header_leads_the_frame_in_big_endian() {
        let mut frame = Vec::new();

        PLAIN.write(&mut frame);
        frame.extend_from_slice(&[9, 9]);

        let (header, body) = VideoFrameHeader::parse(&frame).unwrap();

        assert_eq!(
            &frame[..VideoFrameHeader::SIZE],
            [1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(header, PLAIN);
        assert_eq!(body, [9, 9]);
    }

    #[test]
    fn a_recovery_frame_names_its_reference_after_the_flag() {
        let mut frame = Vec::new();

        RECOVERY.write(&mut frame);

        let (header, body) = VideoFrameHeader::parse(&frame).unwrap();

        assert_eq!(&frame[8..], [1, 0x0A, 0x0B, 0x0C, 0x0D, 0, 0, 0, 0]);
        assert_eq!(header, RECOVERY);
        assert_eq!(body, [0u8; 0]);
    }

    #[test]
    fn a_recovery_from_frame_zero_round_trips() {
        let header = VideoFrameHeader {
            captured_micros: 0,
            recovers_from: Some(0),
            stacked: None,
        };
        let mut frame = Vec::new();

        header.write(&mut frame);

        assert_eq!(VideoFrameHeader::parse(&frame).unwrap().0, header);
    }

    #[test]
    fn a_stacked_frame_names_the_picture_it_carries() {
        let mut frame = Vec::new();

        STACKED.write(&mut frame);

        assert_eq!(&frame[8..], [3, 0, 0, 0, 4, 0x0A, 0, 0x05, 0xA0]);
        assert_eq!(VideoFrameHeader::parse(&frame).unwrap().0, STACKED);
    }

    #[test]
    fn a_stacked_picture_needs_its_flag_and_both_sides_in_range() {
        let parse = |flags: u8, sides: [u8; 4]| {
            let mut frame = [0; VideoFrameHeader::SIZE];

            frame[8] = flags;
            frame[13..].copy_from_slice(&sides);
            VideoFrameHeader::parse(&frame).map(|(header, _)| header.stacked)
        };
        let out_of_range = |width, height| {
            Err(ProtocolError::ResolutionOutOfRange {
                width,
                height,
                max: 16_384,
            })
        };

        assert_eq!(
            parse(0, [0, 0, 0, 7]),
            Err(ProtocolError::PictureWithoutPacking {
                width: 0,
                height: 7,
            })
        );
        assert_eq!(parse(2, [0; 4]), out_of_range(0, 0));
        assert_eq!(parse(2, [0, 9, 0, 0]), out_of_range(9, 0));
        assert_eq!(parse(2, [0x40, 1, 0, 9]), out_of_range(16_385, 9));
        assert_eq!(
            parse(2, [0x40, 0, 0, 1]),
            Ok(Some(Resolution::new(16_384, 1)))
        );
    }

    #[test]
    fn unknown_flags_are_rejected() {
        let mut frame = [0; VideoFrameHeader::SIZE];

        frame[8] = 0x82;

        assert_eq!(
            VideoFrameHeader::parse(&frame),
            Err(ProtocolError::UnknownVideoFrameFlags(0x82))
        );
    }

    #[test]
    fn a_reference_without_the_recovery_flag_is_rejected() {
        let mut frame = [0; VideoFrameHeader::SIZE];

        frame[12] = 5;

        assert_eq!(
            VideoFrameHeader::parse(&frame),
            Err(ProtocolError::ReferenceWithoutRecovery(5))
        );
    }

    #[test]
    fn a_frame_shorter_than_the_header_is_rejected() {
        assert_eq!(
            VideoFrameHeader::parse(&[1, 2, 3]),
            Err(ProtocolError::BufferTooShort {
                needed: VideoFrameHeader::SIZE,
                available: 3,
            })
        );
    }

    #[test]
    fn a_header_alone_leaves_an_empty_body() {
        let (_, body) = VideoFrameHeader::parse(&[0; VideoFrameHeader::SIZE]).unwrap();

        assert_eq!(body, [0u8; 0]);
    }

    #[test]
    fn every_strict_prefix_of_the_header_is_rejected() {
        for header in [PLAIN, RECOVERY, STACKED] {
            let mut frame = Vec::new();

            header.write(&mut frame);

            for cut in 0..VideoFrameHeader::SIZE {
                assert_eq!(
                    VideoFrameHeader::parse(&frame[..cut]),
                    Err(ProtocolError::BufferTooShort {
                        needed: VideoFrameHeader::SIZE,
                        available: cut,
                    })
                );
            }
        }
    }
}
