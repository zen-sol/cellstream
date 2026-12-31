//! The merges that an Editor makes and splits in a Worksheet part (spec §5.5,
//! §9.6), while the part is written: `<mergeCells>` comes after the rows. What
//! the changes do to the merges of a Sheet is the same in ods.

use std::collections::VecDeque;
use std::io::Write;

use super::package::push_merge_cell;
use super::rewrite::{Array, Arrays, Change, Part, first_cell, location};
use crate::grid::Grid;
use crate::memory::{Charge, MemoryBudget};
use crate::merges::{MergedRanges, intersects};
use crate::moves::Move;
use crate::xml_reader::Element;
use crate::{CellRange, Error, ErrorKind, Result};

/// How an error names a new merge, before its range.
pub(crate) const NEW_MERGE: &str = "the new merge";

/// A range given to merge or, if not `merges`, to unmerge.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MergeChange {
    range: CellRange,
    merges: bool,
}

impl MergeChange {
    /// The merge of `range`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for one Cell or a range past the grid.
    pub(crate) fn merge(range: CellRange, grid: Grid) -> Result<Self> {
        // The others count only in `save`, as the part has some too.
        MergedRanges::default().check(range, None, grid)?;
        Ok(Self {
            range,
            merges: true,
        })
    }

    /// The end of every merge that shares a Cell with `range`.
    pub(crate) fn unmerge(range: CellRange) -> Self {
        Self {
            range,
            merges: false,
        }
    }

    /// Makes `change` to the places of `all`, the changes given to `sheet` so
    /// far, and gives the error of a merge that cannot take it, for `save`.
    /// `loses` says whether one that loses its first Cell loses a Value.
    pub(crate) fn move_all(
        all: &mut Vec<Self>,
        change: Move,
        sheet: &str,
        mut loses: impl FnMut(CellRange) -> bool,
    ) -> Option<Error> {
        // One that splits a merge given before does it now: the deletion may
        // leave no Cell that both have.
        let mut splits = Vec::new();
        all.reverse();
        all.retain(|one| {
            if !one.merges {
                splits.push(one.range);
            }
            !(one.merges && splits.iter().any(|range| intersects(*range, one.range)))
        });
        all.reverse();
        let mut refused = None;
        all.retain_mut(|one| {
            let old = one.range;
            if !one.merges {
                let new = change.range(old, false);
                one.range = new.unwrap_or(old);
                return new.is_some();
            }
            match follow(old, change, sheet) {
                Ok(Followed {
                    range,
                    headless: cut,
                }) => {
                    if cut && loses(old) {
                        refused.get_or_insert_with(|| headless(old, sheet));
                    }
                    one.range = range.unwrap_or(old);
                    range.is_some()
                }
                Err(error) => {
                    refused.get_or_insert(error);
                    true
                }
            }
        });
        refused
    }
}

/// A merge after some rows or columns are inserted or deleted.
pub(super) struct Followed {
    /// `None` if one Cell or none is left.
    pub(super) range: Option<CellRange>,
    /// Its first Cell, which has its Value, is deleted, but not all of it.
    pub(super) headless: bool,
}

/// The merge of `range` in `sheet` after `change`.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for one that is pushed off the end of the grid:
/// as in Excel, also one of whole rows or columns
/// (`generation-log-move-blocks.json`).
pub(super) fn follow(range: CellRange, change: Move, sheet: &str) -> Result<Followed> {
    let (first, last) = change.lines(range);
    if change.falls(last) {
        return Err(change.full().with_location(first_cell(range, sheet)));
    }
    let new = change.range(range, false);
    Ok(Followed {
        range: new.filter(|new| !is_cell(*new)),
        headless: new.is_some() && change.place(first).is_none(),
    })
}

/// Whether `range` is a single Cell.
pub(super) fn is_cell(range: CellRange) -> bool {
    (range.first_row(), range.first_column()) == (range.last_row(), range.last_column())
}

/// The error of the merge of `range`, whose first Cell is deleted, but not
/// all of it.
pub(super) fn headless(range: CellRange, sheet: &str) -> Error {
    let why = format!(
        "the first Cell of the merge of {range}, which has its Value, cannot be deleted without \
         the others: empty the Cell to lose it"
    );
    Error::new(ErrorKind::EditRefused, why).with_location(first_cell(range, sheet))
}

/// What the changes do to the merges of a Worksheet part, or of the table of a
/// Sheet in ods.
pub(crate) struct MergeEdit {
    /// In the order given.
    changes: Vec<MergeChange>,
    /// The new merges, without those split later.
    new: MergedRanges,
    /// Those whose first row is still to come, in order.
    waiting: VecDeque<CellRange>,
    /// Those met that may hold the Cells still to come.
    met: Arrays,
    charge: Charge,
    /// The new ones are in the part.
    written: bool,
    /// The start tag of the `<mergeCells>` being read, until it has a merge:
    /// Excel refuses an empty one (`generation-log-merge-values.json`).
    held: Option<String>,
    /// The name of its end tag, empty outside one.
    name: String,
}

impl MergeEdit {
    /// Plans the `changes` of `sheet`. What it holds stays in `budget` until
    /// the Editor closes.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a merge that shares a Cell with another
    /// new one, and [`ErrorKind::MemoryBudgetExceeded`].
    pub(crate) fn plan(
        changes: Vec<MergeChange>,
        sheet: &str,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut new = MergedRanges::default();
        for &MergeChange { range, merges } in &changes {
            let touched = new.overlaps(range);
            if merges {
                let other = new.ranges().iter().find(|other| intersects(range, **other));
                if let Some(&other) = other.filter(|_| touched) {
                    return Err(overlap(range, other, sheet));
                }
                new.add(range, budget)?;
            } else if touched {
                let old = std::mem::take(&mut new);
                let kept = old.ranges().iter().copied();
                let kept: Vec<_> = kept.filter(|other| !intersects(range, *other)).collect();
                old.release(budget);
                for range in kept {
                    new.add(range, budget)?;
                }
            }
        }
        let mut charge = Charge::default();
        charge.add(budget, size_of_val(new.ranges()))?;
        let mut waiting = new.ranges().to_vec();
        waiting.sort_unstable_by_key(|range| range.first_row());
        Ok(Self {
            changes,
            new,
            waiting: waiting.into(),
            met: Arrays::default(),
            charge,
            written: false,
            held: None,
            name: String::new(),
        })
    }

    /// The new merges, in the order given.
    pub(crate) fn new_ranges(&self) -> &[CellRange] {
        self.new.ranges()
    }

    /// Whether the merge of `range`, which the part has, is still there after
    /// the changes.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a new merge that shares a Cell with it
    /// before one of the changes splits it.
    // shortcut: a scan for each merge of the part; index the changes if Sheets
    // with thousands of both show up.
    pub(crate) fn keeps(&self, range: CellRange, sheet: &str) -> Result<bool> {
        let first = self.changes.iter().find(|c| intersects(c.range, range));
        match first {
            None => Ok(true),
            Some(change) if change.merges => Err(overlap(change.range, range, sheet)),
            Some(_) => Ok(false),
        }
    }

    /// Whether `element`, a `<mergeCell>` of a single Cell, which merges
    /// nothing, stays: Excel refuses one in another merge
    /// (`generation-log-merge-values.json`).
    pub(super) fn keeps_cell(&self, element: &Element<'_>) -> Result<bool> {
        let cell = element.attribute(None, "ref")?;
        let cell = cell.and_then(|cell| cell.trim().parse::<CellRange>().ok());
        Ok(!cell.is_some_and(|cell| self.touches(cell)))
    }

    /// Whether one of the changes shares a Cell with `range`.
    pub(crate) fn touches(&self, range: CellRange) -> bool {
        self.changes.iter().any(|c| intersects(c.range, range))
    }

    /// The new merge that hides the Cell at `row` and `column`, in any order
    /// of the calls.
    // shortcut: a scan for each Cell inside a column with a new merge; index
    // the rows too if Sheets with thousands of merges show up.
    pub(crate) fn hides(&self, row: u32, column: u16) -> Option<CellRange> {
        let cell = CellRange::new(row, column, row, column)?;
        if !self.new.overlaps(cell) {
            return None;
        }
        let range = self.new.ranges().iter().find(|r| intersects(**r, cell))?;
        ((range.first_row(), range.first_column()) != (row, column)).then_some(*range)
    }

    /// Goes to the row `row`.
    pub(crate) fn start_row(&mut self, row: u32, budget: &mut MemoryBudget) -> Result<()> {
        while let Some(range) = self.waiting.front().filter(|r| r.first_row() <= row) {
            if range.last_row() >= row {
                let array = Array {
                    range: *range,
                    replaced: false,
                };
                self.met.insert(array, &mut self.charge, budget)?;
            }
            self.waiting.pop_front();
        }
        Ok(())
    }

    /// The new merge that hides the Cell at `row`, the current one, and
    /// `column`.
    pub(crate) fn cover(&mut self, row: u32, column: u32) -> Option<CellRange> {
        let range = self.met.at(row, column)?.range;
        ((range.first_row(), u32::from(range.first_column())) != (row, column)).then_some(range)
    }

    /// Refuses `change`, of the Cell at `row`, the current one, and `column`,
    /// if a new merge hides its Value or shares a Cell with its array.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`].
    pub(super) fn check(
        &mut self,
        change: &Change,
        sheet: &str,
        (row, column): (u32, u32),
    ) -> Result<()> {
        if change.has_value()
            && let Some(range) = self.cover(row, column)
        {
            return Err(hidden(range, sheet, (row, column)));
        }
        match change.array {
            Some((_, range)) => self.check_array(range, sheet),
            None => Ok(()),
        }
    }

    /// Refuses the new merge that shares a Cell with the array Formula or the
    /// data table over `array`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`].
    pub(crate) fn check_array(&self, array: CellRange, sheet: &str) -> Result<()> {
        if !self.new.overlaps(array) {
            return Ok(());
        }
        let mut new = self.new.ranges().iter();
        let Some(&range) = new.find(|range| intersects(**range, array)) else {
            return Ok(());
        };
        Err(over_array(range, array, sheet))
    }

    /// Goes into `element`, a `<mergeCells>` ([ECMA-376-1] §18.3.1.55), whose
    /// tag waits for a merge. Its `count` is optional, and goes.
    pub(super) fn start(&mut self, element: &Element<'_>) -> Result<()> {
        self.held = Some(element.start_tag(&["count"], &[])?);
        element.name().clone_into(&mut self.name);
        Ok(())
    }

    /// Whether the start tag still waits: what comes before a merge goes.
    pub(super) fn holds_tag(&self) -> bool {
        self.held.is_some()
    }

    /// Writes the start tag that waits, before a child that stays.
    pub(super) fn open<W: Write>(&mut self, out: &mut Part<'_, W>) -> Result<()> {
        match self.held.take() {
            Some(tag) => out.write(tag.as_bytes()),
            None => Ok(()),
        }
    }

    /// Writes the new merges at the end of the `<mergeCells>` being read, and
    /// its end tag if it is not empty.
    pub(super) fn end<W: Write>(&mut self, out: &mut Part<'_, W>) -> Result<()> {
        let name = std::mem::take(&mut self.name);
        if !self.written && !self.new.ranges().is_empty() {
            self.open(out)?;
            self.write_new(out, name.strip_suffix("mergeCells").unwrap_or_default())?;
        }
        if self.held.take().is_none() {
            out.write(format!("</{name}>").as_bytes())?;
        }
        Ok(())
    }

    /// Writes a `<mergeCells>` of prefix `prefix` with the new merges, if no
    /// other has taken them.
    pub(super) fn insert<W: Write>(&mut self, out: &mut Part<'_, W>, prefix: &str) -> Result<()> {
        if self.written || self.new.ranges().is_empty() {
            return Ok(());
        }
        out.write(format!("<{prefix}mergeCells>").as_bytes())?;
        self.write_new(out, prefix)?;
        out.write(format!("</{prefix}mergeCells>").as_bytes())
    }

    fn write_new<W: Write>(&mut self, out: &mut Part<'_, W>, prefix: &str) -> Result<()> {
        self.written = true;
        let mut xml = String::new();
        for &range in self.new.ranges() {
            xml.clear();
            push_merge_cell(&mut xml, prefix, range);
            out.write(xml.as_bytes())?;
        }
        Ok(())
    }
}

/// The error of the new merge of `range`, which shares a Cell with the array
/// Formula or the data table over `array`.
pub(crate) fn over_array(range: CellRange, array: CellRange, sheet: &str) -> Error {
    let why = format!(
        "the new merge of {range} shares a Cell with the array Formula or data table in {array}"
    );
    Error::new(ErrorKind::EditRefused, why).with_location(first_cell(range, sheet))
}

/// The error of the Cell at `row` and `column` of `sheet`, whose Value the new
/// merge of `range` hides.
pub(crate) fn hidden(range: CellRange, sheet: &str, (row, column): (u32, u32)) -> Error {
    let why = format!(
        "the Cell has a Value, which the new merge of {range} would hide: empty the Cell to lose it"
    );
    Error::new(ErrorKind::EditRefused, why).with_location(location(sheet, row, column))
}

/// The error of the new merge of `range`, which shares a Cell with that of
/// `other`.
fn overlap(range: CellRange, other: CellRange, sheet: &str) -> Error {
    let why = format!("the new merge of {range} shares a Cell with the merge of {other}");
    Error::new(ErrorKind::EditRefused, why).with_location(first_cell(range, sheet))
}
