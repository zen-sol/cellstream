//! The strings of BIFF8 when reading ([MS-XLS] 2.5.240
//! `ShortXLUnicodeString`, 2.5.294 `XLUnicodeString`; spec §9.2): the
//! characters can go on in Continue records, which restart with the
//! `fHighByte` flag.

use std::io::Read;

use super::records::{Records, broken};
use crate::Result;
use crate::memory::MemoryBudget;

/// The `fHighByte` bit of the flags: two bytes per character.
const HIGH_BYTE: u8 = 0x01;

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
const RICH: u8 = 0x08;

/// A [MS-XLS] 2.5.293 `XLUnicodeRichExtendedString` at the current
/// position, without its format runs and phonetic data, which are skipped.
/// The string can start in the next Continue record. A Continue restarts
/// with the flags only inside the characters, not inside the runs or the
/// phonetic data (spec §9.2: `sst-rich-continue.xls`, against the letter of
/// [MS-XLS] 2.5.293).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) if the data ends
/// first, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if its characters do not fit, [`ErrorKind::Io`](crate::ErrorKind::Io) if
/// reading fails.
pub(crate) fn xl_unicode_rich_extended_string<R: Read>(
    records: &mut Records<R>,
    budget: &mut MemoryBudget,
) -> Result<String> {
    if records.left() == 0 && !records.next_fragment()? {
        return Err(broken("a string is missing"));
    }
    let mut head = [0; 3];
    records.read(&mut head)?;
    let count = usize::from(u16::from_le_bytes([head[0], head[1]]));
    let flags = head[2];
    let mut runs = 0;
    if flags & RICH != 0 {
        let mut value = [0; 2];
        records.read(&mut value)?;
        runs = usize::from(u16::from_le_bytes(value));
    }
    let mut phonetic = 0;
    if flags & PHONETIC != 0 {
        let mut value = [0; 4];
        records.read(&mut value)?;
        phonetic = usize::try_from(i32::from_le_bytes(value))
            .map_err(|_| broken("the phonetic data of a string has a negative size"))?;
    }
    let text = characters(records, count, flags & HIGH_BYTE != 0, budget)?;
    records.skip_across(runs.saturating_mul(4).saturating_add(phonetic))?;
    Ok(text)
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
        if high {
            let (pairs, _) = bytes.as_chunks::<2>();
            units.extend(pairs.iter().map(|&pair| u16::from_le_bytes(pair)));
        } else {
            units.extend(bytes.iter().map(|&byte| u16::from(byte)));
        }
    }
    Ok(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::{ErrorKind, MIN_MEMORY_BUDGET};

    /// The bytes of records given as (type, data).
    fn stream(records: &[(u16, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (kind, data) in records {
            bytes.extend(kind.to_le_bytes());
            bytes.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            bytes.extend(*data);
        }
        bytes
    }

    /// One of the string readers of this module.
    type ReadString = fn(&mut Records<Cursor<Vec<u8>>>, &mut MemoryBudget) -> Result<String>;

    /// The two strings read with `read` from a record holding `first` and
    /// the Continue records after it.
    fn read_two(records: &[(u16, &[u8])], read: ReadString) -> Result<(String, String)> {
        let mut reader = Records::new(Cursor::new(stream(records)));
        let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET)?;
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
            let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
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
            let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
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

    // [MS-XLS] 2.5.293, spec §9.2 (4.26c, `sst-rich-continue.xls`): the
    // format runs and the phonetic data are skipped; a Continue restarts
    // with the flags only inside the characters, not inside rgRun or
    // ExtRst; a string can start in a new Continue, without flags.
    #[test]
    fn rich_extended_strings_skip_runs_and_phonetics() {
        // "ab" with 2 runs (8 bytes) split after 3 run bytes; then "xyz"
        // with 4 bytes of ExtRst split after 1; then "é" split before its
        // character; then "q" starting in a new Continue.
        let records = [
            (0x00FC, &[2, 0, 0x08, 2, 0, b'a', b'b', 1, 2, 3][..]),
            (
                0x003C,
                &[4, 5, 6, 7, 8, 3, 0, 0x04, 4, 0, 0, 0, b'x', b'y', b'z', 9][..],
            ),
            (0x003C, &[9, 9, 9, 1, 0, 1][..]),
            (0x003C, &[1, 0xE9, 0x00][..]),
            (0x003C, &[1, 0, 0, b'q'][..]),
        ];
        let bytes = stream(&records);
        let mut reader = Records::new(Cursor::new(bytes));
        reader.next().unwrap();
        let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
        let read: Vec<String> = (0..4)
            .map(|_| xl_unicode_rich_extended_string(&mut reader, &mut budget).unwrap())
            .collect();
        assert_eq!(read, ["ab", "xyz", "é", "q"]);
    }
}
