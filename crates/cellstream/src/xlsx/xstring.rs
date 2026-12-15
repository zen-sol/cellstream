//! `ST_Xstring` ([ECMA-376-1] §22.9.2.19): the character data of `<t>`,
//! `<f>` and the `<v>` of a `t="str"` Cell, written by the Writer and read
//! by the Reader.

use std::borrow::Cow;
use std::fmt::Write;

use crate::Result;
use crate::memory::{Charge, MemoryBudget};
use crate::xml::is_xml_char;

/// Appends `text` as the character data of an `ST_Xstring` ([ECMA-376-1]
/// §22.9.2.19): `<t>`, the `<v>` of a `t="str"` Cell and `<f>` (spec §9.1).
/// `&`, `<` and `>` become entities and a carriage return `&#13;`, which XML
/// end-of-line handling keeps ([XML 1.0] §2.11); a character XML 1.0 cannot
/// hold becomes `_xHHHH_`, and a `_` that would read as the start of such an
/// escape becomes `_x005F_`.
pub(super) fn push_xstring(out: &mut impl Write, text: &str) {
    for (at, c) in text.char_indices() {
        let _ = match c {
            '&' => out.write_str("&amp;"),
            '<' => out.write_str("&lt;"),
            '>' => out.write_str("&gt;"),
            '\r' => out.write_str("&#13;"),
            '_' if looks_escaped(&text[at..]) => out.write_str("_x005F_"),
            c if !is_xml_char(c) => write!(out, "_x{:04X}_", u32::from(c)),
            c => out.write_char(c),
        };
    }
}

/// `true` if `text` starts with `_xHHHH_`, H a hexadecimal digit in any
/// case.
fn looks_escaped(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 7
        && bytes[1] == b'x'
        && bytes[2..6].iter().all(u8::is_ascii_hexdigit)
        && bytes[6] == b'_'
}

/// `true` if [`decode_xstring`] copies `text`, into a String of its length.
fn copies(text: &str) -> bool {
    text.contains("_x")
}

/// [`decode_xstring`], with its copy of `text`, if any, counted in `charge`
/// before it is made (spec §10).
///
/// # Errors
///
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if the copy does not fit.
pub(super) fn decode_xstring_counted<'a>(
    text: &'a str,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Cow<'a, str>> {
    if copies(text) {
        charge.add(budget, text.len())?;
    }
    Ok(decode_xstring(text))
}

/// The text of an `ST_Xstring` ([ECMA-376-1] §22.9.2.19): each `_xHHHH_`
/// becomes the character U+HHHH and a pair of escaped surrogates one
/// character; an escape that names no character (a lone surrogate) stays as
/// it is.
pub(super) fn decode_xstring(text: &str) -> Cow<'_, str> {
    if !copies(text) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('_') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let Some(unit) = escaped_unit(from) else {
            out.push('_');
            rest = from.get(1..).unwrap_or_default();
            continue;
        };
        let after = from.get(7..).unwrap_or_default();
        let units = std::iter::once(unit).chain(escaped_unit(after));
        rest = if let Some(Ok(c)) = char::decode_utf16(units).next() {
            out.push(c);
            // A surrogate pair takes the next escape too.
            if c.len_utf16() == 2 {
                after.get(7..).unwrap_or_default()
            } else {
                after
            }
        } else {
            out.push_str(from.get(..7).unwrap_or_default());
            after
        };
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The UTF-16 unit of the escape `_xHHHH_` at the start of `text`, if any.
fn escaped_unit(text: &str) -> Option<u16> {
    if text.starts_with('_') && looks_escaped(text) {
        crate::hex::parse(text.get(2..6)?).and_then(|unit| u16::try_from(unit).ok())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // [ECMA-376-1] §22.9.2.19: `_xHHHH_` names a character, in any case of
    // the hexadecimal digits; escaped surrogates pair up.
    #[test]
    fn xstring_escapes_decode() {
        for (text, decoded) in [
            ("plain", "plain"),
            ("a_x0001_b", "a\u{1}b"),
            ("_x0041__x0042_", "AB"),
            ("_x005F_x0041_", "_x0041_"),
            ("_x00e9_", "é"),
            ("_xD83D__xDE00_", "😀"),
            ("_xD83D_", "_xD83D_"),
            ("_xD83D_x", "_xD83D_x"),
            ("_x12_", "_x12_"),
            ("_X0041_", "_X0041_"),
            ("a_", "a_"),
            ("é_xZZZZ_é", "é_xZZZZ_é"),
        ] {
            assert_eq!(decode_xstring(text), decoded, "{text}");
        }
    }
}
