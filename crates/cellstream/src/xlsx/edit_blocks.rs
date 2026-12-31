//! The merges, the array Formulas and the data tables of a Worksheet part once
//! the Editor inserts and deletes rows and columns (spec §9.6): they move
//! whole, so what becomes of each depends on the changes one by one, with what
//! else was given between them.

use std::io::BufRead;

use super::edit_merges::{Followed, follow, headless, is_cell};
use super::edit_names::refused;
use super::package::MAIN_NS;
use super::rewrite::{Content, cell_column, first_cell, row_number};
use crate::memory::{Charge, MemoryBudget};
use crate::merges::intersects;
use crate::moves::{Move, Moves};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::{CellRange, Error, Result};

/// A changed Cell that a deletion took away.
struct Deleted {
    /// How many insertions and deletions came before that one, and where the
    /// Cell was then.
    at: (usize, u32, u32),
    /// How many came before its first change.
    since: usize,
    /// It had a Value or a Formula.
    full: bool,
}

/// What the insertions and the deletions of a Sheet leave no trace of in the
/// other changes, in the order given.
#[derive(Default)]
pub(super) struct Past {
    /// The ranges given to unmerge, each with how many insertions and deletions
    /// came before it.
    splits: Vec<(usize, CellRange)>,
    splits_charge: Charge,
    deleted: Vec<Deleted>,
    deleted_charge: Charge,
}

impl Past {
    /// Takes `range`, given to unmerge after `known` insertions and deletions.
    pub(super) fn split(
        &mut self,
        range: CellRange,
        known: usize,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.splits_charge
            .push(&mut self.splits, (known, range), budget)
    }

    /// Makes room for `more` Cells to [`delete`](Self::delete).
    pub(super) fn reserve(&mut self, more: usize, budget: &mut MemoryBudget) -> Result<()> {
        self.deleted_charge.reserve(&mut self.deleted, more, budget)
    }

    /// Takes the changed Cell `at`, as in [`Deleted`], after those before it.
    pub(super) fn delete(&mut self, at: (usize, u32, u32), since: usize, full: bool) {
        self.deleted.push(Deleted { at, since, full });
    }

    fn deleted(&self, index: usize, (row, column): (u32, u32)) -> Option<&Deleted> {
        let at = (index, row, column);
        let found = self.deleted.binary_search_by_key(&at, |deleted| deleted.at);
        self.deleted.get(found.ok()?)
    }

    pub(super) fn release(mut self, budget: &mut MemoryBudget) {
        self.splits_charge.clear(budget);
        self.deleted_charge.clear(budget);
    }
}

/// What a range of Cells that moves whole is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Block {
    Dynamic,
    Classic,
    /// Its row above and its column to the left have its inputs and Formulas.
    DataTable,
}

impl Block {
    /// The Cells between which nothing is inserted or deleted.
    fn whole(self, range: CellRange) -> CellRange {
        let (row, column) = (range.first_row(), range.first_column());
        let whole = CellRange::new(
            row.saturating_sub(1),
            column.saturating_sub(1),
            range.last_row(),
            range.last_column(),
        );
        whole.filter(|_| self == Self::DataTable).unwrap_or(range)
    }

    /// Whether `change` cannot be made with that of `range`: as in Excel, it
    /// takes all of it or nothing (`generation-log-move-blocks.json`).
    pub(super) fn is_divided(self, range: CellRange, change: Move) -> bool {
        self != Self::Dynamic
            && change.range(range, false).is_some()
            && change.divides(self.whole(range))
    }

    /// The error of the one over `range` of `sheet` that is divided.
    pub(super) fn divided(self, range: CellRange, sheet: &str) -> Error {
        let what = match self {
            Self::DataTable => "data table",
            Self::Dynamic | Self::Classic => "array Formula",
        };
        let why = format!(
            "rows and columns cannot be inserted or deleted inside the {what} in {range}: delete \
             it whole, or change its first Cell before"
        );
        refused(&why).with_location(first_cell(range, sheet))
    }
}

/// A merge that lost its first Cell, still to look at in the file: the Cell,
/// and the range of the merge then.
pub(super) type Head = ((u32, u32), CellRange);

/// The blocks of the Sheet `sheet`, and how its Cells moved.
pub(super) struct Blocks<'a> {
    pub(super) sheet: &'a str,
    /// Its number among the `moves`.
    pub(super) number: usize,
    pub(super) moves: &'a Moves,
    pub(super) past: &'a Past,
    /// How many insertions and deletions came before the first change of the
    /// Cell that is now at a row and a column, if it has any.
    pub(super) changed: &'a dyn Fn(u32, u32) -> Option<usize>,
    pub(super) heads: Vec<Head>,
}

impl Blocks<'_> {
    /// Where the merge of `range` in the file is, `None` if it is no more.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`](crate::ErrorKind) for one that is pushed off
    /// the end of the grid, or whose Value, given before, goes without the
    /// rest; one whose Value may be in the file is added to `heads`.
    // shortcut: every change for each merge; join them if Sheets with
    // thousands of both show up.
    pub(super) fn merge(
        &mut self,
        mut range: CellRange,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<CellRange>> {
        if is_cell(range) {
            return Ok(self.moves.range(range, self.number));
        }
        let mut known = 0;
        for (index, change) in self.moves.of(self.number) {
            let mut splits = self.past.splits.iter();
            if splits.any(|(at, split)| (known..=index).contains(at) && intersects(*split, range)) {
                return Ok(None);
            }
            known = index + 1;
            let new = follow(range, change, self.sheet)?;
            if let Followed { headless: true, .. } = new {
                let first = (range.first_row(), range.first_column().into());
                match self.past.deleted(index, first) {
                    Some(first) if first.full => return Err(headless(range, self.sheet)),
                    Some(_) => {}
                    None => {
                        let old = self.moves.old_cell(first, (index, self.number));
                        if let Some(old) = old {
                            charge.add(budget, 2 * size_of::<Head>())?;
                            self.heads.push((old, range));
                        }
                    }
                }
            }
            let Some(new) = new.range else {
                return Ok(None);
            };
            range = new;
        }
        Ok(Some(range))
    }

    /// Where the `block` over `range` of the file, whose Formula is in the Cell
    /// `cell`, is; `None` if the Formula went. As in Excel, a dynamic array
    /// widens and shrinks until it is calculated.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`](crate::ErrorKind) for one that is divided or
    /// pushed off the end of the grid, unless a change replaced it before.
    pub(super) fn block(
        &self,
        mut cell: (u32, u32),
        mut range: CellRange,
        block: Block,
    ) -> Result<Option<CellRange>> {
        let mut refused = None;
        let mut gone = None;
        for (index, change) in self.moves.of(self.number) {
            if refused.is_none() {
                let at = first_cell(range, self.sheet);
                if change.falls(change.lines(range).1) {
                    refused = Some((index, change.full().with_location(at)));
                } else if block.is_divided(range, change) {
                    refused = Some((index, block.divided(range, self.sheet)));
                }
            }
            let Some(new) = change.cell(cell).zip(change.range(range, false)) else {
                gone = Some(self.past.deleted(index, cell).map(|deleted| deleted.since));
                break;
            };
            (cell, range) = new;
        }
        let since = gone.unwrap_or_else(|| (self.changed)(cell.0, cell.1));
        match refused {
            Some((index, error)) if since.is_none_or(|since| since > index) => Err(error),
            _ => Ok(gone.is_none().then_some(range)),
        }
    }
}

/// Refuses the first of `heads` whose Cell has a Value in the Worksheet part
/// `name` read by `xml`, of the Sheet `sheet`.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`](crate::ErrorKind), and those of reading.
pub(super) fn check_heads<B: BufRead>(
    mut xml: XmlReader<B>,
    mut heads: Vec<Head>,
    (name, sheet): (&str, &str),
    budget: &mut MemoryBudget,
) -> Result<()> {
    heads.sort_unstable_by_key(|(cell, _)| *cell);
    let (mut depth, mut last_row, mut last_column) = (0_usize, None, None);
    let mut in_data = false;
    // The merge of the Cell being read.
    let mut reading = None::<(CellRange, Content)>;
    loop {
        let full = match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    2 => in_data = element.is(MAIN_NS, "sheetData"),
                    3 if in_data && element.is(MAIN_NS, "row") => {
                        (last_row, last_column) =
                            (Some(row_number(&element, last_row, name)?), None);
                    }
                    4 if in_data && element.is(MAIN_NS, "c") => {
                        let row = last_row.unwrap_or(0);
                        let column = cell_column(&element, row, last_column, name)?;
                        last_column = Some(column);
                        let found = heads.binary_search_by_key(&(row, column), |(cell, _)| *cell);
                        if let Some((_, range)) = found.ok().and_then(|at| heads.get(at)) {
                            reading = Some((*range, Content::of(&element)?));
                        }
                    }
                    _ => {}
                }
                let reading = reading.as_mut().filter(|_| depth > 4);
                reading.is_some_and(|(_, content)| content.start(&element, depth == 5))
            }
            XmlEvent::Text(piece) => {
                let reading = reading.as_ref();
                reading.is_some_and(|(_, content)| content.text(&piece))
            }
            XmlEvent::End => {
                if depth == 4 {
                    reading = None;
                } else if let Some((_, content)) = &mut reading {
                    content.end();
                }
                depth = depth.saturating_sub(1);
                false
            }
            XmlEvent::Other => false,
            XmlEvent::Eof => break,
        };
        if full && let Some((range, _)) = reading {
            return Err(headless(range, sheet));
        }
    }
    xml.release(budget);
    Ok(())
}
