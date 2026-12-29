//! The Cells of a Worksheet Substream changed by Editing (spec §9.6): a first
//! read ([`survey`]) finds the changed Cells that are there and where the
//! others go, then [`SheetPass`] changes the records one at a time. The row
//! blocks ([MS-XLS] 2.4.78) that change get their `DBCell` again, and `Index`
//! (2.4.144), `Dimensions` (2.4.90) and `Row` (2.4.221) stay true.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};

use super::record::{Record, kind};
use super::records::{Records, broken};
use super::rows::{RK_REC, is_table_record};
use super::sheet::{
    BLOCK_ROWS, CellRecord, ROW_HEIGHT, ROW_RESERVED3, push_blank, push_entry, push_number,
};
use super::stylesheet::DEFAULT_XF;
use crate::error::fit;
use crate::le::{get_u32, u16_at};
use crate::memory::{Charge, MemoryBudget};
use crate::xlsx::edit_strings::Text;
use crate::{Error, ErrorKind, Location, Result};

/// The new content of a Cell; it keeps its Style.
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
    Bool(bool),
    /// A `BErr`.
    Error(u8),
}

/// The changed Cells of a Sheet, by row and column.
pub(super) type Cells = BTreeMap<(u16, u16), Written>;

/// [MS-XLS] 2.4.221 Row: `fDyZero` and `fGhostDirty`.
const ROW_HIDDEN: u32 = 0x20;
const ROW_FORMATTED: u32 = 0x80;
/// [MS-XLS] 2.4.127 Formula: where its `rgce` starts, and the Ptgs of a
/// shared or array Formula and of a data table, `PtgExp` and `PtgTbl`.
const RGCE: usize = 22;
const PTG_EXP_OR_TBL: [u8; 2] = [0x01, 0x02];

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
    cells: Cells,
    /// The XF of the changed Cells that are there.
    found: BTreeMap<(u16, u16), u16>,
    /// The changed Cells that are not there and are made, outside the new
    /// blocks.
    absent: Vec<(u16, u16)>,
    /// The row blocks of the file.
    blocks: Vec<Block>,
    /// The new `Row` records of the blocks of the file, by the position of
    /// the block.
    new_rows: BTreeMap<u64, Vec<u16>>,
    /// The new blocks, by the position each goes before.
    new_blocks: BTreeMap<u64, Vec<Block>>,
    /// The rows that take a new `Row` record.
    unmade: BTreeSet<u16>,
    /// The first and last column of the new Cells of each row.
    spans: BTreeMap<u16, (u16, u16)>,
    /// The XF of the formatted rows of the changed Cells.
    row_xf: BTreeMap<u16, u16>,
    /// `colFirst`, `colLast` and `ixfe` of each `ColInfo`.
    columns: Vec<(u16, u16, u16)>,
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
}

/// The Cells of a cell record: its row, then the column and the XF of each.
fn cells_of(record: u16, data: &[u8]) -> Option<(u16, impl Iterator<Item = (u16, u16)>)> {
    let (size, many) = match record {
        kind::MUL_RK => (RK_REC, true),
        kind::MUL_BLANK => (2, true),
        _ if super::cell_order::is_cell(record) => (2, false),
        _ => return None,
    };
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

/// Reads the Sheet at `position` and finds where the changes of `cells` go.
///
/// # Errors
///
/// [`ErrorKind::UnsupportedFormat`] for a changed Cell of a shared or array
/// Formula or of a data table; [`ErrorKind::Corrupt`] for a position without a
/// Sheet or a Sheet without EOF; [`ErrorKind::MemoryBudgetExceeded`] if the
/// blocks do not fit; [`ErrorKind::Io`] if reading fails.
pub(super) fn survey<R: Read + Seek>(
    records: &mut Records<R>,
    position: u64,
    name: &str,
    cells: Cells,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<SheetEdit> {
    records.seek(position)?;
    if records.next()? != Some(kind::BOF) {
        return Err(broken("a Sheet does not start with a BOF record"));
    }
    let rows: BTreeSet<u16> = cells.keys().map(|&(row, _)| row).collect();
    let edit = SheetEdit {
        cells,
        found: BTreeMap::new(),
        absent: Vec::new(),
        blocks: Vec::new(),
        new_rows: BTreeMap::new(),
        new_blocks: BTreeMap::new(),
        unmade: BTreeSet::new(),
        spans: BTreeMap::new(),
        row_xf: BTreeMap::new(),
        columns: Vec::new(),
        height: (ROW_HEIGHT, 0),
        table_end: 0,
        indexed: false,
        db_cells: 0,
        labels: 0,
    };
    let mut found = Survey {
        edit,
        rows,
        name,
        made: BTreeSet::new(),
        filled: BTreeSet::new(),
        block: None,
        has_cells: false,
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
        if depth == 0 {
            table_end.get_or_insert(at);
        }
        data.resize(records.left(), 0);
        records.read(&mut data)?;
        found.read(record, &data, at, charge, budget)?;
    }
    let Survey {
        mut edit,
        made,
        block,
        has_cells,
        ..
    } = found;
    if let Some(block) = block {
        charge.push(&mut edit.blocks, block, budget)?;
    }
    edit.table_end = table_end.unwrap_or_default();
    // Some producers write no Row record at all: then none is added.
    let with_rows = !edit.blocks.is_empty() || !has_cells;
    edit.place(&made, with_rows);
    Ok(edit)
}

/// What [`survey`] has found so far.
struct Survey<'a> {
    edit: SheetEdit,
    /// The rows of the changed Cells.
    rows: BTreeSet<u16>,
    /// The name of the Sheet, for errors.
    name: &'a str,
    /// Those of `rows` with a `Row` record.
    made: BTreeSet<u16>,
    /// The changed Cells with a content, which count over the blank ones
    /// (spec §9.2).
    filled: BTreeSet<(u16, u16)>,
    /// The row block open.
    block: Option<Block>,
    has_cells: bool,
}

impl Survey<'_> {
    /// Takes the record at `at` of the Sheet.
    fn read(
        &mut self,
        record: u16,
        data: &[u8],
        at: u64,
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
                let column = (u16_at(data, 0), u16_at(data, 2), u16_at(data, 6));
                charge.push(&mut edit.columns, column, budget)?;
            }
            kind::ROW if data.len() >= 16 => self.row(data, at)?,
            kind::DB_CELL => {
                edit.db_cells += 1;
                if let Some(block) = self.block.take() {
                    charge.push(&mut edit.blocks, block, budget)?;
                }
            }
            _ => self.cells(record, data)?,
        }
        Ok(())
    }

    fn row(&mut self, data: &[u8], at: u64) -> Result<()> {
        let row = u16_at(data, 0);
        let new = Block {
            start: at,
            first: row,
            last: row,
        };
        self.block.get_or_insert(new).add(row);
        if self.rows.contains(&row) {
            self.made.insert(row);
            let flags = get_u32(data, 12).unwrap_or_default();
            if flags & ROW_FORMATTED != 0 {
                let xf = fit((flags >> 16) & 0x0FFF, "ixfe")?;
                self.edit.row_xf.insert(row, xf);
            }
        }
        Ok(())
    }

    fn cells(&mut self, record: u16, data: &[u8]) -> Result<()> {
        let Some((row, cells)) = cells_of(record, data) else {
            return Ok(());
        };
        self.has_cells = true;
        let blank = matches!(record, kind::BLANK | kind::MUL_BLANK);
        let shared =
            record == kind::FORMULA && data.get(RGCE).is_some_and(|p| PTG_EXP_OR_TBL.contains(p));
        for (column, xf) in cells {
            let key = (row, column);
            if !self.edit.cells.contains_key(&key) {
                continue;
            }
            if shared {
                let at = Location::default()
                    .with_sheet(self.name)
                    .with_row(u32::from(row))
                    .with_column(column);
                let why = "changing a Cell of a shared or array Formula of an xls is not \
                           supported yet";
                return Err(Error::new(ErrorKind::UnsupportedFormat, why).with_location(at));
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
}

impl SheetEdit {
    /// Finds the rows and the blocks of the Cells to make, given the changed
    /// rows with a `Row` record.
    fn place(&mut self, made: &BTreeSet<u16>, with_rows: bool) {
        // Spec §9.6: emptying a Cell that is not there does not make it.
        let absent: Vec<(u16, u16)> = self
            .cells
            .iter()
            .filter(|&(at, value)| !self.found.contains_key(at) && *value != Written::Empty)
            .map(|(&at, _)| at)
            .collect();
        for &(row, column) in &absent {
            let span = self.spans.entry(row).or_insert((column, column));
            span.1 = column;
        }
        if with_rows {
            self.unmade = self
                .spans
                .keys()
                .filter(|row| !made.contains(row))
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
        // Those of the new blocks are written with them.
        self.absent = absent
            .into_iter()
            .filter(|(row, _)| !self.in_new_block(*row))
            .collect();
    }

    fn in_new_block(&self, row: u16) -> bool {
        self.unmade.contains(&row)
            && self
                .new_blocks
                .values()
                .flatten()
                .any(|block| (block.first..=block.last).contains(&row))
    }

    /// Gives each text its index in the Shared Strings Table: `index` takes it
    /// with the XF of its Cell.
    ///
    /// # Errors
    ///
    /// Those of `index`.
    pub(super) fn label(&mut self, mut index: impl FnMut(&Text, u16) -> Result<u32>) -> Result<()> {
        // The cells are read while `new_xf` reads the rest.
        let mut cells = std::mem::take(&mut self.cells);
        for (at, value) in &mut cells {
            if let Written::Text(text) = value {
                let xf = self.found.get(at).copied();
                let xf = xf.unwrap_or_else(|| self.new_xf(at.0, at.1));
                *value = Written::Label(index(text, xf)?);
            }
        }
        self.cells = cells;
        Ok(())
    }

    /// The XF of the Cell to make at `row` and `column` (spec §9.6, 12.0c,
    /// D9): that of the row if it has one, else that of the column.
    fn new_xf(&self, row: u16, column: u16) -> u16 {
        let of_column = || {
            let info = self.columns.iter();
            info.filter(|&&(first, last, _)| (first..=last).contains(&column))
                .map(|&(_, _, xf)| xf)
                .next()
        };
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
    /// The bytes that go before the current record, and their position.
    before: Vec<u8>,
    position: u64,
    /// How many of `edit.absent` are written.
    next_absent: usize,
    /// The changed Cells that are there and are written.
    done: BTreeSet<(u16, u16)>,
    block: Written32,
    /// The block of the file being read, and its `Row` records to add.
    last_row: u16,
    pending: &'a [u16],
    /// A Formula was dropped: its `String` goes too.
    drop_string: bool,
    /// The positions of the `DBCell` records written.
    pub(super) db_cells: Vec<u32>,
}

impl<'a> SheetPass<'a> {
    pub(super) fn new(edit: &'a SheetEdit, index: &'a [u32]) -> Self {
        Self {
            edit,
            index,
            before: Vec::new(),
            position: 0,
            next_absent: 0,
            done: BTreeSet::new(),
            block: Written32::default(),
            last_row: 0,
            pending: &[],
            drop_string: false,
            db_cells: Vec::new(),
        }
    }

    /// Changes the `data` of the record at `old` of the Sheet, not of a
    /// substream inside it, whose new position is `new`: the bytes to write
    /// before it, and whether it stays.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a position past the 4 bytes of its
    /// field.
    pub(super) fn record(
        &mut self,
        record: u16,
        data: &mut Vec<u8>,
        old: u64,
        new: u64,
    ) -> Result<(&[u8], bool)> {
        self.before.clear();
        self.position = new;
        self.insert(record, data, old)?;
        let dropped_string = std::mem::take(&mut self.drop_string) && record == kind::STRING;
        let kept = !dropped_string && self.change(record, data)?;
        if kept {
            let row = (data.len() >= 2).then(|| u16_at(data, 0));
            self.note(record, row, data.len());
        }
        Ok((&self.before, kept))
    }

    /// Writes what goes before the record at `old`.
    fn insert(&mut self, record: u16, data: &[u8], old: u64) -> Result<()> {
        let edit = self.edit;
        let block = edit.blocks.iter().find(|block| block.start == old);
        for new in edit.new_blocks.get(&old).map_or(&[][..], Vec::as_slice) {
            self.absent_before((new.first, 0))?;
            self.new_block(*new)?;
        }
        if let Some(block) = block {
            self.absent_before((block.first, 0))?;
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
            self.new_row(row)?;
            self.pending = rest;
        }
        if old == edit.table_end {
            return self.absent_before((u16::MAX, u16::MAX));
        }
        if let Some((row, mut cells)) = cells_of(record, data)
            && let Some((column, _)) = cells.next()
        {
            self.absent_before((row, column))?;
        } else if record == kind::DB_CELL {
            self.absent_before((self.last_row.saturating_add(1), 0))?;
        }
        Ok(())
    }

    /// Writes the Cells to make that come before `at`.
    fn absent_before(&mut self, at: (u16, u16)) -> Result<()> {
        let edit = self.edit;
        while let Some(&next) = edit.absent.get(self.next_absent)
            && next < at
        {
            self.next_absent += 1;
            self.new_cell(next)?;
        }
        Ok(())
    }

    fn new_cell(&mut self, at: (u16, u16)) -> Result<()> {
        let mut cells = Vec::new();
        let value = self.edit.cells.get(&at);
        let xf = self.edit.new_xf(at.0, at.1);
        push_value(&mut cells, at, xf, value.unwrap_or(&Written::Empty));
        self.cells(&cells, at.0)
    }

    /// Writes the records of `cells` of `row`.
    fn cells(&mut self, cells: &[CellRecord], row: u16) -> Result<()> {
        for record in cells.iter().flat_map(CellRecord::records) {
            self.write(record, row)?;
        }
        Ok(())
    }

    fn write(&mut self, record: &Record, row: u16) -> Result<()> {
        self.block.changed = true;
        self.note(record.kind, Some(row), record.data.len());
        record
            .write_to(&mut self.before)
            .map_err(|source| Error::io("cannot buffer a record", source))?;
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

    fn new_row(&mut self, row: u16) -> Result<()> {
        let (first, last) = self.edit.spans.get(&row).copied().unwrap_or_default();
        let (height, hidden) = self.edit.height;
        let record = Record::new(kind::ROW)
            .u16(row)
            .u16(first)
            .u16(last + 1)
            .u16(height)
            .u32(0)
            .u32(u32::from(DEFAULT_XF) << 16 | ROW_RESERVED3 | hidden);
        self.write(&record, row)
    }

    /// Writes a new block, its rows, its Cells and its `DBCell`.
    fn new_block(&mut self, block: Block) -> Result<()> {
        let edit = self.edit;
        // One of the file without its `DBCell` ends here.
        self.block = Written32::default();
        for &row in edit.unmade.range(block.first..=block.last) {
            self.new_row(row)?;
        }
        for &row in edit.unmade.range(block.first..=block.last) {
            for (&at, _) in edit.cells.range((row, 0)..=(row, u16::MAX)) {
                if edit.cells.get(&at) != Some(&Written::Empty) {
                    self.new_cell(at)?;
                }
            }
        }
        if edit.indexed {
            let mut data = Vec::new();
            self.db_cell(&mut data)?;
            let record = Record::new(kind::DB_CELL).bytes(&data);
            self.write(&record, 0)?;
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
    fn change(&mut self, record: u16, data: &mut Vec<u8>) -> Result<bool> {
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
            _ => return self.change_cells(record, data),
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

    fn change_cells(&mut self, record: u16, data: &[u8]) -> Result<bool> {
        let edit = self.edit;
        let Some((row, found)) = cells_of(record, data) else {
            return Ok(true);
        };
        let columns: Vec<u16> = found.map(|(column, _)| column).collect();
        let (Some(&first), Some(&last)) = (columns.first(), columns.last()) else {
            return Ok(true);
        };
        if edit
            .found
            .range((row, first)..=(row, last))
            .next()
            .is_none()
        {
            return Ok(true);
        }
        let mut cells = Vec::new();
        for (i, column) in columns.into_iter().enumerate() {
            let at = (row, column);
            if let Some(&xf) = edit.found.get(&at) {
                // The first record at its place takes it; the others go.
                if self.done.insert(at) {
                    let value = edit.cells.get(&at);
                    push_value(&mut cells, at, xf, value.unwrap_or(&Written::Empty));
                }
            } else if record == kind::MUL_RK {
                let entry = &data[4 + i * RK_REC..4 + (i + 1) * RK_REC];
                push_entry(&mut cells, at, [kind::RK, kind::MUL_RK], entry);
            } else {
                let entry = &data[4 + i * 2..6 + i * 2];
                push_entry(&mut cells, at, [kind::BLANK, kind::MUL_BLANK], entry);
            }
        }
        self.drop_string = record == kind::FORMULA;
        self.block.changed = true;
        self.cells(&cells, row)?;
        Ok(false)
    }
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
        Written::Number(number) => push_number(cells, at, xf, number),
        Written::Bool(value) => cells.push(bool_err(u8::from(value), 0)),
        Written::Error(code) => cells.push(bool_err(code, 1)),
        // [MS-XLS] 2.4.149 LabelSst.
        Written::Label(index) => {
            let record = Record::new(kind::LABEL_SST).u16(row).u16(column).u16(xf);
            cells.push(CellRecord::new(column, vec![record.u32(index)]));
        }
        Written::Text(_) => unreachable!("`label` gives each text its index"),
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
