//! The merged ranges of the Sheet being written, shared by the writers of
//! xls, xlsx and ods (spec §5.5).

use std::collections::BTreeMap;

use crate::grid::Grid;
use crate::memory::MemoryBudget;
use crate::{CellRange, Error, ErrorKind, Result};

/// Spec §5.5: 12 bytes per merged range in the Memory Budget.
const MERGE_ESTIMATE: usize = 12;
/// Spec §5.5: bytes per column of a merged range in the overlap index.
const MERGE_INDEX_ESTIMATE: usize = 32;
/// Spec §5.5: the slot of every column up to the last merged one.
const SLOT: usize = std::mem::size_of::<BTreeMap<u32, u32>>();

/// Whether two ranges share a Cell.
pub(crate) fn intersects(a: CellRange, b: CellRange) -> bool {
    a.first_row() <= b.last_row()
        && b.first_row() <= a.last_row()
        && a.first_column() <= b.last_column()
        && b.first_column() <= a.last_column()
}

/// Whether the Cell at `row` and `column` is in `range`.
pub(crate) fn holds(range: CellRange, row: u32, column: u16) -> bool {
    (range.first_row()..=range.last_row()).contains(&row)
        && (range.first_column()..=range.last_column()).contains(&column)
}

/// The merged ranges of one Sheet, with a per-column index that keeps the
/// overlap check at O(columns × log n).
#[derive(Debug, Default)]
pub(crate) struct MergedRanges {
    ranges: Vec<CellRange>,
    /// Per column, the row intervals of the merged ranges: first row to
    /// last row. Ranges never overlap, so neither do the intervals of one
    /// column.
    rows: Vec<BTreeMap<u32, u32>>,
}

impl MergedRanges {
    /// Checks `range` against the grid, the other ranges and the rows
    /// already written, up to `last_written` (spec §5.5).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] after a row of the range;
    /// [`ErrorKind::LimitExceeded`] for a range of one Cell, outside the grid
    /// or overlapping one already declared.
    pub(crate) fn check(
        &self,
        range: CellRange,
        last_written: Option<u32>,
        grid: Grid,
    ) -> Result<()> {
        if last_written.is_some_and(|last| range.first_row() <= last) {
            return Err(Error::new(
                ErrorKind::Usage,
                "cells must be merged before writing the first row of the range",
            ));
        }
        if range.last_row() > grid.last_row || range.last_column() > grid.last_column {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("the merged range is outside {}", grid.name),
            ));
        }
        if range.first_row() == range.last_row() && range.first_column() == range.last_column() {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "a merged range needs more than one cell",
            ));
        }
        if self.overlaps(range) {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "the merged range overlaps one already declared",
            ));
        }
        Ok(())
    }

    /// Whether `range` shares a Cell with a merged range.
    pub(crate) fn overlaps(&self, range: CellRange) -> bool {
        // In each column, only the interval starting last at or before the
        // last row of the range can reach it.
        (range.first_column()..=range.last_column()).any(|column| {
            self.rows
                .get(usize::from(column))
                .and_then(|rows| rows.range(..=range.last_row()).next_back())
                .is_some_and(|(_, &last)| last >= range.first_row())
        })
    }

    /// Adds `range`, already checked, counting it in `budget`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    pub(crate) fn add(&mut self, range: CellRange, budget: &mut MemoryBudget) -> Result<()> {
        let columns = usize::from(range.last_column() - range.first_column()) + 1;
        let last = usize::from(range.last_column());
        let slots = (last + 1).saturating_sub(self.rows.len());
        budget.reserve(MERGE_ESTIMATE + columns * MERGE_INDEX_ESTIMATE + slots * SLOT)?;
        if slots > 0 {
            self.rows.resize_with(last + 1, BTreeMap::new);
        }
        for rows in &mut self.rows[usize::from(range.first_column())..=last] {
            rows.insert(range.first_row(), range.last_row());
        }
        self.ranges.push(range);
        Ok(())
    }

    /// The ranges, in the order they were added.
    pub(crate) fn ranges(&self) -> &[CellRange] {
        &self.ranges
    }

    /// Gives the memory of the ranges back to `budget`.
    pub(crate) fn release(self, budget: &mut MemoryBudget) {
        let indexed: usize = self.rows.iter().map(BTreeMap::len).sum();
        budget.release(
            self.ranges.len() * MERGE_ESTIMATE
                + indexed * MERGE_INDEX_ESTIMATE
                + self.rows.len() * SLOT,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::*;

    #[test]
    fn a_range_in_the_last_columns_counts_every_column_slot() {
        let mut budget = crate::memory::budget();
        let mut merges = MergedRanges::default();
        merges
            .add("XFC1:XFD1".parse().unwrap(), &mut budget)
            .unwrap();
        // 12 B for the range, 32 B per covered column, one slot per column up to XFD.
        let slots = 16_384 * size_of::<BTreeMap<u32, u32>>();
        assert_eq!(budget.used(), 12 + 2 * 32 + slots);
        merges.release(&mut budget);
        assert_eq!(budget.used(), 0);
    }
}
