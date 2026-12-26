//! The strings of BIFF8 when reading ([MS-XLS] 2.5.240
//! `ShortXLUnicodeString`, 2.5.294 `XLUnicodeString`; spec §9.2): the
//! characters can go on in Continue records, which restart with the
//! `fHighByte` flag.

use std::io::Read;

use super::records::{Records, broken};
use super::stylesheet::RunFonts;
use crate::Result;
use crate::le::u16_at;
use crate::memory::MemoryBudget;
use crate::rich_text::PackedRuns;

/// The `fHighByte` bit of the flags: two bytes per character.
pub(super) const HIGH_BYTE: u8 = 0x01;

/// A [MS-XLS] 2.5.240 `ShortXLUnicodeString` at the current position.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) if the data ends
/// first, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if its characters do not fit, [`ErrorKind::Io`](crate::ErrorKind::Io) if
/// reading fails.
pub(crate) fn short_xl_unicode_string<R: Read>(
    records: &mut Records<R>,
    budget: &mut MemoryBudget,
) -> Result<String> {
    let mut head = [0; 2];
    records.read(&mut head)?;
    characters(
        records,
        usize::from(head[0]),
        head[1] & HIGH_BYTE != 0,
        budget,
    )
}

/// A [MS-XLS] 2.5.294 `XLUnicodeString` at the current position.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) if the data ends
/// first, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if its characters do not fit, [`ErrorKind::Io`](crate::ErrorKind::Io) if
/// reading fails.
pub(crate) fn xl_unicode_string<R: Read>(
    records: &mut Records<R>,
    budget: &mut MemoryBudget,
) -> Result<String> {
    let mut head = [0; 3];
    records.read(&mut head)?;
    let count = usize::from(u16::from_le_bytes([head[0], head[1]]));
    characters(records, count, head[2] & HIGH_BYTE != 0, budget)
}

/// The `fExtSt` and `fRichSt` bits of the flags of [MS-XLS] 2.5.293.
const PHONETIC: u8 = 0x04;
pub(super) const RICH: u8 = 0x08;

/// A [MS-XLS] 2.5.293 `XLUnicodeRichExtendedString` at the current
/// position, without its phonetic data, which are skipped; its format runs go
/// to `runs`, with their Fonts from `fonts`, and none is left there for a
/// string without. The string can start in the next Continue record. A
/// Continue restarts
/// with the flags only inside the characters, not inside the runs or the
/// phonetic data (spec §9.2: `sst-rich-continue.xls`, against the letter of
/// [MS-XLS] 2.5.293).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) if the data ends
/// first, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if its characters or runs do not fit,
/// [`ErrorKind::Io`](crate::ErrorKind::Io) if reading fails.
pub(super) fn xl_unicode_rich_extended_string<R: Read>(
    records: &mut Records<R>,
    fonts: &RunFonts,
    runs: &mut PackedRuns,
    budget: &mut MemoryBudget,
) -> Result<String> {
    runs.clear();
    if records.left() == 0 && !records.next_fragment()? {
        return Err(broken("a string is missing"));
    }
    let mut head = [0; 3];
    records.read(&mut head)?;
    let count = usize::from(u16::from_le_bytes([head[0], head[1]]));
    let flags = head[2];
    let mut run_count = 0;
    if flags & RICH != 0 {
        let mut value = [0; 2];
        records.read(&mut value)?;
        run_count = u16::from_le_bytes(value);
    }
    let mut phonetic = 0;
    if flags & PHONETIC != 0 {
        let mut value = [0; 4];
        records.read(&mut value)?;
        phonetic = usize::try_from(i32::from_le_bytes(value))
            .map_err(|_| broken("the phonetic data of a string has a negative size"))?;
    }
    let text = characters(records, count, flags & HIGH_BYTE != 0, budget)?;
    format_runs(records, run_count, &text, fonts, runs, budget)?;
    records.skip_across(phonetic)?;
    Ok(text)
}

/// Reads the `count` [MS-XLS] 2.5.132 `FormatRun` of `text` into `runs`: each
/// has the Font from its `ich`, in UTF-16 units, to the next. One at the end
/// of the text or past it, or not after the one before, is ignored (spec
/// §9.2).
fn format_runs<R: Read>(
    records: &mut Records<R>,
    count: u16,
    text: &str,
    fonts: &RunFonts,
    runs: &mut PackedRuns,
    budget: &mut MemoryBudget,
) -> Result<()> {
    // The start of the open run in `text` and its Font, that of the Cell
    // before the first `FormatRun`.
    let mut start = 0;
    let mut font = None;
    let mut last = None;
    let mut chars = text.chars();
    let mut units = 0;
    for _ in 0..count {
        let mut run = [0; 4];
        records.read_across(&mut run)?;
        let ich = usize::from(u16_at(&run, 0));
        if last.is_some_and(|last| ich <= last) {
            continue;
        }
        while units < ich
            && let Some(c) = chars.next()
        {
            units += c.len_utf16();
        }
        let at = text.len() - chars.as_str().len();
        if at == text.len() {
            continue;
        }
        if at > start {
            runs.push(at - start, font, budget)?;
            start = at;
        }
        font = fonts.get(u16_at(&run, 2));
        last = Some(ich);
    }
    if font.is_some() {
        runs.push(text.len() - start, font, budget)?;
    }
    Ok(())
}

/// `count` characters, one byte each (high byte 0) or two (UTF-16) as
/// `high` says, going on in the Continue records after the fragment, each
/// of which restarts with the flags ([MS-XLS] 2.5.293). A lone surrogate
/// becomes U+FFFD (spec §9.2, user decision 4.26). The UTF-16 units count
/// in `budget` while they are decoded (spec §10.1); the String returned is
/// for the caller to count.
fn characters<R: Read>(
    records: &mut Records<R>,
    count: usize,
    high: bool,
    budget: &mut MemoryBudget,
) -> Result<String> {
    let bytes = count.saturating_mul(size_of::<u16>());
    budget.reserve(bytes)?;
    let text = decode(records, count, high);
    budget.release(bytes);
    text
}

/// The bytes of characters read at a time.
const CHUNK: usize = 512;

/// The characters of [`characters`], in a buffer of exactly `count`
/// units.
fn decode<R: Read>(records: &mut Records<R>, count: usize, high: bool) -> Result<String> {
    let mut units: Vec<u16> = Vec::with_capacity(count);
    let mut high = high;
    let mut chunk = [0; CHUNK];
    while units.len() < count {
        if records.left() == 0 {
            if !records.next_fragment()? {
                return Err(broken("a string ends before its characters"));
            }
            let mut flags = [0];
            records.read(&mut flags)?;
            high = flags[0] & HIGH_BYTE != 0;
            continue;
        }
        let size = if high { 2 } else { 1 };
        let take = (count - units.len()).min(records.left() / size);
        if take == 0 {
            return Err(broken("a character of a string is split between records"));
        }
        let bytes = &mut chunk[..take.min(CHUNK / size) * size];
        records.read(bytes)?;
        extend_units(&mut units, bytes, high);
    }
    Ok(String::from_utf16_lossy(&units))
}

/// Appends to `units` the characters in `bytes`, one byte each (high byte
/// 0) or two (UTF-16) as `high` says.
pub(super) fn extend_units(units: &mut Vec<u16>, bytes: &[u8], high: bool) {
    if high {
        let (pairs, _) = bytes.as_chunks::<2>();
        units.extend(pairs.iter().map(|&pair| u16::from_le_bytes(pair)));
    } else {
        units.extend(bytes.iter().map(|&byte| u16::from(byte)));
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::xls::records::tests::stream;
    use crate::{ErrorKind, MIN_MEMORY_BUDGET};

    /// One of the string readers of this module.
    type ReadString = fn(&mut Records<Cursor<Vec<u8>>>, &mut MemoryBudget) -> Result<String>;

    /// The two strings read with `read` from a record holding `first` and
    /// the Continue records after it.
    fn read_two(records: &[(u16, &[u8])], read: ReadString) -> Result<(String, String)> {
        let mut reader = Records::new(Cursor::new(stream(records)));
        let mut budget = crate::memory::budget();
        reader.next()?;
        Ok((
            read(&mut reader, &mut budget)?,
            read(&mut reader, &mut budget)?,
        ))
    }

    // [MS-XLS] 2.5.240: one byte of count, the flag, then one byte per
    // character (high byte 0) or two (UTF-16).
    #[test]
    fn short_strings_are_compressed_or_utf16() {
        let data = [2, 0, b'a', 0xE8, 1, 1, 0xAC, 0x20];
        assert_eq!(
            read_two(&[(0x0085, &data)], short_xl_unicode_string).unwrap(),
            ("aè".to_owned(), "€".to_owned())
        );
    }

    // [MS-XLS] 2.5.294, 2.4.58: two bytes of count, then the characters,
    // which go on in a Continue record that restarts with the flags, also
    // switching between one and two bytes per character.
    #[test]
    fn strings_go_on_in_continue_records() {
        let (first, second) = read_two(
            &[
                (0x0207, &[5, 0, 0, b'a', b'b']),
                (0x003C, &[1, 0xAC, 0x20, 0xE8, 0x00]),
                (0x003C, &[0, b'z', 0, 0, 0]),
            ],
            xl_unicode_string,
        )
        .unwrap();
        assert_eq!(first, "ab€èz");
        assert_eq!(second, "");
    }

    // Spec §9.2 (user decisions 4.25, 4.26): a string that ends before its
    // characters or splits a character is broken; a lone surrogate becomes
    // U+FFFD.
    #[test]
    fn broken_strings_are_corrupt_and_surrogates_replaced() {
        for records in [
            &[(0x0207, &[3, 0, 0, b'a'][..])][..],
            &[(0x0207, &[3, 0, 0, b'a'][..]), (0x000A, &[])],
            &[(0x0207, &[2, 0, 1, 0xAC][..]), (0x003C, &[1, 0x20, 0, 0])],
        ] {
            let bytes = stream(records);
            let mut reader = Records::new(Cursor::new(bytes));
            reader.next().unwrap();
            let mut budget = crate::memory::budget();
            let error = xl_unicode_string(&mut reader, &mut budget).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{records:?}");
            assert_eq!(budget.used(), 0);
        }
        let (lone, _) = read_two(
            &[(0x0207, &[2, 0, 1, 0x3D, 0xD8, b'x', 0, 0, 0, 0])],
            xl_unicode_string,
        )
        .unwrap();
        assert_eq!(lone, "\u{FFFD}x");
    }

    // Spec §10.1 (#523 8.17 R40): the characters of a string count in the
    // Memory Budget while they are decoded, two bytes each, and go back
    // after.
    #[test]
    fn decoding_counts_in_the_memory_budget() {
        let mut data = vec![0xE8, 0x03, 0];
        data.extend([b'a'; 1000]);
        let decode = |room: usize| {
            let mut budget = crate::memory::budget();
            budget.reserve(MIN_MEMORY_BUDGET - room).unwrap();
            let mut reader = Records::new(Cursor::new(stream(&[(0x0204, &data)])));
            reader.next().unwrap();
            let text = xl_unicode_string(&mut reader, &mut budget)?;
            assert_eq!(budget.used(), MIN_MEMORY_BUDGET - room);
            Ok::<_, crate::Error>(text.len())
        };
        assert_eq!(decode(2000).unwrap(), 1000);
        let error = decode(1999).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    /// The length in bytes and the name of the Font of a run.
    type NamedRun = (usize, Option<String>);

    /// The strings of `records` read with the Fonts `fonts`, and their runs.
    fn read_rich(
        records: &[(u16, &[u8])],
        count: usize,
        fonts: &RunFonts,
    ) -> Vec<(String, Vec<NamedRun>)> {
        let mut reader = Records::new(Cursor::new(stream(records)));
        reader.next().unwrap();
        let mut budget = crate::memory::budget();
        let mut runs = PackedRuns::default();
        (0..count)
            .map(|_| {
                let text =
                    xl_unicode_rich_extended_string(&mut reader, fonts, &mut runs, &mut budget)
                        .unwrap();
                let runs = crate::rich_text::unpack_runs(runs.as_str())
                    .map(|(len, font)| (len, font.and_then(|font| font.name)))
                    .collect();
                (text, runs)
            })
            .collect()
    }

    // [MS-XLS] 2.5.293, spec §9.2 (4.26c, `sst-rich-continue.xls`): the
    // phonetic data are skipped; a Continue restarts with the flags only
    // inside the characters, not inside rgRun or ExtRst; a string can start
    // in a new Continue, without flags.
    #[test]
    fn rich_extended_strings_have_runs_and_skip_phonetics() {
        // "ab" with 2 runs (8 bytes) split after 3 run bytes; then "xyz"
        // with 4 bytes of ExtRst split after 1; then "é" split before its
        // character; then "q" starting in a new Continue.
        let records = [
            (0x00FC, &[2, 0, 0x08, 2, 0, b'a', b'b', 0, 0, 1][..]),
            (
                0x003C,
                &[0, 1, 0, 5, 0, 3, 0, 0x04, 4, 0, 0, 0, b'x', b'y', b'z', 9][..],
            ),
            (0x003C, &[9, 9, 9, 1, 0, 1][..]),
            (0x003C, &[1, 0xE9, 0x00][..]),
            (0x003C, &[1, 0, 0, b'q'][..]),
        ];
        let fonts = RunFonts::named(&["0", "1", "2", "3", "5"]);
        let name = |name: &str| Some(name.to_owned());
        assert_eq!(
            read_rich(&records, 4, &fonts),
            [
                ("ab".to_owned(), vec![(1, name("1")), (1, name("5"))]),
                ("xyz".to_owned(), vec![]),
                ("é".to_owned(), vec![]),
                ("q".to_owned(), vec![])
            ]
        );
    }

    // [MS-XLS] 2.5.132 FormatRun, 2.5.129 FontIndex; spec §9.2 (#827 11.9d,
    // tried in Excel): `ich` counts UTF-16 units, one at the end of the text
    // is ignored, as here one past it or not after the one before, which
    // Excel refuses; an index that names no Font is the first one.
    #[test]
    fn format_runs_start_at_utf16_units() {
        let fonts = RunFonts::named(&["0", "1", "2", "3", "5"]);
        let read = |runs: &[(u16, u16)]| {
            // "a€😀b", 5 units and 9 bytes.
            let mut data = vec![5, 0, 0x09];
            data.extend(u16::try_from(runs.len()).unwrap().to_le_bytes());
            data.extend("a€😀b".encode_utf16().flat_map(u16::to_le_bytes));
            for (ich, ifnt) in runs {
                data.extend([ich.to_le_bytes(), ifnt.to_le_bytes()].concat());
            }
            let mut strings = read_rich(&[(0x00FC, &data)], 1, &fonts);
            strings.remove(0).1
        };
        let name = |name: &str| Some(name.to_owned());
        assert_eq!(
            read(&[(1, 1), (2, 5), (4, 2)]),
            [(1, None), (3, name("1")), (4, name("5")), (1, name("2"))]
        );
        assert_eq!(read(&[(0, 4)]), [(9, name("0"))]);
        assert_eq!(read(&[(0, 1), (2, 99)]), [(4, name("1")), (5, name("0"))]);
        assert_eq!(read(&[(2, 1), (5, 2)]), [(4, None), (5, name("1"))]);
        assert_eq!(
            read(&[(2, 1), (2, 2), (1, 3), (4, 5), (9, 2)]),
            [(4, None), (4, name("1")), (1, name("5"))]
        );
        // Between the two units of a character: after it.
        assert_eq!(read(&[(3, 1), (4, 2)]), [(8, None), (1, name("2"))]);
        assert_eq!(read(&[(5, 1)]), []);
        assert_eq!(read(&[]), []);
    }
}
