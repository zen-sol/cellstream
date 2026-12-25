//! The Sheets that Formulas cite, checked when the Workbook is finished
//! (spec §5.2): a summary written first may cite Sheets created later, so
//! `add_row` cannot check them.

use crate::insertion_order::InsertionOrder;
use crate::memory::MemoryBudget;
use crate::sheet_name::sheet_name_key;
use crate::{Error, FormulaErrorReason, Location, Result};

/// Bytes counted for an entry besides its two names: the map node and the
/// first Cell.
const ENTRY_OVERHEAD: usize = 64;

/// A Sheet that a Formula cites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CitedSheet {
    pub(crate) name: String,
    /// The 0-based character of the Formula where the reference starts.
    pub(crate) position: u32,
}

impl CitedSheet {
    /// The error of a Formula that cites this Sheet, which the Workbook does
    /// not have.
    pub(crate) fn missing(&self) -> Error {
        missing_sheet(&self.name, self.position)
    }
}

/// The error of a Formula that cites the Sheet `name`, which the Workbook
/// does not have, at the character `position`.
fn missing_sheet(name: &str, position: u32) -> Error {
    Error::invalid_formula(
        FormulaErrorReason::MissingSheet,
        format!("a formula cites the Sheet {name:?}, which the Workbook does not have"),
    )
    .in_formula(Some(position))
}

/// The heap bytes of `sheets`:the capacity of the list and of each name.
pub(crate) fn bytes(sheets: &Vec<CitedSheet>) -> usize {
    sheets.iter().map(|sheet| sheet.name.capacity()).fold(
        sheets.capacity().saturating_mul(size_of::<CitedSheet>()),
        usize::saturating_add,
    )
}

/// The distinct Sheet names cited, each with the first Cell that cites it,
/// in the Memory Budget.
#[derive(Debug, Default)]
pub(crate) struct CitedSheets {
    /// Keyed by [`sheet_name_key`], as Sheet names ignore case, in the
    /// order of first citation for the error at `finish`.
    names: InsertionOrder<String, Cited>,
}

#[derive(Debug)]
struct Cited {
    name: String,
    /// The Sheet (its index), row and column of the first Cell.
    sheet: usize,
    row: u32,
    column: u16,
    /// The [`CitedSheet::position`] in its Formula.
    position: u32,
}

/// Where a citation is, for [`CitedSheets::add`]: its Cell and the position
/// in its Formula.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CellAt {
    pub(crate) sheet: usize,
    pub(crate) row: u32,
    pub(crate) column: u16,
    pub(crate) position: u32,
}

impl CitedSheets {
    /// Adds the names that the Formulas of `row` in Sheet `sheet` cite,
    /// given as the column of each Cell and the Sheets it cites, after the
    /// row passed every other check. Nothing changes if the Memory Budget
    /// cannot hold the new names.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the new names do not fit.
    pub(crate) fn add_row<'a>(
        &mut self,
        (sheet, row): (usize, u32),
        cells: impl IntoIterator<Item = (u16, &'a [CitedSheet])>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.add(
            cells.into_iter().flat_map(|(column, cited)| {
                cited.iter().map(move |cited| {
                    let at = CellAt {
                        sheet,
                        row,
                        column,
                        position: cited.position,
                    };
                    (cited.name.as_str(), at)
                })
            }),
            budget,
        )
    }

    /// Adds the names cited by the Cells `cited`, as
    /// [`add_row`](Self::add_row) does.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the new names do not fit.
    fn add<'a>(
        &mut self,
        cited: impl IntoIterator<Item = (&'a str, CellAt)>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut new: Vec<(String, &str, CellAt)> = Vec::new();
        for (name, at) in cited {
            let key = sheet_name_key(name);
            if self.names.index(&key).is_none() && !new.iter().any(|(k, _, _)| *k == key) {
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
        for (key, name, at) in new {
            self.names.insert(
                key,
                Cited {
                    name: name.to_owned(),
                    sheet: at.sheet,
                    row: at.row,
                    column: at.column,
                    position: at.position,
                },
            );
        }
        Ok(())
    }

    /// Checks that every cited name is one of `sheets`, ignoring case.
    ///
    /// # Errors
    ///
    /// [`FormulaErrorReason::MissingSheet`] for the first name cited that no
    /// Sheet has, located at the first Cell that cites it.
    pub(crate) fn check(&self, sheets: &[impl AsRef<str>]) -> Result<()> {
        let existing: Vec<String> = sheets
            .iter()
            .map(|name| sheet_name_key(name.as_ref()))
            .collect();
        for (key, cited) in self.names.iter() {
            if existing.contains(key) {
                continue;
            }
            let mut location = Location::default()
                .with_row(cited.row)
                .with_column(cited.column);
            if let Some(sheet) = sheets.get(cited.sheet) {
                location = location.with_sheet(sheet.as_ref());
            }
            return Err(missing_sheet(&cited.name, cited.position).with_location(location));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    fn at(row: u32) -> CellAt {
        CellAt {
            sheet: 0,
            row,
            column: 2,
            position: 1,
        }
    }

    #[test]
    fn names_are_checked_ignoring_case_in_order_of_citation() {
        let mut budget = crate::memory::budget();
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
        let mut budget = crate::memory::budget();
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
    }

    #[test]
    fn a_full_budget_changes_nothing() {
        let mut budget = crate::memory::budget();
        let free = budget.limit() - budget.used();
        budget.reserve(free - ENTRY_OVERHEAD).unwrap();
        let mut cited = CitedSheets::default();
        let error = cited.add([("Sheet", at(0))], &mut budget).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(cited.check(&[] as &[&str]).is_ok());
    }
}
