//! The merges that an Editor makes and splits in the tables of an ods (spec
//! §5.5, §9.6). They are in the rows (ODF 1.4 Part 3 §9.1.4, §9.1.5), and a
//! covered Cell comes after the first one: a pass over the table finds them
//! before it is written anew.

use std::io::{Read, Seek};
use std::rc::Rc;

use super::corrupt;
use super::rewrite::{Change, Changes};
use super::sheet::SheetReader;
use super::styles::CellStyles;
use crate::memory::{Charge, MemoryBudget};
use crate::merges::MergedRanges;
use crate::row::RowBuffer;
use crate::xlsx::edit_merges::{MergeEdit, hidden};
use crate::xlsx::rewrite::{Array, Arrays, first_cell};
use crate::{CellRange, Result, Value};

/// The merges of the table of a Sheet, before and after the changes.
pub(super) struct MergePlan {
    /// The new ones, by first row.
    pub(super) new: Rc<[CellRange]>,
    /// Those of the file that go, by first row and column.
    split: Rc<[CellRange]>,
    /// Those that there are after the changes.
    pub(super) all: Vec<CellRange>,
}

impl MergePlan {
    /// What `edit` makes of the table that `reader` is at the start of, of the
    /// Sheet `sheet` at `index` with the `changes` to its Cells; `None` if its
    /// merges stay as they are. What it holds is in `charge`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a new merge that hides a Value or shares
    /// a Cell with an array Formula or another merge, [`ErrorKind::Corrupt`]
    /// for a table that cannot be read or with a merge to split that shares a
    /// Cell with one that stays, and [`ErrorKind::MemoryBudgetExceeded`].
    pub(super) fn read<R: Read + Seek>(
        mut edit: MergeEdit,
        reader: &mut SheetReader<R>,
        (index, sheet): (usize, &str),
        changes: &Changes,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Self>> {
        check_values(&mut edit, reader, (index, sheet), changes, budget)?;
        let (mut split, mut all) = (Vec::new(), Vec::new());
        // Those that stay, to look for a Cell of theirs.
        let mut kept = MergedRanges::default();
        for &range in reader.merges().unwrap_or_default() {
            if edit.keeps(range, sheet)? {
                charge.push(&mut all, range, budget)?;
                kept.add(range, budget)?;
            } else {
                charge.push(&mut split, range, budget)?;
            }
        }
        // Which one the Cell is of cannot be told.
        let shared = split.iter().find(|range| kept.overlaps(**range));
        kept.release(budget);
        if let Some(&range) = shared {
            let why = format!("the merge of {range} shares a Cell with another");
            return Err(corrupt(first_cell(range, sheet), &why));
        }
        let mut new = edit.new_ranges().to_vec();
        if new.is_empty() && split.is_empty() {
            return Ok(None);
        }
        new.sort_unstable_by_key(|range| range.first_row());
        charge.add(budget, 2 * size_of_val(&new[..]))?;
        all.extend(&new);
        Ok(Some(Self {
            new: new.into(),
            split: split.into(),
            all,
        }))
    }
}

/// Reads the rows of `reader` to refuse a new merge of `edit` over a Value or
/// an array Formula, of the table or of the `changes`.
fn check_values<R: Read + Seek>(
    edit: &mut MergeEdit,
    reader: &mut SheetReader<R>,
    (index, sheet): (usize, &str),
    changes: &Changes,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let own = changes.range((index, 0, 0)..(index + 1, 0, 0));
    let own = own.map(|(&(_, row, column), change)| ((row, column), change));
    let mut own = own.peekable();
    // A Style does not tell whether there is a Value.
    let styles = CellStyles::default();
    let mut buffer = RowBuffer::default();
    let (mut arrays, mut held) = (Arrays::default(), Charge::default());
    while reader.next_row(&styles, &mut buffer, budget)? {
        let row = buffer.as_row();
        let index = row.index();
        for (column, cell) in row.cells() {
            let at = (index, column);
            let mut given = false;
            while let Some((to, change)) = own.next_if(|(to, _)| *to <= at) {
                check_change(edit, change, sheet, to, budget)?;
                given = to == at;
            }
            let whole = arrays.at(index, column.into());
            if let Some(range) = cell.array_range() {
                if !given {
                    edit.check_array(range, sheet)?;
                }
                let array = Array {
                    range,
                    replaced: given,
                };
                arrays.insert(array, &mut held, budget)?;
            }
            // A replaced array empties its other Cells.
            let emptied = given || whole.is_some_and(|array| array.replaced);
            if emptied || matches!(cell.value(), Value::Empty) && !cell.has_formula() {
                continue;
            }
            edit.start_row(index, budget)?;
            if let Some(range) = edit.cover(index, column.into()) {
                return Err(hidden(range, sheet, (index, column.into())));
            }
        }
    }
    for (to, change) in own {
        check_change(edit, change, sheet, to, budget)?;
    }
    buffer.release(budget);
    held.clear(budget);
    Ok(())
}

/// Refuses `change`, of the Cell at `row` and `column`, if a new merge of
/// `edit` hides its Value or shares a Cell with its array.
fn check_change(
    edit: &mut MergeEdit,
    change: &Change,
    sheet: &str,
    (row, column): (u32, u16),
    budget: &mut MemoryBudget,
) -> Result<()> {
    if let Some(range) = change.cell.array(row, column) {
        edit.check_array(range, sheet)?;
    }
    if change.cell.is_empty() {
        return Ok(());
    }
    edit.start_row(row, budget)?;
    match edit.cover(row, column.into()) {
        Some(range) => Err(hidden(range, sheet, (row, column.into()))),
        None => Ok(()),
    }
}

/// What a Cell becomes for the changed merges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Cover {
    /// The first of a new merge.
    First(CellRange),
    /// Another one of a new merge.
    Hidden(CellRange),
    /// One that a merge no longer holds.
    Free,
}

/// The changed merges of a table while it is written, row by row.
pub(super) struct TableMerges {
    new: Walk,
    split: Walk,
    /// The first and the last column that they touch.
    pub(super) columns: (u64, u64),
}

/// Ranges by first row, and those met.
struct Walk {
    ranges: Rc<[CellRange]>,
    next: usize,
    met: Arrays,
    /// The row where the last one met starts.
    started: Option<u32>,
}

impl Walk {
    fn new(ranges: &Rc<[CellRange]>) -> Self {
        Self {
            ranges: Rc::clone(ranges),
            next: 0,
            met: Arrays::default(),
            started: None,
        }
    }

    fn peek(&self) -> Option<CellRange> {
        self.ranges.get(self.next).copied()
    }

    fn advance(&mut self, row: u32, charge: &mut Charge, budget: &mut MemoryBudget) -> Result<()> {
        while let Some(range) = self.peek().filter(|range| range.first_row() <= row) {
            if range.last_row() >= row {
                let replaced = false;
                self.met.insert(Array { range, replaced }, charge, budget)?;
                self.started = Some(range.first_row());
            }
            self.next += 1;
        }
        Ok(())
    }

    /// The first row from `from` on that one of them is in.
    fn next_row(&self, from: u32) -> Option<u32> {
        if self.met.end_after(from).is_some() {
            return Some(from);
        }
        self.peek().map(|range| range.first_row().max(from))
    }

    /// The first row after `row`, the current one, where they change.
    fn other_row(&self, row: u32) -> Option<u64> {
        if self.started == Some(row) {
            return Some(u64::from(row) + 1);
        }
        let next = self.peek().map(|range| u64::from(range.first_row()));
        self.met.end_after(row).into_iter().chain(next).min()
    }
}

impl TableMerges {
    pub(super) fn new(plan: &MergePlan) -> Self {
        let ranges = plan.new.iter().chain(plan.split.iter());
        let columns = ranges.fold((u64::MAX, 0), |(first, last), range| {
            (
                first.min(range.first_column().into()),
                last.max(range.last_column().into()),
            )
        });
        Self {
            new: Walk::new(&plan.new),
            split: Walk::new(&plan.split),
            columns,
        }
    }

    /// Whether the merge of `range`, which the table has, stays.
    pub(super) fn keeps(&self, range: CellRange) -> bool {
        let first = |range: &CellRange| (range.first_row(), range.first_column());
        let split = &self.split.ranges;
        split.binary_search_by_key(&first(&range), first).is_err()
    }

    /// Whether one is in a row from `from` on and before `end`.
    pub(super) fn touches(&self, from: u64, end: u64) -> bool {
        let Ok(from) = u32::try_from(from) else {
            return false;
        };
        let next = [&self.new, &self.split].map(|walk| walk.next_row(from));
        next.into_iter().flatten().any(|row| u64::from(row) < end)
    }

    /// The next row, from `from` on, that has a Cell of a new one.
    pub(super) fn next_row(&self, from: u32) -> Option<u32> {
        self.new.next_row(from)
    }

    /// Goes to `row`, after the rows gone to before.
    pub(super) fn advance(
        &mut self,
        row: u32,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.new.advance(row, charge, budget)?;
        self.split.advance(row, charge, budget)
    }

    /// The first row after `row`, the current one, where Cells become
    /// something else.
    pub(super) fn other_row(&self, row: u32) -> Option<u64> {
        let rows = [&self.new, &self.split].map(|walk| walk.other_row(row));
        rows.into_iter().flatten().min()
    }

    /// What the Cell at `row`, the current one, and `column` becomes, and the
    /// first column after it where that changes.
    pub(super) fn run(&mut self, row: u32, column: u16) -> (Option<Cover>, u64) {
        if let Some(Array { range, .. }) = self.new.met.at(row, column.into()) {
            return if (range.first_row(), range.first_column()) == (row, column) {
                (Some(Cover::First(range)), u64::from(column) + 1)
            } else {
                (
                    Some(Cover::Hidden(range)),
                    u64::from(range.last_column()) + 1,
                )
            };
        }
        let (_, new) = self.new.met.run(row, column.into());
        let (split, other) = self.split.met.run(row, column.into());
        (split.then_some(Cover::Free), other.min(new))
    }
}
