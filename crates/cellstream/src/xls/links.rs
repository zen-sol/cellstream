//! The links of xls formulas to the Sheets of the Workbook (spec §9.2):
//! one `XTI` per pair of Sheets cited, in order of first citation, then a
//! self-referencing `SupBook` and an `ExternSheet` in the Globals Substream.

use std::collections::HashMap;

use super::link_table::SELF_REFERENCING;
use super::record::{MAX_DATA, Record, kind};
use crate::error::fit;
use crate::insertion_order::InsertionOrder;
use crate::memory::MemoryBudget;
use crate::sheet_name::sheet_name_key;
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
    /// Pairs of names in uppercase, as Sheet names ignore case; the
    /// position of a pair is the index of its `XTI`.
    pairs: InsertionOrder<(String, String), ()>,
}

impl Links {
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
        let key = (sheet_name_key(first), sheet_name_key(last));
        // A pair already cited keeps its index; a new one takes the next.
        if let Some(index) = self.pairs.index(&key) {
            return fit(index, "XTI");
        }
        // `cXTI` ([MS-XLS] 2.4.106) counts at most 65,535 XTI.
        let Some(index) = u16::try_from(self.pairs.len())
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
        // Sheet names are unique regardless of case: one key per Sheet.
        let itabs: HashMap<String, i16> = sheets
            .iter()
            .enumerate()
            .filter_map(|(index, name)| Some((sheet_name_key(name), i16::try_from(index).ok()?)))
            .collect();
        // [MS-XLS] 2.5.344: -1 when the Sheet cannot be found, which the
        // check of the cited Sheets at `finish` (spec §5.2) prevents.
        let itab = |name: &String| itabs.get(name).copied().unwrap_or(-1);
        // [MS-XLS] 2.4.271 SupBook, self-referencing: `ctab` is undefined and
        // ignored; it holds the number of Sheets.
        let ctab: u16 = fit(sheets.len(), "ctab")?;
        let supbook = Record::new(kind::SUP_BOOK).u16(ctab).u16(SELF_REFERENCING);
        // [MS-XLS] 2.4.106 ExternSheet: `cXTI`, then each XTI: `iSupBook` 0
        // (the only SupBook), `itabFirst`, `itabLast`.
        let mut data = Vec::with_capacity(2 + 6 * self.pairs.len());
        let count: u16 = fit(self.pairs.len(), "cXTI")?;
        data.extend(count.to_le_bytes());
        for ((first, last), ()) in self.pairs.iter() {
            // A 3D reference written backwards (`Sheet3:Sheet1`) is swapped
            // in the order of the Sheets, as Excel does (spec §9.2, Q37).
            let (first, last) = (itab(first), itab(last));
            data.extend(0_u16.to_le_bytes());
            data.extend(first.min(last).to_le_bytes());
            data.extend(first.max(last).to_le_bytes());
        }
        // [MS-XLS] 2.1.4: data beyond 8,224 bytes goes on in Continue
        // records (`SUPBOOK = SupBook … [ExternSheet] *Continue`).
        let mut records = vec![supbook];
        let mut chunks = data.chunks(MAX_DATA);
        if let Some(head) = chunks.next() {
            records.push(Record::new(kind::EXTERN_SHEET).bytes(head));
        }
        records.extend(chunks.map(|chunk| Record::new(kind::CONTINUE).bytes(chunk)));
        Ok(records)
    }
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
