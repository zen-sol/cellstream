//! The links of the Formulas of an xls when reading (spec §9.2): the
//! `SupBook` records ([MS-XLS] 2.4.271) and the `XTI` structures of the
//! `ExternSheet` record (2.4.106, 2.5.344) of the Globals Substream, which
//! the 3D references of the Ptg tokens point to.

use std::io::Read;

use super::record::kind;
use super::records::Records;
use crate::Result;
use crate::memory::MemoryBudget;

/// Bytes counted for a `SupBook` or an `XTI` in the Memory Budget.
const ENTRY_ESTIMATE: usize = 16;

/// The `cch` of a `SupBook` that references the Workbook itself.
const SELF_REFERENCING: u16 = 0x0401;

/// The links read so far. A record that cannot be read never fails
/// opening the Workbook: the Formulas that need what it holds cannot be
/// translated (spec §9.2, user decision 4.31).
#[derive(Debug, Default)]
pub(super) struct LinkTable {
    /// Whether each `SupBook`, in order, references the Workbook itself.
    own: Vec<bool>,
    /// The `XTI` structures of the `ExternSheet`.
    xtis: Vec<Xti>,
}

/// An [MS-XLS] 2.5.344 `XTI`.
#[derive(Debug, Clone, Copy)]
struct Xti {
    sup_book: u16,
    first: i16,
    last: i16,
}

impl LinkTable {
    /// Reads the record of type `kind` if it is a link record; whether it
    /// was.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if the links do not fit;
    /// [`crate::ErrorKind::Corrupt`] if the stream ends inside a record;
    /// [`crate::ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read>(
        &mut self,
        kind: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        match kind {
            // [MS-XLS] 2.4.271 SupBook: `ctab`, then `cch`, 0x0401 for the
            // Workbook itself. A record too short for them links nothing.
            kind::SUP_BOOK => {
                budget.reserve(ENTRY_ESTIMATE)?;
                let mut head = [0; 4];
                let own = records.fill_across(&mut head)?
                    && u16::from_le_bytes([head[2], head[3]]) == SELF_REFERENCING;
                self.own.push(own);
            }
            // [MS-XLS] 2.4.106 ExternSheet: `cXTI`, then the XTIs. The count
            // only bounds the reading, which stops where the data ends; the
            // last ExternSheet wins.
            kind::EXTERN_SHEET => {
                self.xtis.clear();
                let mut count = [0; 2];
                if !records.fill_across(&mut count)? {
                    return Ok(true);
                }
                for _ in 0..u16::from_le_bytes(count) {
                    let mut xti = [0; 6];
                    if !records.fill_across(&mut xti)? {
                        break;
                    }
                    budget.reserve(ENTRY_ESTIMATE)?;
                    self.xtis.push(Xti {
                        sup_book: u16::from_le_bytes([xti[0], xti[1]]),
                        first: i16::from_le_bytes([xti[2], xti[3]]),
                        last: i16::from_le_bytes([xti[4], xti[5]]),
                    });
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The indexes of the first and last `BoundSheet8` of `XTI` `ixti`, if
    /// it points to Sheets of the Workbook itself; `None` for another
    /// Workbook, a deleted Sheet (-1), the Workbook as a whole (-2) or an
    /// index out of range.
    pub(super) fn own_sheets(&self, ixti: u16) -> Option<(usize, usize)> {
        let xti = self.xtis.get(usize::from(ixti))?;
        if !*self.own.get(usize::from(xti.sup_book))? {
            return None;
        }
        let first = usize::try_from(xti.first).ok()?;
        let last = usize::try_from(xti.last).ok()?;
        Some((first, last))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::ErrorKind;

    /// A stream of the records `(type, data)`.
    fn stream(records: &[(u16, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (kind, data) in records {
            bytes.extend(kind.to_le_bytes());
            bytes.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            bytes.extend(*data);
        }
        bytes
    }

    fn links_of(records: &[(u16, &[u8])], budget: usize) -> Result<LinkTable> {
        let bytes = stream(records);
        let mut records = Records::new(Cursor::new(bytes));
        let mut budget = MemoryBudget::new(budget).unwrap();
        let mut links = LinkTable::default();
        while let Some(kind) = records.next()? {
            links.read(kind, &mut records, &mut budget)?;
        }
        Ok(links)
    }

    const OWN: &[u8] = &[1, 0, 0x01, 0x04];
    const CONTINUE: u16 = 0x003C;

    // [MS-XLS] 2.4.106 ExternSheet, continued by 2.4.58 Continue records
    // anywhere (2.1.4): the XTIs read across them.
    #[test]
    fn xtis_cross_continue_records() {
        let links = links_of(
            &[
                (kind::SUP_BOOK, OWN),
                (kind::EXTERN_SHEET, &[2, 0, 0, 0, 1, 0]),
                (CONTINUE, &[1, 0, 0, 0]),
                (CONTINUE, &[2, 0, 3, 0]),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(links.own_sheets(0), Some((1, 1)));
        assert_eq!(links.own_sheets(1), Some((2, 3)));
        assert_eq!(links.own_sheets(2), None);
    }

    // Spec §9.2 (user decision 4.31): a link record cut short is no error;
    // a SupBook links nothing, an ExternSheet keeps the XTIs it holds, and
    // the last ExternSheet wins.
    #[test]
    fn short_link_records_are_no_error() {
        let links = links_of(
            &[
                (kind::SUP_BOOK, &[1, 0, 0x01]),
                (kind::SUP_BOOK, OWN),
                (kind::EXTERN_SHEET, &[9, 0, 1, 0, 0, 0, 0, 0, 1, 0, 2, 0]),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(links.own_sheets(0), Some((0, 0)));
        assert_eq!(links.own_sheets(1), None);
        let links = links_of(
            &[
                (kind::SUP_BOOK, OWN),
                (kind::EXTERN_SHEET, &[1, 0, 0, 0, 5, 0, 5, 0]),
                (kind::EXTERN_SHEET, &[1]),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(links.own_sheets(0), None);
    }

    // Spec §10.1: the links count in the Memory Budget.
    #[test]
    fn links_count_in_the_memory_budget() {
        let records = vec![(kind::SUP_BOOK, OWN); 70_000];
        let error = links_of(&records, MemoryBudget::MIN).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(links_of(&records[..1_000], MemoryBudget::MIN).is_ok());
    }
}
