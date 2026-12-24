use cros_codecs::codec::h265::parser::NaluType;

use super::{
    bits::{Bits, ceil_log2, count},
    picture::PictureParameters,
    rps::{Sets, scan_short_term_set},
    sequence::SequenceParameters,
    stop::Stop,
};

const MAX_PICTURE_PARAMETER_SET_ID: u32 = 63;
const MAX_LONG_TERM_PICTURES: u32 = 16;
const MAX_SLICE_TYPE: u32 = 2;
const COLOUR_PLANE_ID_BITS: usize = 2;

pub(super) fn picture_parameter_set_id(bits: &mut Bits, irap: bool) -> Result<(bool, u8), Stop> {
    let first_slice_segment_in_picture = bits.bit()?;

    if irap {
        bits.skip(1)?;
    }

    let id = bits.unsigned_max(MAX_PICTURE_PARAMETER_SET_ID)?;

    Ok((
        first_slice_segment_in_picture,
        u8::try_from(id).unwrap_or(0),
    ))
}

pub(super) fn scan_slice_header(
    bits: &mut Bits,
    pictures: &PictureParameters,
    nalu_type: NaluType,
    first_slice_segment_in_picture: bool,
) -> Result<(), Stop> {
    let sequence = &*pictures.sequence;

    if nalu_type.is_idr() {
        return Ok(());
    }

    if !first_slice_segment_in_picture {
        if pictures.dependent_slice_segments_enabled && bits.bit()? {
            return Ok(());
        }

        bits.skip(ceil_log2(sequence.picture_size_in_ctbs()))?;
    }

    bits.skip(pictures.extra_slice_header_bits)?;
    bits.unsigned_max(MAX_SLICE_TYPE)?;

    if pictures.output_flag_present {
        bits.skip(1)?;
    }

    if sequence.separate_colour_plane {
        bits.skip(COLOUR_PLANE_ID_BITS)?;
    }

    bits.skip(sequence.pic_order_count_lsb_bits)?;
    scan_short_term_reference(bits, sequence)?;

    if sequence.long_term_present {
        check_long_term_picture_count(bits, sequence)?;
    }

    Ok(())
}

fn scan_short_term_reference(bits: &mut Bits, sequence: &SequenceParameters) -> Result<(), Stop> {
    let declared = sequence.short_term_sets.len();
    let from_sequence = bits.bit()?;

    if !from_sequence {
        let sets = Sets {
            existing: &sequence.short_term_sets,
            declared,
            max_dec_pic_buffering_minus1: sequence.max_dec_pic_buffering_minus1,
        };

        return scan_short_term_set(bits, &sets, declared).map(drop);
    }

    if declared > 1 {
        let index = bits.bits(ceil_log2(u32::try_from(declared).unwrap_or(u32::MAX)))?;

        if count(index) >= declared {
            return Err(Stop::ParserRejects);
        }
    }

    Ok(())
}

fn check_long_term_picture_count(
    bits: &mut Bits,
    sequence: &SequenceParameters,
) -> Result<(), Stop> {
    let sps_entries = sequence.long_term_sequence_pictures;

    let from_sequence = if sps_entries > 0 {
        bits.unsigned_max(sps_entries)?
    } else {
        0
    };
    let signalled = bits.unsigned()?;

    if count(from_sequence) + count(signalled) > count(MAX_LONG_TERM_PICTURES) {
        return Err(Stop::LongTermPictureCount);
    }

    Ok(())
}
