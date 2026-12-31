//! The links of xls formulas to the Sheets of the Workbook (spec §9.2):
//! one `XTI` per pair of Sheets cited, in order of first citation, then a
//! self-referencing `SupBook` and an `ExternSheet` in the Globals Substream.

use std::collections::HashMap;

use super::edit_removed::GoneSheets;
use super::link_table::SELF_REFERENCING;
use super::record::{MAX_DATA, Record, kind};
use crate::error::fit;
use crate::insertion_order::InsertionOrder;
use crate::memory::MemoryBudget;
use crate::sheet_name::caseless_key;
use crate::{Error, ErrorKind, Result};

/// Bytes counted for an `XTI` besides its two names: the map node and the
/// order entry.
const ENTRY_OVERHEAD: usize = 96;

/// The `XTI` structures ([MS-XLS] 2.5.344) of the Workbook. The compiler
/// needs the index of an `XTI` while the row is written, before the Sheets
/// it cites may exist, so a pair of names gets its index at once and the
/// Sheets are resolved at `finish`.
#[derive(Debug, Default)]
pub(super) struct Links {
    /// Pairs of the [`caseless_key`] of the names; the position of a pair,
    /// after those of the file, is the index of its `XTI`.
    pairs: InsertionOrder<(String, String), ()>,
    /// The `XTI` that a file being edited has, by the pair of their Sheets,
    /// and their number.
    of_file: HashMap<(String, String), u16>,
    file_count: u16,
}

impl Links {
    /// The links to add to a file whose `ExternSheet` has `count` `XTI`,
    /// those of `sheets` among them, each with the names of its Sheets.
    pub(super) fn of_file<'a>(
        count: u16,
        sheets: impl Iterator<Item = (u16, &'a str, &'a str)>,
    ) -> Self {
        let mut of_file = HashMap::new();
        for (index, first, last) in sheets {
            let key = (caseless_key(first), caseless_key(last));
            of_file.entry(key).or_insert(index);
        }
        Self {
            pairs: InsertionOrder::default(),
            of_file,
            file_count: count,
        }
    }

    /// Whether the file has to get new `XTI`.
    pub(super) fn adds(&self) -> bool {
        !self.pairs.is_empty()
    }
    /// The index of the `XTI` from Sheet `first` to Sheet `last` (the same
    /// for a reference to one Sheet).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] beyond the 65,535 `XTI` of an
    /// `ExternSheet` record; [`ErrorKind::MemoryBudgetExceeded`] if the new
    /// pair does not fit the Memory Budget.
    pub(super) fn xti(
        &mut self,
        first: &str,
        last: &str,
        budget: &mut MemoryBudget,
    ) -> Result<u16> {
        let key = (caseless_key(first), caseless_key(last));
        // A pair already cited keeps its index; a new one takes the next.
        if let Some(&index) = self.of_file.get(&key) {
            return Ok(index);
        }
        let file = usize::from(self.file_count);
        if let Some(index) = self.pairs.index(&key) {
            return fit(file + index, "XTI");
        }
        // `cXTI` ([MS-XLS] 2.4.106) counts at most 65,535 XTI.
        let Some(index) = u16::try_from(file + self.pairs.len())
            .ok()
            .filter(|&i| i < u16::MAX)
        else {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "formulas cite more than the 65,535 Sheet ranges of xls",
            ));
        };
        let bytes = entry_bytes(&key);
        budget.reserve(bytes)?;
        self.pairs.insert(key, ());
        Ok(index)
    }

    /// The number of `XTI`, to [`truncate`](Self::truncate) to.
    pub(super) fn len(&self) -> usize {
        self.pairs.len()
    }

    /// Forgets the `XTI` from the `len`-th on and gives their bytes back to
    /// the Memory Budget: a refused row has no effect (spec §8.2).
    pub(super) fn truncate(&mut self, len: usize, budget: &mut MemoryBudget) {
        for (key, ()) in self.pairs.truncate(len) {
            budget.release(entry_bytes(&key));
        }
    }

    /// Gives the Sheet `old` the name `new`, which no other Sheet has: each
    /// `XTI` keeps its index.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the names do not fit, and then
    /// nothing changes.
    pub(super) fn rename(&mut self, old: &str, new: &str, budget: &mut MemoryBudget) -> Result<()> {
        let (old, new) = (caseless_key(old), caseless_key(new));
        let times = |(first, last): &(String, String)| {
            usize::from(*first == old) + usize::from(*last == old)
        };
        let cited: usize = self.pairs.iter().map(|(key, ())| times(key)).sum();
        // As `entry_bytes` counts them.
        budget.reserve(2 * new.len() * cited)?;
        budget.release(2 * old.len() * cited);
        let now = |name: String| if name == old { new.clone() } else { name };
        let renamed = |(first, last)| (now(first), now(last));
        for (key, ()) in self.pairs.truncate(0) {
            self.pairs.insert(renamed(key), ());
        }
        let of_file = std::mem::take(&mut self.of_file).into_iter();
        self.of_file = of_file.map(|(key, xti)| (renamed(key), xti)).collect();
        Ok(())
    }

    /// The `SupBook` and `ExternSheet` records, with the `Continue` records
    /// of a long `ExternSheet`, or none if no formula cites a Sheet.
    /// `sheets` are the names of the Sheets in the order of their
    /// `BoundSheet8` records.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for more Sheets than `ctab` holds,
    /// which the limits of the Workbook prevent.
    pub(super) fn records(&self, sheets: &[&str]) -> Result<Vec<Record>> {
        if self.pairs.is_empty() {
            return Ok(Vec::new());
        }
        // [MS-XLS] 2.4.106 ExternSheet: `cXTI`, then each XTI: `iSupBook` 0
        // (the only SupBook), `itabFirst`, `itabLast`.
        let mut data = Vec::with_capacity(2 + 6 * self.pairs.len());
        let count: u16 = fit(self.pairs.len(), "cXTI")?;
        data.extend(count.to_le_bytes());
        self.entries(sheets, &GoneSheets::default(), 0, &mut data);
        let mut records = vec![sup_book(sheets.len())?];
        records.extend(extern_sheet(&data));
        Ok(records)
    }

    /// Appends to `data` the new `XTI`, of the `SupBook` `book`, for the
    /// Sheets `sheets` in the order of their `BoundSheet8` records, where the
    /// `gone` ones are no more.
    pub(super) fn entries(
        &self,
        sheets: &[&str],
        gone: &GoneSheets,
        book: u16,
        data: &mut Vec<u8>,
    ) {
        for range in self.numbers(sheets) {
            // [MS-XLS] 2.5.344: -1 when the Sheet cannot be found, which the
            // check of the cited Sheets at `finish` (spec §5.2) prevents.
            let (first, last) = range.map_or((-1, -1), |(first, last)| gone.itabs(first, last));
            data.extend(book.to_le_bytes());
            data.extend(first.to_le_bytes());
            data.extend(last.to_le_bytes());
        }
    }

    /// The first and the last Sheet of each new `XTI` by their place in
    /// `sheets`; `None` if one is not there.
    pub(super) fn numbers(&self, sheets: &[&str]) -> Vec<Option<(usize, usize)>> {
        // Sheet names are unique regardless of case: one key per Sheet.
        let places: HashMap<String, usize> = sheets
            .iter()
            .enumerate()
            .map(|(place, name)| (caseless_key(name), place))
            .collect();
        let pairs = self.pairs.iter().map(|((first, last), ())| {
            // A 3D reference written backwards (`Sheet3:Sheet1`) is swapped
            // in the order of the Sheets, as Excel does (spec §9.2, Q37).
            let (first, last) = (*places.get(first)?, *places.get(last)?);
            Some((first.min(last), first.max(last)))
        });
        pairs.collect()
    }
}

/// [MS-XLS] 2.4.271 `SupBook`, self-referencing: `ctab` is undefined and
/// ignored; it holds the number of Sheets.
pub(super) fn sup_book(sheets: usize) -> Result<Record> {
    let ctab: u16 = fit(sheets, "ctab")?;
    Ok(Record::new(kind::SUP_BOOK).u16(ctab).u16(SELF_REFERENCING))
}

/// The `ExternSheet` record of `data`. [MS-XLS] 2.1.4: data beyond 8,224
/// bytes goes on in Continue records (`SUPBOOK = SupBook … [ExternSheet]
/// *Continue`).
pub(super) fn extern_sheet(data: &[u8]) -> impl Iterator<Item = Record> {
    let kinds = std::iter::once(kind::EXTERN_SHEET).chain(std::iter::repeat(kind::CONTINUE));
    let chunks = data.chunks(MAX_DATA);
    kinds
        .zip(chunks)
        .map(|(kind, chunk)| Record::new(kind).bytes(chunk))
}

/// Bytes counted for the `XTI` of the pair `key`.
fn entry_bytes(key: &(String, String)) -> usize {
    2 * (key.0.len() + key.1.len()) + ENTRY_OVERHEAD
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;

    // [MS-XLS] 2.5.344 XTI: one per pair of Sheets, in order of first
    // citation; a refused row gives its pairs back (spec §8.2).
    #[test]
    fn pairs_get_indices_in_order_of_first_citation() {
        let mut budget = budget();
        let before = budget.used();
        let mut links = Links::default();
        assert_eq!(links.xti("Data", "Data", &mut budget).unwrap(), 0);
        assert_eq!(links.xti("Jan", "Mar", &mut budget).unwrap(), 1);
        assert_eq!(links.xti("DATA", "data", &mut budget).unwrap(), 0);
        assert_eq!(links.xti("Mar", "Jan", &mut budget).unwrap(), 2);
        let used = budget.used();
        links.truncate(2, &mut budget);
        assert!(budget.used() < used);
        assert_eq!(links.xti("Mar", "Jan", &mut budget).unwrap(), 2);
        links.truncate(0, &mut budget);
        assert_eq!(budget.used(), before);
        assert_eq!(links.xti("Jan", "Mar", &mut budget).unwrap(), 0);
    }

    // [MS-XLS] 2.4.271 SupBook and 2.4.106 ExternSheet with 2.5.344 XTI.
    #[test]
    fn records_resolve_the_sheets_at_finish() {
        let mut budget = budget();
        let mut links = Links::default();
        assert_eq!(links.records(&["A"]).unwrap(), Vec::<Record>::new());
        links.xti("later", "later", &mut budget).unwrap();
        links.xti("A", "Later", &mut budget).unwrap();
        links.xti("Gone", "Gone", &mut budget).unwrap();
        let records = links.records(&["A", "B", "Later"]).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].kind, kind::SUP_BOOK);
        assert_eq!(records[0].data, [3, 0, 0x01, 0x04]);
        assert_eq!(records[1].kind, kind::EXTERN_SHEET);
        assert_eq!(
            records[1].data,
            [
                3, 0, //
                0, 0, 2, 0, 2, 0, //
                0, 0, 0, 0, 2, 0, //
                0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
            ]
        );
    }

    // [MS-XLS] 2.4.106: `cXTI` holds 65,535 XTI; the next new pair is
    // refused at once (spec §9.2, limits), a known one keeps its index.
    #[test]
    fn a_new_pair_beyond_65_535_is_refused_at_once() {
        let mut budget = MemoryBudget::new(crate::DEFAULT_MEMORY_BUDGET).unwrap();
        let mut links = Links::default();
        for i in 0..65_535 {
            links.xti(&format!("S{i}"), "S0", &mut budget).unwrap();
        }
        let used = budget.used();
        let error = links.xti("New", "New", &mut budget).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!((links.len(), budget.used()), (65_535, used));
        assert_eq!(links.xti("S65534", "S0", &mut budget).unwrap(), 65_534);
        assert!(links.records(&["S0"]).is_ok());
    }

    // [MS-XLS] 2.1.4: an ExternSheet beyond 8,224 bytes goes on in
    // Continue records.
    #[test]
    fn a_long_extern_sheet_continues() {
        let mut budget = MemoryBudget::new(crate::DEFAULT_MEMORY_BUDGET).unwrap();
        let mut links = Links::default();
        for i in 0..2_000 {
            links.xti(&format!("S{i}"), "S0", &mut budget).unwrap();
        }
        let records = links.records(&["S0"]).unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(records[1].data.len(), MAX_DATA);
        assert_eq!(records[2].kind, kind::CONTINUE);
        assert_eq!(records[2].data.len(), 2 + 6 * 2_000 - MAX_DATA);
    }
}
