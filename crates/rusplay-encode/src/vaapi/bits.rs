use crate::{bitstream, vaapi::va::PackedHeader};

#[derive(Clone, Debug, Default)]
pub(super) struct BitWriter {
    bytes: Vec<u8>,
    length: usize,
}

impl BitWriter {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn position(&self) -> usize {
        self.length
    }

    pub(super) fn flag(&mut self, value: bool) {
        if self.length.is_multiple_of(8) {
            self.bytes.push(0);
        }

        if value {
            let shift = 7 - self.length % 8;

            if let Some(last) = self.bytes.last_mut() {
                *last |= 1 << shift;
            }
        }

        self.length += 1;
    }

    pub(super) fn bits(&mut self, value: u64, count: u32) {
        for bit in (0..count).rev() {
            self.flag((value >> bit) & 1 == 1);
        }
    }

    pub(super) fn ue(&mut self, value: u32) {
        let coded = u64::from(value) + 1;
        let length = coded.bit_width();

        self.bits(0, length - 1);
        self.bits(coded, length);
    }

    pub(super) fn se(&mut self, value: i32) {
        let magnitude = value.unsigned_abs();
        let mapped = if value > 0 {
            2 * magnitude - 1
        } else {
            2 * magnitude
        };

        self.ue(mapped);
    }

    pub(super) fn trailing_bits(&mut self) {
        self.flag(true);

        while !self.length.is_multiple_of(8) {
            self.flag(false);
        }
    }

    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

pub(super) fn nal_unit(header: &[u8], rbsp: BitWriter) -> Vec<u8> {
    bitstream::nal_unit(header, &rbsp.into_bytes())
}

pub(super) fn nal_unit_prefix(header: &[u8], rbsp: BitWriter) -> PackedHeader {
    let padding = (8 - rbsp.position() % 8) % 8;
    let bytes = nal_unit(header, rbsp);

    PackedHeader {
        bits: bytes.len() * 8 - padding,
        bytes,
    }
}

pub(super) fn packed(bytes: Vec<u8>) -> PackedHeader {
    PackedHeader {
        bits: bytes.len() * 8,
        bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb_codes_match_the_spec_table() {
        let mut writer = BitWriter::new();

        writer.ue(0);
        writer.ue(1);
        writer.ue(2);
        writer.ue(3);
        writer.se(-1);
        writer.trailing_bits();

        assert_eq!(writer.into_bytes(), vec![0b1010_0110, 0b0100_0111]);
    }
}
