//! The string store of the readers: the strings of the Shared Strings Table
//! of xlsx and xls, read by index (spec §10.2).
//!
//! The first strings stay in RAM while the budget in use is within half of
//! the Memory Budget and the store within 4 MiB; the next ones spill to two anonymous temporary files,
//! the bytes of the strings and their end offsets as fixed-width `u64`, so a
//! read costs a seek.

use std::borrow::Cow;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::memory::{Charge, MemoryBudget, grown};
use crate::temp::{TempFile, temp_file};
use crate::{Error, ErrorKind, Result};

/// The memory of one string in RAM besides its bytes: its end offset.
const ENTRY_OVERHEAD: usize = size_of::<usize>();

/// The size of one end offset in the spilled index.
const SPILLED_END: u64 = 8;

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
    temp_dir: PathBuf,
    spill: Option<Spill>,
    /// The last string read back from disk, in the Memory Budget.
    read_back: String,
    read_back_charge: Charge,
}

/// The strings past half of the budget, on disk.
#[derive(Debug)]
struct Spill {
    /// The bytes of the strings, one after the other.
    text: BufWriter<TempFile>,
    /// The end of each string in `text`, as `u64` little-endian.
    ends: BufWriter<TempFile>,
    /// The bytes written to `text`.
    len: u64,
    /// The strings written.
    count: usize,
    /// `false` after a read moved the files away from their end.
    at_end: bool,
}

impl StringStore {
    /// An empty store that spills to `temp_dir`.
    pub(crate) fn new(temp_dir: &Path) -> Self {
        Self {
            text: String::new(),
            ends: Vec::new(),
            temp_dir: temp_dir.to_path_buf(),
            spill: None,
            read_back: String::new(),
            read_back_charge: Charge::default(),
        }
    }

    /// Appends `text` and returns its index.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] past 2^32 strings (indices 0 to `u32::MAX`), which no index of
    /// the file can name (user decision, #296); [`ErrorKind::Io`] if the
    /// temporary files cannot be created or written.
    pub(crate) fn push(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<u32> {
        let spilled = self.spill.as_ref().map_or(0, |spill| spill.count);
        let index = u32::try_from(self.ends.len().saturating_add(spilled)).map_err(|_| {
            Error::new(
                ErrorKind::Corrupt,
                "the Shared Strings Table has more than 4,294,967,296 strings",
            )
        })?;
        if self.spill.is_none() && self.reserve(text.len(), budget) {
            self.text.push_str(text);
            self.ends.push(self.text.len());
            return Ok(index);
        }
        let spill = match &mut self.spill {
            Some(spill) => spill,
            spill @ None => spill.insert(Spill::new(&self.temp_dir)?),
        };
        spill.push(text)?;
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

    /// The string at `index`: in RAM, or read back from disk into one buffer
    /// accounted in `budget` (spec §10.1, user decision #296).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if no string has that index;
    /// [`ErrorKind::MemoryBudgetExceeded`] if a spilled string does not
    /// fit; [`ErrorKind::Io`] if reading it fails or the temporary files
    /// are inconsistent.
    pub(crate) fn get(&mut self, index: u32, budget: &mut MemoryBudget) -> Result<Cow<'_, str>> {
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
                    spill.read_into(
                        spilled,
                        &mut self.read_back,
                        &mut self.read_back_charge,
                        budget,
                    )?;
                    Ok(Cow::Borrowed(&self.read_back))
                }
                _ => Err(missing()),
            };
        };
        let start = match i.checked_sub(1) {
            Some(previous) => *self.ends.get(previous).ok_or_else(missing)?,
            None => 0,
        };
        self.text
            .get(start..end)
            .map(Cow::Borrowed)
            .ok_or_else(missing)
    }
}

impl Spill {
    /// Creates the two temporary files.
    fn new(temp_dir: &Path) -> Result<Self> {
        Ok(Self {
            text: BufWriter::new(temp_file(temp_dir)?),
            ends: BufWriter::new(temp_file(temp_dir)?),
            len: 0,
            count: 0,
            at_end: true,
        })
    }

    /// Appends `text` to the files.
    fn push(&mut self, text: &str) -> Result<()> {
        let failed = |source| {
            Error::io(
                "cannot spill the shared strings to a temporary file",
                source,
            )
        };
        if !self.at_end {
            self.text.seek(SeekFrom::End(0)).map_err(failed)?;
            self.ends.seek(SeekFrom::End(0)).map_err(failed)?;
            self.at_end = true;
        }
        self.text.write_all(text.as_bytes()).map_err(failed)?;
        self.len = self.len.saturating_add(text.len() as u64);
        self.ends
            .write_all(&self.len.to_le_bytes())
            .map_err(failed)?;
        self.count += 1;
        Ok(())
    }

    /// Reads the string at `index` among the spilled ones, which is below
    /// `count`, into `buffer`, whose capacity `charge` holds in `budget`.
    fn read_into(
        &mut self,
        index: usize,
        buffer: &mut String,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let failed = |source| {
            Error::io(
                "cannot read the shared strings from a temporary file",
                source,
            )
        };
        // Our own files, not the input: an inconsistency is an I/O fault
        // (user decision, #296).
        let inconsistent = || {
            Error::io(
                "the spilled shared strings are inconsistent",
                std::io::Error::from(std::io::ErrorKind::InvalidData),
            )
        };
        self.at_end = false;
        // The end of the previous string is where this one starts.
        let mut start = [0; 8];
        let mut end = [0; 8];
        let previous = index.checked_sub(1);
        let position = previous.map_or(0, |previous| (previous as u64).saturating_mul(SPILLED_END));
        self.ends.seek(SeekFrom::Start(position)).map_err(failed)?;
        let file = self.ends.get_mut();
        if previous.is_some() {
            file.read_exact(&mut start).map_err(failed)?;
        }
        file.read_exact(&mut end).map_err(failed)?;
        let start = u64::from_le_bytes(start);
        let len = u64::from_le_bytes(end)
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
        self.text.seek(SeekFrom::Start(start)).map_err(failed)?;
        self.text.get_mut().read_exact(&mut bytes).map_err(failed)?;
        *buffer = String::from_utf8(bytes).map_err(|_| inconsistent())?;
        Ok(())
    }
}

/// A string of 1,000 bytes that names `i`, for the tests of the string
/// store and cache.
#[cfg(test)]
pub(crate) fn long(i: impl std::fmt::Display) -> String {
    format!("{i:06}{}", "z".repeat(994))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;

    // Spec §10.2: one store for the strings of xlsx and xls, read by index.
    #[test]
    fn get_returns_each_string_by_its_index() {
        let mut budget = budget();
        let mut store = StringStore::new(&std::env::temp_dir());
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
        let mut store = StringStore::new(&std::env::temp_dir());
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
        let mut store = StringStore::new(&std::env::temp_dir());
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
        let mut store = StringStore::new(&std::env::temp_dir());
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
        let mut store = StringStore::new(&std::env::temp_dir());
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
        let mut store = StringStore::new(dir.path());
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
    // in the Memory Budget, in one buffer that the next read reuses.
    #[test]
    fn a_string_read_back_from_disk_counts_in_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let mut budget = budget();
        let mut store = StringStore::new(dir.path());
        for i in 0..1000 {
            store.push(&long(i), &mut budget).unwrap();
        }
        let used = budget.used();
        assert_eq!(store.get(999, &mut budget).unwrap(), long(999));
        assert_eq!(budget.used(), used + 1000);
        assert_eq!(store.get(998, &mut budget).unwrap(), long(998));
        assert_eq!(budget.used(), used + 1000);
    }

    // Spec §10.2: once the store spills, the strings in RAM stay there and
    // the new ones take no more of the budget.
    #[test]
    fn after_spilling_the_budget_stops_growing() {
        let dir = tempfile::tempdir().unwrap();
        let mut budget = budget();
        let mut store = StringStore::new(dir.path());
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
        let mut store = StringStore::new(dir.path());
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
        let mut store = StringStore::new(&missing);
        store.push("fits in RAM", &mut budget).unwrap();
        let error = (0..1000)
            .map(|i| store.push(&long(i), &mut budget))
            .find_map(Result::err)
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(!missing.exists());
    }
}
