#[cfg(all(
    test,
    target_os = "linux",
    feature = "x264",
    feature = "x265",
    feature = "svt-av1",
    feature = "vaapi"
))]
mod encoded_tests;
#[cfg(test)]
mod tests;

use std::iter;

use rusplay_core::{Codec, HdrLevels};

use super::message::{
    AV1_METADATA_CONTENT_LIGHT, AV1_METADATA_MASTERING_DISPLAY, SEI_CONTENT_LIGHT,
    SEI_MASTERING_DISPLAY, SeiNal, metadata_obus, sei,
};
use crate::units::{nal_end, nal_starts, obus, read_leb128, unescape};

const SEI_NUMBER_CONTINUES: u8 = 0xff;

const H264_AUD: u8 = 9;
const H264_PPS: u8 = 8;
const H264_SEI: u8 = 6;
const H264_SPS: u8 = 7;
const H264_SPS_EXTENSION: u8 = 13;
const H264_SUBSET_SPS: u8 = 15;

const HEVC_AUD: u8 = 35;
const HEVC_PPS: u8 = 34;
const HEVC_PREFIX_SEI: u8 = 39;
const HEVC_SPS: u8 = 33;
const HEVC_VPS: u8 = 32;

const OBU_FRAME: u8 = 6;
const OBU_FRAME_HEADER: u8 = 3;
const OBU_METADATA: u8 = 5;
const OBU_REDUNDANT_FRAME_HEADER: u8 = 7;
const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;
const OBU_TILE_GROUP: u8 = 4;
const OBU_TILE_LIST: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitRole {
    Header,
    Metadata,
    Picture,
    Other,
}

impl UnitRole {
    const fn of_nal(nal: SeiNal, header: u8) -> Self {
        match nal {
            SeiNal::H264 => match header & 0x1f {
                1..=5 => Self::Picture,
                H264_SEI => Self::Metadata,

                H264_AUD | H264_SPS | H264_PPS | H264_SPS_EXTENSION | H264_SUBSET_SPS => {
                    Self::Header
                }

                _ => Self::Other,
            },

            SeiNal::Hevc => match (header >> 1) & 0x3f {
                0..=31 => Self::Picture,
                HEVC_PREFIX_SEI => Self::Metadata,
                HEVC_AUD | HEVC_VPS | HEVC_SPS | HEVC_PPS => Self::Header,
                _ => Self::Other,
            },
        }
    }

    const fn of_obu(kind: u8) -> Self {
        match kind {
            OBU_TEMPORAL_DELIMITER | OBU_SEQUENCE_HEADER => Self::Header,
            OBU_METADATA => Self::Metadata,
            OBU_FRAME_HEADER
            | OBU_FRAME
            | OBU_REDUNDANT_FRAME_HEADER
            | OBU_TILE_GROUP
            | OBU_TILE_LIST => Self::Picture,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Prelude {
    end: usize,
    mastering: bool,
    content_light: bool,
}

impl Prelude {
    fn of(codec: Codec, unit: &[u8]) -> Option<Self> {
        match codec {
            Codec::H264 => Self::of_nals(SeiNal::H264, unit),
            Codec::Hevc => Self::of_nals(SeiNal::Hevc, unit),
            Codec::Av1 => Self::of_obus(unit),
        }
    }

    fn of_nals(nal: SeiNal, unit: &[u8]) -> Option<Self> {
        let mut prelude = Self::default();

        for start in nal_starts(unit) {
            let role = UnitRole::of_nal(nal, *unit.get(start)?);

            match role {
                UnitRole::Picture => return Some(prelude),
                UnitRole::Other => continue,
                UnitRole::Header | UnitRole::Metadata => prelude.end = nal_end(unit, start),
            }

            if role == UnitRole::Metadata {
                let payload = unit.get(start + nal.header_len()..prelude.end);

                prelude.note_sei(&unescape(payload.unwrap_or_default()));
            }
        }

        None
    }

    fn of_obus(unit: &[u8]) -> Option<Self> {
        let mut prelude = Self::default();

        for obu in obus(unit) {
            match UnitRole::of_obu(obu.kind) {
                UnitRole::Picture => return Some(prelude),
                UnitRole::Other => {}
                UnitRole::Header => prelude.end = obu.end,

                UnitRole::Metadata => {
                    prelude.end = obu.end;
                    prelude.note_metadata_obu(obu.payload);
                }
            }
        }

        None
    }

    fn note_sei(&mut self, rbsp: &[u8]) {
        for kind in sei_kinds(rbsp) {
            self.mastering |= kind == usize::from(SEI_MASTERING_DISPLAY);
            self.content_light |= kind == usize::from(SEI_CONTENT_LIGHT);
        }
    }

    fn note_metadata_obu(&mut self, payload: &[u8]) {
        let kind = read_leb128(payload).map(|(kind, _)| kind);

        self.mastering |= kind == Some(AV1_METADATA_MASTERING_DISPLAY);
        self.content_light |= kind == Some(AV1_METADATA_CONTENT_LIGHT);
    }

    fn missing_from(&self, hdr: &HdrLevels) -> HdrLevels {
        HdrLevels {
            mastering: hdr.mastering.filter(|_| !self.mastering),
            content_light: hdr.content_light.filter(|_| !self.content_light),
            ..*hdr
        }
    }
}

pub(crate) fn insert_hdr(codec: Codec, hdr: &HdrLevels, unit: &mut Vec<u8>) {
    if hdr.mastering.is_none() && hdr.content_light.is_none() {
        return;
    }

    let Some(prelude) = Prelude::of(codec, unit) else {
        return;
    };

    let missing = prelude.missing_from(hdr);
    let messages = match codec {
        Codec::H264 => sei(SeiNal::H264, &missing),
        Codec::Hevc => sei(SeiNal::Hevc, &missing),
        Codec::Av1 => metadata_obus(&missing),
    };

    if let Some(messages) = messages {
        unit.splice(prelude.end..prelude.end, messages);
    }
}

#[cfg(test)]
pub(crate) fn carries_hdr(codec: Codec, hdr: &HdrLevels, unit: &[u8]) -> bool {
    Prelude::of(codec, unit).is_some_and(|prelude| {
        let missing = prelude.missing_from(hdr);

        missing.mastering.is_none() && missing.content_light.is_none()
    })
}

fn sei_kinds(rbsp: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let mut rest = rbsp;

    iter::from_fn(move || {
        let (kind, after_kind) = sei_number(rest)?;
        let (size, after_size) = sei_number(after_kind)?;

        rest = after_size.get(size..)?;

        Some(kind)
    })
}

fn sei_number(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let continued = bytes
        .iter()
        .take_while(|&&byte| byte == SEI_NUMBER_CONTINUES)
        .count();
    let &last = bytes.get(continued)?;

    Some((
        continued * usize::from(SEI_NUMBER_CONTINUES) + usize::from(last),
        &bytes[continued + 1..],
    ))
}
