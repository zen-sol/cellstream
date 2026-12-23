//! The ranges of the array Formulas of the Sheet being written, shared by the
//! writers of xls, xlsx and ods (spec §5.2): no second Formula, no other
//! array and no merged range share a Cell with one.

use crate::grid::Grid;
use crate::memory::{Charge, MemoryBudget};
use crate::merges::{MergedRanges, intersects};
use crate::{CellInput, CellRange, Error, ErrorKind, Result};

/// The array ranges that a row or a merged range can still reach.
// shortcut: a linear scan; the ranges open on a row do not overlap, so
// index them by column if Sheets with thousands of them show up.
#[derive(Debug, Default)]
pub(crate) struct ArrayRanges {
    ranges: Vec<CellRange>,
    /// Those of the rows accepted; the others are of the row being checked.
    committed: usize,
    charge: Charge,
}

impl ArrayRanges {
    /// Before the Cells of a row: drops the ranges of a refused row, and
    /// those that end at `last_written` or before.
    pub(crate) fn start_row(&mut self, last_written: Option<u32>) {
        self.ranges.truncate(self.committed);
        self.ranges
            .retain(|range| last_written.is_none_or(|last| range.last_row() > last));
        self.committed = self.ranges.len();
    }

    /// Checks the Cell at `row` and `column` against `grid` and the ranges,
    /// and takes the range of its array Formula, if it has one.
    ///
    /// # Errors
    ///
    /// Those of [`CellInput::check_array`]; [`ErrorKind::InvalidValue`] for
    /// a Formula in the range of an array, or an array whose range shares a
    /// Cell with one or with a merged range;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the range does not fit.
    pub(crate) fn take(
        &mut self,
        (row, column): (u32, u16),
        input: &CellInput<'_>,
        grid: Grid,
        merges: &MergedRanges,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        input.check_array(row, column, grid)?;
        if input.formula.is_some() && self.at(row, column).is_some() {
            return Err(invalid("a Formula in the range of an array Formula"));
        }
        if input.array_kind.is_none() {
            return Ok(());
        }
        // Without a range the array is the Cell alone (spec §5.2).
        let cell = CellRange::new(row, column, row, column);
        let Some(range) = input.array_range.or(cell) else {
            return Ok(());
        };
        if self.ranges.iter().any(|&other| intersects(range, other)) {
            return Err(invalid("two array Formulas share a Cell"));
        }
        if merges.overlaps(range) {
            return Err(invalid("an array Formula and a merged range share a Cell"));
        }
        self.charge.push(&mut self.ranges, range, budget)
    }

    /// Keeps the ranges of the row being checked.
    pub(crate) fn commit(&mut self) {
        self.committed = self.ranges.len();
    }

    /// Checks a merged range against the arrays of the rows accepted.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] if it shares a Cell with one.
    pub(crate) fn check_merge(&self, merged: CellRange) -> Result<()> {
        if self.ranges().iter().any(|&range| intersects(merged, range)) {
            return Err(invalid("an array Formula and a merged range share a Cell"));
        }
        Ok(())
    }

    /// The first Cell of the array whose range holds the Cell at `row` and
    /// `column`, if any.
    pub(crate) fn at(&self, row: u32, column: u16) -> Option<(u32, u16)> {
        self.ranges
            .iter()
            .find(|range| {
                (range.first_row()..=range.last_row()).contains(&row)
                    && (range.first_column()..=range.last_column()).contains(&column)
            })
            .map(|range| (range.first_row(), range.first_column()))
    }

    /// The ranges of the rows accepted.
    pub(crate) fn ranges(&self) -> &[CellRange] {
        self.ranges.get(..self.committed).unwrap_or_default()
    }

    /// Gives the memory of the ranges back to `budget`.
    pub(crate) fn release(&mut self, budget: &mut MemoryBudget) {
        self.ranges = Vec::new();
        self.committed = 0;
        self.charge.clear(budget);
    }
}

fn invalid(message: &'static str) -> Error {
    Error::new(ErrorKind::InvalidValue, message)
}
