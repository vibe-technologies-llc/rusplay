const CARRIAGE_RETURN: u16 = 0x0D;
const LINE_FEED: u16 = 0x0A;
const TERMINATOR: u16 = 0;
const UNITS_PER_ONE_BYTE: usize = 2;

pub(crate) fn clipboard_units(text: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(text.len() + 1);
    let mut previous = TERMINATOR;

    for unit in text.encode_utf16() {
        if unit == LINE_FEED && previous != CARRIAGE_RETURN {
            units.push(CARRIAGE_RETURN);
        }

        units.push(unit);
        previous = unit;
    }

    units.push(TERMINATOR);
    units
}

pub(crate) fn read_units(units: &[u16], max_bytes: usize) -> Option<String> {
    let end = units
        .iter()
        .position(|unit| *unit == TERMINATOR)
        .unwrap_or(units.len());

    if end > max_bytes.saturating_mul(UNITS_PER_ONE_BYTE) {
        return None;
    }

    let text = String::from_utf16(&units[..end])
        .ok()?
        .replace("\r\n", "\n");

    (!text.is_empty() && text.len() <= max_bytes).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn bare_line_feeds_are_written_as_crlf_and_terminated() {
        assert_eq!(clipboard_units("a\nb"), units("a\r\nb\0"));
        assert_eq!(clipboard_units("a\r\nb"), units("a\r\nb\0"));
        assert_eq!(clipboard_units("\n"), units("\r\n\0"));
    }

    #[test]
    fn crlf_reads_back_as_line_feeds_and_lone_returns_stay() {
        assert_eq!(
            read_units(&units("a\r\nb\rc\0junk"), 100).unwrap(),
            "a\nb\rc"
        );
    }

    #[test]
    fn a_round_trip_restores_unix_text() {
        let text = "first line\nsecond ✓\n\nlast";

        assert_eq!(read_units(&clipboard_units(text), 100).unwrap(), text);
    }

    #[test]
    fn empty_oversized_and_broken_text_is_dropped() {
        assert_eq!(read_units(&units("\0"), 100), None);
        assert_eq!(read_units(&units("abcdef"), 5), None);
        assert_eq!(read_units(&units("abcde"), 5).as_deref(), Some("abcde"));
        assert_eq!(read_units(&[0xD800, 0x0041], 100), None);
    }

    #[test]
    fn the_limit_counts_utf8_bytes_after_normalising() {
        assert_eq!(read_units(&units("ab\r\ncd"), 5).as_deref(), Some("ab\ncd"));
        assert_eq!(read_units(&units("éé"), 3), None);
    }

    #[test]
    fn a_huge_buffer_is_refused_before_it_is_decoded() {
        let huge = vec![u16::from(b'a'); 1_000];

        assert_eq!(read_units(&huge, 10), None);
    }
}
