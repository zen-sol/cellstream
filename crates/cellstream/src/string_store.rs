//! The string store of the readers: the strings of the Shared Strings Table
//! of xlsx and xls, read by index (spec §10.2).
//!
//! The first strings stay in RAM while the budget in use is within half of
//! the Memory Budget and the store within 4 MiB; the next ones spill to two
//! anonymous temporary files, the bytes of the strings and their end offsets
//! as fixed-width `u64`, each read through a small buffer, so a read out of
//! order costs a seek per file and one in order almost none.

use std::io::{BufWriter, Read, Seek, SeekFrom, Write};

use crate::memory::{Charge, MemoryBudget, grown};
use crate::temp::{TempDir, TempFile};
use crate::{Error, ErrorKind, Result};

/// The memory of one string in RAM besides its bytes: its end offset.
const ENTRY_OVERHEAD: usize = size_of::<usize>();

/// The size of one end offset in the spilled index.
const SPILLED_END: u64 = 8;

/// The bit of an end offset, in RAM and spilled, that says that the string
/// has runs (spec §5.1): no buffer nor file is so long.
const RICH: usize = 1 << (usize::BITS - 1);
const SPILLED_RICH: u64 = 1 << (u64::BITS - 1);

/// The read buffer of each of the two spilled files.
const READ_BUFFER: usize = 8 * 1024;

/// The strings of a Shared Strings Table, in order.
///
/// In RAM, contiguous bytes and the end of each string; the capacity of both
/// buffers is accounted in the Memory Budget, and they grow only while the
/// budget in use stays within half of it, so the Styles, the shared Formula
/// masters and the row buffer always find room, and they stay within
/// [`MemoryBudget::STRINGS_CAP`], so L costs as much as S (spec §10.2). Past
/// that, the strings spill to temporary files created in `temp_dir` on the
/// first spill (spec §10.3).
#[derive(Debug)]
pub(crate) struct StringStore {
    text: String,
    ends: Vec<usize>,
    temp_dir: TempDir,
    spill: Option<Spill>,
    /// The last string read back from disk, in the Memory Budget.
    read_back: String,
    read_back_charge: Charge,
}

/// The strings past half of the budget, on disk.
#[derive(Debug)]
struct Spill {
    /// The bytes of the strings, one after the other.
    text: SpillFile,
    /// The end of each string in `text`, as `u64` little-endian.
    ends: SpillFile,
    /// The bytes written to `text`.
    len: u64,
    /// The strings written.
    count: usize,
}

/// A temporary file appended to and read at any position, through a buffer
/// that serves the next strings too: the Cells of a Sheet mostly ask for
/// them in order (#551).
#[derive(Debug)]
struct SpillFile {
    file: BufWriter<TempFile>,
    /// `false` after a read moved the file away from its end.
    at_end: bool,
    /// The bytes of the file from `buffer_start`, at most [`READ_BUFFER`].
    /// The file only grows, so they are never stale.
    buffer: Vec<u8>,
    buffer_start: u64,
}

impl SpillFile {
    /// Creates the temporary file in `temp_dir`.
    fn new(temp_dir: &TempDir) -> Result<Self> {
        Ok(Self {
            file: BufWriter::new(temp_dir.file()?),
            at_end: true,
            buffer: Vec::new(),
            buffer_start: 0,
        })
    }

    /// Writes `bytes` at the end of the file.
    fn append(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if !self.at_end {
            self.file.seek(SeekFrom::End(0))?;
            self.at_end = true;
        }
        self.file.write_all(bytes)
    }

    /// Fills `bytes` from `position`. The read buffer is accounted in
    /// `budget` when it is first needed; what does not fit in it, or a
    /// budget without room for it, reads straight from the file.
    fn read_at(
        &mut self,
        position: u64,
        bytes: &mut [u8],
        budget: &mut MemoryBudget,
    ) -> std::io::Result<()> {
        if self.copy_buffered(position, bytes) {
            return Ok(());
        }
        self.at_end = false;
        // It also writes what `append` left in the write buffer.
        self.file.seek(SeekFrom::Start(position))?;
        let file = self.file.get_mut();
        if bytes.len() > READ_BUFFER
            || (self.buffer.capacity() == 0 && !budget.try_reserve(READ_BUFFER))
        {
            return file.read_exact(bytes);
        }
        self.buffer.clear();
        self.buffer.reserve_exact(READ_BUFFER);
        self.buffer_start = position;
        file.take(READ_BUFFER as u64)
            .read_to_end(&mut self.buffer)?;
        if self.copy_buffered(position, bytes) {
            Ok(())
        } else {
            Err(std::io::ErrorKind::UnexpectedEof.into())
        }
    }

    /// Fills `bytes` from `position` if the read buffer holds them all.
    fn copy_buffered(&self, position: u64, bytes: &mut [u8]) -> bool {
        let found = position
            .checked_sub(self.buffer_start)
            .and_then(|start| usize::try_from(start).ok())
            .and_then(|start| self.buffer.get(start..)?.get(..bytes.len()));
        if let Some(found) = found {
            bytes.copy_from_slice(found);
        }
        found.is_some()
    }
}

impl StringStore {
    /// An empty store that spills to `temp_dir`.
    pub(crate) fn new(temp_dir: &TempDir) -> Self {
        Self {
            text: String::new(),
            ends: Vec::new(),
            temp_dir: temp_dir.clone(),
            spill: None,
            read_back: String::new(),
            read_back_charge: Charge::default(),
        }
    }

    /// Appends `text`, without runs.
    #[cfg(test)]
    pub(crate) fn push(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<u32> {
        self.push_rich(text, "", budget)
    }

    /// Appends `text` with `runs`, a text of
    /// [`PackedRuns`](crate::rich_text::PackedRuns), and returns its index.
    /// Without runs, empty, it costs the text only.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] past 2^32 strings (indices 0 to `u32::MAX`), which no index of
    /// the file can name (user decision, #296); [`ErrorKind::Io`] if the
    /// temporary files cannot be created or written.
    pub(crate) fn push_rich(
        &mut self,
        text: &str,
        runs: &str,
        budget: &mut MemoryBudget,
    ) -> Result<u32> {
        // The bytes of the text first, to tell it from the runs.
        let head = if runs.is_empty() {
            String::new()
        } else {
            format!("{} ", text.len())
        };
        let pieces = [&head, text, runs];
        let len = pieces.iter().map(|piece| piece.len()).sum();
        let rich = !runs.is_empty();
        let spilled = self.spill.as_ref().map_or(0, |spill| spill.count);
        let index = u32::try_from(self.ends.len().saturating_add(spilled)).map_err(|_| {
            Error::new(
                ErrorKind::Corrupt,
                "the Shared Strings Table has more than 4,294,967,296 strings",
            )
        })?;
        if self.spill.is_none() && self.reserve(len, budget) {
            self.text.extend(pieces);
            let end = self.text.len();
            self.ends.push(if rich { end | RICH } else { end });
            return Ok(index);
        }
        let spill = match &mut self.spill {
            Some(spill) => spill,
            spill @ None => spill.insert(Spill::new(&self.temp_dir)?),
        };
        spill.push(pieces, rich)?;
        Ok(index)
    }

    /// Makes room in RAM for one more string of `len` bytes, accounting the
    /// new capacity: doubled, or exact when doubling would pass half of the
    /// budget or [`MemoryBudget::STRINGS_CAP`]. `false` if even the exact
    /// capacity does not fit.
    fn reserve(&mut self, len: usize, budget: &mut MemoryBudget) -> bool {
        // Not `Charge::reserve`, the exception of docs/codice.md: past the
        // limits doubling falls back to the exact size, and a capacity that
        // does not fit sends the strings to disk instead of an error.
        let text_need = self.text.len().saturating_add(len);
        let ends_need = self.ends.len().saturating_add(1);
        let text_capacity = self.text.capacity();
        let ends_capacity = self.ends.capacity();
        let more = |text: usize, ends: usize| {
            (text - text_capacity)
                .saturating_add((ends - ends_capacity).saturating_mul(ENTRY_OVERHEAD))
        };
        let own = text_capacity.saturating_add(ends_capacity.saturating_mul(ENTRY_OVERHEAD));
        let fits = |bytes: usize| {
            budget.used().saturating_add(bytes) <= budget.limit() / 2
                && own.saturating_add(bytes) <= MemoryBudget::STRINGS_CAP
        };

        let mut text = grown(text_capacity, text_need);
        let mut ends = grown(ends_capacity, ends_need);
        if !fits(more(text, ends)) {
            text = text_capacity.max(text_need);
            ends = ends_capacity.max(ends_need);
        }
        let bytes = more(text, ends);
        if bytes > 0 && !(fits(bytes) && budget.try_reserve(bytes)) {
            return false;
        }
        self.text.reserve_exact(text - self.text.len());
        self.ends.reserve_exact(ends - self.ends.len());
        true
    }

    /// The string at `index`, without its runs.
    #[cfg(test)]
    pub(crate) fn get(&mut self, index: u32, budget: &mut MemoryBudget) -> Result<&str> {
        self.get_rich(index, budget).map(|(text, _)| text)
    }

    /// The string at `index` and its runs, a text of
    /// [`PackedRuns`](crate::rich_text::PackedRuns), empty if it has none: in
    /// RAM, or read back from disk into one buffer accounted in `budget`
    /// (spec §10.1, user decision #296).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if no string has that index;
    /// [`ErrorKind::MemoryBudgetExceeded`] if a spilled string does not
    /// fit; [`ErrorKind::Io`] if reading it fails or the temporary files
    /// are inconsistent.
    pub(crate) fn get_rich(
        &mut self,
        index: u32,
        budget: &mut MemoryBudget,
    ) -> Result<(&str, &str)> {
        let (stored, rich) = self.stored(index, budget)?;
        if !rich {
            return Ok((stored, ""));
        }
        stored
            .split_once(' ')
            .and_then(|(len, rest)| rest.split_at_checked(len.parse().ok()?))
            .ok_or_else(inconsistent)
    }

    /// What the store holds at `index`, and whether it has runs.
    fn stored(&mut self, index: u32, budget: &mut MemoryBudget) -> Result<(&str, bool)> {
        let missing = || {
            Error::new(
                ErrorKind::Corrupt,
                format!("shared string {index} does not exist"),
            )
        };
        let i = usize::try_from(index).map_err(|_| missing())?;
        let Some(&end) = self.ends.get(i) else {
            let spilled = i - self.ends.len();
            return match &mut self.spill {
                Some(spill) if spilled < spill.count => {
                    let rich = spill.read_into(
                        spilled,
                        &mut self.read_back,
                        &mut self.read_back_charge,
                        budget,
                    )?;
                    Ok((&self.read_back, rich))
                }
                _ => Err(missing()),
            };
        };
        let start = match i.checked_sub(1) {
            Some(previous) => *self.ends.get(previous).ok_or_else(missing)? & !RICH,
            None => 0,
        };
        self.text
            .get(start..end & !RICH)
            .map(|text| (text, end & RICH != 0))
            .ok_or_else(missing)
    }
}

impl Spill {
    /// Creates the two temporary files.
    fn new(temp_dir: &TempDir) -> Result<Self> {
        Ok(Self {
            text: SpillFile::new(temp_dir)?,
            ends: SpillFile::new(temp_dir)?,
            len: 0,
            count: 0,
        })
    }

    /// Appends the string made of `pieces` to the files, `rich` if it has
    /// runs.
    fn push(&mut self, pieces: [&str; 3], rich: bool) -> Result<()> {
        let failed = |source| {
            Error::io(
                "cannot spill the shared strings to a temporary file",
                source,
            )
        };
        for piece in pieces {
            self.text.append(piece.as_bytes()).map_err(failed)?;
            self.len = self.len.saturating_add(piece.len() as u64);
        }
        let end = if rich {
            self.len | SPILLED_RICH
        } else {
            self.len
        };
        self.ends.append(&end.to_le_bytes()).map_err(failed)?;
        self.count += 1;
        Ok(())
    }

    /// Reads the string at `index` among the spilled ones, which is below
    /// `count`, into `buffer`, whose capacity `charge` holds in `budget`;
    /// `true` if it has runs.
    fn read_into(
        &mut self,
        index: usize,
        buffer: &mut String,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let failed = |source| {
            Error::io(
                "cannot read the shared strings from a temporary file",
                source,
            )
        };
        // The end of the previous string is where this one starts.
        let mut start = [0; 8];
        let mut end = [0; 8];
        let position = (index as u64).saturating_mul(SPILLED_END);
        if let Some(previous) = position.checked_sub(SPILLED_END) {
            self.ends
                .read_at(previous, &mut start, budget)
                .map_err(failed)?;
        }
        self.ends
            .read_at(position, &mut end, budget)
            .map_err(failed)?;
        let start = u64::from_le_bytes(start) & !SPILLED_RICH;
        let end = u64::from_le_bytes(end);
        let len = (end & !SPILLED_RICH)
            .checked_sub(start)
            .and_then(|len| usize::try_from(len).ok())
            .ok_or_else(inconsistent)?;
        if len > charge.bytes() {
            charge.add(budget, len - charge.bytes())?;
        }
        let mut bytes = std::mem::take(buffer).into_bytes();
        bytes.clear();
        bytes.reserve_exact(len);
        bytes.resize(len, 0);
        self.text
            .read_at(start, &mut bytes, budget)
            .map_err(failed)?;
        *buffer = String::from_utf8(bytes).map_err(|_| inconsistent())?;
        Ok(end & SPILLED_RICH != 0)
    }
}

/// The error of what the store wrote itself and cannot read: an I/O fault,
/// not one of the input (user decision, #296).
fn inconsistent() -> Error {
    Error::io(
        "the spilled shared strings are inconsistent",
        std::io::Error::from(std::io::ErrorKind::InvalidData),
    )
}

/// A string of 1,000 bytes that names `i`, for the tests of the string
/// store and cache.
#[cfg(test)]
pub(crate) fn long(i: impl std::fmt::Display) -> String {
    format!("{i:06}{}", "z".repeat(994))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::memory::budget;

    /// A store that spills to `dir`, not encrypted.
    fn store_in(dir: &Path) -> StringStore {
        StringStore::new(&TempDir::new(dir.to_path_buf(), false))
    }

    // Spec §10.2: one store for the strings of xlsx and xls, read by index.
    #[test]
    fn get_returns_each_string_by_its_index() {
        let mut budget = budget();
        let mut store = store_in(&std::env::temp_dir());
        assert_eq!(store.push("first", &mut budget).unwrap(), 0);
        assert_eq!(store.push("", &mut budget).unwrap(), 1);
        assert_eq!(store.push("città ✓", &mut budget).unwrap(), 2);
        assert_eq!(store.get(2, &mut budget).unwrap(), "città ✓");
        assert_eq!(store.get(0, &mut budget).unwrap(), "first");
        assert_eq!(store.get(1, &mut budget).unwrap(), "");
    }

    // Spec §6: an index past the Shared Strings Table is a malformed file.
    #[test]
    fn an_index_past_the_end_is_corrupt() {
        let mut budget = budget();
        let mut store = store_in(&std::env::temp_dir());
        assert_eq!(
            store.get(0, &mut budget).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
        store.push("only", &mut budget).unwrap();
        assert_eq!(
            store.get(1, &mut budget).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
        assert_eq!(
            store.get(u32::MAX, &mut budget).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
    }

    // Spec §10.1: the store counts its bytes and an overhead per string.
    #[test]
    fn the_budget_counts_the_bytes_and_an_overhead_per_string() {
        let mut budget = budget();
        let mut store = store_in(&std::env::temp_dir());
        store.push(&"x".repeat(1000), &mut budget).unwrap();
        assert!(
            budget.used() >= 1000 + ENTRY_OVERHEAD,
            "used {}",
            budget.used()
        );
        let after_one = budget.used();
        for _ in 0..100 {
            store.push("", &mut budget).unwrap();
        }
        assert!(
            budget.used() >= after_one + 100 * ENTRY_OVERHEAD,
            "used {}",
            budget.used()
        );
    }

    // Spec §10.2: the strings in RAM never take the budget past half, even
    // when doubling a buffer would.
    #[test]
    fn the_strings_stay_within_half_of_the_budget() {
        let mut budget = budget();
        let mut store = store_in(&std::env::temp_dir());
        let text = "y".repeat(1000);
        for i in 0..450 {
            assert_eq!(store.push(&text, &mut budget).unwrap(), i);
            assert!(
                budget.used() <= budget.limit() / 2,
                "used {}",
                budget.used()
            );
        }
        assert_eq!(store.get(449, &mut budget).unwrap(), text);
    }

    // Spec §10.2: with a large budget the strings in RAM still stop at
    // 4 MiB, so reading L costs as much as reading S; the next ones spill.
    #[test]
    fn the_strings_in_ram_stop_at_four_mib() {
        let mut budget = MemoryBudget::new(crate::DEFAULT_MEMORY_BUDGET).unwrap();
        let mut store = store_in(&std::env::temp_dir());
        for i in 0..5_000 {
            store.push(&long(i), &mut budget).unwrap();
            assert!(
                budget.used() <= MemoryBudget::STRINGS_CAP,
                "used {}",
                budget.used()
            );
        }
        assert_eq!(store.get(4_999, &mut budget).unwrap(), long(4_999));
    }

    // Spec §10.2: past half of the budget the strings go to a temporary file
    // and read back the same.
    #[test]
    fn strings_past_half_of_the_budget_spill_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut budget = budget();
        let mut store = store_in(dir.path());
        for i in 0..1500 {
            assert_eq!(
                store.push(&long(i), &mut budget).unwrap(),
                u32::try_from(i).unwrap()
            );
        }
        assert!(
            budget.used() <= budget.limit() / 2,
            "used {}",
            budget.used()
        );
        for i in (0..1500).rev() {
            let index = u32::try_from(i).unwrap();
            assert_eq!(store.get(index, &mut budget).unwrap(), long(i));
        }
    }

    // Spec §10.1 (user decision, #296): a string read back from disk counts
    // in the Memory Budget, in one buffer that the next read reuses, and so
    // do the read buffers of the two files (#551).
    #[test]
    fn a_string_read_back_from_disk_counts_in_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let mut budget = budget();
        let mut store = store_in(dir.path());
        for i in 0..1000 {
            store.push(&long(i), &mut budget).unwrap();
        }
        let used = budget.used();
        assert_eq!(store.get(999, &mut budget).unwrap(), long(999));
        assert_eq!(budget.used(), used + 2 * READ_BUFFER + 1000);
        assert_eq!(store.get(998, &mut budget).unwrap(), long(998));
        assert_eq!(budget.used(), used + 2 * READ_BUFFER + 1000);
    }

    // #551: the read buffers are an optimisation: without room for them the
    // strings read back all the same.
    #[test]
    fn strings_read_back_without_room_for_the_read_buffers() {
        let dir = tempfile::tempdir().unwrap();
        let mut budget = budget();
        let mut store = store_in(dir.path());
        for i in 0..1000 {
            store.push(&long(i), &mut budget).unwrap();
        }
        budget
            .reserve(budget.limit() - budget.used() - 1000)
            .unwrap();
        for i in 0..1000 {
            assert_eq!(store.get(i, &mut budget).unwrap(), long(i));
        }
        assert_eq!(budget.used(), budget.limit());
    }

    // #551: through the read buffers every string reads back the same, in
    // whatever order: empty, shorter and longer than a buffer, across its
    // end, and pushed after it was filled; and so from encrypted files, as
    // for a Workbook with a password (spec §10.3, #32).
    #[test]
    fn strings_of_every_length_read_back_in_any_order() {
        for encrypted in [false, true] {
            read_back_in_any_order(encrypted);
        }
    }

    fn read_back_in_any_order(encrypted: bool) {
        let dir = TempDir::new(std::env::temp_dir(), encrypted);
        let mut budget = budget();
        let mut store = StringStore::new(&dir);
        for i in 0..600 {
            store.push(&long(i), &mut budget).unwrap();
        }
        let lengths = [0_usize, 1, 7, 3000, 8191, 8192, 8193, 0, 20_000];
        let text = |i: usize| format!("{i}é").repeat(lengths[i % 9].div_ceil(4));
        for i in 0..1500 {
            store.push(&text(i), &mut budget).unwrap();
            // The last string pushed, while the files are being written.
            if i % 100 == 0 {
                let index = u32::try_from(600 + i).unwrap();
                assert_eq!(store.get(index, &mut budget).unwrap(), text(i));
            }
        }
        // 7 has no factor in common with 1500: every string, far apart.
        let apart = (0..1500).map(|i| i * 7 % 1500);
        for i in (0..1500).chain((0..1500).rev()).chain(apart) {
            let index = u32::try_from(600 + i).unwrap();
            assert_eq!(store.get(index, &mut budget).unwrap(), text(i), "{i}");
        }
    }

    // Spec §10.2: once the store spills, the strings in RAM stay there and
    // the new ones take no more of the budget.
    #[test]
    fn after_spilling_the_budget_stops_growing() {
        let dir = tempfile::tempdir().unwrap();
        let mut budget = budget();
        let mut store = store_in(dir.path());
        for i in 0..600 {
            store.push(&long(i), &mut budget).unwrap();
        }
        let used = budget.used();
        assert!(used > 0);
        for i in 600..2000 {
            store.push(&long(i), &mut budget).unwrap();
            store.push("", &mut budget).unwrap();
        }
        assert_eq!(budget.used(), used);
    }

    // Spec §10.2: reading a spilled string between two pushes does not
    // disturb the strings appended after it.
    #[test]
    fn reads_and_pushes_interleave_after_spilling() {
        let dir = tempfile::tempdir().unwrap();
        let mut budget = budget();
        let mut store = store_in(dir.path());
        let mut index = 0;
        for i in 0..1200 {
            index = store.push(&long(i), &mut budget).unwrap();
            assert_eq!(store.get(index, &mut budget).unwrap(), long(i));
            if i % 7 == 0 {
                assert_eq!(store.get(index / 2, &mut budget).unwrap(), long(i / 2));
            }
        }
        assert_eq!(
            store.get(index + 1, &mut budget).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
        assert_eq!(
            store.get(u32::MAX, &mut budget).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
    }

    // Spec §10.3: the temporary file is created only when the store spills;
    // a missing temporary directory is then `Io`.
    #[test]
    fn the_temporary_file_is_created_only_when_spilling() {
        let parent = tempfile::tempdir().unwrap();
        let missing = parent.path().join("missing");
        let mut budget = budget();
        let mut store = store_in(&missing);
        store.push("fits in RAM", &mut budget).unwrap();
        let error = (0..1000)
            .map(|i| store.push(&long(i), &mut budget))
            .find_map(Result::err)
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(!missing.exists());
    }
}
