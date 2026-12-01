use crate::{PacketFlags, PacketHeader, ProtocolError, ProtocolVersion, StreamKind};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct ProbePacket {
    pub step: u16,
    pub sequence: u32,
}

impl ProbePacket {
    pub const fn header(self) -> PacketHeader {
        PacketHeader {
            version: ProtocolVersion::CURRENT,
            stream: StreamKind::Probe,
            flags: PacketFlags::empty(),
            sequence: self.sequence,
            frame: self.step as u32,
            fragment_index: 0,
            fragment_count: 1,
        }
    }

    pub fn from_header(header: &PacketHeader) -> Result<Self, ProtocolError> {
        if header.stream != StreamKind::Probe {
            return Err(ProtocolError::UnexpectedStream {
                expected: StreamKind::Probe,
                found: header.stream,
            });
        }

        let step = u16::try_from(header.frame)
            .map_err(|_| ProtocolError::ProbeStepOutOfRange(header.frame))?;

        Ok(Self {
            step,
            sequence: header.sequence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_round_trips_through_its_header() {
        let probe = ProbePacket {
            step: 7,
            sequence: 0xDEAD_BEEF,
        };
        let mut buf = [0; PacketHeader::SIZE];

        probe.header().write(&mut buf).unwrap();

        let read = PacketHeader::read(&buf).unwrap();

        assert_eq!(ProbePacket::from_header(&read), Ok(probe));
    }

    #[test]
    fn other_streams_and_wide_steps_are_refused() {
        let mut header = ProbePacket {
            step: 1,
            sequence: 1,
        }
        .header();

        header.frame = 70_000;

        assert_eq!(
            ProbePacket::from_header(&header),
            Err(ProtocolError::ProbeStepOutOfRange(70_000))
        );

        header.stream = StreamKind::Video;

        assert!(matches!(
            ProbePacket::from_header(&header),
            Err(ProtocolError::UnexpectedStream { .. })
        ));
    }
}
