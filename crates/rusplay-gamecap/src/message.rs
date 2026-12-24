use crate::{
    DecodeError, GamecapError, HdrMetadata, MAX_MESSAGE_LEN, MAX_MODIFIERS, MAX_NAME_LEN,
    MAX_PLANES, MAX_SLOTS, SurfaceColor,
    wire::{Reader, Writer},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub version: u16,
    pub pid: u32,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapchainInfo {
    pub generation: u32,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub color: SurfaceColor,
    pub slots: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneLayout {
    pub offset: u32,
    pub stride: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferInfo {
    pub generation: u32,
    pub slot: u8,
    pub planes: Vec<PlaneLayout>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameReady {
    pub generation: u32,
    pub slot: u8,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerMessage {
    Hello(Hello),
    Swapchain(SwapchainInfo),
    Buffer(BufferInfo),
    Frame(FrameReady),
    HdrMetadata {
        generation: u32,
        metadata: HdrMetadata,
    },
    Retire {
        generation: u32,
    },
    Output {
        generation: u32,
        position: Option<OutputPosition>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostMessage {
    Formats { fourcc: u32, modifiers: Vec<u64> },
    Ready,
    Release { generation: u32, slot: u8 },
}

const HELLO: u8 = 1;
const SWAPCHAIN: u8 = 2;
const BUFFER: u8 = 3;
const FRAME: u8 = 4;
const HDR_METADATA: u8 = 5;
const RETIRE: u8 = 6;
const OUTPUT: u8 = 7;
const FORMATS: u8 = 64;
const READY: u8 = 65;
const RELEASE: u8 = 66;

fn checked(bytes: Vec<u8>) -> Result<Vec<u8>, GamecapError> {
    if bytes.len() > MAX_MESSAGE_LEN {
        Err(GamecapError::MessageTooLong(bytes.len()))
    } else {
        Ok(bytes)
    }
}

fn slot(reader: &mut Reader<'_>) -> Result<u8, DecodeError> {
    let slot = reader.u8()?;

    if slot >= MAX_SLOTS {
        return Err(DecodeError::SlotOutOfRange(slot));
    }
    Ok(slot)
}

fn hdr_metadata(reader: &mut Reader<'_>) -> Result<HdrMetadata, DecodeError> {
    let mut points = [[0; 2]; 4];

    for point in &mut points {
        *point = [reader.u16()?, reader.u16()?];
    }

    let [red, green, blue, white] = points;

    Ok(HdrMetadata {
        red,
        green,
        blue,
        white,
        max_luminance: reader.u32()?,
        min_luminance: reader.u32()?,
        max_cll: reader.u16()?,
        max_fall: reader.u16()?,
    })
}

fn bounded_name(name: &str) -> &str {
    if name.len() <= MAX_NAME_LEN {
        return name;
    }

    let mut end = MAX_NAME_LEN;

    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

impl LayerMessage {
    pub fn encode(&self) -> Result<Vec<u8>, GamecapError> {
        let writer = match self {
            Self::Hello(hello) => {
                let name = bounded_name(&hello.name);
                let mut writer = Writer::tagged(HELLO);

                writer.u16(hello.version);
                writer.u32(hello.pid);
                writer.u8(u8::try_from(name.len()).unwrap_or(u8::MAX));
                writer.bytes(name.as_bytes());
                writer
            }

            Self::Swapchain(info) => {
                let mut writer = Writer::tagged(SWAPCHAIN);

                writer.u32(info.generation);
                writer.u32(info.width);
                writer.u32(info.height);
                writer.u32(info.fourcc);
                writer.u64(info.modifier);
                writer.i32(info.color.to_vulkan());
                writer.u8(info.slots);
                writer
            }

            Self::Buffer(buffer) => {
                let mut writer = Writer::tagged(BUFFER);

                writer.u32(buffer.generation);
                writer.u8(buffer.slot);
                writer.u8(u8::try_from(buffer.planes.len()).unwrap_or(u8::MAX));

                for plane in &buffer.planes {
                    writer.u32(plane.offset);
                    writer.u32(plane.stride);
                }
                writer
            }

            Self::Frame(frame) => {
                let mut writer = Writer::tagged(FRAME);

                writer.u32(frame.generation);
                writer.u8(frame.slot);
                writer.u64(frame.sequence);
                writer
            }

            Self::HdrMetadata {
                generation,
                metadata,
            } => {
                let mut writer = Writer::tagged(HDR_METADATA);

                writer.u32(*generation);

                for point in [metadata.red, metadata.green, metadata.blue, metadata.white] {
                    writer.u16(point[0]);
                    writer.u16(point[1]);
                }

                writer.u32(metadata.max_luminance);
                writer.u32(metadata.min_luminance);
                writer.u16(metadata.max_cll);
                writer.u16(metadata.max_fall);
                writer
            }

            Self::Retire { generation } => {
                let mut writer = Writer::tagged(RETIRE);

                writer.u32(*generation);
                writer
            }

            Self::Output {
                generation,
                position,
            } => {
                let mut writer = Writer::tagged(OUTPUT);
                let OutputPosition { x, y } = position.unwrap_or(OutputPosition { x: 0, y: 0 });

                writer.u32(*generation);
                writer.u8(u8::from(position.is_some()));
                writer.i32(x);
                writer.i32(y);
                writer
            }
        };

        checked(writer.finish())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);

        let message = match reader.u8()? {
            HELLO => {
                let version = reader.u16()?;
                let pid = reader.u32()?;
                let len = usize::from(reader.u8()?);

                if len > MAX_NAME_LEN {
                    return Err(DecodeError::NameTooLong(len));
                }

                let name = std::str::from_utf8(reader.take(len)?)
                    .map_err(|_| DecodeError::NameNotUtf8)?
                    .to_owned();

                Self::Hello(Hello { version, pid, name })
            }

            SWAPCHAIN => {
                let generation = reader.u32()?;
                let width = reader.u32()?;
                let height = reader.u32()?;
                let fourcc = reader.u32()?;
                let modifier = reader.u64()?;
                let color = SurfaceColor::from_vulkan(reader.i32()?);
                let slots = reader.u8()?;

                if slots > MAX_SLOTS {
                    return Err(DecodeError::TooManySlots(slots));
                }

                Self::Swapchain(SwapchainInfo {
                    generation,
                    width,
                    height,
                    fourcc,
                    modifier,
                    color,
                    slots,
                })
            }

            BUFFER => {
                let generation = reader.u32()?;
                let slot = slot(&mut reader)?;
                let count = reader.u8()?;

                if usize::from(count) > MAX_PLANES {
                    return Err(DecodeError::TooManyPlanes(count));
                }

                let planes = (0..count)
                    .map(|_| {
                        Ok(PlaneLayout {
                            offset: reader.u32()?,
                            stride: reader.u32()?,
                        })
                    })
                    .collect::<Result<_, DecodeError>>()?;

                Self::Buffer(BufferInfo {
                    generation,
                    slot,
                    planes,
                })
            }

            FRAME => Self::Frame(FrameReady {
                generation: reader.u32()?,
                slot: slot(&mut reader)?,
                sequence: reader.u64()?,
            }),

            HDR_METADATA => Self::HdrMetadata {
                generation: reader.u32()?,
                metadata: hdr_metadata(&mut reader)?,
            },

            RETIRE => Self::Retire {
                generation: reader.u32()?,
            },

            OUTPUT => {
                let generation = reader.u32()?;
                let known = reader.u8()? != 0;
                let position = OutputPosition {
                    x: reader.i32()?,
                    y: reader.i32()?,
                };

                Self::Output {
                    generation,
                    position: known.then_some(position),
                }
            }

            other => return Err(DecodeError::UnknownTag(other)),
        };

        reader.finish()?;
        Ok(message)
    }
}

impl HostMessage {
    pub fn encode(&self) -> Result<Vec<u8>, GamecapError> {
        let writer = match self {
            Self::Formats { fourcc, modifiers } => {
                let count = modifiers.len().min(MAX_MODIFIERS);
                let mut writer = Writer::tagged(FORMATS);

                writer.u32(*fourcc);
                writer.u16(u16::try_from(count).unwrap_or(u16::MAX));

                for modifier in &modifiers[..count] {
                    writer.u64(*modifier);
                }
                writer
            }

            Self::Ready => Writer::tagged(READY),

            Self::Release { generation, slot } => {
                let mut writer = Writer::tagged(RELEASE);

                writer.u32(*generation);
                writer.u8(*slot);
                writer
            }
        };

        checked(writer.finish())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);

        let message = match reader.u8()? {
            FORMATS => {
                let fourcc = reader.u32()?;
                let count = reader.u16()?;

                if usize::from(count) > MAX_MODIFIERS {
                    return Err(DecodeError::TooManyModifiers(count));
                }

                let modifiers = (0..count).map(|_| reader.u64()).collect::<Result<_, _>>()?;

                Self::Formats { fourcc, modifiers }
            }

            READY => Self::Ready,
            RELEASE => Self::Release {
                generation: reader.u32()?,
                slot: slot(&mut reader)?,
            },
            other => return Err(DecodeError::UnknownTag(other)),
        };

        reader.finish()?;
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer_messages() -> Vec<LayerMessage> {
        vec![
            LayerMessage::Hello(Hello {
                version: 1,
                pid: 4242,
                name: "witcher3.exe".into(),
            }),
            LayerMessage::Swapchain(SwapchainInfo {
                generation: 7,
                width: 3840,
                height: 2160,
                fourcc: u32::from_le_bytes(*b"XB30"),
                modifier: 0x0200_0000_0000_0001,
                color: SurfaceColor::Hdr10St2084,
                slots: 4,
            }),
            LayerMessage::Buffer(BufferInfo {
                generation: 7,
                slot: 3,
                planes: vec![
                    PlaneLayout {
                        offset: 0,
                        stride: 15360,
                    },
                    PlaneLayout {
                        offset: 33_177_600,
                        stride: 256,
                    },
                ],
            }),
            LayerMessage::Frame(FrameReady {
                generation: 7,
                slot: 1,
                sequence: u64::MAX - 3,
            }),
            LayerMessage::HdrMetadata {
                generation: 7,
                metadata: HdrMetadata {
                    red: [35_400, 14_600],
                    green: [8_500, 39_850],
                    blue: [6_550, 2_300],
                    white: [15_635, 16_450],
                    max_luminance: 10_000_000,
                    min_luminance: 50,
                    max_cll: 1000,
                    max_fall: 400,
                },
            },
            LayerMessage::Retire { generation: 7 },
            LayerMessage::Output {
                generation: 7,
                position: Some(OutputPosition { x: 2560, y: -180 }),
            },
            LayerMessage::Output {
                generation: 7,
                position: None,
            },
        ]
    }

    #[test]
    fn every_layer_message_round_trips() {
        for message in layer_messages() {
            let bytes = message.encode().unwrap();

            assert_eq!(LayerMessage::decode(&bytes).unwrap(), message);
        }
    }

    #[test]
    fn every_host_message_round_trips() {
        let messages = [
            HostMessage::Formats {
                fourcc: u32::from_le_bytes(*b"XR24"),
                modifiers: vec![0, 0x0200_0000_0000_0001, u64::MAX >> 8],
            },
            HostMessage::Ready,
            HostMessage::Release {
                generation: 3,
                slot: 2,
            },
        ];

        for message in messages {
            let bytes = message.encode().unwrap();

            assert_eq!(HostMessage::decode(&bytes).unwrap(), message);
        }
    }

    #[test]
    fn layer_messages_have_one_byte_layout_on_every_word_size() {
        let hello = [&[1, 1, 0, 0x92, 0x10, 0, 0, 12][..], b"witcher3.exe"].concat();
        let swapchain = [
            &[2, 7, 0, 0, 0, 0, 0x0F, 0, 0, 0x70, 0x08, 0, 0][..],
            b"XB30",
            &[1, 0, 0, 0, 0, 0, 0, 2],
            &[0x48, 0x60, 0x9C, 0x3B],
            &[4],
        ]
        .concat();
        let buffer = [
            &[3, 7, 0, 0, 0, 3, 2][..],
            &[0, 0, 0, 0, 0, 0x3C, 0, 0],
            &[0, 0x40, 0xFA, 0x01, 0, 1, 0, 0],
        ]
        .concat();
        let frame = [
            &[4, 7, 0, 0, 0, 1][..],
            &[0xFC, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        ]
        .concat();
        let metadata = [
            &[5, 7, 0, 0, 0][..],
            &[0x48, 0x8A, 0x08, 0x39, 0x34, 0x21, 0xAA, 0x9B],
            &[0x96, 0x19, 0xFC, 0x08, 0x13, 0x3D, 0x42, 0x40],
            &[0x80, 0x96, 0x98, 0, 50, 0, 0, 0],
            &[0xE8, 0x03, 0x90, 0x01],
        ]
        .concat();
        let retire = vec![6, 7, 0, 0, 0];
        let output = vec![7, 7, 0, 0, 0, 1, 0, 0x0A, 0, 0, 0x4C, 0xFF, 0xFF, 0xFF];
        let no_output = vec![7, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

        let encoded: Vec<Vec<u8>> = layer_messages()
            .iter()
            .map(|message| message.encode().unwrap())
            .collect();

        assert_eq!(
            encoded,
            [
                hello, swapchain, buffer, frame, metadata, retire, output, no_output
            ]
        );
    }

    #[test]
    fn host_messages_have_one_byte_layout_on_every_word_size() {
        let formats = HostMessage::Formats {
            fourcc: u32::from_le_bytes(*b"XB48"),
            modifiers: vec![0, 0x0200_0000_0000_0001],
        };
        let release = HostMessage::Release {
            generation: 0x0102_0304,
            slot: 2,
        };

        assert_eq!(
            formats.encode().unwrap(),
            [
                &[64][..],
                b"XB48",
                &[2, 0],
                &[0; 8],
                &[1, 0, 0, 0, 0, 0, 0, 2]
            ]
            .concat()
        );
        assert_eq!(HostMessage::Ready.encode().unwrap(), [65]);
        assert_eq!(release.encode().unwrap(), [66, 4, 3, 2, 1, 2]);
    }

    #[test]
    fn every_truncation_of_a_message_is_refused() {
        for message in layer_messages() {
            let bytes = message.encode().unwrap();

            for len in 0..bytes.len() {
                assert!(LayerMessage::decode(&bytes[..len]).is_err());
            }
        }
    }

    #[test]
    fn trailing_bytes_and_unknown_tags_are_refused() {
        let mut bytes = LayerMessage::Retire { generation: 1 }.encode().unwrap();

        bytes.push(0);

        assert_eq!(
            LayerMessage::decode(&bytes),
            Err(DecodeError::TrailingBytes(1))
        );
        assert_eq!(
            LayerMessage::decode(&[200]),
            Err(DecodeError::UnknownTag(200))
        );
        assert_eq!(
            HostMessage::decode(&[HELLO]),
            Err(DecodeError::UnknownTag(HELLO))
        );
    }

    #[test]
    fn counts_and_slots_past_their_limits_are_refused() {
        let frame = [FRAME, 1, 0, 0, 0, MAX_SLOTS, 0, 0, 0, 0, 0, 0, 0, 0];
        let buffer = [BUFFER, 1, 0, 0, 0, 0, 5];
        let formats = [FORMATS, 0, 0, 0, 0, 65, 0];

        assert_eq!(
            LayerMessage::decode(&frame),
            Err(DecodeError::SlotOutOfRange(MAX_SLOTS))
        );
        assert_eq!(
            LayerMessage::decode(&buffer),
            Err(DecodeError::TooManyPlanes(5))
        );
        assert_eq!(
            HostMessage::decode(&formats),
            Err(DecodeError::TooManyModifiers(65))
        );
    }

    #[test]
    fn a_long_name_is_cut_on_a_character_boundary() {
        let name = "é".repeat(40);

        let bytes = LayerMessage::Hello(Hello {
            version: 1,
            pid: 1,
            name,
        })
        .encode()
        .unwrap();

        let LayerMessage::Hello(hello) = LayerMessage::decode(&bytes).unwrap() else {
            panic!("not a hello");
        };

        assert_eq!(hello.name, "é".repeat(32));
    }

    #[test]
    fn the_longest_formats_message_fits() {
        let message = HostMessage::Formats {
            fourcc: 0,
            modifiers: vec![1; MAX_MODIFIERS + 10],
        };

        let bytes = message.encode().unwrap();

        let HostMessage::Formats { modifiers, .. } = HostMessage::decode(&bytes).unwrap() else {
            panic!("not formats");
        };

        assert_eq!(modifiers.len(), MAX_MODIFIERS);
        assert!(bytes.len() <= MAX_MESSAGE_LEN);
    }
}
