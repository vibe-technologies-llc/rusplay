const START_CODE: [u8; 4] = [0, 0, 0, 1];
const EMULATION_PREVENTION_BYTE: u8 = 3;
const LEB128_VALUE_BITS: u8 = 0x7f;
const LEB128_MORE_FLAG: u8 = 0x80;

pub(crate) fn nal_unit(header: &[u8], rbsp: &[u8]) -> Vec<u8> {
    let mut nal = Vec::with_capacity(START_CODE.len() + header.len() + rbsp.len() + 8);

    nal.extend_from_slice(&START_CODE);
    nal.extend_from_slice(header);

    let mut zeros = 0;

    for &byte in rbsp {
        if zeros >= 2 && byte <= EMULATION_PREVENTION_BYTE {
            nal.push(EMULATION_PREVENTION_BYTE);
            zeros = 0;
        }

        nal.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }

    nal
}

pub(crate) fn leb128(value: usize, width: usize) -> Vec<u8> {
    let mut remaining = value;
    let mut bytes = Vec::with_capacity(width.max(1));

    loop {
        let low = remaining.to_le_bytes()[0] & LEB128_VALUE_BITS;

        remaining >>= 7;

        let more = remaining != 0 || bytes.len() + 1 < width;

        bytes.push(if more { low | LEB128_MORE_FLAG } else { low });

        if !more {
            return bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emulation_prevention_breaks_start_code_patterns() {
        assert_eq!(
            nal_unit(&[0x67], &[0, 0, 1, 0, 0, 3]),
            [0, 0, 0, 1, 0x67, 0, 0, 3, 1, 0, 0, 3, 3]
        );
    }

    #[test]
    fn leb128_pads_to_the_requested_width() {
        assert_eq!(leb128(5, 1), [5]);
        assert_eq!(leb128(5, 2), [0x85, 0]);
        assert_eq!(leb128(300, 1), [0xac, 0x02]);
    }
}
