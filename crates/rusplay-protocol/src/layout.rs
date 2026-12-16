use rusplay_core::Resolution;

use crate::{ProtocolError, StreamDescription, stream::Reader};

const SELECTION_ALL: u8 = u8::MAX;
const POSITION_FLAG: u8 = 1;
const DISPLAY_LEN: usize = 4 + 4 + 1 + 4 + 4;
const LIST_HEADER_LEN: usize = 2;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum DisplaySelection {
    One(u8),
    All,
}

impl DisplaySelection {
    pub(crate) fn code(self) -> Result<u8, ProtocolError> {
        match self {
            Self::All => Ok(SELECTION_ALL),
            Self::One(index) if usize::from(index) < HostDisplays::MAX_DISPLAYS => Ok(index),
            Self::One(index) => Err(ProtocolError::DisplayIndexOutOfRange {
                index,
                max: HostDisplays::MAX_DISPLAYS,
            }),
        }
    }

    pub(crate) fn from_code(code: u8) -> Result<Self, ProtocolError> {
        match code {
            SELECTION_ALL => Ok(Self::All),
            index if usize::from(index) < HostDisplays::MAX_DISPLAYS => Ok(Self::One(index)),
            index => Err(ProtocolError::DisplayIndexOutOfRange {
                index,
                max: HostDisplays::MAX_DISPLAYS,
            }),
        }
    }

    #[must_use]
    pub fn next(self, count: usize) -> Self {
        match self {
            Self::One(index) if usize::from(index) + 1 < count => Self::One(index + 1),
            Self::One(_) if count > 1 => Self::All,
            Self::One(_) | Self::All => Self::One(0),
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct HostDisplay {
    pub resolution: Resolution,
    pub position: Option<(i32, i32)>,
}

impl HostDisplay {
    const EMPTY: Self = Self {
        resolution: Resolution::new(0, 0),
        position: None,
    };

    fn write(&self, out: &mut Vec<u8>) {
        let (flags, (x, y)) = match self.position {
            Some(position) => (POSITION_FLAG, position),
            None => (0, (0, 0)),
        };

        out.extend_from_slice(&self.resolution.width.to_be_bytes());
        out.extend_from_slice(&self.resolution.height.to_be_bytes());
        out.push(flags);
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, ProtocolError> {
        let resolution = Resolution::new(reader.u32()?, reader.u32()?);
        let flags = reader.u8()?;
        let x = reader.i32()?;
        let y = reader.i32()?;

        check_resolution(resolution)?;

        let position = match flags {
            POSITION_FLAG => Some((x, y)),
            0 if x == 0 && y == 0 => None,
            0 => return Err(ProtocolError::DisplayPositionWithoutFlag { x, y }),
            unknown => return Err(ProtocolError::UnknownDisplayFlags(unknown)),
        };

        Ok(Self {
            resolution,
            position,
        })
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct HostDisplays {
    displays: [HostDisplay; Self::MAX_DISPLAYS],
    len: u8,
    active: DisplaySelection,
}

impl HostDisplays {
    pub const MAX_DISPLAYS: usize = 8;
    pub const MAX_ENCODED_LEN: usize = LIST_HEADER_LEN + Self::MAX_DISPLAYS * DISPLAY_LEN;

    pub fn new(displays: &[HostDisplay], active: DisplaySelection) -> Result<Self, ProtocolError> {
        if displays.is_empty() || displays.len() > Self::MAX_DISPLAYS {
            return Err(ProtocolError::DisplayCountOutOfRange {
                count: displays.len(),
                max: Self::MAX_DISPLAYS,
            });
        }

        for display in displays {
            check_resolution(display.resolution)?;
        }

        if let DisplaySelection::One(index) = active
            && usize::from(index) >= displays.len()
        {
            return Err(ProtocolError::DisplayIndexOutOfRange {
                index,
                max: displays.len(),
            });
        }

        let mut stored = [HostDisplay::EMPTY; Self::MAX_DISPLAYS];

        stored[..displays.len()].copy_from_slice(displays);

        Ok(Self {
            displays: stored,
            len: u8::try_from(displays.len()).unwrap_or(u8::MAX),
            active,
        })
    }

    pub fn displays(&self) -> &[HostDisplay] {
        &self.displays[..usize::from(self.len)]
    }

    pub const fn active(&self) -> DisplaySelection {
        self.active
    }

    pub const fn encoded_len(&self) -> usize {
        LIST_HEADER_LEN + self.len as usize * DISPLAY_LEN
    }

    pub(crate) fn write(&self, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
        out.push(self.len);
        out.push(self.active.code()?);

        for display in self.displays() {
            display.write(out);
        }
        Ok(())
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, ProtocolError> {
        let count = usize::from(reader.u8()?);
        let active = DisplaySelection::from_code(reader.u8()?)?;

        if count == 0 || count > Self::MAX_DISPLAYS {
            return Err(ProtocolError::DisplayCountOutOfRange {
                count,
                max: Self::MAX_DISPLAYS,
            });
        }

        let mut displays = [HostDisplay::EMPTY; Self::MAX_DISPLAYS];

        for display in &mut displays[..count] {
            *display = HostDisplay::read(reader)?;
        }

        Self::new(&displays[..count], active)
    }
}

pub(crate) fn check_resolution(resolution: Resolution) -> Result<(), ProtocolError> {
    let axis = 1..=StreamDescription::MAX_DIMENSION;

    if axis.contains(&resolution.width) && axis.contains(&resolution.height) {
        Ok(())
    } else {
        Err(ProtocolError::ResolutionOutOfRange {
            width: resolution.width,
            height: resolution.height,
            max: StreamDescription::MAX_DIMENSION,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_displays() -> HostDisplays {
        HostDisplays::new(
            &[
                HostDisplay {
                    resolution: Resolution::new(2560, 1440),
                    position: Some((0, 0)),
                },
                HostDisplay {
                    resolution: Resolution::new(1920, 1080),
                    position: Some((-1920, 180)),
                },
            ],
            DisplaySelection::All,
        )
        .unwrap()
    }

    #[test]
    fn a_list_round_trips_with_its_positions() {
        let list = two_displays();
        let mut out = Vec::new();

        list.write(&mut out).unwrap();

        let read = HostDisplays::read(&mut Reader::new(&out, 0)).unwrap();

        assert_eq!(out.len(), list.encoded_len());
        assert_eq!(read, list);
        assert_eq!(read.displays().len(), 2);
    }

    #[test]
    fn selection_cycles_through_each_display_then_all() {
        assert_eq!(DisplaySelection::One(0).next(2), DisplaySelection::One(1));
        assert_eq!(DisplaySelection::One(1).next(2), DisplaySelection::All);
        assert_eq!(DisplaySelection::All.next(2), DisplaySelection::One(0));
        assert_eq!(DisplaySelection::One(0).next(1), DisplaySelection::One(0));
    }

    #[test]
    fn lists_reject_bad_counts_indices_and_flags() {
        let display = HostDisplay {
            resolution: Resolution::new(1920, 1080),
            position: None,
        };

        assert!(matches!(
            HostDisplays::new(&[], DisplaySelection::All),
            Err(ProtocolError::DisplayCountOutOfRange { .. })
        ));
        assert!(matches!(
            HostDisplays::new(&[display], DisplaySelection::One(1)),
            Err(ProtocolError::DisplayIndexOutOfRange { index: 1, .. })
        ));
        assert_eq!(
            DisplaySelection::from_code(8),
            Err(ProtocolError::DisplayIndexOutOfRange { index: 8, max: 8 })
        );

        let mut out = Vec::new();

        HostDisplays::new(&[display], DisplaySelection::One(0))
            .unwrap()
            .write(&mut out)
            .unwrap();
        out[2 + 8] = 2;

        assert_eq!(
            HostDisplays::read(&mut Reader::new(&out, 0)),
            Err(ProtocolError::UnknownDisplayFlags(2))
        );
    }
}
