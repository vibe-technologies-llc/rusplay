use std::iter;

const START_CODE_PREFIX: [u8; 3] = [0, 0, 1];
const EMULATION_PREVENTION_BYTE: u8 = 3;
const LEB128_MAX_BYTES: usize = 8;
const OBU_EXTENSION_FLAG: u8 = 0b100;
const OBU_HAS_SIZE_FLAG: u8 = 0b010;

pub(crate) fn nal_starts(data: &[u8]) -> impl Iterator<Item = usize> + '_ {
    data.windows(START_CODE_PREFIX.len())
        .enumerate()
        .filter(|(_, window)| *window == START_CODE_PREFIX)
        .map(|(offset, _)| offset + START_CODE_PREFIX.len())
}

pub(crate) fn nal_end(data: &[u8], start: usize) -> usize {
    let next = nal_starts(&data[start..])
        .next()
        .map_or(data.len(), |after| start + after - START_CODE_PREFIX.len());

    data[start..next]
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(start, |last| start + last + 1)
}

pub(crate) fn unescape(payload: &[u8]) -> Vec<u8> {
    let mut rbsp = Vec::with_capacity(payload.len());
    let mut zeros = 0;

    for &byte in payload {
        if zeros >= 2 && byte == EMULATION_PREVENTION_BYTE {
            zeros = 0;
            continue;
        }

        rbsp.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }

    rbsp
}

pub(crate) fn read_leb128(data: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0_usize;

    for (index, &byte) in data.iter().take(LEB128_MAX_BYTES).enumerate() {
        value |= usize::from(byte & 0x7f).checked_shl(7 * u32::try_from(index).ok()?)?;

        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }

    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Obu<'a> {
    pub kind: u8,
    pub payload: &'a [u8],
    pub end: usize,
}

pub(crate) fn obus(data: &[u8]) -> impl Iterator<Item = Obu<'_>> {
    let mut at = 0;

    iter::from_fn(move || {
        let obu = obu_at(data, at)?;

        at = obu.end;

        Some(obu)
    })
}

fn obu_at(data: &[u8], at: usize) -> Option<Obu<'_>> {
    let &header = data.get(at)?;
    let kind = (header >> 3) & 0x0f;
    let after_header = at + 1 + usize::from(header & OBU_EXTENSION_FLAG != 0);
    let rest = data.get(after_header..)?;

    if header & OBU_HAS_SIZE_FLAG == 0 {
        return Some(Obu {
            kind,
            payload: rest,
            end: data.len(),
        });
    }

    let (size, size_len) = read_leb128(rest)?;

    let payload = rest.get(size_len..size_len.checked_add(size)?)?;

    Some(Obu {
        kind,
        payload,
        end: after_header + size_len + size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_units_end_before_the_zeros_of_the_next_start_code() {
        let data = [
            0, 0, 0, 1, 0x67, 0xaa, 0, 0, 0, 0, 1, 0x68, 0xbb, 0, 0, 1, 0x65, 0xcc, 0, 0,
        ];
        let spans: Vec<_> = nal_starts(&data)
            .map(|start| (start, nal_end(&data, start)))
            .collect();

        assert_eq!(spans, [(4, 6), (11, 13), (16, 18)]);
    }

    #[test]
    fn a_start_code_at_the_end_opens_an_empty_unit() {
        let data = [0, 0, 1];

        assert_eq!(nal_starts(&data).collect::<Vec<_>>(), [3]);
        assert_eq!(nal_end(&data, 3), 3);
    }

    #[test]
    fn unescaping_undoes_the_writer() {
        let rbsp = [0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 3, 0x80];
        let nal = crate::bitstream::nal_unit(&[], &rbsp);

        assert_eq!(unescape(&nal[4..]), rbsp);
    }

    #[test]
    fn obus_are_walked_across_extensions_padded_sizes_and_a_missing_last_size() {
        let data = [
            0x12, 0x00, 0x0e, 0x08, 0x82, 0x80, 0x00, 0xaa, 0xbb, 0x30, 0xcc, 0xdd,
        ];
        let found: Vec<_> = obus(&data)
            .map(|obu| (obu.kind, obu.payload.to_vec(), obu.end))
            .collect();

        assert_eq!(
            found,
            [
                (2, vec![], 2),
                (1, vec![0xaa, 0xbb], 9),
                (6, vec![0xcc, 0xdd], 12),
            ]
        );
    }

    #[test]
    fn a_size_past_the_data_ends_the_walk() {
        let kinds = |data: &[u8]| obus(data).map(|obu| obu.kind).collect::<Vec<_>>();

        assert_eq!(kinds(&[0x12, 0x00, 0x32, 0x05, 0x01]), [2]);
        assert_eq!(kinds(&[0x12, 0x00, 0x32, 0x80]), [2]);
        assert_eq!(kinds(&[0x12, 0x00, 0x32]), [2]);
        assert_eq!(kinds(&[0x36]), Vec::<u8>::new());
        assert_eq!(kinds(&[]), Vec::<u8>::new());
    }
}
