use rusplay_core::HdrLevels;

pub(super) use crate::hdr::SeiNal;
use crate::{
    hdr,
    vaapi::{bits::packed, va::PackedHeader},
};

pub(super) fn sei(nal: SeiNal, levels: &HdrLevels) -> Option<PackedHeader> {
    hdr::sei(nal, levels).map(packed)
}

pub(super) fn metadata_obus(levels: &HdrLevels) -> Option<PackedHeader> {
    hdr::metadata_obus(levels).map(packed)
}
