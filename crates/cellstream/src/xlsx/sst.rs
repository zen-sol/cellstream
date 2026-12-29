//! The Shared Strings Table of the Streaming Write ([ECMA-376-1] §18.4.9
//! sst, §18.4.8 si, §18.4.12 t; spec §9.1, §10.2).
//!
//! Each new string is appended to an anonymous temporary file as a complete
//! `<si>` element and copied into `xl/sharedStrings.xml` at `finish()`.
//! Deduplication uses a cache of whole strings counted in the Memory Budget
//! up to half of it and at most 2 MiB; then the cache freezes and new strings
//! are appended even if repeated.

use std::io::{BufWriter, Write};

use super::package::{CHUNK, DECLARATION, MAIN_NS};
use super::styles::Styles;
use super::xstring::push_xstring;
use crate::memory::MemoryBudget;
use crate::process::Owned;
use crate::string_cache::{Entry, StringCache, write_failed};
use crate::temp::TempFile;
use crate::zip_archive::{MAX_ENTRY_LEN, ZipArchive};
use crate::{Error, Font, Result, RichText};

/// The most bytes of the start of the part, with both counts at 10 digits.
const HEAD_MAX: u64 = 200;
/// The end of the part.
const TAIL: &str = "</sst>";

/// The strings of a Workbook being written.
pub(crate) struct SharedStrings {
    file: BufWriter<Owned<TempFile>>,
    /// Bytes of the `<si>` elements in `file`.
    len: u64,
    /// Number of strings in the table: `uniqueCount`.
    unique: u32,
    /// Number of references from Cells: `count`.
    total: u32,
    cache: StringCache,
    /// The `<si>` being added, reused.
    si: String,
}

impl SharedStrings {
    pub(super) fn new(file: TempFile) -> Self {
        Self {
            file: BufWriter::new(Owned::new(file)),
            len: 0,
            unique: 0,
            total: 0,
            cache: StringCache::default(),
            si: String::new(),
        }
    }

    /// The bytes that `text` adds to the table, none if the cache holds it.
    pub(super) fn new_bytes(&self, text: &str) -> usize {
        match self.cache.get(text, Entry::Text) {
            Some(_) => 0,
            None => si_len(text),
        }
    }

    /// The bytes that the Rich Text `si` adds to the table, none if the
    /// cache holds it.
    pub(super) fn new_rich_bytes(&self, si: &str) -> usize {
        match self.cache.get(si, Entry::Rich) {
            Some(_) => 0,
            None => si.len(),
        }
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
        let (file, si, len) = (&mut self.file, &mut self.si, &mut self.len);
        let (unique, total) = (&mut self.unique, &mut self.total);
        self.cache
            .add(text, Entry::Text, unique, total, budget, || {
                si.clear();
                push_si(si, text);
                file.write_all(si.as_bytes()).map_err(write_failed)?;
                *len += si.len() as u64;
                Ok(())
            })
    }

    /// As [`add`](Self::add), of a Rich Text as the `<si>` of [`rich_si`]:
    /// the same text with other runs is another string.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if the temporary file fails.
    pub(super) fn add_rich(&mut self, si: &str, budget: &mut MemoryBudget) -> Result<u32> {
        let (file, len) = (&mut self.file, &mut self.len);
        let (unique, total) = (&mut self.unique, &mut self.total);
        self.cache.add(si, Entry::Rich, unique, total, budget, || {
            file.write_all(si.as_bytes()).map_err(write_failed)?;
            *len += si.len() as u64;
            Ok(())
        })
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
    pub(super) fn write_to<W: Write>(mut self, zip: &mut ZipArchive<W>) -> Result<()> {
        self.flush()?;
        let head = format!(
            "{DECLARATION}<sst xmlns=\"{MAIN_NS}\" count=\"{}\" uniqueCount=\"{}\">",
            self.total, self.unique
        );
        zip.write(head.as_bytes())?;
        self.copy_to(zip, "")?;
        zip.write(TAIL.as_bytes())
    }

    /// Number of strings in the table.
    pub(super) fn unique(&self) -> u32 {
        self.unique
    }

    /// Writes to the temporary file what is still in memory.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if the file fails.
    pub(super) fn flush(&mut self) -> Result<()> {
        self.file.flush().map_err(write_failed)
    }

    /// Writes the `<si>` elements, [flushed](Self::flush), to the open entry
    /// of `zip`, with `prefix` before the name of each tag.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if reading the temporary file
    /// or writing the archive fails.
    pub(super) fn copy_to<W: Write>(&self, zip: &mut ZipArchive<W>, prefix: &str) -> Result<()> {
        let failed = |source| Error::io("cannot copy the shared strings to the output", source);
        let file = self.file.get_ref().get_ref();
        let mut chunk = vec![0; CHUNK];
        let mut prefixed = Vec::new();
        // The last byte was the `<` of a tag: the texts hold none.
        let mut opened = false;
        let mut copied = 0;
        while copied < self.len {
            let n = file.read_at(&mut chunk, copied).map_err(failed)?;
            if n == 0 {
                return Err(failed(std::io::ErrorKind::UnexpectedEof.into()));
            }
            copied += n as u64;
            if prefix.is_empty() {
                zip.write(&chunk[..n])?;
                continue;
            }
            prefixed.clear();
            for &byte in &chunk[..n] {
                if opened && byte != b'/' {
                    prefixed.extend_from_slice(prefix.as_bytes());
                }
                prefixed.push(byte);
                opened = byte == b'<' || opened && byte == b'/';
            }
            zip.write(&prefixed)?;
        }
        Ok(())
    }
}

/// The bytes of the `<si>` element of `text`.
fn si_len(text: &str) -> usize {
    let mut len = Len(0);
    push_si(&mut len, text);
    len.0
}

/// The `<si>` element of `rich` ([ECMA-376-1] §18.4.4 r) in a Cell whose
/// Style has the Font `cell` (spec §9.1). Every run has its whole Font, but
/// a first one without a Font, which takes that of the Cell, as Excel writes
/// it. A run without text is left out: Excel refuses the file.
///
/// # Errors
///
/// Those of the Font of a Style.
pub(super) fn rich_si(rich: &RichText, cell: &Font, styles: &Styles) -> Result<String> {
    let mut si = String::from("<si>");
    let runs = rich.runs().iter().filter(|run| !run.text.is_empty());
    for (at, run) in runs.enumerate() {
        si.push_str("<r>");
        match &run.font {
            Some(font) => styles.push_run_font(&mut si, font, cell)?,
            None if at == 0 => {}
            None => styles.push_run_font(&mut si, &Font::default(), cell)?,
        }
        push_t(&mut si, &run.text);
        si.push_str("</r>");
    }
    si.push_str("</si>");
    Ok(si)
}

/// Appends the `<si>` element of `text` to `out`.
pub(super) fn push_si(out: &mut impl std::fmt::Write, text: &str) {
    let _ = out.write_str("<si>");
    push_t(out, text);
    let _ = out.write_str("</si>");
}

/// Appends the `<t>` element of `text` to `out` (spec §9.1).
///
/// - A character XML 1.0 cannot hold, U+0000 included, becomes `_xHHHH_`
///   ([ECMA-376-1] §22.9.2.19 `ST_Xstring`), and a `_` that would read as the
///   start of such an escape becomes `_x005F_`.
/// - A carriage return becomes `&#13;`, which XML end-of-line handling
///   keeps ([XML 1.0] §2.11).
/// - `xml:space="preserve"` only with a space at either end, a tab or a line
///   break.
fn push_t(out: &mut impl std::fmt::Write, text: &str) {
    let preserve =
        text.starts_with(' ') || text.ends_with(' ') || text.contains(['\t', '\n', '\r']);
    let _ = out.write_str(if preserve {
        "<t xml:space=\"preserve\">"
    } else {
        "<t>"
    });
    push_xstring(out, text);
    let _ = out.write_str("</t>");
}

/// Counts the bytes written to it.
struct Len(usize);

impl std::fmt::Write for Len {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0 += s.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn si(text: &str) -> String {
        let mut out = String::new();
        push_si(&mut out, text);
        assert_eq!(out.len(), si_len(text));
        out
    }

    // [ECMA-376-1] §18.4.12 t is XML text: markup is escaped (spec §9.1).
    #[test]
    fn markup_is_escaped() {
        assert_eq!(si("a<b>&c\"d'"), "<si><t>a&lt;b&gt;&amp;c\"d'</t></si>");
    }

    // [ECMA-376-1] §22.9.2.19 `ST_Xstring`: a character XML cannot hold is
    // written as `_xHHHH_`.
    #[test]
    fn characters_outside_xml_become_x_escapes() {
        assert_eq!(
            si("a\u{0}b\u{1F}c\u{FFFE}"),
            "<si><t>a_x0000_b_x001F_c_xFFFE_</t></si>"
        );
    }

    // [ECMA-376-1] §22.9.2.19 `ST_Xstring`: a literal `_xHHHH_` keeps its
    // `_` as `_x005F_`.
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

    // [ECMA-376-1] §18.4.12 t: `xml:space="preserve"` keeps the leading,
    // trailing and control whitespace (spec §9.1).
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

    // [ECMA-376-1] §18.4.9 sst: `count` and `uniqueCount`; the cache stops
    // at half the Memory Budget (spec §10.2).
    #[test]
    fn repeated_strings_share_an_index_until_the_cache_freezes() {
        let mut budget = crate::memory::budget();
        let mut sst = SharedStrings::new(crate::temp::temp_file(&std::env::temp_dir()).unwrap());
        assert_eq!(sst.add("a", &mut budget).unwrap(), 0);
        assert_eq!(sst.add("b", &mut budget).unwrap(), 1);
        assert_eq!(sst.add("a", &mut budget).unwrap(), 0);
        assert_eq!((sst.unique, sst.total), (2, 3));
        // Fill the budget past half: the cache freezes.
        budget.reserve(crate::MIN_MEMORY_BUDGET / 2).unwrap();
        assert_eq!(sst.add("c", &mut budget).unwrap(), 2);
        assert_eq!(sst.add("c", &mut budget).unwrap(), 3);
        assert_eq!(sst.add("a", &mut budget).unwrap(), 0);
    }

    // APPNOTE 4.4.8, 4.5.3: without Zip64 an entry stays below 4 GiB (spec
    // §9.1).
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
