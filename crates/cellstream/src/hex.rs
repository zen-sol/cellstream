//! Hexadecimal digits in the text of a file: a colour, an LCID, an
//! `_xHHHH_` escape, a percent-encoded byte.

/// The value of `text`, one to eight ASCII hexadecimal digits.
///
/// `u32::from_str_radix` also takes a leading `+`, so `#+fffff` read as a
/// colour (phase 6 review, R1): `clippy.toml` sends every caller here.
pub(crate) fn parse(text: &str) -> Option<u32> {
    if !(1..=8).contains(&text.len()) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    #[expect(clippy::disallowed_methods, reason = "the digits are checked above")]
    u32::from_str_radix(text, 16).ok()
}

/// The bytes of `text`, two hexadecimal digits each: the dumps of the tests.
#[cfg(test)]
pub(crate) fn bytes(text: &str) -> Option<Vec<u8>> {
    (0..text.len())
        .step_by(2)
        .map(|at| {
            text.get(at..at + 2)
                .and_then(parse)
                .and_then(|byte| u8::try_from(byte).ok())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ascii_hexadecimal_digits_are_read() {
        assert_eq!(parse("0410"), Some(0x410));
        assert_eq!(parse("FFffFFff"), Some(u32::MAX));
        for text in ["", "+fff", "-1", "0x10", " 1", "1 ", "123456789", "g"] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn bytes_take_pairs_of_digits() {
        assert_eq!(bytes("00ff7A"), Some(vec![0, 0xFF, 0x7A]));
        assert_eq!(bytes("0"), None);
        assert_eq!(bytes("+1"), None);
    }
}
