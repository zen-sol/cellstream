//! The Cells of a Worksheet Substream changed by Editing (spec §9.6): a first
//! read ([`survey`]) finds the changed Cells that are there and where the
//! others go, then [`SheetPass`] changes the records one at a time. The row
//! blocks ([MS-XLS] 2.4.78) that change get their `DBCell` again, and `Index`
//! (2.4.144), `Dimensions` (2.4.90) and `Row` (2.4.221) stay true.

use std::cell::RefCell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, Write};
use std::ops::Range;

use super::append::{
    Appended, Content, NewRows, Placed, PlacedRows, Row, no_room, read_failed, read_row,
};
use super::edit_formulas::{
    Below, Gone, NewFormula, Rules, expand, fill_arrays, in_array_records, is_merge, master_of,
    merged_range,
};
use super::edit_styles::NewStyles;
use super::edit_widths::{AFTER_DX_GCOL, WidthEdit};
use super::record::{Record, kind};
use super::records::{Records, broken};
use super::rows::{RK_REC, is_table_record};
use super::sheet::{
    BLOCK_ROWS, CellRecord, DEFAULT_COLUMN_WIDTH, MAX_COLUMN, MAX_ROW, ROW_HEIGHT, ROW_RESERVED3,
    merge_records, push_blank, push_entry, push_number,
};
use super::stylesheet::DEFAULT_XF;
use crate::error::fit;
use crate::le::{get_u32, u16_at};
use crate::memory::{Charge, MemoryBudget};
use crate::xlsx::append::last_taken;
use crate::xlsx::edit_merges::{MergeEdit, hidden};
use crate::xlsx::edit_strings::Text;
use crate::xlsx::edit_styles::Patch;
use crate::xlsx::pivot::Pivot;
use crate::{CellRange, Error, ErrorKind, Location, Result};

/// Estimated bytes of what is kept of a row in one of the maps.
const ROW_ESTIMATE: usize = 64;

/// The new content of a Cell.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Written {
    /// A String or a Rich Text to add to the Shared Strings Table.
    Text(Text),
    /// The index of one there.
    Label(u32),
    /// No Value: a `Blank`, if the Cell is there.
    Empty,
    /// A Number checked by [`number`](super::cell::number).
    Number(f64),
    /// The serial of a date and the built-in Number Format that it takes if
    /// the Cell does not show it.
    Date(f64, u16),
    Bool(bool),
    /// A `BErr`.
    Error(u8),
    Formula(Box<NewFormula>),
    /// Another Cell of the new array Formula whose first Cell is this.
    InArray(u16, u16),
}

impl Written {
    pub(super) fn date_format(&self) -> Option<u16> {
        match self {
            Self::Date(_, format) => Some(*format),
            Self::Formula(formula) => formula.date_format(),
            _ => None,
        }
    }
}

/// Compiles the Formula of an added Cell, given after that many
/// [`Renames`](crate::sheet_name::Renames), with its Cached Result and the range
/// of an array.
pub(super) type Compile<'a> = dyn FnMut((&str, usize), (Written, Option<CellRange>), &mut MemoryBudget) -> Result<NewFormula>
    + 'a;

/// Gives a text its index in the Shared Strings Table: it takes it with the XF
/// that its Cell had and what the edits do to it.
pub(super) type Label<'a> =
    dyn FnMut(&Text, (u16, Option<Patch>), &mut NewStyles, &mut MemoryBudget) -> Result<u32> + 'a;

/// What the writing of a changed Sheet takes from the save.
pub(super) struct Output<'a> {
    pub(super) styles: &'a mut NewStyles,
    pub(super) budget: &'a mut MemoryBudget,
    pub(super) out: &'a mut dyn Write,
}

/// The changed Cells of a Sheet, by row and column.
pub(super) type Cells = BTreeMap<(u16, u16), Written>;

/// [MS-XLS] 2.4.221 Row: `fDyZero` and `fGhostDirty`.
const ROW_HIDDEN: u32 = 0x20;
const ROW_FORMATTED: u32 = 0x80;
/// A row block of the file.
#[derive(Debug, Clone, Copy)]
struct Block {
    /// The stream position of its first `Row`.
    start: u64,
    first: u16,
    last: u16,
}

impl Block {
    /// Whether the block, of at most 32 rows, takes `row`.
    fn takes(self, row: u16) -> bool {
        u32::from(self.last.max(row) - self.first.min(row)) < BLOCK_ROWS
    }

    fn add(&mut self, row: u16) {
        self.first = self.first.min(row);
        self.last = self.last.max(row);
    }
}

/// What the writing of a changed Sheet needs.
pub(super) struct SheetEdit {
    /// The changes to the column widths.
    pub(super) widths: WidthEdit,
    /// The merges to make and split, and the position of the first record
    /// after those of the merges, before which the new ones go.
    merges: Option<MergeEdit>,
    merges_at: Option<u64>,
    /// The index of the Sheet and the position of its BOF.
    sheet: usize,
    position: u64,
    cells: Cells,
    /// The masters of shared and array Formulas that go with their Cell.
    gone: BTreeMap<(u16, u16), Gone>,
    /// The XF that the changed Cells that are there had.
    found: BTreeMap<(u16, u16), u16>,
    /// The columns of the Cells that are there, one bit each, of the rows that
    /// may take new ones.
    there: BTreeMap<u16, [u64; 4]>,
    /// The row blocks of the file.
    blocks: Vec<Block>,
    /// The new `Row` records of the blocks of the file, by the position of
    /// the block.
    new_rows: BTreeMap<u64, Vec<u16>>,
    /// The new blocks, by the position each goes before.
    new_blocks: BTreeMap<u64, Vec<Block>>,
    /// The rows that take a new `Row` record, and those of them in a new
    /// block.
    unmade: BTreeSet<u16>,
    in_new_blocks: BTreeSet<u16>,
    /// The first and last column of the new Cells of each row.
    spans: BTreeMap<u16, (u16, u16)>,
    /// The XF of the formatted rows that may take new Cells.
    row_xf: BTreeMap<u16, u16>,
    /// The XF of each column, of its first `ColInfo`.
    column_xf: Vec<Option<u16>>,
    /// `miyRw` of a new row, and `fDyZero` if rows are hidden by default.
    height: (u16, u32),
    /// The position after the cell table.
    table_end: u64,
    /// The Sheet has an `Index`, so its blocks have a `DBCell`.
    indexed: bool,
    /// The `DBCell` records of the file.
    db_cells: usize,
    /// The `LabelSst` records of the changed Cells.
    pub(super) labels: u32,
    /// The rows with a `Row` record, of those that may take new Cells, and
    /// whether the new ones get one.
    made: BTreeSet<u16>,
    with_rows: bool,
    /// The row that the added rows start at, what they may meet there, and
    /// where each with Cells waits.
    first: u32,
    below: Below,
    added: BTreeMap<u16, u64>,
    added_rows: Option<RefCell<PlacedRows>>,
}

/// The bytes of an entry of a cell record, which start at the fourth one with
/// its XF.
fn entry_size(record: u16) -> usize {
    if record == kind::MUL_RK { RK_REC } else { 2 }
}

/// Checks that no row, column or, with `cells`, Cell that stays as it is in the
/// `record` of the Sheet at `sheet` takes a new XF that is not for it.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for one that points past the XF records.
pub(super) fn check_formats(
    (record, data): (u16, &[u8]),
    cells: bool,
    styles: &NewStyles,
    sheet: u64,
) -> Result<()> {
    match record {
        kind::ROW if data.len() >= 16 => {
            let row = u32::from(u16_at(data, 0));
            match row_format(data)? {
                Some(xf) => styles.check(xf, sheet, |at| at.with_row(row)),
                None => Ok(()),
            }
        }
        kind::COL_INFO if data.len() >= 8 => {
            let column = u16_at(data, 0);
            styles.check(u16_at(data, 6), sheet, |at| at.with_column(column))
        }
        _ => {
            let found = cells_of(record, data).filter(|_| cells);
            let Some((row, mut cells)) = found else {
                return Ok(());
            };
            cells.try_for_each(|(column, xf)| {
                let place = |at: Location| at.with_row(row.into()).with_column(column);
                styles.check(xf, sheet, place)
            })
        }
    }
}

/// The XF of the `Row` record `data`, if the row has one.
fn row_format(data: &[u8]) -> Result<Option<u16>> {
    let flags = get_u32(data, 12).unwrap_or_default();
    if flags & ROW_FORMATTED == 0 {
        return Ok(None);
    }
    fit((flags >> 16) & 0x0FFF, "ixfe").map(Some)
}

/// The Cells of a cell record: its row, then the column and the XF of each.
fn cells_of(record: u16, data: &[u8]) -> Option<(u16, impl Iterator<Item = (u16, u16)>)> {
    let many = matches!(record, kind::MUL_RK | kind::MUL_BLANK);
    if !many && !super::cell_order::is_cell(record) {
        return None;
    }
    let size = entry_size(record);
    if data.len() < 6 {
        return None;
    }
    let (row, first) = (u16_at(data, 0), u16_at(data, 2));
    // The entries of a Mul stop before `colLast`.
    let count = if many { (data.len() - 6) / size } else { 1 };
    let cells = (0..count).map_while(move |i| {
        let column = first.checked_add(u16::try_from(i).ok()?)?;
        Some((column, u16_at(data, 4 + i * size)))
    });
    Some((row, cells))
}

/// Reads the Sheet of index `sheet` at `position` and finds where the changes
/// of `cells` and of its Styles go, and, if `appending`, the row that the added
/// ones start at; `styles` takes the XF records that the changes need.
/// [`SheetEdit::place`] ends the work.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for a changed Cell that the file does not let
/// change ([`Rules`]); [`ErrorKind::Corrupt`] for a position without a Sheet or
/// a Sheet without EOF; [`ErrorKind::LimitExceeded`] for more XF
/// records than xls holds; [`ErrorKind::MemoryBudgetExceeded`] if the blocks do
/// not fit; [`ErrorKind::Io`] if reading fails.
#[expect(
    clippy::too_many_lines,
    reason = "one pass on the Sheet, then what it found"
)]
pub(super) fn survey<R: Read + Seek>(
    records: &mut Records<R>,
    (sheet, position, name): (usize, u64, &str),
    (mut cells, appending): (Cells, bool),
    merges: Option<MergeEdit>,
    styles: &mut NewStyles,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<SheetEdit> {
    let arrays = fill_arrays(&mut cells, name, charge, budget)?;
    records.seek(position)?;
    if records.next()? != Some(kind::BOF) {
        return Err(broken("a Sheet does not start with a BOF record"));
    }
    let rows: BTreeSet<u16> = cells.keys().map(|&(row, _)| row).collect();
    let changed = cells.keys().copied();
    let mut rules = Rules::new(name, changed, arrays, appending, merges.as_ref());
    let edit = SheetEdit {
        widths: WidthEdit::default(),
        merges: None,
        merges_at: None,
        sheet,
        position,
        cells,
        gone: BTreeMap::new(),
        found: BTreeMap::new(),
        there: BTreeMap::new(),
        blocks: Vec::new(),
        new_rows: BTreeMap::new(),
        new_blocks: BTreeMap::new(),
        unmade: BTreeSet::new(),
        in_new_blocks: BTreeSet::new(),
        spans: BTreeMap::new(),
        row_xf: BTreeMap::new(),
        column_xf: vec![None; usize::from(MAX_COLUMN) + 1],
        height: (ROW_HEIGHT, 0),
        table_end: 0,
        indexed: false,
        db_cells: 0,
        labels: 0,
        made: BTreeSet::new(),
        with_rows: false,
        first: 0,
        below: Below::default(),
        added: BTreeMap::new(),
        added_rows: None,
    };
    let mut found = Survey {
        edit,
        rows,
        styled: styles.next_row(sheet, 0).is_some(),
        name,
        appending,
        last: None,
        filled: BTreeSet::new(),
        block: None,
        has_cells: false,
        merges: merges.as_ref(),
        hidden: None,
    };
    let (mut depth, mut in_table, mut table_end) = (1_usize, false, None);
    let mut data = Vec::new();
    while depth > 0 {
        let record = records
            .next()?
            .ok_or_else(|| broken("a substream has no EOF"))?;
        let at = records.record_start();
        let outer = depth == 1;
        match record {
            kind::BOF => depth += 1,
            kind::EOF => depth -= 1,
            _ => {}
        }
        if !outer {
            continue;
        }
        let in_table_now = is_table_record(record) || record == kind::DIMENSIONS;
        if in_table && !in_table_now {
            table_end = Some(at);
        }
        in_table = in_table_now;
        // The first of them is `MergeCells`.
        if AFTER_DX_GCOL[1..].contains(&record) {
            found.edit.merges_at.get_or_insert(at);
        }
        if depth == 0 {
            table_end.get_or_insert(at);
        }
        data.resize(records.left(), 0);
        records.read(&mut data)?;
        rules.read(record, &data, charge, budget)?;
        // A shared Formula with array constants goes on in `Continue` records.
        while record == kind::SHR_FMLA && records.next_fragment()? {
            let mut more = vec![0; records.left()];
            records.read(&mut more)?;
            rules.go_on(&more, charge, budget)?;
        }
        let replaced = record == kind::FORMULA && rules.replaced(&data);
        found.read((record, &data), replaced, at, styles, charge, budget)?;
    }
    let Survey {
        mut edit,
        block,
        has_cells,
        last,
        hidden: covered,
        ..
    } = found;
    if let Some(block) = block {
        charge.push(&mut edit.blocks, block, budget)?;
    }
    edit.table_end = table_end.unwrap_or_default();
    (edit.gone, edit.below) = rules.end()?;
    if let Some(merges) = &merges {
        check_hidden(covered, merges, &edit.cells, name)?;
    }
    edit.merges = merges;
    // Some producers write no Row record at all: then none is added.
    edit.with_rows = !edit.blocks.is_empty() || !has_cells;
    if appending {
        edit.first = edit.first_added(last);
    }
    edit.format(styles, charge, budget)?;
    Ok(edit)
}

/// What [`survey`] has found so far.
struct Survey<'a> {
    edit: SheetEdit,
    /// The rows of the changed Cells.
    rows: BTreeSet<u16>,
    /// The Sheet has changes to its Styles, which can make Cells in any row.
    styled: bool,
    /// The name of the Sheet, for errors.
    name: &'a str,
    /// Rows are added, which may make Cells in any row.
    appending: bool,
    /// The last row with a Value or a Formula that no change takes away.
    last: Option<u32>,
    /// The changed Cells with a content, which count over the blank ones
    /// (spec §9.2).
    filled: BTreeSet<(u16, u16)>,
    /// The row block open.
    block: Option<Block>,
    has_cells: bool,
    merges: Option<&'a MergeEdit>,
    /// The first Cell with a Value that a new merge hides.
    hidden: Option<Covered>,
}

/// A Cell and the new merge that hides it.
type Covered = ((u16, u16), CellRange);

/// Keeps in `first` the first Cell in the order of the rows, of it and of the
/// one at `at`, that a new merge of `merges` hides.
fn hide(first: &mut Option<Covered>, merges: &MergeEdit, at: (u16, u16)) {
    if first.is_none_or(|(other, _)| at < other)
        && let Some(range) = merges.hides(at.0.into(), at.1)
    {
        *first = Some((at, range));
    }
}

/// Spec §9.6 (E7): refuses the first Cell with a Value, in the order of the
/// rows, that a new merge of `merges` hides: `first` among those of the file
/// that stay, or one of the changed `cells` of `sheet`.
fn check_hidden(
    mut first: Option<Covered>,
    merges: &MergeEdit,
    cells: &Cells,
    sheet: &str,
) -> Result<()> {
    let changed = cells.iter().filter(|(_, v)| **v != Written::Empty);
    changed.for_each(|(&at, _)| hide(&mut first, merges, at));
    first.map_or(Ok(()), |(at, range)| {
        Err(hidden(range, sheet, (at.0.into(), at.1.into())))
    })
}

impl Survey<'_> {
    /// Takes the record at `at` of the Sheet.
    fn read(
        &mut self,
        (record, data): (u16, &[u8]),
        replaced: bool,
        at: u64,
        styles: &mut NewStyles,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let edit = &mut self.edit;
        match record {
            kind::INDEX => edit.indexed = true,
            kind::DEFAULT_ROW_HEIGHT if data.len() >= 4 => {
                let hidden = u32::from(data[0] & 0x02 != 0) * ROW_HIDDEN;
                edit.height = (u16_at(data, 2), hidden);
            }
            kind::COL_INFO if data.len() >= 8 => {
                let (first, last) = (usize::from(u16_at(data, 0)), usize::from(u16_at(data, 2)));
                let columns = edit.column_xf.iter_mut().take(last + 1).skip(first);
                columns.for_each(|xf| *xf = xf.or(Some(u16_at(data, 6))));
            }
            kind::ROW if data.len() >= 16 => self.row(data, at, charge, budget)?,
            kind::DB_CELL => {
                edit.db_cells += 1;
                if let Some(block) = self.block.take() {
                    charge.push(&mut edit.blocks, block, budget)?;
                }
            }
            _ => self.cells((record, data), replaced, styles, charge, budget)?,
        }
        Ok(())
    }

    fn row(
        &mut self,
        data: &[u8],
        at: u64,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let row = u16_at(data, 0);
        let new = Block {
            start: at,
            first: row,
            last: row,
        };
        self.block.get_or_insert(new).add(row);
        if self.styled || self.appending || self.rows.contains(&row) {
            if self.edit.made.insert(row) {
                charge.add(budget, ROW_ESTIMATE)?;
            }
            if let Some(xf) = row_format(data)? {
                self.edit.row_xf.insert(row, xf);
            }
        }
        Ok(())
    }

    fn cells(
        &mut self,
        (record, data): (u16, &[u8]),
        replaced: bool,
        styles: &mut NewStyles,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some((row, cells)) = cells_of(record, data) else {
            return Ok(());
        };
        self.has_cells = true;
        let blank = matches!(record, kind::BLANK | kind::MUL_BLANK);
        if let Some(merges) = self.merges
            && !blank
            && !replaced
            && let Some((_, cells)) = cells_of(record, data)
        {
            for (column, _) in cells {
                if !self.edit.cells.contains_key(&(row, column)) {
                    hide(&mut self.hidden, merges, (row, column));
                }
            }
        }
        styles.go(self.edit.sheet, row.into(), budget)?;
        // Whether the row may take new Cells.
        let takes = (self.appending && Some(u32::from(row)) > self.last)
            || self.rows.contains(&row)
            || styles.made().next().is_some();
        if !takes && !self.styled {
            return Ok(());
        }
        if takes && !self.edit.there.contains_key(&row) {
            charge.add(budget, ROW_ESTIMATE)?;
            self.edit.there.insert(row, [0; 4]);
        }
        let name = self.name;
        let place = |column| {
            Location::default()
                .with_sheet(name)
                .with_row(u32::from(row))
                .with_column(column)
        };
        for (column, xf) in cells {
            let key = (row, column);
            if let Some(there) = self.edit.there.get_mut(&row)
                && let Some(word) = there.get_mut(usize::from(column) / 64)
            {
                *word |= 1 << (column % 64);
            }
            if !self.edit.cells.contains_key(&key) {
                if !blank && !replaced {
                    self.used(row, charge, budget);
                }
                if let Some(patch) = styles.patch(column) {
                    let new = styles.index(xf, Some(patch), None, budget);
                    new.map_err(|error| error.with_location(place(column)))?;
                }
                continue;
            }
            if record == kind::LABEL_SST {
                self.edit.labels = self.edit.labels.saturating_add(1);
            }
            if !self.filled.contains(&key) {
                self.edit.found.insert(key, xf);
                if !blank {
                    self.filled.insert(key);
                }
            }
        }
        Ok(())
    }

    /// Takes `row` as one with a Value or a Formula. No row up to the last of
    /// them takes an added Cell, so what is kept of them for that goes, and
    /// the memory does not grow with the Sheet (spec §10.1).
    fn used(&mut self, row: u16, charge: &mut Charge, budget: &mut MemoryBudget) {
        let from = self.last.map_or(0, |last| last + 1);
        if from > u32::from(row) {
            return;
        }
        self.last = Some(row.into());
        if !self.appending || self.styled {
            return;
        }
        let edit = &mut self.edit;
        for row in u16::try_from(from).unwrap_or(row)..=row {
            if self.rows.contains(&row) {
                continue;
            }
            edit.row_xf.remove(&row);
            for _ in
                0..u8::from(edit.there.remove(&row).is_some()) + u8::from(edit.made.remove(&row))
            {
                charge.give_back(budget, ROW_ESTIMATE);
            }
        }
    }
}

impl SheetEdit {
    /// Whether the Cell at `at`, to which the edits do `patch`, is made. Spec
    /// §9.6: emptying one that is not there does not make it.
    fn makes(&self, at: (u16, u16), patch: Option<Patch>) -> bool {
        !self.is_there(at)
            && (patch.is_some_and(|patch| patch.creates)
                || self.cells.get(&at).is_some_and(|v| *v != Written::Empty))
    }

    /// Whether the file has the Cell at `at`, of a row that may take new ones.
    fn is_there(&self, at: (u16, u16)) -> bool {
        let there = self.there.get(&at.0);
        let word = there.and_then(|there| there.get(usize::from(at.1) / 64));
        word.is_some_and(|word| word & (1 << (at.1 % 64)) != 0)
    }

    /// The row that the added rows start at (spec §9.6, 12.0c, D18): after
    /// `last`, the last one of the Cells that stay, of the changed ones and of
    /// what takes its rows.
    fn first_added(&self, last: Option<u32>) -> u32 {
        let given = self.cells.iter().filter(|(_, v)| **v != Written::Empty);
        let given = given.map(|(&(row, _), _)| u32::from(row)).max();
        let last = last.max(given).max(self.below.arrays_end);
        let new = self.merges.as_ref().map_or(&[][..], MergeEdit::new_ranges);
        let merges = self.below.merges.iter().chain(new);
        let ranges = merges.map(|range| (range.first_row(), range.last_row()));
        let pivots = self.below.pivots.iter().map(Pivot::rows);
        let last = last_taken(last, ranges.chain(pivots));
        last.map_or(0, |last| last.saturating_add(1))
    }

    /// Gives the `rows` their place, their cell formats and their Shared
    /// Strings, and keeps them in `placed`: `formula` compiles one, `label`
    /// gives a text its index, as in [`SheetEdit::label`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Cell that the file does not take,
    /// [`ErrorKind::LimitExceeded`] for rows past the grid or more XF records
    /// than xls holds, [`ErrorKind::MemoryBudgetExceeded`] and
    /// [`ErrorKind::Io`].
    #[expect(clippy::too_many_arguments, reason = "what a save holds apart")]
    pub(super) fn append<R: Read + Seek>(
        &mut self,
        records: &mut Records<R>,
        name: &str,
        (rows, mut placed): (NewRows, Placed),
        styles: &mut NewStyles,
        formula: &mut Compile<'_>,
        label: &mut Label<'_>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let end = self.first.saturating_add(rows.count);
        if end > MAX_ROW + 1 {
            return Err(no_room());
        }
        let existing = self.cells_in(records, self.first..end, charge, budget)?;
        let mut rows = rows.rows()?;
        for row in self.first..end {
            let cells = read_row(&mut rows).map_err(read_failed)?;
            if cells.is_empty() {
                continue;
            }
            let row: u16 = fit(row, "rw")?;
            let alone = |column| CellRange::new(row.into(), column, row.into(), column);
            let given: Vec<_> = cells
                .iter()
                .map(|cell| (u32::from(row), u32::from(cell.column)))
                .collect();
            let arrays = cells.iter().filter(|cell| cell.array);
            let arrays: Vec<_> = arrays.filter_map(|cell| alone(cell.column)).collect();
            self.below.check(&given, &arrays, name)?;
            if let Some(merges) = &self.merges {
                let value = |cell: &&Appended| cell.value != Written::Empty;
                let valued = cells.iter().filter(|c| value(c) || c.formula.is_some());
                for cell in valued {
                    if let Some(range) = merges.hides(row.into(), cell.column) {
                        return Err(hidden(range, name, (row.into(), cell.column.into())));
                    }
                }
                for &array in &arrays {
                    merges.check_array(array, name)?;
                }
            }
            styles.go(self.sheet, row.into(), budget)?;
            let mut out = Row::new();
            for cell in cells {
                let Appended {
                    column,
                    style,
                    formula: text,
                    known,
                    array,
                    value,
                } = cell;
                if value == Written::Empty && text.is_none() && style.is_none() {
                    continue;
                }
                let at = (row, column);
                let there = existing.get(&at).copied();
                let own = there.unwrap_or_else(|| self.new_xf(at));
                let mut patch = styles.patch(column);
                if let Some(style) = style {
                    patch = Some(styles.patch_over(patch, style, budget)?);
                }
                let new = text.map(|text| {
                    let array = alone(column).filter(|_| array);
                    formula((&text, known), (value.clone(), array), budget)
                });
                let place = || Location::default().with_row(row.into()).with_column(column);
                let new = new.transpose();
                let new = new.map_err(|error| error.with_location(place()))?;
                let date = new
                    .as_ref()
                    .map_or_else(|| value.date_format(), NewFormula::date_format);
                let xf = styles.index(own, patch, date, budget);
                let xf = xf.map_err(|error| error.with_location(place()))?;
                let content = match (new, value) {
                    (Some(new), _) => Content::Records(new.records(at, xf, styles.fills(xf))?),
                    (None, Written::Text(text)) => {
                        let index = label(&text, (own, patch), styles, budget)?;
                        Content::Value(Written::Label(index))
                    }
                    (None, value) => Content::Value(value),
                };
                if there.is_some() {
                    charge.add(budget, ROW_ESTIMATE)?;
                    self.found.insert(at, own);
                } else if let Some(span) = self.spans.get_mut(&row) {
                    *span = (span.0.min(column), span.1.max(column));
                } else {
                    charge.add(budget, ROW_ESTIMATE)?;
                    self.spans.insert(row, (column, column));
                }
                out.insert(column, (xf, content));
            }
            charge.add(budget, ROW_ESTIMATE)?;
            self.added.insert(row, placed.add(&out)?);
        }
        self.added_rows = Some(RefCell::new(placed.finish()?));
        Ok(())
    }

    /// The XF of each Cell that the Sheet has in `rows`: they have only a
    /// format, or are emptied.
    fn cells_in<R: Read + Seek>(
        &self,
        records: &mut Records<R>,
        rows: Range<u32>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<BTreeMap<(u16, u16), u16>> {
        let mut found = BTreeMap::new();
        if !self.there.keys().any(|&row| rows.contains(&row.into())) {
            return Ok(found);
        }
        records.seek(self.position)?;
        let (mut depth, mut data) = (0_usize, Vec::new());
        loop {
            let record = records
                .next()?
                .ok_or_else(|| broken("a substream has no EOF"))?;
            match record {
                kind::BOF => depth += 1,
                kind::EOF => depth -= 1,
                _ if depth == 1 => {
                    data.resize(records.left(), 0);
                    records.read(&mut data)?;
                    let cells = cells_of(record, &data);
                    let Some((row, cells)) = cells.filter(|(row, _)| rows.contains(&(*row).into()))
                    else {
                        continue;
                    };
                    for (column, xf) in cells {
                        if let Entry::Vacant(cell) = found.entry((row, column)) {
                            charge.add(budget, ROW_ESTIMATE)?;
                            cell.insert(xf);
                        }
                    }
                }
                _ => {}
            }
            if depth == 0 {
                return Ok(found);
            }
        }
    }

    /// Gives `styles` the XF records of the changed Cells and of those that are
    /// made, and finds the columns of these.
    fn format(
        &mut self,
        styles: &mut NewStyles,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut spans: BTreeMap<u16, (u16, u16)> = BTreeMap::new();
        let place = |(row, column): (u16, u16)| {
            Location::default().with_row(row.into()).with_column(column)
        };
        let mut make = |(row, column): (u16, u16), budget: &mut MemoryBudget| {
            if let Some(span) = spans.get_mut(&row) {
                *span = (span.0.min(column), span.1.max(column));
                return Ok(());
            }
            spans.insert(row, (column, column));
            charge.add(budget, ROW_ESTIMATE)
        };
        for (&at, value) in &self.cells {
            styles.go(self.sheet, at.0.into(), budget)?;
            let patch = styles.patch(at.1);
            let own = if let Some(&xf) = self.found.get(&at) {
                xf
            } else if self.makes(at, patch) {
                make(at, budget)?;
                self.new_xf(at)
            } else {
                continue;
            };
            let new = styles.index(own, patch, value.date_format(), budget);
            new.map_err(|error| error.with_location(place(at)))?;
        }
        let mut from = 0;
        while let Some(next) = styles.next_row(self.sheet, from)
            && let Ok(row) = u16::try_from(next)
        {
            from = next + 1;
            styles.go(self.sheet, next, budget)?;
            let runs: Vec<_> = styles.made().collect();
            for column in runs.into_iter().flat_map(|(first, last)| first..=last) {
                let at = (row, fit(column, "col")?);
                let patch = styles.patch(at.1);
                if self.cells.contains_key(&at) || !self.makes(at, patch) {
                    continue;
                }
                make(at, budget)?;
                let new = styles.index(self.new_xf(at), patch, None, budget);
                new.map_err(|error| error.with_location(place(at)))?;
            }
        }
        self.spans = spans;
        Ok(())
    }

    /// Finds the rows and the blocks of the Cells to make, once they are all
    /// known.
    pub(super) fn place(&mut self) {
        if self.with_rows {
            self.unmade = self
                .spans
                .keys()
                .filter(|row| !self.made.contains(row))
                .copied()
                .collect();
        }
        let mut blocks = self.blocks.clone();
        for &row in &self.unmade {
            let next = blocks.partition_point(|block| block.first <= row);
            let fits = |i: usize| {
                blocks.get(i).is_some_and(|block| block.takes(row))
                    && i.checked_sub(1).is_none_or(|p| blocks[p].last < row)
                    && blocks.get(i + 1).is_none_or(|n| row < n.first)
            };
            let into = [next.checked_sub(1), Some(next)]
                .into_iter()
                .flatten()
                .find(|&i| fits(i));
            if let Some(i) = into {
                blocks[i].add(row);
                self.new_rows.entry(blocks[i].start).or_default().push(row);
                continue;
            }
            self.in_new_blocks.insert(row);
            let start = blocks.get(next).map_or(self.table_end, |block| block.start);
            let new = self.new_blocks.entry(start).or_default();
            match new.last_mut() {
                Some(block) if block.takes(row) => block.add(row),
                _ => new.push(Block {
                    start,
                    first: row,
                    last: row,
                }),
            }
        }
        for (block, new) in self.blocks.iter_mut().zip(blocks) {
            *block = new;
        }
    }

    /// Gives each text its index in the Shared Strings Table: `index` takes it
    /// with the XF that its Cell had and what the edits do to it.
    ///
    /// # Errors
    ///
    /// Those of `index`.
    pub(super) fn label(
        &mut self,
        styles: &mut NewStyles,
        budget: &mut MemoryBudget,
        mut index: impl FnMut(
            &Text,
            (u16, Option<Patch>),
            &mut NewStyles,
            &mut MemoryBudget,
        ) -> Result<u32>,
    ) -> Result<()> {
        // The cells are read while `new_xf` reads the rest.
        let mut cells = std::mem::take(&mut self.cells);
        for (&at, value) in &mut cells {
            if let Written::Text(text) = value {
                let xf = self.found.get(&at).copied();
                let xf = xf.unwrap_or_else(|| self.new_xf(at));
                styles.go(self.sheet, at.0.into(), budget)?;
                let format = (xf, styles.patch(at.1));
                *value = Written::Label(index(text, format, styles, budget)?);
            }
        }
        self.cells = cells;
        Ok(())
    }

    /// The XF of the Cell to make at `row` and `column` (spec §9.6, 12.0c,
    /// D9): that of the row if it has one, else that of the column.
    fn new_xf(&self, (row, column): (u16, u16)) -> u16 {
        let of_column = || self.column_xf.get(usize::from(column)).copied().flatten();
        let xf = self.row_xf.get(&row).copied().or_else(of_column);
        xf.unwrap_or(DEFAULT_XF)
    }

    /// The `DBCell` records of the Sheet once written.
    fn new_db_cells(&self) -> usize {
        let new: usize = self.new_blocks.values().map(Vec::len).sum();
        self.db_cells + new
    }
}

/// The block being written, for its `DBCell`.
#[derive(Default)]
struct Written32 {
    /// The position of its first `Row`, and the one after it.
    first_row: Option<(u64, u64)>,
    /// The position of the first Cell of each row, at most 32.
    cells: Vec<(u16, u64)>,
    changed: bool,
}

/// The writing of a changed Sheet.
pub(super) struct SheetPass<'a> {
    edit: &'a SheetEdit,
    /// The `rgibRw` of the new stream, empty while it is not known.
    index: &'a [u32],
    /// The position of the next byte to write.
    position: u64,
    /// The Cells to make before this one, outside the new blocks, are written.
    next: (u16, u16),
    /// The changed Cells that are there and are written.
    done: BTreeSet<(u16, u16)>,
    block: Written32,
    /// The block of the file being read, and its `Row` records to add.
    last_row: u16,
    pending: &'a [u16],
    /// A Formula was dropped: what follows it goes too, its `String` and the
    /// master of a shared or array Formula or of a data table.
    dropped: bool,
    /// The added Cells of the row `loaded`.
    row: Row,
    loaded: Option<u16>,
    /// The positions of the `DBCell` records written.
    pub(super) db_cells: Vec<u32>,
}

impl<'a> SheetPass<'a> {
    pub(super) fn new(edit: &'a SheetEdit, index: &'a [u32]) -> Self {
        Self {
            edit,
            index,
            position: 0,
            next: (0, 0),
            done: BTreeSet::new(),
            block: Written32::default(),
            last_row: 0,
            pending: &[],
            dropped: false,
            row: Row::new(),
            loaded: None,
            db_cells: Vec::new(),
        }
    }

    /// Reads the added Cells of `row`.
    fn load(&mut self, row: u16) -> Result<()> {
        if self.loaded == Some(row) {
            return Ok(());
        }
        self.loaded = Some(row);
        self.row = match (self.edit.added.get(&row), &self.edit.added_rows) {
            (Some(&at), Some(rows)) => rows.borrow_mut().row(at)?,
            _ => Row::new(),
        };
        Ok(())
    }

    /// Changes the `data` of the record at `old` of the Sheet, not of a
    /// substream inside it, whose new position is `new`, and writes to `out`
    /// what goes before it: the bytes written, and whether it stays.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a position past the 4 bytes of its
    /// field; [`ErrorKind::Corrupt`] for a Cell that stays as it is and points
    /// past the XF records, when some are added; [`ErrorKind::Io`] if writing
    /// fails.
    pub(super) fn record(
        &mut self,
        record: u16,
        data: &mut Vec<u8>,
        (old, new): (u64, u64),
        out: &mut Output<'_>,
    ) -> Result<(u64, bool)> {
        self.position = new;
        self.insert(record, data, old, out)?;
        let stays = self.widths(record, data, old, out)?;
        self.new_merges(old, out)?;
        self.dropped &= matches!(
            record,
            kind::STRING | kind::SHR_FMLA | kind::ARRAY | kind::TABLE
        );
        let kept = stays && !self.dropped && self.change(record, data, out)?;
        if kept {
            let row = (data.len() >= 2).then(|| u16_at(data, 0));
            self.note(record, row, data.len());
        }
        Ok((self.position - new, kept))
    }

    /// Writes the records of the widths that go before the one at `old`, of
    /// data `data`, and changes it: whether it stays.
    fn widths(
        &mut self,
        record: u16,
        data: &mut [u8],
        old: u64,
        out: &mut Output<'_>,
    ) -> Result<bool> {
        let edit = &self.edit.widths;
        if edit.new_default && record == kind::DEF_COL_WIDTH && data.len() >= 2 {
            data[..2].copy_from_slice(&DEFAULT_COLUMN_WIDTH.to_le_bytes());
        }
        let Some((records, stays)) = edit.at.get(&old) else {
            return Ok(true);
        };
        for record in records {
            record
                .write_to(out.out)
                .map_err(|source| Error::io("cannot write the output", source))?;
            self.position += record.len();
        }
        Ok(*stays)
    }

    /// Writes the new merges if they go before the record at `old`.
    fn new_merges(&mut self, old: u64, out: &mut Output<'_>) -> Result<()> {
        let Some(merges) = &self.edit.merges else {
            return Ok(());
        };
        if self.edit.merges_at != Some(old) {
            return Ok(());
        }
        for record in merge_records(merges.new_ranges())? {
            record
                .write_to(out.out)
                .map_err(|source| Error::io("cannot write the output", source))?;
            self.position += record.len();
        }
        Ok(())
    }

    /// Takes the merges that a change splits away from the `data` of a
    /// `MergeCells`: `false` if nothing is left. A range of one Cell merges
    /// nothing, and Excel opens an xls with one inside a merge: it stays.
    fn split_merges(&self, data: &mut Vec<u8>) -> bool {
        let Some(merges) = &self.edit.merges else {
            return true;
        };
        let (ranges, _) = data.get(2..).unwrap_or_default().as_chunks::<8>();
        let split = |range| is_merge(range) && merges.touches(range);
        let stays = |r: &&[u8; 8]| !merged_range(**r).is_some_and(split);
        let kept: Vec<u8> = ranges.iter().filter(stays).flatten().copied().collect();
        if kept.len() == ranges.len() * 8 {
            return true;
        }
        let count = u16::try_from(kept.len() / 8).unwrap_or_default();
        data.clear();
        data.extend(count.to_le_bytes());
        data.extend(kept);
        count > 0
    }

    /// Writes what goes before the record at `old`.
    fn insert(&mut self, record: u16, data: &[u8], old: u64, out: &mut Output<'_>) -> Result<()> {
        let edit = self.edit;
        let block = edit.blocks.iter().find(|block| block.start == old);
        for new in edit.new_blocks.get(&old).map_or(&[][..], Vec::as_slice) {
            self.absent_before((new.first, 0), out)?;
            self.new_block(*new, out)?;
        }
        if let Some(block) = block {
            self.absent_before((block.first, 0), out)?;
            self.last_row = block.last;
            self.pending = edit.new_rows.get(&old).map_or(&[], Vec::as_slice);
        }
        let until = match record {
            kind::ROW if data.len() >= 2 => u16_at(data, 0),
            _ => u16::MAX,
        };
        while let Some((&row, rest)) = self.pending.split_first()
            && (record != kind::ROW || row < until)
        {
            self.new_row(row, out)?;
            self.pending = rest;
        }
        if old == edit.table_end {
            return self.absent_before((u16::MAX, u16::MAX), out);
        }
        if let Some((row, mut cells)) = cells_of(record, data)
            && let Some((column, _)) = cells.next()
        {
            self.absent_before((row, column), out)?;
        } else if record == kind::DB_CELL {
            self.absent_before((self.last_row, u16::MAX), out)?;
        }
        Ok(())
    }

    /// Writes the Cells to make that come before `at`.
    fn absent_before(&mut self, at: (u16, u16), out: &mut Output<'_>) -> Result<()> {
        let from = self.next;
        if at <= from {
            return Ok(());
        }
        self.next = at;
        let edit = self.edit;
        for &row in edit.spans.range(from.0..=at.0).map(|(row, _)| row) {
            if edit.in_new_blocks.contains(&row) {
                continue;
            }
            let start = if row == from.0 { from.1 } else { 0 };
            let end = if row == at.0 { at.1 } else { u16::MAX };
            self.new_cells(row, start..end, out)?;
        }
        Ok(())
    }

    /// Writes the Cells to make of `row` in `columns`.
    fn new_cells(&mut self, row: u16, columns: Range<u16>, out: &mut Output<'_>) -> Result<()> {
        let edit = self.edit;
        let Some(&(first, last)) = edit.spans.get(&row) else {
            return Ok(());
        };
        self.load(row)?;
        out.styles.go(edit.sheet, row.into(), out.budget)?;
        let mut cells = Vec::new();
        for column in columns.start.max(first)..columns.end.min(last + 1) {
            let at = (row, column);
            let added = self.row.contains_key(&column) && !edit.is_there(at);
            if added || edit.makes(at, out.styles.patch(column)) {
                push_changed(&mut cells, at, edit.new_xf(at), (edit, &self.row), out)?;
            }
        }
        self.cells(&cells, row, out)
    }

    /// Writes the records of `cells` of `row`.
    fn cells(&mut self, cells: &[CellRecord], row: u16, out: &mut Output<'_>) -> Result<()> {
        for record in cells.iter().flat_map(CellRecord::records) {
            self.write(record, row, out)?;
        }
        Ok(())
    }

    fn write(&mut self, record: &Record, row: u16, out: &mut Output<'_>) -> Result<()> {
        self.block.changed = true;
        self.note(record.kind, Some(row), record.data.len());
        record
            .write_to(out.out)
            .map_err(|source| Error::io("cannot write the output", source))?;
        self.position += record.len();
        Ok(())
    }

    /// Takes into the block a record of `len` bytes of data at `position`.
    fn note(&mut self, record: u16, row: Option<u16>, len: usize) {
        let position = self.position;
        if record == kind::ROW {
            self.block
                .first_row
                .get_or_insert((position, position + 4 + len as u64));
        } else if let Some(row) = row
            && super::cell_order::is_cell(record)
            && self.block.cells.last().is_none_or(|last| last.0 != row)
            && self.block.cells.len() < BLOCK_ROWS as usize
        {
            self.block.cells.push((row, position));
        }
    }

    fn new_row(&mut self, row: u16, out: &mut Output<'_>) -> Result<()> {
        let (first, last) = self.edit.spans.get(&row).copied().unwrap_or_default();
        let (height, hidden) = self.edit.height;
        let record = Record::new(kind::ROW)
            .u16(row)
            .u16(first)
            .u16(last + 1)
            .u16(height)
            .u32(0)
            .u32(u32::from(DEFAULT_XF) << 16 | ROW_RESERVED3 | hidden);
        self.write(&record, row, out)
    }

    /// Writes a new block, its rows, its Cells and its `DBCell`.
    fn new_block(&mut self, block: Block, out: &mut Output<'_>) -> Result<()> {
        let edit = self.edit;
        // One of the file without its `DBCell` ends here.
        self.block = Written32::default();
        for &row in edit.unmade.range(block.first..=block.last) {
            self.new_row(row, out)?;
        }
        for &row in edit.unmade.range(block.first..=block.last) {
            self.new_cells(row, 0..u16::MAX, out)?;
        }
        if edit.indexed {
            let mut data = Vec::new();
            self.db_cell(&mut data)?;
            let record = Record::new(kind::DB_CELL).bytes(&data);
            self.write(&record, 0, out)?;
        }
        self.block = Written32::default();
        Ok(())
    }

    /// The `data` of the `DBCell` of the block, which goes at `position`.
    fn db_cell(&mut self, data: &mut Vec<u8>) -> Result<()> {
        let block = std::mem::take(&mut self.block);
        let back = block
            .first_row
            .map_or(0, |(start, _)| self.position - start);
        data.clear();
        data.extend(fit::<u32, _>(back, "dbRtrw")?.to_le_bytes());
        let mut previous = block.first_row.map(|(_, end)| end);
        for (_, position) in block.cells {
            let offset = position.saturating_sub(previous.unwrap_or(position));
            // Spec §9.2: past 65,535 bytes, 0, as Excel writes it.
            data.extend(u16::try_from(offset).unwrap_or_default().to_le_bytes());
            previous = Some(position);
        }
        self.db_cells
            .push(fit(self.position, "the offset of a DBCell")?);
        Ok(())
    }

    /// Changes the `data` of a record of the file; `false` if it goes, with
    /// what takes its place among the bytes before.
    fn change(&mut self, record: u16, data: &mut Vec<u8>, out: &mut Output<'_>) -> Result<bool> {
        let edit = self.edit;
        match record {
            kind::INDEX if data.len() >= 16 => self.change_index(data),
            kind::DIMENSIONS if data.len() >= 12 => widen_dimensions(data, &edit.spans),
            kind::ROW if data.len() >= 16 => {
                if let Some(&(first, last)) = edit.spans.get(&u16_at(data, 0)) {
                    let (mic, mac) = (u16_at(data, 2), u16_at(data, 4));
                    let empty = mic >= mac;
                    let mic = if empty { first } else { mic.min(first) };
                    let mac = if empty { last + 1 } else { mac.max(last + 1) };
                    data[2..4].copy_from_slice(&mic.to_le_bytes());
                    data[4..6].copy_from_slice(&mac.to_le_bytes());
                }
            }
            kind::DB_CELL => {
                if self.block.changed {
                    self.db_cell(data)?;
                } else {
                    self.block = Written32::default();
                    self.db_cells
                        .push(fit(self.position, "the offset of a DBCell")?);
                }
            }
            kind::MERGE_CELLS => return Ok(self.split_merges(data)),
            _ => return self.change_cells(record, data, out),
        }
        Ok(true)
    }

    fn change_index(&self, data: &mut Vec<u8>) {
        let (rows, edit) = (&self.edit.spans, self.edit);
        if let (Some((&first, _)), Some((&last, _))) =
            (rows.first_key_value(), rows.last_key_value())
        {
            widen(data, 4, u32::from(first), u32::from(last) + 1);
        }
        if edit.new_blocks.is_empty() {
            return;
        }
        data.truncate(16);
        for i in 0..edit.new_db_cells() {
            let position = self.index.get(i).copied().unwrap_or_default();
            data.extend(position.to_le_bytes());
        }
    }

    fn change_cells(
        &mut self,
        record: u16,
        data: &mut Vec<u8>,
        out: &mut Output<'_>,
    ) -> Result<bool> {
        let edit = self.edit;
        let Some((row, found)) = cells_of(record, data) else {
            return Ok(true);
        };
        let found: Vec<(u16, u16)> = found.collect();
        self.load(row)?;
        out.styles.go(edit.sheet, row.into(), out.budget)?;
        let mut replaces = false;
        for (i, &(column, xf)) in found.iter().enumerate() {
            if edit.found.contains_key(&(row, column)) {
                replaces = true;
            } else if let Some(patch) = out.styles.patch(column) {
                let new = out.styles.index(xf, Some(patch), None, out.budget)?;
                let at = 4 + i * entry_size(record);
                data[at..at + 2].copy_from_slice(&new.to_le_bytes());
            } else {
                let place = |at: Location| at.with_row(row.into()).with_column(column);
                out.styles.check(xf, edit.position, place)?;
            }
        }
        if !replaces {
            return match record {
                kind::FORMULA => self.follow(data, out),
                _ => Ok(true),
            };
        }
        let mut cells = Vec::new();
        for (i, (column, _)) in found.into_iter().enumerate() {
            let at = (row, column);
            if let Some(&xf) = edit.found.get(&at) {
                // The first record at its place takes it; the others go.
                if self.done.insert(at) {
                    push_changed(&mut cells, at, xf, (edit, &self.row), out)?;
                }
            } else if record == kind::MUL_RK {
                let entry = &data[4 + i * RK_REC..4 + (i + 1) * RK_REC];
                push_entry(&mut cells, at, [kind::RK, kind::MUL_RK], entry);
            } else {
                let entry = &data[4 + i * 2..6 + i * 2];
                push_entry(&mut cells, at, [kind::BLANK, kind::MUL_BLANK], entry);
            }
        }
        self.dropped = record == kind::FORMULA;
        self.block.changed = true;
        self.cells(&cells, row, out)?;
        Ok(false)
    }

    /// Changes the Formula record `data`, of a Cell that stays as it is, whose
    /// master goes: `false` if the record goes, with a `Blank` in its place.
    fn follow(&mut self, data: &mut Vec<u8>, out: &mut Output<'_>) -> Result<bool> {
        let edit = self.edit;
        let Some(gone) = master_of(data).and_then(|master| edit.gone.get(&master)) else {
            return Ok(true);
        };
        let at = (u16_at(data, 0), u16_at(data, 2));
        self.block.changed = true;
        match gone {
            Gone::Array => {
                let mut cells = Vec::new();
                push_blank(&mut cells, at, u16_at(data, 4));
                self.dropped = true;
                self.cells(&cells, at.0, out)?;
                Ok(false)
            }
            Gone::Shared { ptgs, cce } => {
                if expand(data, at, ptgs, *cce).is_none() {
                    let why = "the shared Formula cannot be written for this Cell alone";
                    let place = Location::default().with_row(at.0.into()).with_column(at.1);
                    let place = out.styles.named(place, edit.position);
                    return Err(Error::new(ErrorKind::EditRefused, why).with_location(place));
                }
                Ok(true)
            }
        }
    }
}

/// Adds the changed Cell of `edit` at `at`, which had the XF `own`, to `cells`,
/// those before it in the row, which is the current one of the Styles.
fn push_changed(
    cells: &mut Vec<CellRecord>,
    at: (u16, u16),
    own: u16,
    (edit, added): (&SheetEdit, &Row),
    out: &mut Output<'_>,
) -> Result<()> {
    // An added Cell, over one that a change empties.
    if let Some((xf, content)) = added.get(&at.1) {
        match content {
            Content::Value(value) => push_value(cells, at, *xf, value),
            Content::Records(records) => cells.push(CellRecord::new(at.1, records.clone())),
        }
        return Ok(());
    }
    let value = edit.cells.get(&at).unwrap_or(&Written::Empty);
    let patch = out.styles.patch(at.1);
    let format = value.date_format();
    let xf = out.styles.index(own, patch, format, out.budget)?;
    let fill = out.styles.fills(xf);
    let records = match value {
        Written::Formula(formula) => formula.records(at, xf, fill)?,
        &Written::InArray(row, column) => in_array_records(at, xf, fill, (row, column))?,
        _ => {
            push_value(cells, at, xf, value);
            return Ok(());
        }
    };
    cells.push(CellRecord::new(at.1, records));
    Ok(())
}

/// Adds the Cell of `value` to `cells`, those before it in the row.
fn push_value(cells: &mut Vec<CellRecord>, at: (u16, u16), xf: u16, value: &Written) {
    let (row, column) = at;
    // [MS-XLS] 2.4.24 BoolErr: the value, then `fError`.
    let bool_err = |value: u8, error: u8| {
        let record = Record::new(kind::BOOL_ERR).u16(row).u16(column).u16(xf);
        CellRecord::new(column, vec![record.u8(value).u8(error)])
    };
    match *value {
        Written::Empty => push_blank(cells, at, xf),
        Written::Number(number) | Written::Date(number, _) => push_number(cells, at, xf, number),
        Written::Bool(value) => cells.push(bool_err(u8::from(value), 0)),
        Written::Error(code) => cells.push(bool_err(code, 1)),
        // [MS-XLS] 2.4.149 LabelSst.
        Written::Label(index) => {
            let record = Record::new(kind::LABEL_SST).u16(row).u16(column).u16(xf);
            cells.push(CellRecord::new(column, vec![record.u32(index)]));
        }
        Written::Text(_) => unreachable!("`label` gives each text its index"),
        Written::Formula(_) | Written::InArray(..) => {
            unreachable!("`push_changed` writes the Formulas")
        }
    }
}

/// Widens the first and one past the last row at `at` of `data` to hold
/// `first` and `end`; both 0 mean none.
fn widen(data: &mut [u8], at: usize, first: u32, end: u32) {
    let (old_first, old_end) = (get_u32(data, at), get_u32(data, at + 4));
    let (first, end) = match (old_first, old_end) {
        (Some(a), Some(b)) if b > 0 => (a.min(first), b.max(end)),
        _ => (first, end),
    };
    data[at..at + 4].copy_from_slice(&first.to_le_bytes());
    data[at + 4..at + 8].copy_from_slice(&end.to_le_bytes());
}

/// [MS-XLS] 2.4.90 `Dimensions` with the new Cells of `spans`.
fn widen_dimensions(data: &mut [u8], spans: &BTreeMap<u16, (u16, u16)>) {
    let (Some((&top, _)), Some((&bottom, _))) = (spans.first_key_value(), spans.last_key_value())
    else {
        return;
    };
    let left = spans.values().map(|s| s.0).min().unwrap_or_default();
    let right = spans.values().map(|s| s.1).max().unwrap_or_default() + 1;
    let (mic, mac) = (u16_at(data, 8), u16_at(data, 10));
    let (mic, mac) = if mac > 0 {
        (mic.min(left), mac.max(right))
    } else {
        (left, right)
    };
    data[8..10].copy_from_slice(&mic.to_le_bytes());
    data[10..12].copy_from_slice(&mac.to_le_bytes());
    widen(data, 0, u32::from(top), u32::from(bottom) + 1);
}
