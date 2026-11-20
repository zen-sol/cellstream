//! The Sheets that Formulas cite, checked when the Workbook is finished
//! (spec §5.2): a summary written first may cite Sheets created later, so
//! `add_row` cannot check them.

use std::collections::BTreeMap;

use crate::memory::MemoryBudget;
use crate::{Error, ErrorKind, Location, Result};

/// Bytes counted for an entry besides its two names: the map node and the
/// first Cell.
const ENTRY_OVERHEAD: usize = 64;

/// The distinct Sheet names cited, each with the first Cell that cites it,
/// in the Memory Budget.
#[derive(Debug, Default)]
pub(crate) struct CitedSheets {
    /// Keyed by the name in uppercase, as Sheet names ignore case.
    names: BTreeMap<String, Cited>,
    /// The order of first citation, for the error at `finish`.
    order: Vec<String>,
    reserved: usize,
}

#[derive(Debug)]
struct Cited {
    name: String,
    /// The Sheet (its index), row and column of the first Cell.
    sheet: usize,
    row: u32,
    column: u16,
}

/// Where a Cell is, for [`CitedSheets::add`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct CellAt {
    pub(crate) sheet: usize,
    pub(crate) row: u32,
    pub(crate) column: u16,
}

impl CitedSheets {
    /// Adds the names a row cites, after the row passed every other check.
    /// Nothing changes if the Memory Budget cannot hold the new names.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the new names do not fit.
    pub(crate) fn add<'a>(
        &mut self,
        cited: impl IntoIterator<Item = (&'a str, CellAt)>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut new: Vec<(String, &str, CellAt)> = Vec::new();
        for (name, at) in cited {
            let key = name.to_uppercase();
            if !self.names.contains_key(&key) && !new.iter().any(|(k, _, _)| *k == key) {
                new.push((key, name, at));
            }
        }
        if new.is_empty() {
            return Ok(());
        }
        let bytes: usize = new
            .iter()
            .map(|(key, name, _)| 2 * key.len() + name.len() + ENTRY_OVERHEAD)
            .sum();
        budget.reserve(bytes)?;
        self.reserved += bytes;
        for (key, name, at) in new {
            self.order.push(key.clone());
            self.names.insert(
                key,
                Cited {
                    name: name.to_owned(),
                    sheet: at.sheet,
                    row: at.row,
                    column: at.column,
                },
            );
        }
        Ok(())
    }

    /// Checks that every cited name is one of `sheets`, ignoring case.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for the first name cited that no Sheet
    /// has, located at the first Cell that cites it.
    pub(crate) fn check(&self, sheets: &[String]) -> Result<()> {
        let existing: Vec<String> = sheets.iter().map(|name| name.to_uppercase()).collect();
        for key in &self.order {
            if existing.contains(key) {
                continue;
            }
            let Some(cited) = self.names.get(key) else {
                continue;
            };
            let mut location = Location::default()
                .with_row(cited.row)
                .with_column(cited.column);
            if let Some(sheet) = sheets.get(cited.sheet) {
                location = location.with_sheet(sheet);
            }
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!(
                    "a formula cites the Sheet {:?}, which the Workbook does not have",
                    cited.name
                ),
            )
            .with_location(location));
        }
        Ok(())
    }

    /// Gives the reserved bytes back to the Memory Budget.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "used by the xls writer in sub-part 3.8")
    )]
    pub(crate) fn release(self, budget: &mut MemoryBudget) {
        budget.release(self.reserved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(row: u32) -> CellAt {
        CellAt {
            sheet: 0,
            row,
            column: 2,
        }
    }

    #[test]
    fn names_are_checked_ignoring_case_in_order_of_citation() {
        let mut budget = MemoryBudget::new(1 << 20).unwrap();
        let mut cited = CitedSheets::default();
        cited
            .add([("sheet2", at(0)), ("Later", at(0))], &mut budget)
            .unwrap();
        cited
            .add([("SHEET2", at(5)), ("Missing", at(7))], &mut budget)
            .unwrap();
        let sheets = [
            "Summary".to_owned(),
            "Sheet2".to_owned(),
            "later".to_owned(),
        ];
        let error = cited.check(&sheets).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("\"Missing\""), "{error}");
        assert_eq!(error.location().row(), Some(7));
        assert_eq!(error.location().sheet(), Some("Summary"));
        let all = [sheets.to_vec(), vec!["missing".to_owned()]].concat();
        assert!(cited.check(&all).is_ok());
    }

    #[test]
    fn names_count_in_the_memory_budget() {
        let mut budget = MemoryBudget::new(1 << 20).unwrap();
        let mut cited = CitedSheets::default();
        let before = budget.used();
        cited
            .add([("A", at(0)), ("a", at(1))], &mut budget)
            .unwrap();
        let used = budget.used() - before;
        assert_eq!(used, 2 + 1 + ENTRY_OVERHEAD);
        // A name already cited costs nothing more.
        cited.add([("A", at(2))], &mut budget).unwrap();
        assert_eq!(budget.used() - before, used);
        cited.release(&mut budget);
        assert_eq!(budget.used(), before);
    }

    #[test]
    fn a_full_budget_changes_nothing() {
        let mut budget = MemoryBudget::new(1 << 20).unwrap();
        let free = budget.limit() - budget.used();
        budget.reserve(free - ENTRY_OVERHEAD).unwrap();
        let mut cited = CitedSheets::default();
        let error = cited.add([("Sheet", at(0))], &mut budget).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(cited.check(&[]).is_ok());
    }
}
