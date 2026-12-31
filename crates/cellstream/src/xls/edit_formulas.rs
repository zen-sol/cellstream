//! The Formulas of an edited xls (spec §9.6): the new ones of the changed
//! Cells, and what a change does to the shared and array Formulas, to the data
//! tables, the merges and the pivot tables of the file.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use super::cell::{CachedResult, FormulaCell, array_record, formula_records, ptg_exp};
use super::edit_cells::{Cells, Written};
use super::edit_removed::{Cites, GoneSheets};
use super::editor::CHANGE_ESTIMATE;
use super::formula::{Compiled, FormulaContext, Holder, PTG_EXP, PTG_TBL, compile, unshare};
use super::links::{Links, extern_sheet, sup_book};
use super::record::{MAX_DATA, Record, kind};
use super::records::broken;
use super::sheet::MAX_COLUMN;
use crate::error::fit;
use crate::le::u16_at;
use crate::memory::{Charge, MemoryBudget};
use crate::merges::{holds, intersects};
use crate::sheet_name::same_caseless;
use crate::xlsx::edit_merges::{MergeEdit, NEW_MERGE};
use crate::xlsx::edit_strings::Text;
use crate::xlsx::pivot::Pivot;
use crate::xlsx::rewrite::{
    NEW_ARRAY, check_covered, check_merged, first_cell, in_new_array, overlap, reference,
};
use crate::{CellRange, Error, ErrorKind, Location, Result, SheetInfo};

/// [MS-XLS] 2.4.127 Formula: its flags, with `fShrFmla`, its `cce` and where
/// its `rgce` starts.
const FLAGS: usize = 14;
const SHARED: u8 = 0x08;
const CCE: usize = 20;
const RGCE: usize = 22;

/// The bytes of a `ShrFmla` ([MS-XLS] 2.4.260) before its `cce`.
const SHARED_CCE: usize = 8;

/// Estimated bytes of what is kept of a master.
const MASTER_ESTIMATE: usize = 64;

/// The masters that a change takes away, by their Cell.
pub(super) type Masters = BTreeMap<(u16, u16), Gone>;

/// What goes with the master of a shared or array Formula, or of a data table,
/// when its Cell changes.
pub(super) enum Gone {
    /// The array or the table goes whole: its other Cells are emptied.
    Array,
    /// The other Cells of the group take each its own Formula: the `rgce` of
    /// the group, then its `RgbExtra` from `cce` on.
    Shared { ptgs: Vec<u8>, cce: usize },
}

/// The master that the Formula record `data` points to: its `rgce` is a lone
/// [MS-XLS] 2.5.198.58 `PtgExp` or 2.5.198.92 `PtgTbl`.
pub(super) fn master_of(data: &[u8]) -> Option<(u16, u16)> {
    let ptgs = data.get(CCE..RGCE + 5)?;
    let &[5, 0, ptg, r0, r1, c0, c1] = ptgs else {
        return None;
    };
    matches!(ptg & 0x7F, PTG_EXP | PTG_TBL)
        .then(|| (u16::from_le_bytes([r0, r1]), u16::from_le_bytes([c0, c1])))
}

/// Gives the Formula record `data` of the Cell at `at` its own copy of the
/// shared Formula of `ptgs`; `None` if its Ptg cannot be read or it does not
/// fit a record.
pub(super) fn expand(data: &mut Vec<u8>, at: (u16, u16), ptgs: &[u8], cce: usize) -> Option<()> {
    let (rgce, extra) = ptgs.split_at_checked(cce)?;
    let rgce = unshare(rgce, at)?;
    data.truncate(CCE);
    *data.get_mut(FLAGS)? &= !SHARED;
    data.extend(u16::try_from(rgce.len()).ok()?.to_le_bytes());
    data.extend(rgce);
    data.extend(extra);
    (data.len() <= MAX_DATA).then_some(())
}

/// What the records of a changed Sheet say that its changes have to follow
/// (spec §9.6), read from the whole Sheet, as some are not in order.
pub(super) struct Rules<'a> {
    /// The name of the Sheet, for errors.
    sheet: &'a str,
    /// The changed Cells, by row and column, those in a new array too.
    changed: Vec<(u32, u32)>,
    /// The ranges of the new array Formulas, which share no Cell.
    new: Vec<CellRange>,
    /// The Formula whose master the next record can be.
    formula: Option<(u16, u16)>,
    /// The changed master of the `ShrFmla` just read.
    shared: Option<(u16, u16)>,
    /// The range of each array Formula and data table, by its master.
    arrays: BTreeMap<(u16, u16), CellRange>,
    /// The masters whose Cell changes.
    gone: BTreeMap<(u16, u16), Gone>,
    /// The changed Cells that point to another master.
    others: Vec<((u16, u16), (u16, u16))>,
    pivots: Vec<Pivot>,
    /// The merges and the tables, kept if rows are added.
    below: Option<(Vec<CellRange>, Vec<CellRange>)>,
    /// The merges that the Editor makes and splits.
    merges: Option<&'a MergeEdit>,
}

/// What of a Sheet the added rows may meet.
#[derive(Default)]
pub(super) struct Below {
    pub(super) merges: Vec<CellRange>,
    tables: Vec<CellRange>,
    pub(super) pivots: Vec<Pivot>,
    /// The last row of an array Formula or data table that stays.
    pub(super) arrays_end: Option<u32>,
}

impl Below {
    /// Checks the added `cells` and the new `arrays` among them, of `sheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Cell that a merge covers or of a pivot
    /// table, and for an array Formula in a merge or a table.
    pub(super) fn check(
        &self,
        cells: &[(u32, u32)],
        arrays: &[CellRange],
        sheet: &str,
    ) -> Result<()> {
        for &merge in &self.merges {
            check_covered(cells, merge, sheet)?;
            check_merged(arrays, merge, sheet)?;
        }
        for &(row, column) in cells {
            Pivot::check(&self.pivots, sheet, row, fit(column, "col")?)?;
        }
        for &table in &self.tables {
            check_table(arrays, table, sheet, NEW_ARRAY)?;
        }
        Ok(())
    }
}

/// Checks that none of `new`, each a `what`, shares a Cell with `table`.
fn check_table(new: &[CellRange], table: CellRange, sheet: &str, what: &str) -> Result<()> {
    let Some(&new) = new.iter().find(|new| intersects(**new, table)) else {
        return Ok(());
    };
    let why =
        format!("{what} in {new} shares a Cell with the table in {table}, which cannot hold one");
    let at = first_cell(new, sheet);
    Err(Error::new(ErrorKind::EditRefused, why).with_location(at))
}

impl<'a> Rules<'a> {
    pub(super) fn new(
        sheet: &'a str,
        changed: impl Iterator<Item = (u16, u16)>,
        new: Vec<CellRange>,
        appending: bool,
        merges: Option<&'a MergeEdit>,
    ) -> Self {
        Self {
            merges,
            below: appending.then(Default::default),
            sheet,
            changed: changed.map(|(r, c)| (r.into(), c.into())).collect(),
            new,
            formula: None,
            shared: None,
            arrays: BTreeMap::new(),
            gone: BTreeMap::new(),
            others: Vec::new(),
            pivots: Vec::new(),
        }
    }

    fn changes(&self, (row, column): (u16, u16)) -> bool {
        self.changed
            .binary_search(&(row.into(), column.into()))
            .is_ok()
    }

    /// Takes a record of the Sheet, not of a substream inside it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a changed Cell that a merge covers, or a
    /// new array Formula that shares a Cell with one or with a table;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the masters do not fit.
    pub(super) fn read(
        &mut self,
        record: u16,
        data: &[u8],
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let formula = self.formula.take();
        self.shared = None;
        let word = |at: usize| u16_at(data, at);
        match record {
            kind::FORMULA if data.len() >= RGCE => {
                let at = (word(0), word(2));
                self.formula = Some(at);
                if let Some(master) = master_of(data)
                    && master != at
                    && self.changes(at)
                {
                    charge.push(&mut self.others, (at, master), budget)?;
                }
            }
            kind::SHR_FMLA if data.len() >= SHARED_CCE + 2 => {
                if let Some(master) = formula.filter(|&master| self.changes(master)) {
                    let ptgs = data[SHARED_CCE + 2..].to_vec();
                    charge.add(budget, MASTER_ESTIMATE + ptgs.len())?;
                    let cce = usize::from(word(SHARED_CCE));
                    self.gone.insert(master, Gone::Shared { ptgs, cce });
                    self.shared = Some(master);
                }
            }
            // [MS-XLS] 2.4.4 `Array` and 2.4.319 `Table`: a `Ref` first.
            kind::ARRAY | kind::TABLE if data.len() >= 6 => {
                let range = CellRange::new(
                    word(0).into(),
                    data[4].into(),
                    word(2).into(),
                    data[5].into(),
                );
                if let (Some(master), Some(range)) = (formula, range) {
                    charge.add(budget, MASTER_ESTIMATE)?;
                    self.arrays.insert(master, range);
                }
            }
            kind::MERGE_CELLS if data.len() >= 2 => {
                let (ranges, _) = data[2..].as_chunks::<8>();
                for range in ranges {
                    let Some(range) = merged_range(*range) else {
                        continue;
                    };
                    if let Some(merges) = self.merges {
                        if range.last_column() > MAX_COLUMN {
                            return Err(broken("a merged range is past the grid"));
                        }
                        // One that is split no longer counts.
                        if is_merge(range) && !merges.keeps(range, self.sheet)? {
                            continue;
                        }
                    }
                    if is_merge(range) {
                        check_merged(&self.new, range, self.sheet)?;
                        check_covered(&self.changed, range, self.sheet)?;
                        if let Some((merges, _)) = &mut self.below {
                            charge.push(merges, range, budget)?;
                        }
                    }
                }
            }
            // [MS-XLS] 2.4.114 Feature11 and 2.4.115 Feature12: the Cells of a
            // table, the `ref8` of the FrtRefHeaderU.
            kind::FEATURE11 | kind::FEATURE12 if data.len() >= 12 => {
                let table = CellRange::new(word(4).into(), word(8), word(6).into(), word(10));
                if let Some(table) = table {
                    check_table(&self.new, table, self.sheet, NEW_ARRAY)?;
                    let new = self.merges.map_or(&[][..], MergeEdit::new_ranges);
                    check_table(new, table, self.sheet, NEW_MERGE)?;
                    if let Some((_, tables)) = &mut self.below {
                        charge.push(tables, table, budget)?;
                    }
                }
            }
            // [MS-XLS] 2.4.313 SxView: the body of a pivot table, a Ref8U.
            kind::SX_VIEW if data.len() >= 8 => {
                let body = CellRange::new(word(0).into(), word(4), word(2).into(), word(6));
                if let Some(body) = body {
                    charge.push(&mut self.pivots, Pivot::new(body), budget)?;
                }
            }
            // 2.4.282 SXEx: `crwPage` and `ccolPage`, the rows and the columns
            // of the page area (2.2.5.4.10.1.3), where each filter takes two
            // Cells and a column parts those side by side.
            kind::SX_EX if data.len() >= 14 => {
                if let Some(pivot) = self.pivots.last_mut() {
                    pivot.set_filters(word(10).into(), (u32::from(word(12)) + 1) / 3);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Takes a `Continue` of the `ShrFmla` read last.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    pub(super) fn go_on(
        &mut self,
        data: &[u8],
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let shared = self.shared.and_then(|master| self.gone.get_mut(&master));
        if let Some(Gone::Shared { ptgs, .. }) = shared {
            charge.add(budget, data.len())?;
            ptgs.extend_from_slice(data);
        }
        Ok(())
    }

    /// Whether the Formula record `data` is of an array Formula or data table
    /// that a change of its first Cell replaces.
    pub(super) fn replaced(&self, data: &[u8]) -> bool {
        master_of(data)
            .is_some_and(|master| self.arrays.contains_key(&master) && self.changes(master))
    }

    /// The masters that go and what the added rows may meet, once the whole
    /// Sheet is read.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a changed Cell of a pivot table, or of
    /// an array Formula or data table whose first Cell stays, and for a new
    /// array Formula over a pivot table or a part of another array.
    pub(super) fn end(mut self) -> Result<(Masters, Below)> {
        for &range in &self.new {
            Pivot::check_over(&self.pivots, self.sheet, range, NEW_ARRAY)?;
            if let Some(merges) = self.merges {
                merges.check_array(range, self.sheet)?;
            }
        }
        if let Some(merges) = self.merges {
            for &range in merges.new_ranges() {
                Pivot::check_over(&self.pivots, self.sheet, range, NEW_MERGE)?;
            }
            // One that a change of its first Cell replaces does not count.
            for (&master, &range) in &self.arrays {
                if !self.changes(master) {
                    merges.check_array(range, self.sheet)?;
                }
            }
        }
        for (&master, &range) in &self.arrays {
            self.check_taken(master, range)?;
        }
        for &(row, column) in &self.changed {
            Pivot::check(&self.pivots, self.sheet, row, column)?;
        }
        for &((row, column), master) in &self.others {
            let Some(range) = self.arrays.get(&master).filter(|_| !self.changes(master)) else {
                continue;
            };
            let why = format!(
                "the Cell is of the array Formula or data table in {range}: change {}, which \
                 replaces it whole",
                reference(master.0.into(), master.1.into())
            );
            let at = Location::default()
                .with_sheet(self.sheet)
                .with_row(row.into())
                .with_column(column);
            return Err(Error::new(ErrorKind::EditRefused, why).with_location(at));
        }
        let arrays = std::mem::take(&mut self.arrays);
        let mut arrays_end = None;
        for (master, range) in arrays {
            if self.changes(master) {
                self.gone.insert(master, Gone::Array);
            } else {
                arrays_end = arrays_end.max(Some(range.last_row()));
            }
        }
        let (merges, tables) = self.below.unwrap_or_default();
        let below = Below {
            merges,
            tables,
            pivots: self.pivots,
            arrays_end,
        };
        Ok((self.gone, below))
    }

    /// Checks that the new arrays take the array or data table of `master` in
    /// `range`, one of the file, whole or not at all, unless its first Cell is
    /// changed by itself.
    // shortcut: a scan for each array of the file; index the new ones if Sheets
    // with thousands of both show up.
    fn check_taken(&self, master: (u16, u16), range: CellRange) -> Result<()> {
        let (row, column) = (u32::from(master.0), master.1);
        let taker = self.new.iter().find(|new| holds(**new, row, column));
        let part = match taker {
            Some(new) if (new.first_row(), new.first_column()) == (row, column) => None,
            Some(new) => Some(new).filter(|new| {
                range.last_row() > new.last_row() || range.last_column() > new.last_column()
            }),
            None if self.changes(master) => None,
            None => self.new.iter().find(|new| intersects(**new, range)),
        };
        part.map_or(Ok(()), |&new| Err(overlap(new, range, self.sheet)))
    }
}

/// The range of a [MS-XLS] 2.5.208 `Ref8` of a `MergeCells`, backward or not,
/// as the Reader reads it (spec §9.2).
pub(super) fn merged_range(data: [u8; 8]) -> Option<CellRange> {
    let [a, b, c, d] = [0, 2, 4, 6].map(|at| u16_at(&data, at));
    CellRange::new(a.min(b).into(), c.min(d), a.max(b).into(), c.max(d))
}

/// Whether `range` merges anything: one of a single Cell does not.
pub(super) fn is_merge(range: CellRange) -> bool {
    (range.first_row(), range.first_column()) != (range.last_row(), range.last_column())
}

/// Adds to `cells`, those changed in `sheet`, the other Cells of the ranges of
/// their new array Formulas, as each has a Formula of its own ([MS-XLS] 2.4.4),
/// and returns the ranges.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for a range with another changed Cell or with one
/// of another new array; [`ErrorKind::MemoryBudgetExceeded`] if they do not fit.
// shortcut: the Cells of a range are all held in memory; make them while the
// Sheet is written if ranges of hundreds of thousands of Cells show up.
pub(super) fn fill_arrays(
    cells: &mut Cells,
    sheet: &str,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<CellRange>> {
    let mut ranges = Vec::new();
    for value in cells.values() {
        if let Written::Formula(formula) = value
            && let Some(range) = formula.array
        {
            charge.push(&mut ranges, range, budget)?;
        }
    }
    for &range in &ranges {
        let first = (fit(range.first_row(), "rw")?, range.first_column());
        for row in first.0..=fit(range.last_row(), "rw")? {
            for column in first.1..=range.last_column() {
                if (row, column) == first {
                    continue;
                }
                match cells.entry((row, column)) {
                    Entry::Vacant(cell) => {
                        charge.add(budget, CHANGE_ESTIMATE)?;
                        cell.insert(Written::InArray(first.0, first.1));
                    }
                    Entry::Occupied(cell) => {
                        let &Written::InArray(top, left) = cell.get() else {
                            return Err(in_new_array(range, sheet, row.into(), column.into()));
                        };
                        let at = (u32::from(top), left);
                        let mut others = ranges.iter();
                        let other = others.find(|r| (r.first_row(), r.first_column()) == at);
                        return Err(overlap(range, *other.unwrap_or(&range), sheet));
                    }
                }
            }
        }
    }
    Ok(ranges)
}

/// The records of the Cell at `row` and `column`, in the new array Formula
/// whose first Cell is `first`: no result, as in the Writer (spec §9.2).
///
/// # Errors
///
/// Those of [`formula_records`].
pub(super) fn in_array_records(
    (row, column): (u16, u16),
    xf: u16,
    fill: bool,
    first: (u16, u16),
) -> Result<Vec<Record>> {
    formula_records(FormulaCell {
        row,
        column,
        xf,
        result: CachedResult::Empty,
        rgce: &ptg_exp(first.0, first.1),
        extra: &[],
        units: &[],
        fill,
        always_calc: false,
    })
}

/// The links that the new Formulas of a Workbook of `context` take.
pub(super) fn links_of(context: &FormulaContext) -> Links {
    let (names, table) = context.links();
    let sheets = (0..table.xti_count()).filter_map(|ixti| {
        let (first, last) = table.own_sheets(ixti)?;
        Some((ixti, names.get(first)?.as_str(), names.get(last)?.as_str()))
    });
    Links::of_file(table.xti_count(), sheets)
}

/// The `ExternSheet` of the file with the new `XTI` of `links` and without the
/// `gone` Sheets, after a `SupBook` of the Workbook itself if the new ones find
/// none ([MS-XLS] 2.4.271, 2.4.106); nothing if it does not change.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`](crate::ErrorKind) for more Sheets or
/// `SupBook` records than their field holds.
pub(super) fn link_records(
    links: Option<&Links>,
    gone: &GoneSheets,
    context: &FormulaContext,
) -> Result<Vec<Record>> {
    let (names, table) = context.links();
    if !links.is_some_and(Links::adds) && (gone.is_empty() || table.xti_count() == 0) {
        return Ok(Vec::new());
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (books, own) = table.books();
    let mut records = Vec::new();
    let new = links.filter(|links| links.adds());
    if own.is_none() && new.is_some() {
        records.push(sup_book(names.len() - gone.among(names.len()))?);
    }
    let mut data = vec![0; 2];
    data.extend(table.xti_bytes(gone));
    if let Some(links) = new {
        let book = fit(own.unwrap_or(books), "iSupBook")?;
        links.entries(&names, gone, book, &mut data);
    }
    let count: u16 = fit((data.len() - 2) / 6, "cXTI")?;
    data[..2].copy_from_slice(&count.to_le_bytes());
    records.extend(extern_sheet(&data));
    Ok(records)
}

/// A new Formula with its Cached Result, the Value given with it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct NewFormula {
    compiled: Compiled,
    result: Written,
    /// The range of an array Formula.
    array: Option<CellRange>,
}

impl NewFormula {
    /// Compiles `text`, a Formula of a Workbook of `sheets`, with `result` as
    /// its Cached Result; an array Formula over `array`, if given.
    ///
    /// # Errors
    ///
    /// Those of [`compile`], and [`ErrorKind::InvalidValue`](crate::ErrorKind)
    /// for a Sheet cited that the Workbook does not have.
    pub(super) fn new(
        text: &str,
        (result, array): (Written, Option<CellRange>),
        sheets: &[SheetInfo],
        links: &mut Links,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let holder = array.map_or(Holder::Cell, |_| Holder::Array);
        let known = links.len();
        let has = |name: &str| sheets.iter().any(|s| same_caseless(s.name(), name));
        let compiled = compile(text, links, budget, holder).and_then(|compiled| {
            let missing = compiled.sheets.iter().find(|cited| !has(&cited.name));
            missing.map_or(Ok(()), |missing| Err(missing.missing()))?;
            Ok(compiled)
        });
        // A Sheet that is not there must not be cited once another one takes
        // its name.
        if compiled.is_err() {
            links.truncate(known, budget);
        }
        Ok(Self {
            compiled: compiled?,
            result,
            array,
        })
    }

    /// Whether it cites a removed Sheet, as `cites` knows them.
    pub(super) fn cites_gone(&self, cites: &Cites) -> bool {
        cites.has_gone(&self.compiled.rgce)
    }

    /// The heap bytes it holds, for the Memory Budget.
    pub(super) fn bytes(&self) -> usize {
        let result = match &self.result {
            Written::Text(text) => text.bytes(),
            _ => 0,
        };
        size_of::<Self>() + self.compiled.bytes() + result
    }

    /// The built-in Number Format of a date as the Cached Result.
    pub(super) fn date_format(&self) -> Option<u16> {
        self.result.date_format()
    }

    /// The records of the Cell at `row` and `column` with the XF `xf`, whose
    /// alignment fills it if `fill`.
    ///
    /// # Errors
    ///
    /// Those of [`formula_records`] and [`array_record`].
    pub(super) fn records(
        &self,
        (row, column): (u16, u16),
        xf: u16,
        fill: bool,
    ) -> Result<Vec<Record>> {
        let result = match &self.result {
            Written::Text(Text::Plain(text)) => CachedResult::String(text),
            Written::Text(Text::Rich(rich)) => CachedResult::String(rich.text()),
            &(Written::Number(number) | Written::Date(number, _)) => CachedResult::Number(number),
            &Written::Bool(value) => CachedResult::Bool(value),
            &Written::Error(code) => CachedResult::Error(code),
            Written::Empty | Written::Label(_) | Written::Formula(_) | Written::InArray(..) => {
                CachedResult::Empty
            }
        };
        let compiled = &self.compiled;
        let cell = FormulaCell {
            row,
            column,
            xf,
            result,
            rgce: &compiled.rgce,
            extra: &compiled.extra,
            units: &compiled.units,
            fill,
            always_calc: compiled.volatile,
        };
        let Some(range) = self.array else {
            return formula_records(cell);
        };
        let mut records = formula_records(FormulaCell {
            rgce: &ptg_exp(row, column),
            extra: &[],
            units: &[],
            ..cell
        })?;
        let array = array_record(range, &compiled.rgce, &compiled.extra, compiled.volatile)?;
        records.insert(1, array);
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;

    /// Whether a change of the Cell at `at` is refused for the pivot table of
    /// body D10:E12 with `rows` rows of filters in `columns` columns of the
    /// Sheet.
    fn in_pivot(at: (u16, u16), rows: u16, columns: u16) -> bool {
        // [MS-XLS] 2.4.313 SxView: `ref`, a Ref8U; 2.4.282 SXEx: `crwPage`
        // and `ccolPage` after five counts.
        let view: Vec<u8> = [9, 11, 3, 4]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        let ex: Vec<u8> = [0, 0, 0, 0, 0, rows, columns]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        let (mut charge, mut budget) = (Charge::default(), budget());
        let mut rules = Rules::new("Data", [at].into_iter(), Vec::new(), false, None);
        rules
            .read(kind::SX_VIEW, &view, &mut charge, &mut budget)
            .unwrap();
        rules
            .read(kind::SX_EX, &ex, &mut charge, &mut budget)
            .unwrap();
        rules.end().is_err()
    }

    // Spec §9.6 (12.0c, D15) and [MS-XLS] 2.2.5.4.10.1.3: the filters end a
    // row above the body, each takes two Cells and a column parts them.
    #[test]
    fn the_filters_of_a_pivot_table_are_of_it() {
        // Two rows of filters in two columns of them, D7:E8 and G7:H8.
        for at in [(6, 3), (7, 4), (6, 6), (7, 7), (9, 3), (11, 4)] {
            assert!(in_pivot(at, 2, 5), "{at:?}");
        }
        for at in [(8, 3), (5, 3), (6, 5), (6, 8), (6, 2), (12, 3)] {
            assert!(!in_pivot(at, 2, 5), "{at:?}");
        }
        assert!(!in_pivot((7, 3), 0, 0));
    }
}
