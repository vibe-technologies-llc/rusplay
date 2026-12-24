use rusplay_core::{FormatSet, PackedChroma, Resolution};

use crate::{
    ClientDisplay, ClipboardChunk, DisplaySelection, HostDisplays, PacketFlags, PacketHeader,
    ProtocolError, ProtocolVersion, QualityReport, QualityUnavailableReason, StreamDescription,
    StreamKind,
    layout::check_resolution,
    packing::{PACKED_CHROMA_LEN, packed_chroma_bytes, read_packed_chroma},
    stream::Reader,
};

const TAG_HELLO: u8 = 0;
const TAG_REQUEST_KEYFRAME: u8 = 1;
const TAG_REPORT_LOSS: u8 = 2;
const TAG_BITRATE_HINT: u8 = 3;
const TAG_GOODBYE: u8 = 4;
const TAG_KEEPALIVE: u8 = 5;
const TAG_RUMBLE: u8 = 6;
const TAG_STREAM_FORMAT: u8 = 7;
const TAG_CLOCK_PING: u8 = 8;
const TAG_CLOCK_PONG: u8 = 9;
const TAG_ACKNOWLEDGE_FRAME: u8 = 10;
const TAG_REQUEST_RECOVERY: u8 = 11;
const TAG_LIGHTBAR: u8 = 12;
const TAG_PLAYER_LEDS: u8 = 13;
const TAG_TRIGGER_EFFECT: u8 = 14;
const TAG_DISPLAY: u8 = 15;
const TAG_BITRATE_CEILING: u8 = 16;
const TAG_DISPLAY_LIST: u8 = 17;
const TAG_SELECT_DISPLAY: u8 = 18;
const TAG_REQUEST_RESOLUTION: u8 = 19;
const TAG_CLIPBOARD: u8 = 20;
const TAG_QUALITY_REQUEST: u8 = 21;
const TAG_QUALITY_REPORT: u8 = 22;
const TAG_QUALITY_UNAVAILABLE: u8 = 23;
const TAG_RESOLUTION_REJECTED: u8 = 24;
const TAG_LINK_TEST_STEP: u8 = 25;
const TAG_LINK_TEST_SENT: u8 = 26;

const HELLO_FORMATS_LEN: usize = 6;
const HELLO_LEN: usize = HELLO_FORMATS_LEN + PACKED_CHROMA_LEN;
pub const TRIGGER_EFFECT_LEN: usize = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlMessage {
    Hello {
        version: ProtocolVersion,
        formats: FormatSet,
        packed: PackedChroma,
    },
    RequestKeyframe {
        frame: u32,
    },
    ReportLoss {
        first_sequence: u32,
        count: u16,
    },
    BitrateHint {
        kbps: u32,
    },
    Goodbye,
    Keepalive,
    Rumble {
        slot: u8,
        strong: u16,
        weak: u16,
        delay_ms: u16,
        duration_ms: u16,
    },
    StreamFormat(StreamDescription),
    ClockPing {
        sent_micros: u64,
    },
    ClockPong {
        sent_micros: u64,
        host_micros: u64,
    },
    AcknowledgeFrame {
        frame: u32,
    },
    RequestRecovery {
        frame: u32,
        last_good: u32,
    },
    Lightbar {
        slot: u8,
        red: u8,
        green: u8,
        blue: u8,
    },
    PlayerLeds {
        slot: u8,
        mask: u8,
    },
    TriggerEffect {
        slot: u8,
        right: bool,
        effect: [u8; TRIGGER_EFFECT_LEN],
    },
    Display(ClientDisplay),
    BitrateCeiling {
        kbps: u32,
    },
    Clipboard(ClipboardChunk),
    QualityRequest {
        enabled: bool,
    },
    QualityReport(QualityReport),
    QualityUnavailable {
        reason: QualityUnavailableReason,
    },
    DisplayList(HostDisplays),
    SelectDisplay(DisplaySelection),
    RequestResolution(Option<Resolution>),
    ResolutionRejected {
        requested: Resolution,
    },
    LinkTestStep {
        step: u16,
        kbps: u32,
        duration_ms: u16,
    },
    LinkTestSent {
        step: u16,
        datagrams: u32,
    },
}

const fn larger(a: usize, b: usize) -> usize {
    if a > b { a } else { b }
}

impl ControlMessage {
    pub const MAX_ENCODED_LEN: usize = 1 + larger(
        larger(
            StreamDescription::MAX_ENCODED_LEN,
            ClipboardChunk::MAX_ENCODED_LEN,
        ),
        HostDisplays::MAX_ENCODED_LEN,
    );

    pub const fn encoded_len(&self) -> usize {
        match self {
            Self::RequestKeyframe { .. }
            | Self::BitrateHint { .. }
            | Self::BitrateCeiling { .. }
            | Self::AcknowledgeFrame { .. }
            | Self::Lightbar { .. } => 5,
            Self::Hello { .. } => 1 + HELLO_LEN,
            Self::ReportLoss { .. } | Self::LinkTestSent { .. } => 7,
            Self::Goodbye | Self::Keepalive => 1,
            Self::QualityRequest { .. }
            | Self::QualityUnavailable { .. }
            | Self::SelectDisplay(_) => 2,
            Self::QualityReport(_) => 1 + QualityReport::ENCODED_LEN,
            Self::Rumble { .. } => 10,
            Self::StreamFormat(description) => 1 + description.encoded_len(),
            Self::Display(display) => 1 + display.encoded_len(),
            Self::ClockPing { .. }
            | Self::RequestRecovery { .. }
            | Self::RequestResolution(_)
            | Self::ResolutionRejected { .. }
            | Self::LinkTestStep { .. } => 9,
            Self::ClockPong { .. } => 17,
            Self::PlayerLeds { .. } => 3,
            Self::TriggerEffect { .. } => 3 + TRIGGER_EFFECT_LEN,
            Self::Clipboard(chunk) => 1 + chunk.encoded_len(),
            Self::DisplayList(list) => 1 + list.encoded_len(),
        }
    }

    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, ProtocolError> {
        let len = self.encoded_len();
        let available = buf.len();
        let Some(out) = buf.get_mut(..len) else {
            return Err(ProtocolError::BufferTooShort {
                needed: len,
                available,
            });
        };

        match self {
            Self::Hello {
                version,
                formats,
                packed,
            } => write_hello(out, *version, *formats, *packed),

            Self::RequestKeyframe { frame } => write_word(out, TAG_REQUEST_KEYFRAME, *frame),

            Self::ReportLoss {
                first_sequence,
                count,
            } => {
                out[0] = TAG_REPORT_LOSS;
                out[1..5].copy_from_slice(&first_sequence.to_be_bytes());
                out[5..7].copy_from_slice(&count.to_be_bytes());
            }

            Self::BitrateHint { kbps } => write_word(out, TAG_BITRATE_HINT, *kbps),
            Self::Goodbye => out[0] = TAG_GOODBYE,
            Self::Keepalive => out[0] = TAG_KEEPALIVE,

            Self::Rumble {
                slot,
                strong,
                weak,
                delay_ms,
                duration_ms,
            } => {
                out[0] = TAG_RUMBLE;
                out[1] = *slot;
                out[2..4].copy_from_slice(&strong.to_be_bytes());
                out[4..6].copy_from_slice(&weak.to_be_bytes());
                out[6..8].copy_from_slice(&delay_ms.to_be_bytes());
                out[8..10].copy_from_slice(&duration_ms.to_be_bytes());
            }

            Self::ClockPing { sent_micros } => {
                out[0] = TAG_CLOCK_PING;
                out[1..9].copy_from_slice(&sent_micros.to_be_bytes());
            }

            Self::ClockPong {
                sent_micros,
                host_micros,
            } => {
                out[0] = TAG_CLOCK_PONG;
                out[1..9].copy_from_slice(&sent_micros.to_be_bytes());
                out[9..17].copy_from_slice(&host_micros.to_be_bytes());
            }

            Self::AcknowledgeFrame { frame } => write_word(out, TAG_ACKNOWLEDGE_FRAME, *frame),

            Self::RequestRecovery { frame, last_good } => {
                out[0] = TAG_REQUEST_RECOVERY;
                out[1..5].copy_from_slice(&frame.to_be_bytes());
                out[5..9].copy_from_slice(&last_good.to_be_bytes());
            }

            Self::Lightbar {
                slot,
                red,
                green,
                blue,
            } => out.copy_from_slice(&[TAG_LIGHTBAR, *slot, *red, *green, *blue]),

            Self::PlayerLeds { slot, mask } => {
                out.copy_from_slice(&[TAG_PLAYER_LEDS, *slot, *mask]);
            }

            Self::TriggerEffect {
                slot,
                right,
                effect,
            } => {
                out[0] = TAG_TRIGGER_EFFECT;
                out[1] = *slot;
                out[2] = u8::from(*right);
                out[3..].copy_from_slice(effect);
            }

            Self::StreamFormat(description) => {
                write_tagged(out, TAG_STREAM_FORMAT, |body| description.write(body));
            }

            Self::Display(display) => write_tagged(out, TAG_DISPLAY, |body| display.write(body)),
            Self::BitrateCeiling { kbps } => write_word(out, TAG_BITRATE_CEILING, *kbps),

            Self::Clipboard(chunk) => {
                out[0] = TAG_CLIPBOARD;
                chunk.write(&mut out[1..]);
            }

            Self::QualityRequest { .. }
            | Self::QualityReport(_)
            | Self::QualityUnavailable { .. } => self.write_quality(out),
            Self::DisplayList(_)
            | Self::SelectDisplay(_)
            | Self::RequestResolution(_)
            | Self::ResolutionRejected { .. }
            | Self::LinkTestStep { .. }
            | Self::LinkTestSent { .. } => self.write_session(out)?,
        }

        Ok(len)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, ProtocolError> {
        let Some((&tag, body)) = buf.split_first() else {
            return Err(ProtocolError::BufferTooShort {
                needed: 1,
                available: 0,
            });
        };

        if let Some(decoded) = Self::decode_variable(tag, body)
            .or_else(|| Self::decode_pad_feedback(tag, body))
            .or_else(|| Self::decode_quality(tag, body))
            .or_else(|| Self::decode_session(tag, body))
        {
            return decoded;
        }

        let body_len = match tag {
            TAG_REQUEST_KEYFRAME
            | TAG_BITRATE_HINT
            | TAG_ACKNOWLEDGE_FRAME
            | TAG_BITRATE_CEILING => 4,
            TAG_HELLO => HELLO_LEN,
            TAG_REPORT_LOSS => 6,
            TAG_GOODBYE | TAG_KEEPALIVE => 0,
            TAG_RUMBLE => 9,
            TAG_CLOCK_PING | TAG_REQUEST_RECOVERY => 8,
            TAG_CLOCK_PONG => 16,
            unknown => return Err(ProtocolError::UnknownControlTag(unknown)),
        };

        if body.len() < body_len {
            return Err(ProtocolError::BufferTooShort {
                needed: 1 + body_len,
                available: buf.len(),
            });
        }

        if body.len() > body_len {
            return Err(ProtocolError::TrailingBytes {
                extra: body.len() - body_len,
            });
        }

        let word =
            |at: usize| u32::from_be_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);

        let long = |at: usize| {
            u64::from_be_bytes([
                body[at],
                body[at + 1],
                body[at + 2],
                body[at + 3],
                body[at + 4],
                body[at + 5],
                body[at + 6],
                body[at + 7],
            ])
        };

        Ok(match tag {
            TAG_HELLO => {
                let bits = word(2);
                Self::Hello {
                    version: ProtocolVersion(u16::from_be_bytes([body[0], body[1]])),
                    formats: FormatSet::from_bits(bits)
                        .ok_or(ProtocolError::UnknownFormatBits(bits))?,
                    packed: read_packed_chroma(std::array::from_fn(|at| {
                        body[HELLO_FORMATS_LEN + at]
                    }))?,
                }
            }

            TAG_REQUEST_KEYFRAME => Self::RequestKeyframe { frame: word(0) },
            TAG_REPORT_LOSS => Self::ReportLoss {
                first_sequence: word(0),
                count: u16::from_be_bytes([body[4], body[5]]),
            },
            TAG_BITRATE_HINT => Self::BitrateHint { kbps: word(0) },
            TAG_BITRATE_CEILING => Self::BitrateCeiling { kbps: word(0) },
            TAG_ACKNOWLEDGE_FRAME => Self::AcknowledgeFrame { frame: word(0) },
            TAG_REQUEST_RECOVERY => Self::RequestRecovery {
                frame: word(0),
                last_good: word(4),
            },
            TAG_KEEPALIVE => Self::Keepalive,
            TAG_CLOCK_PING => Self::ClockPing {
                sent_micros: long(0),
            },
            TAG_CLOCK_PONG => Self::ClockPong {
                sent_micros: long(0),
                host_micros: long(8),
            },

            TAG_RUMBLE => {
                let half = |at: usize| u16::from_be_bytes([body[at], body[at + 1]]);
                Self::Rumble {
                    slot: body[0],
                    strong: half(1),
                    weak: half(3),
                    delay_ms: half(5),
                    duration_ms: half(7),
                }
            }

            _ => Self::Goodbye,
        })
    }
}

fn write_hello(out: &mut [u8], version: ProtocolVersion, formats: FormatSet, packed: PackedChroma) {
    out[0] = TAG_HELLO;
    out[1..3].copy_from_slice(&version.0.to_be_bytes());
    out[3..7].copy_from_slice(&formats.bits().to_be_bytes());
    out[7..].copy_from_slice(&packed_chroma_bytes(packed));
}

fn write_word(out: &mut [u8], tag: u8, word: u32) {
    out[0] = tag;
    out[1..].copy_from_slice(&word.to_be_bytes());
}

fn write_size(out: &mut [u8], tag: u8, size: Resolution) {
    out[0] = tag;
    out[1..5].copy_from_slice(&size.width.to_be_bytes());
    out[5..9].copy_from_slice(&size.height.to_be_bytes());
}

fn write_tagged(out: &mut [u8], tag: u8, write: impl FnOnce(&mut Vec<u8>)) {
    let mut body = Vec::with_capacity(out.len());

    body.push(tag);
    write(&mut body);
    out.copy_from_slice(&body);
}

fn read_whole<'a, T>(
    body: &'a [u8],
    read: impl FnOnce(&mut Reader<'a>) -> Result<T, ProtocolError>,
) -> Result<T, ProtocolError> {
    let mut reader = Reader::new(body, 1);

    let value = read(&mut reader)?;

    match reader.remaining() {
        0 => Ok(value),
        extra => Err(ProtocolError::TrailingBytes { extra }),
    }
}

impl ControlMessage {
    fn decode_variable(tag: u8, body: &[u8]) -> Option<Result<Self, ProtocolError>> {
        match tag {
            TAG_STREAM_FORMAT => {
                Some(read_whole(body, StreamDescription::read).map(Self::StreamFormat))
            }

            TAG_DISPLAY => Some(read_whole(body, ClientDisplay::read).map(Self::Display)),
            TAG_CLIPBOARD => Some(ClipboardChunk::read(body).map(Self::Clipboard)),
            _ => None,
        }
    }

    fn write_session(&self, out: &mut [u8]) -> Result<(), ProtocolError> {
        match self {
            Self::DisplayList(list) => {
                let mut body = Vec::with_capacity(out.len());

                body.push(TAG_DISPLAY_LIST);
                list.write(&mut body)?;
                out.copy_from_slice(&body);
            }

            Self::SelectDisplay(selection) => {
                out.copy_from_slice(&[TAG_SELECT_DISPLAY, selection.code()?]);
            }

            Self::RequestResolution(resolution) => {
                let size = resolution.unwrap_or(Resolution::new(0, 0));

                write_size(out, TAG_REQUEST_RESOLUTION, size);
            }

            Self::ResolutionRejected { requested } => {
                write_size(out, TAG_RESOLUTION_REJECTED, *requested);
            }

            Self::LinkTestStep {
                step,
                kbps,
                duration_ms,
            } => {
                out[0] = TAG_LINK_TEST_STEP;
                out[1..3].copy_from_slice(&step.to_be_bytes());
                out[3..7].copy_from_slice(&kbps.to_be_bytes());
                out[7..9].copy_from_slice(&duration_ms.to_be_bytes());
            }

            Self::LinkTestSent { step, datagrams } => {
                out[0] = TAG_LINK_TEST_SENT;
                out[1..3].copy_from_slice(&step.to_be_bytes());
                out[3..7].copy_from_slice(&datagrams.to_be_bytes());
            }

            _ => {}
        }

        Ok(())
    }

    fn decode_session(tag: u8, body: &[u8]) -> Option<Result<Self, ProtocolError>> {
        if tag == TAG_DISPLAY_LIST {
            return Some(read_whole(body, HostDisplays::read).map(Self::DisplayList));
        }

        let expected = match tag {
            TAG_SELECT_DISPLAY => 1,
            TAG_REQUEST_RESOLUTION | TAG_RESOLUTION_REJECTED | TAG_LINK_TEST_STEP => 8,
            TAG_LINK_TEST_SENT => 6,
            _ => return None,
        };

        if body.len() < expected {
            return Some(Err(ProtocolError::BufferTooShort {
                needed: 1 + expected,
                available: 1 + body.len(),
            }));
        }

        if body.len() > expected {
            return Some(Err(ProtocolError::TrailingBytes {
                extra: body.len() - expected,
            }));
        }

        let half = |at: usize| u16::from_be_bytes([body[at], body[at + 1]]);
        let word =
            |at: usize| u32::from_be_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);

        Some(match tag {
            TAG_SELECT_DISPLAY => DisplaySelection::from_code(body[0]).map(Self::SelectDisplay),
            TAG_REQUEST_RESOLUTION => match Resolution::new(word(0), word(4)) {
                Resolution {
                    width: 0,
                    height: 0,
                } => Ok(Self::RequestResolution(None)),

                Resolution { width, height } if width == 0 || height == 0 => {
                    Err(ProtocolError::HalfResolution { width, height })
                }

                size => check_resolution(size).map(|()| Self::RequestResolution(Some(size))),
            },

            TAG_RESOLUTION_REJECTED => {
                let requested = Resolution::new(word(0), word(4));

                check_resolution(requested).map(|()| Self::ResolutionRejected { requested })
            }

            TAG_LINK_TEST_STEP => Ok(Self::LinkTestStep {
                step: half(0),
                kbps: word(2),
                duration_ms: half(6),
            }),
            _ => Ok(Self::LinkTestSent {
                step: half(0),
                datagrams: word(2),
            }),
        })
    }

    fn write_quality(&self, out: &mut [u8]) {
        match self {
            Self::QualityRequest { enabled } => {
                out.copy_from_slice(&[TAG_QUALITY_REQUEST, u8::from(*enabled)]);
            }

            Self::QualityReport(report) => {
                out[0] = TAG_QUALITY_REPORT;
                report.write(&mut out[1..]);
            }

            Self::QualityUnavailable { reason } => {
                out.copy_from_slice(&[TAG_QUALITY_UNAVAILABLE, reason.code()]);
            }

            _ => {}
        }
    }

    fn decode_quality(tag: u8, body: &[u8]) -> Option<Result<Self, ProtocolError>> {
        let expected = match tag {
            TAG_QUALITY_REQUEST | TAG_QUALITY_UNAVAILABLE => 1,
            TAG_QUALITY_REPORT => QualityReport::ENCODED_LEN,
            _ => return None,
        };

        if body.len() < expected {
            return Some(Err(ProtocolError::BufferTooShort {
                needed: 1 + expected,
                available: 1 + body.len(),
            }));
        }

        if body.len() > expected {
            return Some(Err(ProtocolError::TrailingBytes {
                extra: body.len() - expected,
            }));
        }

        Some(match tag {
            TAG_QUALITY_REQUEST => match body[0] {
                0 => Ok(Self::QualityRequest { enabled: false }),
                1 => Ok(Self::QualityRequest { enabled: true }),
                other => Err(ProtocolError::UnknownQualityRequest(other)),
            },
            TAG_QUALITY_REPORT => Ok(Self::QualityReport(QualityReport::read(body))),
            _ => QualityUnavailableReason::from_code(body[0])
                .map(|reason| Self::QualityUnavailable { reason }),
        })
    }

    fn decode_pad_feedback(tag: u8, body: &[u8]) -> Option<Result<Self, ProtocolError>> {
        let expected = match tag {
            TAG_LIGHTBAR => 4,
            TAG_PLAYER_LEDS => 2,
            TAG_TRIGGER_EFFECT => 2 + TRIGGER_EFFECT_LEN,
            _ => return None,
        };

        if body.len() < expected {
            return Some(Err(ProtocolError::BufferTooShort {
                needed: 1 + expected,
                available: 1 + body.len(),
            }));
        }

        if body.len() > expected {
            return Some(Err(ProtocolError::TrailingBytes {
                extra: body.len() - expected,
            }));
        }

        Some(match tag {
            TAG_LIGHTBAR => Ok(Self::Lightbar {
                slot: body[0],
                red: body[1],
                green: body[2],
                blue: body[3],
            }),
            TAG_PLAYER_LEDS => Ok(Self::PlayerLeds {
                slot: body[0],
                mask: body[1],
            }),
            _ => Self::decode_trigger_effect(body),
        })
    }

    fn decode_trigger_effect(body: &[u8]) -> Result<Self, ProtocolError> {
        let right = match body[1] {
            0 => false,
            1 => true,
            other => return Err(ProtocolError::UnknownTriggerSide(other)),
        };
        let mut effect = [0; TRIGGER_EFFECT_LEN];

        effect.copy_from_slice(&body[2..]);

        Ok(Self::TriggerEffect {
            slot: body[0],
            right,
            effect,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum ControlPacket {
    Message { id: u32, message: ControlMessage },
    Ack { id: u32 },
}

impl ControlPacket {
    pub const MAX_ENCODED_LEN: usize = PacketHeader::SIZE + ControlMessage::MAX_ENCODED_LEN;

    pub const fn id(&self) -> u32 {
        match self {
            Self::Message { id, .. } | Self::Ack { id } => *id,
        }
    }

    pub fn write(&self, buf: &mut [u8]) -> Result<usize, ProtocolError> {
        let flags = match self {
            Self::Message { .. } => PacketFlags::empty(),
            Self::Ack { .. } => PacketFlags::ACK,
        };
        let header = PacketHeader {
            version: ProtocolVersion::CURRENT,
            stream: StreamKind::Control,
            flags,
            sequence: self.id(),
            frame: 0,
            fragment_index: 0,
            fragment_count: 1,
        };

        header.write(buf)?;
        match self {
            Self::Message { message, .. } => {
                Ok(PacketHeader::SIZE + message.encode(&mut buf[PacketHeader::SIZE..])?)
            }

            Self::Ack { .. } => Ok(PacketHeader::SIZE),
        }
    }

    pub fn to_datagram(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut buf = [0; Self::MAX_ENCODED_LEN];

        let len = self.write(&mut buf)?;

        Ok(buf[..len].to_vec())
    }

    pub fn read(datagram: &[u8]) -> Result<Self, ProtocolError> {
        let (header, payload) = PacketHeader::parse(datagram)?;

        if header.stream != StreamKind::Control {
            return Err(ProtocolError::UnexpectedStream {
                expected: StreamKind::Control,
                found: header.stream,
            });
        }

        if header.flags.contains(PacketFlags::ACK) {
            if !payload.is_empty() {
                return Err(ProtocolError::TrailingBytes {
                    extra: payload.len(),
                });
            }

            return Ok(Self::Ack {
                id: header.sequence,
            });
        }

        Ok(Self::Message {
            id: header.sequence,
            message: ControlMessage::decode(payload)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostDisplay, QualityDecibels, QualityPlanes};

    fn every_message() -> [ControlMessage; 27] {
        [
            ControlMessage::Hello {
                version: ProtocolVersion::CURRENT,
                formats: FormatSet::ALL,
                packed: PackedChroma {
                    hevc: Some(Resolution::new(8192, 4352)),
                    av1: None,
                },
            },
            ControlMessage::RequestKeyframe { frame: 0xDEAD_BEEF },
            ControlMessage::ReportLoss {
                first_sequence: u32::MAX - 3,
                count: 513,
            },
            ControlMessage::BitrateHint { kbps: 150_000 },
            ControlMessage::Goodbye,
            ControlMessage::Keepalive,
            ControlMessage::Rumble {
                slot: 3,
                strong: 0xFFFF,
                weak: 0x1234,
                delay_ms: 20,
                duration_ms: 0,
            },
            ControlMessage::StreamFormat(crate::stream::tests::hdr_description()),
            ControlMessage::ClockPing {
                sent_micros: 0x0102_0304_0506_0708,
            },
            ControlMessage::ClockPong {
                sent_micros: 1,
                host_micros: u64::MAX,
            },
            ControlMessage::AcknowledgeFrame { frame: u32::MAX },
            ControlMessage::RequestRecovery {
                frame: 0x0102_0304,
                last_good: 0x0102_0300,
            },
            ControlMessage::Lightbar {
                slot: 1,
                red: 255,
                green: 0,
                blue: 128,
            },
            ControlMessage::PlayerLeds {
                slot: 2,
                mask: 0x15,
            },
            ControlMessage::TriggerEffect {
                slot: 3,
                right: true,
                effect: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            },
            ControlMessage::BitrateCeiling { kbps: 150_000 },
            ControlMessage::Clipboard(
                ClipboardChunk::new(9, 0, 1, &[b'x'; ClipboardChunk::MAX_DATA]).unwrap(),
            ),
            ControlMessage::QualityRequest { enabled: true },
            ControlMessage::QualityReport(quality_report()),
            ControlMessage::QualityUnavailable {
                reason: QualityUnavailableReason::MeasurementFailed,
            },
            ControlMessage::DisplayList(full_display_list()),
            ControlMessage::SelectDisplay(DisplaySelection::One(3)),
            ControlMessage::RequestResolution(Some(Resolution::new(2560, 1440))),
            ControlMessage::RequestResolution(None),
            ControlMessage::ResolutionRejected {
                requested: Resolution::new(16_384, 2),
            },
            ControlMessage::LinkTestStep {
                step: 4,
                kbps: 640_000,
                duration_ms: 1000,
            },
            ControlMessage::LinkTestSent {
                step: 4,
                datagrams: 55_000,
            },
        ]
    }

    fn full_display_list() -> HostDisplays {
        let displays: Vec<HostDisplay> = (0..8)
            .map(|index| HostDisplay {
                resolution: Resolution::new(1920, 1080),
                position: Some((index * 1920, -index)),
            })
            .collect();

        HostDisplays::new(&displays, DisplaySelection::All).unwrap()
    }

    #[test]
    fn session_messages_have_fixed_big_endian_layouts() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let select = ControlMessage::SelectDisplay(DisplaySelection::All)
            .encode(&mut buf)
            .unwrap();

        assert_eq!(&buf[..select], [18, 0xFF]);

        let request = ControlMessage::RequestResolution(Some(Resolution::new(1920, 1080)))
            .encode(&mut buf)
            .unwrap();

        assert_eq!(&buf[..request], [19, 0, 0, 7, 0x80, 0, 0, 4, 0x38]);

        let step = ControlMessage::LinkTestStep {
            step: 2,
            kbps: 0x0102_0304,
            duration_ms: 0x0506,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..step], [25, 0, 2, 1, 2, 3, 4, 5, 6]);

        let sent = ControlMessage::LinkTestSent {
            step: 2,
            datagrams: 9,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..sent], [26, 0, 2, 0, 0, 0, 9]);
    }

    #[test]
    fn malformed_session_messages_are_rejected() {
        assert_eq!(
            ControlMessage::decode(&[19, 0, 0, 0, 0, 0, 0, 0, 9]),
            Err(ProtocolError::HalfResolution {
                width: 0,
                height: 9
            })
        );
        assert!(matches!(
            ControlMessage::decode(&[24, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(ProtocolError::ResolutionOutOfRange { .. })
        ));
        assert_eq!(
            ControlMessage::decode(&[18, 9]),
            Err(ProtocolError::DisplayIndexOutOfRange { index: 9, max: 8 })
        );
        assert_eq!(
            ControlMessage::decode(&[26, 0, 0, 0, 0, 0, 0, 0]),
            Err(ProtocolError::TrailingBytes { extra: 1 })
        );
        assert!(ControlMessage::decode(&[25, 0]).is_err());
        assert!(ControlMessage::decode(&[17, 0, 0xFF]).is_err());
        assert!(
            ControlMessage::SelectDisplay(DisplaySelection::One(8))
                .encode(&mut [0; 2])
                .is_err()
        );
    }

    fn quality_report() -> QualityReport {
        QualityReport {
            frame: 0x0102_0304,
            psnr: QualityPlanes {
                luma: QualityDecibels(0x0506),
                cb: QualityDecibels(0x0708),
                cr: QualityDecibels(0x090A),
            },
            psnr_overall: QualityDecibels(0x0B0C),
            xpsnr: QualityPlanes {
                luma: QualityDecibels(0x0D0E),
                cb: QualityDecibels(0x0F10),
                cr: QualityDecibels::LOSSLESS,
            },
        }
    }

    #[test]
    fn quality_messages_have_fixed_big_endian_layouts() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let request = ControlMessage::QualityRequest { enabled: true }
            .encode(&mut buf)
            .unwrap();

        assert_eq!(&buf[..request], [21, 1]);

        let report = ControlMessage::QualityReport(quality_report())
            .encode(&mut buf)
            .unwrap();

        assert_eq!(
            &buf[..report],
            [
                22, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 0xFF, 0xFF
            ]
        );

        let unavailable = ControlMessage::QualityUnavailable {
            reason: QualityUnavailableReason::HostDisabled,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..unavailable], [23, 1]);
    }

    #[test]
    fn malformed_quality_messages_are_rejected() {
        assert_eq!(
            ControlMessage::decode(&[21, 2]),
            Err(ProtocolError::UnknownQualityRequest(2))
        );
        assert_eq!(
            ControlMessage::decode(&[23, 9]),
            Err(ProtocolError::UnknownQualityUnavailableReason(9))
        );
        assert_eq!(
            ControlMessage::decode(&[21, 0, 0]),
            Err(ProtocolError::TrailingBytes { extra: 1 })
        );
        assert!(ControlMessage::decode(&[22, 0, 0, 0]).is_err());
        assert!(ControlMessage::decode(&[23]).is_err());
    }

    #[test]
    fn every_message_round_trips() {
        for message in every_message() {
            let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

            let len = message.encode(&mut buf).unwrap();

            assert_eq!(len, message.encoded_len());
            assert_eq!(ControlMessage::decode(&buf[..len]), Ok(message));
        }
    }

    #[test]
    fn max_encoded_len_covers_every_message() {
        let longest = every_message()
            .iter()
            .map(ControlMessage::encoded_len)
            .max()
            .unwrap();

        assert_eq!(longest, ControlMessage::MAX_ENCODED_LEN);
    }

    #[test]
    fn encoding_is_big_endian_with_a_leading_tag() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let len = ControlMessage::ReportLoss {
            first_sequence: 0x0102_0304,
            count: 0x0506,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..len], [2, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn rumble_encoding_is_big_endian_after_the_slot() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let len = ControlMessage::Rumble {
            slot: 2,
            strong: 0x0102,
            weak: 0x0304,
            delay_ms: 0x0506,
            duration_ms: 0x0708,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..len], [6, 2, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn pad_feedback_messages_have_fixed_layouts() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let lightbar = ControlMessage::Lightbar {
            slot: 1,
            red: 2,
            green: 3,
            blue: 4,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..lightbar], [12, 1, 2, 3, 4]);

        let leds = ControlMessage::PlayerLeds { slot: 5, mask: 6 }
            .encode(&mut buf)
            .unwrap();

        assert_eq!(&buf[..leds], [13, 5, 6]);

        let trigger = ControlMessage::TriggerEffect {
            slot: 7,
            right: false,
            effect: [9; TRIGGER_EFFECT_LEN],
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..trigger], [14, 7, 0, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9]);
    }

    #[test]
    fn a_trigger_side_other_than_left_or_right_is_rejected() {
        let mut bytes = [14, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

        assert_eq!(
            ControlMessage::decode(&bytes),
            Err(ProtocolError::UnknownTriggerSide(2))
        );

        bytes[2] = 1;

        assert!(ControlMessage::decode(&bytes).is_ok());
    }

    #[test]
    fn pad_feedback_messages_with_trailing_or_missing_bytes_are_rejected() {
        let lightbar = [12, 0, 0, 0, 0];
        let leds = [13, 0, 0];

        assert!(ControlMessage::decode(&[lightbar.as_slice(), &[0]].concat()).is_err());
        assert!(ControlMessage::decode(&lightbar[..4]).is_err());
        assert!(ControlMessage::decode(&[leds.as_slice(), &[0]].concat()).is_err());
        assert!(ControlMessage::decode(&leds[..2]).is_err());
        assert!(ControlMessage::decode(&[14, 0, 0]).is_err());
    }

    #[test]
    fn clock_messages_are_big_endian_after_the_tag() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let request_len = ControlMessage::ClockPing {
            sent_micros: 0x0102_0304_0506_0708,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..request_len], [8, 1, 2, 3, 4, 5, 6, 7, 8]);

        let reply_len = ControlMessage::ClockPong {
            sent_micros: 1,
            host_micros: 2,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(
            &buf[..reply_len],
            [9, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2]
        );
    }

    #[test]
    fn recovery_messages_are_big_endian_after_the_tag() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let ack_len = ControlMessage::AcknowledgeFrame { frame: 0x0102_0304 }
            .encode(&mut buf)
            .unwrap();

        assert_eq!(&buf[..ack_len], [10, 1, 2, 3, 4]);

        let request_len = ControlMessage::RequestRecovery {
            frame: 0x0506_0708,
            last_good: 0x0102_0304,
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(&buf[..request_len], [11, 5, 6, 7, 8, 1, 2, 3, 4]);
    }

    #[test]
    fn a_bitrate_ceiling_is_a_big_endian_word_after_its_tag() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let steered = ControlMessage::BitrateCeiling { kbps: 0x0102_0304 }
            .encode(&mut buf)
            .unwrap();

        assert_eq!(&buf[..steered], [16, 1, 2, 3, 4]);

        let unsteered = ControlMessage::BitrateCeiling { kbps: 0 }
            .encode(&mut buf)
            .unwrap();

        assert_eq!(&buf[..unsteered], [16, 0, 0, 0, 0]);
        assert_eq!(
            ControlMessage::decode(&buf[..unsteered]),
            Ok(ControlMessage::BitrateCeiling { kbps: 0 })
        );
    }

    #[test]
    fn a_bitrate_ceiling_with_trailing_or_missing_bytes_is_rejected() {
        assert_eq!(
            ControlMessage::decode(&[TAG_BITRATE_CEILING, 0, 0, 0, 1, 0]),
            Err(ProtocolError::TrailingBytes { extra: 1 })
        );
        assert_eq!(
            ControlMessage::decode(&[TAG_BITRATE_CEILING, 0, 0, 0]),
            Err(ProtocolError::BufferTooShort {
                needed: 5,
                available: 4,
            })
        );
        assert_eq!(
            ControlMessage::decode(&[TAG_BITRATE_CEILING]),
            Err(ProtocolError::BufferTooShort {
                needed: 5,
                available: 1,
            })
        );
    }

    #[test]
    fn trailing_bytes_after_a_recovery_request_are_rejected() {
        assert_eq!(
            ControlMessage::decode(&[TAG_REQUEST_RECOVERY, 0, 0, 0, 1, 0, 0, 0, 0, 0]),
            Err(ProtocolError::TrailingBytes { extra: 1 })
        );
    }

    #[test]
    fn clipboard_chunk_follows_its_tag_and_decodes_validated() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];
        let chunk = ClipboardChunk::new(1, 0, 1, b"hi").unwrap();

        let len = ControlMessage::Clipboard(chunk).encode(&mut buf).unwrap();

        assert_eq!(&buf[..len], [20, 0, 0, 0, 1, 0, 0, 0, 1, 0, 2, b'h', b'i']);
        assert_eq!(
            ControlMessage::decode(&[20, 0, 0, 0, 1, 0, 5, 0, 1, 0, 1, b'h']),
            Err(ProtocolError::ClipboardChunkIndex { index: 5, count: 1 })
        );
    }

    #[test]
    fn short_output_buffer_is_rejected() {
        assert_eq!(
            ControlMessage::RequestKeyframe { frame: 1 }.encode(&mut [0; 4]),
            Err(ProtocolError::BufferTooShort {
                needed: 5,
                available: 4,
            })
        );
    }

    #[test]
    fn truncated_input_is_rejected_for_every_message() {
        for message in every_message() {
            let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

            let len = message.encode(&mut buf).unwrap();

            for cut in 0..len {
                assert!(matches!(
                    ControlMessage::decode(&buf[..cut]),
                    Err(ProtocolError::BufferTooShort { .. })
                ));
            }
        }
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        assert_eq!(
            ControlMessage::decode(&[TAG_GOODBYE, 0, 0]),
            Err(ProtocolError::TrailingBytes { extra: 2 })
        );
    }

    #[test]
    fn hello_carries_the_format_set_and_packed_chroma_after_the_version() {
        let mut buf = [0; ControlMessage::MAX_ENCODED_LEN];

        let len = ControlMessage::Hello {
            version: ProtocolVersion(0x0102),
            formats: FormatSet::from_bits(0x0403_0201).unwrap(),
            packed: PackedChroma {
                hevc: Some(Resolution::new(8192, 4352)),
                av1: Some(Resolution::new(4096, 2304)),
            },
        }
        .encode(&mut buf)
        .unwrap();

        assert_eq!(
            &buf[..len],
            [0, 1, 2, 4, 3, 2, 1, 0x20, 0, 0x11, 0, 0x10, 0, 0x09, 0]
        );
    }

    #[test]
    fn a_protocol_29_hello_without_packed_chroma_is_refused() {
        let hello = [TAG_HELLO, 0, 29, 0, 0, 0, 1];

        assert_eq!(
            ControlMessage::decode(&hello),
            Err(ProtocolError::BufferTooShort {
                needed: 1 + HELLO_LEN,
                available: hello.len(),
            })
        );
    }

    #[test]
    fn hello_with_half_a_packed_chroma_limit_is_rejected() {
        let mut hello = [0; 1 + HELLO_LEN];

        hello[2] = 30;
        hello[8] = 64;

        assert_eq!(
            ControlMessage::decode(&hello),
            Err(ProtocolError::HalfPackedChromaLimit {
                width: 64,
                height: 0,
            })
        );
    }

    #[test]
    fn hello_with_unknown_format_bits_is_rejected() {
        assert_eq!(
            ControlMessage::decode(&[TAG_HELLO, 0, 14, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(ProtocolError::UnknownFormatBits(0x8000_0000))
        );
    }

    #[test]
    fn unknown_tag_is_rejected() {
        assert_eq!(
            ControlMessage::decode(&[0xEE]),
            Err(ProtocolError::UnknownControlTag(0xEE))
        );
    }

    #[test]
    fn message_packet_round_trips_through_a_datagram() {
        for (id, message) in every_message().into_iter().enumerate() {
            let packet = ControlPacket::Message {
                id: (u32::MAX - 1).wrapping_add(u32::try_from(id).unwrap()),
                message,
            };

            let datagram = packet.to_datagram().unwrap();

            assert_eq!(ControlPacket::read(&datagram), Ok(packet));
        }
    }

    #[test]
    fn ack_packet_is_header_only() {
        let packet = ControlPacket::Ack { id: 77 };

        let datagram = packet.to_datagram().unwrap();

        assert_eq!(datagram.len(), PacketHeader::SIZE);
        assert_eq!(ControlPacket::read(&datagram), Ok(packet));
    }

    #[test]
    fn ack_with_payload_is_rejected() {
        let mut datagram = ControlPacket::Ack { id: 1 }.to_datagram().unwrap();

        datagram.push(0);

        assert_eq!(
            ControlPacket::read(&datagram),
            Err(ProtocolError::TrailingBytes { extra: 1 })
        );
    }

    #[test]
    fn media_datagram_is_not_a_control_packet() {
        let header = PacketHeader {
            version: ProtocolVersion::CURRENT,
            stream: StreamKind::Video,
            flags: PacketFlags::empty(),
            sequence: 0,
            frame: 0,
            fragment_index: 0,
            fragment_count: 1,
        };
        let mut datagram = [0; PacketHeader::SIZE];

        header.write(&mut datagram).unwrap();

        assert_eq!(
            ControlPacket::read(&datagram),
            Err(ProtocolError::UnexpectedStream {
                expected: StreamKind::Control,
                found: StreamKind::Video,
            })
        );
    }

    #[test]
    fn message_packet_without_a_body_is_rejected() {
        let mut datagram = ControlPacket::Message {
            id: 0,
            message: ControlMessage::Goodbye,
        }
        .to_datagram()
        .unwrap();

        datagram.pop();

        assert!(matches!(
            ControlPacket::read(&datagram),
            Err(ProtocolError::BufferTooShort { .. })
        ));
    }

    #[test]
    fn every_strict_prefix_of_a_control_packet_is_rejected() {
        let mut packets: Vec<_> = every_message()
            .into_iter()
            .map(|message| ControlPacket::Message { id: 7, message })
            .collect();

        packets.push(ControlPacket::Ack { id: 7 });

        for packet in packets {
            let mut buf = [0; ControlPacket::MAX_ENCODED_LEN];

            let len = packet.write(&mut buf).unwrap();

            for cut in 0..len {
                assert!(ControlPacket::read(&buf[..cut]).is_err());
            }

            assert_eq!(ControlPacket::read(&buf[..len]), Ok(packet));
        }
    }
}
