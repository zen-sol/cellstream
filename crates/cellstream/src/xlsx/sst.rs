//! The Shared Strings Table of the Streaming Write ([ECMA-376-1] §18.4.9
//! sst, §18.4.8 si, §18.4.12 t; spec §9.1, §10.2).
//!
//! Each new string is appended to an anonymous temporary file as a complete
//! `<si>` element and copied into `xl/sharedStrings.xml` at `finish()`.
//! Deduplication uses a cache of whole strings counted in the Memory Budget
//! up to half of it; then the cache freezes and new strings are appended
//! even if repeated.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use super::package::{DECLARATION, MAIN_NS};
use crate::memory::MemoryBudget;
use crate::temp::TempFile;
use crate::xml::is_xml_char;
use crate::zip_archive::{MAX_ENTRY_LEN, ZipArchive};
use crate::{Error, Result};

/// Estimated bytes of one cache entry besides the string: the map slot and
/// the allocator header.
const CACHE_ENTRY_OVERHEAD: usize = 48;
/// The most bytes of the start of the part, with both counts at 10 digits.
const HEAD_MAX: u64 = 200;
/// The end of the part.
const TAIL: &str = "</sst>";

/// The strings of a Workbook being written.
pub(super) struct SharedStrings {
    file: BufWriter<TempFile>,
    /// Bytes of the `<si>` elements in `file`.
    len: u64,
    /// Number of strings in the table: `uniqueCount`.
    unique: u32,
    /// Number of references from Cells: `count`.
    total: u32,
    cache: HashMap<Box<str>, u32>,
    frozen: bool,
    /// The `<si>` being added, reused.
    si: String,
}

impl SharedStrings {
    pub(super) fn new(file: TempFile) -> Self {
        Self {
            file: BufWriter::new(file),
            len: 0,
            unique: 0,
            total: 0,
            cache: HashMap::new(),
            frozen: false,
            si: String::new(),
        }
    }

    /// The index `text` already has, if the cache holds it.
    pub(super) fn find(&self, text: &str) -> Option<u32> {
        self.cache.get(text).copied()
    }

    /// `true` if `extra` more bytes of `<si>` elements keep the part below
    /// 4 GiB uncompressed (spec §9.1).
    pub(super) fn has_room(&self, extra: u64) -> bool {
        self.len
            .checked_add(extra)
            .and_then(|len| len.checked_add(HEAD_MAX + TAIL.len() as u64))
            .is_some_and(|len| len <= MAX_ENTRY_LEN)
    }

    /// The index of `text` in the table, appending it if needed. `text` has
    /// at most 32,767 UTF-16 units (checked by the caller).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if the temporary file fails.
    pub(super) fn add(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<u32> {
        self.total = self.total.saturating_add(1);
        if let Some(index) = self.find(text) {
            return Ok(index);
        }
        let index = self.unique;
        self.si.clear();
        push_si(&mut self.si, text);
        self.file.write_all(self.si.as_bytes()).map_err(|source| {
            Error::io(
                "cannot write the shared strings to a temporary file",
                source,
            )
        })?;
        self.len += self.si.len() as u64;
        self.unique += 1;
        if !self.frozen {
            // The cache stops at half of the budget, so that freezing it
            // never starves the structures that cannot freeze.
            let bytes = text.len() + CACHE_ENTRY_OVERHEAD;
            if budget.used().saturating_add(bytes) <= budget.limit() / 2
                && budget.try_reserve(bytes)
            {
                self.cache.insert(text.into(), index);
            } else {
                self.frozen = true;
            }
        }
        Ok(index)
    }

    /// `true` if no string was added: the part is not written.
    pub(super) fn is_empty(&self) -> bool {
        self.unique == 0
    }

    /// Writes `xl/sharedStrings.xml` to the open entry of `zip`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if reading the temporary file
    /// or writing the archive fails.
    pub(super) fn write_to<W: Write>(self, zip: &mut ZipArchive<W>) -> Result<()> {
        let mut file = self.file.into_inner().map_err(|e| {
            Error::io(
                "cannot write the shared strings to a temporary file",
                e.into_error(),
            )
        })?;
        let failed = |source| Error::io("cannot copy the shared strings to the output", source);
        file.seek(SeekFrom::Start(0)).map_err(failed)?;
        let head = format!(
            "{DECLARATION}<sst xmlns=\"{MAIN_NS}\" count=\"{}\" uniqueCount=\"{}\">",
            self.total, self.unique
        );
        zip.write(head.as_bytes())?;
        let mut input = BufReader::new(file).take(self.len);
        let mut chunk = vec![0; 64 * 1024];
        let mut copied = 0;
        loop {
            let n = input.read(&mut chunk).map_err(failed)?;
            if n == 0 {
                break;
            }
            zip.write(&chunk[..n])?;
            copied += n as u64;
        }
        if copied != self.len {
            return Err(failed(std::io::ErrorKind::UnexpectedEof.into()));
        }
        zip.write(TAIL.as_bytes())
    }
}

/// The bytes of the `<si>` element of `text`.
pub(super) fn si_len(text: &str) -> usize {
    let mut si = String::new();
    push_si(&mut si, text);
    si.len()
}

/// Appends the `<si>` element of `text` to `out` (spec §9.1).
///
/// - A character XML 1.0 cannot hold, U+0000 included, becomes `_xHHHH_`
///   ([ECMA-376-1] §22.9.2.19 `ST_Xstring`), and a `_` that would read as the
///   start of such an escape becomes `_x005F_`.
/// - A carriage return becomes `&#13;`, which XML end-of-line handling
///   keeps ([XML 1.0] §2.11).
/// - `xml:space="preserve"` only with a space at either end, a tab or a line
///   break.
fn push_si(out: &mut String, text: &str) {
    let preserve =
        text.starts_with(' ') || text.ends_with(' ') || text.contains(['\t', '\n', '\r']);
    out.push_str(if preserve {
        "<si><t xml:space=\"preserve\">"
    } else {
        "<si><t>"
    });
    push_xstring(out, text);
    out.push_str("</t></si>");
}

/// Appends `text` as the character data of an `ST_Xstring` ([ECMA-376-1]
/// §22.9.2.19): `<t>`, the `<v>` of a `t="str"` Cell and `<f>` (spec §9.1).
/// `&`, `<` and `>` become entities and a carriage return `&#13;`, which XML
/// end-of-line handling keeps ([XML 1.0] §2.11); a character XML 1.0 cannot
/// hold becomes `_xHHHH_`, and a `_` that would read as the start of such an
/// escape becomes `_x005F_`.
pub(super) fn push_xstring(out: &mut String, text: &str) {
    for (at, c) in text.char_indices() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            '_' if looks_escaped(&text[at..]) => out.push_str("_x005F_"),
            c if !is_xml_char(c) => {
                let _ = write!(out, "_x{:04X}_", u32::from(c));
            }
            c => out.push(c),
        }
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

/// The text of an `ST_Xstring` ([ECMA-376-1] §22.9.2.19): each `_xHHHH_`
/// becomes the character U+HHHH and a pair of escaped surrogates one
/// character; an escape that names no character (a lone surrogate) stays as
/// it is.
pub(crate) fn decode_xstring(text: &str) -> Cow<'_, str> {
    if !text.contains("_x") {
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
        let low = escaped_unit(after).filter(|low| (0xDC00..0xE000).contains(low));
        match low {
            Some(low) if (0xD800..0xDC00).contains(&unit) => {
                let code = 0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
                out.extend(char::from_u32(code));
                rest = after.get(7..).unwrap_or_default();
            }
            _ => {
                match char::from_u32(u32::from(unit)) {
                    Some(c) => out.push(c),
                    None => out.push_str(from.get(..7).unwrap_or_default()),
                }
                rest = after;
            }
        }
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

    fn si(text: &str) -> String {
        let mut out = String::new();
        push_si(&mut out, text);
        assert_eq!(out.len(), si_len(text));
        out
    }

    #[test]
    fn markup_is_escaped() {
        assert_eq!(si("a<b>&c\"d'"), "<si><t>a&lt;b&gt;&amp;c\"d'</t></si>");
    }

    #[test]
    fn characters_outside_xml_become_x_escapes() {
        assert_eq!(
            si("a\u{0}b\u{1F}c\u{FFFE}"),
            "<si><t>a_x0000_b_x001F_c_xFFFE_</t></si>"
        );
    }

    #[test]
    fn literal_escapes_are_protected() {
        assert_eq!(si("_x0041_"), "<si><t>_x005F_x0041_</t></si>");
        assert_eq!(si("_x00e9_"), "<si><t>_x005F_x00e9_</t></si>");
        // Not shaped like an escape: kept as it is.
        assert_eq!(
            si("_x004_ _xGGGG_ _x0041"),
            "<si><t>_x004_ _xGGGG_ _x0041</t></si>"
        );
    }

    #[test]
    fn whitespace_is_preserved_only_when_needed() {
        assert_eq!(si("a b"), "<si><t>a b</t></si>");
        assert_eq!(si(" a"), "<si><t xml:space=\"preserve\"> a</t></si>");
        assert_eq!(si("a "), "<si><t xml:space=\"preserve\">a </t></si>");
        assert_eq!(si("a\tb"), "<si><t xml:space=\"preserve\">a\tb</t></si>");
        assert_eq!(
            si("a\r\nb"),
            "<si><t xml:space=\"preserve\">a&#13;\nb</t></si>"
        );
    }

    #[test]
    fn repeated_strings_share_an_index_until_the_cache_freezes() {
        let mut budget = MemoryBudget::new(MemoryBudget::MIN).unwrap();
        let mut sst = SharedStrings::new(crate::temp::temp_file(&std::env::temp_dir()).unwrap());
        assert_eq!(sst.add("a", &mut budget).unwrap(), 0);
        assert_eq!(sst.add("b", &mut budget).unwrap(), 1);
        assert_eq!(sst.add("a", &mut budget).unwrap(), 0);
        assert_eq!((sst.unique, sst.total), (2, 3));
        // Fill the budget past half: the cache freezes.
        budget.reserve(MemoryBudget::MIN / 2).unwrap();
        assert_eq!(sst.add("c", &mut budget).unwrap(), 2);
        assert_eq!(sst.add("c", &mut budget).unwrap(), 3);
        assert_eq!(sst.add("a", &mut budget).unwrap(), 0);
    }

    #[test]
    fn room_stops_before_4_gib() {
        let mut sst = SharedStrings::new(crate::temp::temp_file(&std::env::temp_dir()).unwrap());
        let limit = MAX_ENTRY_LEN - HEAD_MAX - TAIL.len() as u64;
        assert!(sst.has_room(limit));
        assert!(!sst.has_room(limit + 1));
        sst.len = limit;
        assert!(sst.has_room(0));
        assert!(!sst.has_room(1));
    }
}
