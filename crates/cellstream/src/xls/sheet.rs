//! One Worksheet Substream being written ([MS-XLS] 2.1.7.20.5).
//!
//! The cell table (Row, cells and `DBCell` records) and the records after it
//! (`Window2`, `MergeCells`, EOF) go to the temporary file while the Sheet is
//! written. The records before the cell table need what is known only at
//! the end (Dimensions, the positions of the `DBCell` records in the
//! `Workbook` stream), so they are generated when the stream is assembled,
//! from a small summary kept in RAM.

use std::io::Write;

use super::cell::{CachedResult, FormulaCell, formula_records, ptg_exp, rk_number};
use super::container::{BIFF8, WORKSHEET};
use super::record::{Record, kind};
use super::rows::RK_REC;
use super::stylesheet::{DEFAULT_XF, ICV_FOREGROUND};
use crate::arrays::ArrayRanges;
use crate::columns::{DigitWidth, FrozenPanes};
use crate::error::fit;
use crate::grid::Grid;
use crate::memory::MemoryBudget;
use crate::merges::MergedRanges;
use crate::reader::WidthRange;
use crate::{CellInput, CellRange, Error, Location, PageOrientation, Result, SheetVisibility};

/// [MS-XLS] 2.2.1: the grid of BIFF8.
pub(crate) const MAX_ROW: u32 = 65_535;
pub(crate) const MAX_COLUMN: u16 = 255;
/// [MS-XLS] 2.4.78 `DBCell`: rows per block.
pub(super) const BLOCK_ROWS: u32 = 32;
/// [MS-XLS] 2.4.168: ranges per `MergeCells` record.
const MERGES_PER_RECORD: usize = 1026;
/// The grid of BIFF8.
pub(crate) const GRID: Grid = Grid {
    last_row: MAX_ROW,
    last_column: MAX_COLUMN,
    name: "the grid of 65,536 rows by 256 columns",
};
/// Row height of an Arial 10 sheet, in twips.
pub(super) const ROW_HEIGHT: u16 = 255;
/// Bytes of a Row record, header included.
const ROW_RECORD_LEN: usize = 20;
/// Bytes of the `DBCell` record of a full block, header included: `dbRtrw`
/// and an offset per row.
const DB_CELL_LEN: usize = 4 + 4 + 2 * BLOCK_ROWS as usize;
/// Bytes of an Index record without its `rgibRw`, header included.
const INDEX_FIXED_LEN: u64 = 4 + 16;
/// [MS-XLS] 2.4.351 `WsBool`: `fShowAutoBreaks`, `fRowSumsBelow`,
/// `fColSumsRight`.
const WS_BOOL_FLAGS: u16 = 0x00C1;
/// Spec §5.4: the default width of a column, in characters.
pub(super) const DEFAULT_COLUMN_WIDTH: u16 = 8;
/// [MS-XLS] 2.4.221 Row: `reserved3`, which must be 1, with `ixfe` 0.
pub(super) const ROW_RESERVED3: u32 = 0x0100;
/// [MS-XLS] 2.4.346 Window2: gridlines, headings, zeros, default gridline
/// colour, outline symbols.
const WINDOW2_FLAGS: u16 = 0x00B6;
/// [MS-XLS] 2.4.346 Window2: `fSelected` and `fPaged`, of the selected Sheet.
const WINDOW2_SELECTED: u16 = 0x0600;
/// [MS-XLS] 2.4.346 Window2: `fFrozenRt` and `fFrozenNoSplit`, as Excel sets
/// them for panes frozen without a split before.
const WINDOW2_FROZEN: u16 = 0x0108;
/// [MS-XLS] 2.4.257 Setup: `fPortrait`, `fNoPls` and `fNoOrient`.
pub(super) const SETUP_PORTRAIT: u16 = 0x0002;
pub(super) const SETUP_NO_PLS: u16 = 0x0004;
pub(super) const SETUP_NO_ORIENT: u16 = 0x0040;
/// [MS-XLS] 2.4.257 Setup: the `iPaperSize` of A4.
const PAPER_A4: u16 = 9;
/// [MS-XLS] 2.4.53 `ColInfo`: `fHidden` and `fUserSet`.
pub(super) const COL_INFO_HIDDEN: u16 = 0b01;
pub(super) const COL_INFO_USER_SET: u16 = 0b10;
/// Bytes kept for a Sheet until `finish` besides its name and its
/// `ColInfo` records: the summary and its offsets.
const SHEET_ESTIMATE: usize = 64;
/// Bytes of one `ColInfo` record kept until `finish`: the record, its data
/// and the allocator header.
const COL_INFO_ESTIMATE: usize = 64;

/// The records of a cell of a row, ready to write: the cell record, then
/// those that follow it (the `String` of a Formula and its `Continue`). A
/// `MulRk` or `MulBlank` holds the cells up to `last_column`.
pub(crate) struct CellRecord {
    column: u16,
    last_column: u16,
    records: Vec<Record>,
}

impl CellRecord {
    /// The records of the cell at `column`.
    pub(crate) fn new(column: u16, records: Vec<Record>) -> Self {
        Self {
            column,
            last_column: column,
            records,
        }
    }

    pub(crate) fn records(&self) -> &[Record] {
        &self.records
    }
}

/// The `MergeCells` records of `ranges` ([MS-XLS] 2.4.168).
pub(super) fn merge_records(ranges: &[CellRange]) -> Result<Vec<Record>> {
    let record = |chunk: &[CellRange]| {
        let count: u16 = fit(chunk.len(), "cmcs")?;
        let mut record = Record::new(kind::MERGE_CELLS).u16(count);
        for range in chunk {
            // [MS-XLS] 2.5.208 Ref8.
            record = record
                .u16(fit(range.first_row(), "rwFirst")?)
                .u16(fit(range.last_row(), "rwLast")?)
                .u16(range.first_column())
                .u16(range.last_column());
        }
        Ok(record)
    };
    ranges.chunks(MERGES_PER_RECORD).map(record).collect()
}

/// Adds an empty cell to `cells`, those before it in the row: a `Blank` or
/// part of a `MulBlank` ([MS-XLS] 2.4.20, 2.4.174).
pub(crate) fn push_blank(cells: &mut Vec<CellRecord>, at: (u16, u16), xf: u16) {
    let kinds = [kind::BLANK, kind::MUL_BLANK];
    push_entry(cells, at, kinds, &xf.to_le_bytes());
}

/// Adds a Number checked by [`number`](super::cell::number) to `cells`,
/// those before it in the row: an `RK` or part of a `MulRk` ([MS-XLS]
/// 2.4.220, 2.4.175) if an `RkNumber` holds it, else a `Number` (2.4.180).
pub(crate) fn push_number(cells: &mut Vec<CellRecord>, at: (u16, u16), xf: u16, value: f64) {
    if let Some(rk) = rk_number(value) {
        // [MS-XLS] 2.5.218 RkRec.
        let mut entry = [0; RK_REC];
        entry[..2].copy_from_slice(&xf.to_le_bytes());
        entry[2..].copy_from_slice(&rk.to_le_bytes());
        push_entry(cells, at, [kind::RK, kind::MUL_RK], &entry);
    } else {
        let (row, column) = at;
        let record = Record::new(kind::NUMBER).u16(row).u16(column).u16(xf);
        cells.push(CellRecord::new(column, vec![record.f64(value)]));
    }
}

/// Adds the cell at `row` and `column` to `cells`: a record of type
/// `single` with `entry`, its XF index and its value, or one more entry of
/// the record of the cell beside it, which becomes a `many`.
pub(super) fn push_entry(
    cells: &mut Vec<CellRecord>,
    (row, column): (u16, u16),
    [single, many]: [u16; 2],
    entry: &[u8],
) {
    if let Some(beside) = cells.last_mut()
        && beside.last_column + 1 == column
        && let [record] = beside.records.as_mut_slice()
        && (record.kind == single || record.kind == many)
    {
        if record.kind == many {
            // The `colLast` of the entries so far.
            record.data.truncate(record.data.len() - 2);
        }
        record.kind = many;
        record.data.extend(entry);
        record.data.extend(column.to_le_bytes());
        beside.last_column = column;
        return;
    }
    let record = Record::new(single).u16(row).u16(column).bytes(entry);
    cells.push(CellRecord::new(column, vec![record]));
}

/// The current row block: up to 32 consecutive rows ([MS-XLS] 2.4.78).
#[derive(Default)]
struct Block {
    /// `row / 32` of its rows.
    number: u32,
    rows: Vec<BlockRow>,
    cells: Vec<u8>,
    /// Bytes reserved in the Memory Budget.
    reserved: usize,
}

/// A row of the current block.
struct BlockRow {
    row: u16,
    first_column: u16,
    /// One past the last column.
    end_column: u16,
    /// Where its cells start in `Block::cells`.
    start: usize,
}

/// The rows and columns with a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UsedRange {
    first_row: u32,
    last_row: u32,
    first_column: u16,
    last_column: u16,
}

/// What the assembly needs of a closed Sheet.
pub(crate) struct SheetSummary {
    pub(crate) name: String,
    pub(crate) visibility: SheetVisibility,
    frozen_panes: FrozenPanes,
    page_orientation: Option<PageOrientation>,
    col_infos: Vec<Record>,
    used: Option<UsedRange>,
    /// Offsets of the `DBCell` records from the start of the cell table.
    db_cells: Vec<u32>,
    /// Bytes in the temporary file: the cell table, then the records after
    /// the [`window`](Self::window) that goes between the two.
    pub(crate) cells_len: u64,
    pub(crate) tail_len: u64,
}

impl SheetSummary {
    /// The bytes after the [`head`](Self::head).
    pub(crate) fn body_len(&self) -> u64 {
        let window: u64 = self.window(false).iter().map(Record::len).sum();
        self.cells_len + window + self.tail_len
    }

    /// [MS-XLS] 2.4.346 `Window2`, and 2.4.189 `Pane` with frozen panes: only
    /// the active Sheet is `selected`, which is known when the last one has
    /// started.
    pub(crate) fn window(&self, selected: bool) -> Vec<Record> {
        let FrozenPanes { rows, columns } = self.frozen_panes;
        // The Writer checked the rows against the 65,536 of the grid.
        let rows = u16::try_from(rows).unwrap_or(u16::MAX);
        let frozen = (rows, columns) != (0, 0);
        let mut flags = WINDOW2_FLAGS;
        if selected {
            flags |= WINDOW2_SELECTED;
        }
        if frozen {
            flags |= WINDOW2_FROZEN;
        }
        let mut records = vec![
            Record::new(kind::WINDOW2)
                .u16(flags)
                .u16(0) // rwTop
                .u16(0) // colLeft
                .u16(u16::from(ICV_FOREGROUND)) // icvHdr
                .u16(0)
                .u16(0) // wScaleSLV
                .u16(0) // wScaleNormal
                .u16(0)
                .u16(0),
        ];
        if frozen {
            // [MS-XLS] 2.5.202 PaneType: the last pane is the active one.
            let active = match (rows, columns) {
                (0, _) => 1,
                (_, 0) => 2,
                _ => 0,
            };
            records.push(
                Record::new(kind::PANE)
                    .u16(columns) // x
                    .u16(rows) // y
                    .u16(rows) // rwTop
                    .u16(columns) // colLeft
                    .u16(active), // pnnAcct, then a reserved byte
            );
        }
        records
    }

    /// The records before the cell table, for a Sheet whose BOF is at
    /// `start` in the `Workbook` stream.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a `FilePointer` beyond 4 GiB, which
    /// the limit of the container prevents.
    pub(crate) fn head(&self, start: u64) -> Result<Vec<Record>> {
        let mut records = vec![
            bof(WORKSHEET),
            // Index, filled below once the length of the head is known.
            Record::new(kind::INDEX),
            // GLOBALS of [MS-XLS] 2.1.7.20.6.
            Record::new(kind::CALC_MODE).u16(1),
            Record::new(kind::CALC_COUNT).u16(100),
            Record::new(kind::CALC_REF_MODE).u16(1),
            Record::new(kind::CALC_ITER).u16(0),
            Record::new(kind::CALC_DELTA).f64(0.001),
            Record::new(kind::CALC_SAVE_RECALC).u16(1),
            Record::new(kind::PRINT_ROW_COL).u16(0),
            Record::new(kind::PRINT_GRID).u16(0),
            Record::new(kind::GRID_SET).u16(1),
            Record::new(kind::GUTS).u16(0).u16(0).u16(0).u16(0),
            Record::new(kind::DEFAULT_ROW_HEIGHT).u16(0).u16(ROW_HEIGHT),
            Record::new(kind::WS_BOOL).u16(WS_BOOL_FLAGS),
            // PAGESETUP: empty Header and Footer.
            Record::new(kind::HEADER),
            Record::new(kind::FOOTER),
            Record::new(kind::H_CENTER).u16(0),
            Record::new(kind::V_CENTER).u16(0),
            setup(self.page_orientation),
        ];
        let def_col_width = records.len();
        // COLUMNS: DefColWidth then ColInfo.
        records.push(Record::new(kind::DEF_COL_WIDTH).u16(DEFAULT_COLUMN_WIDTH));
        records.extend(self.col_infos.iter().cloned());
        let (first_row, end_row, first_column, end_column) = self.used.map_or((0, 0, 0, 0), |u| {
            (
                u.first_row,
                u.last_row + 1,
                u.first_column,
                u.last_column + 1,
            )
        });
        // [MS-XLS] 2.4.90 Dimensions, never 1-based (spec §9.2).
        records.push(
            Record::new(kind::DIMENSIONS)
                .u32(first_row)
                .u32(end_row)
                .u16(first_column)
                .u16(end_column)
                .u16(0),
        );
        let index_len = INDEX_FIXED_LEN + 4 * self.db_cells.len() as u64;
        let before = |i: usize| -> u64 {
            records[..i]
                .iter()
                .map(|r| {
                    if r.kind == kind::INDEX {
                        index_len
                    } else {
                        r.len()
                    }
                })
                .sum()
        };
        let def_col_width_at = start + before(def_col_width);
        let cell_table = start + before(records.len());
        // [MS-XLS] 2.4.144 Index.
        let mut index = Record::new(kind::INDEX)
            .u32(0)
            .u32(first_row)
            .u32(end_row)
            .u32(file_pointer(def_col_width_at)?);
        for &offset in &self.db_cells {
            index = index.u32(file_pointer(cell_table + u64::from(offset))?);
        }
        records[1] = index;
        Ok(records)
    }
}

/// [MS-OSHARED] 2.2.1.5 `FilePointer`: the stream stays below 2 GiB.
fn file_pointer(offset: u64) -> Result<u32> {
    fit(offset, "FilePointer")
}

/// [MS-XLS] 2.4.21 BOF of a substream of type `dt`.
pub(crate) fn bof(dt: u16) -> Record {
    // fWin, fWinAny and verXLHigh; then verLowestBiff 6 and verLastXLSaved.
    // Both versions are 7 (Excel 2013), the highest value of the table: with
    // 0 Excel desktop repairs a Formula whose result is a blank string
    // (spec §9.2, phase 3 checklist).
    const EXCEL_2013: u32 = 7;
    Record::new(kind::BOF)
        .u16(BIFF8)
        .u16(dt)
        .u16(0) // rupBuild
        .u16(0x07CC) // rupYear
        .u32(0b1001 | EXCEL_2013 << 14)
        .u32(6 | EXCEL_2013 << 8)
}

/// [MS-XLS] 2.4.257 Setup: A4 with an `orientation` (spec §9.2), without one
/// fNoPls, no printer settings.
fn setup(orientation: Option<PageOrientation>) -> Record {
    let (paper, flags) = match orientation {
        None => (0, SETUP_PORTRAIT | SETUP_NO_PLS),
        Some(PageOrientation::Portrait) => (PAPER_A4, SETUP_PORTRAIT),
        Some(PageOrientation::Landscape) => (PAPER_A4, 0),
    };
    Record::new(kind::SETUP)
        .u16(paper) // iPaperSize
        .u16(100) // iScale
        .u16(1) // iPageStart
        .u16(1) // iFitWidth
        .u16(1) // iFitHeight
        .u16(flags)
        .u16(0) // iRes
        .u16(0) // iVRes
        .f64(0.5) // numHdr
        .f64(0.5) // numFtr
        .u16(1) // iCopies
}

/// The Sheet being written.
pub(crate) struct Sheet {
    name: String,
    pub(crate) visibility: SheetVisibility,
    pub(crate) frozen_panes: FrozenPanes,
    pub(crate) page_orientation: Option<PageOrientation>,
    col_infos: Vec<Record>,
    /// The pixels of the columns without a `ColInfo`.
    default_width: u16,
    /// The digits of the Normal font, which the pixels are written in.
    digit: DigitWidth,
    merges: MergedRanges,
    /// The ranges of array Formulas that rows not yet written can be in
    /// (spec §9.2).
    pub(crate) arrays: ArrayRanges,
    block: Block,
    db_cells: Vec<u32>,
    used: Option<UsedRange>,
    last_row: Option<u32>,
    /// Bytes of the cell table written so far.
    written: u64,
}

impl Sheet {
    /// A new visible Sheet. `widths` are already validated, `default_width` is in pixels, of the
    /// Normal font of digits `digit`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a width beyond `coldx`, which the
    /// validation of the widths prevents.
    pub(crate) fn new(
        name: String,
        widths: &[(u16, f64)],
        default_width: u16,
        digit: DigitWidth,
    ) -> Result<Self> {
        Ok(Self {
            name,
            visibility: SheetVisibility::Visible,
            frozen_panes: FrozenPanes::default(),
            page_orientation: None,
            col_infos: col_infos(widths, default_width, digit)?,
            default_width,
            digit,
            merges: MergedRanges::default(),
            arrays: ArrayRanges::default(),
            block: Block::default(),
            db_cells: Vec::new(),
            used: None,
            last_row: None,
            written: 0,
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The Location of this Sheet, for errors.
    pub(crate) fn location(&self) -> Location {
        Location::default().with_sheet(self.name())
    }

    /// Bytes this Sheet keeps until `finish`, for the Memory Budget.
    pub(crate) fn estimate(&self) -> usize {
        self.name.len() + SHEET_ESTIMATE + self.col_infos.len() * COL_INFO_ESTIMATE
    }

    /// The last row written, if any.
    pub(crate) fn last_row(&self) -> Option<u32> {
        self.last_row
    }

    /// Checks a merged range against the grid, the other ranges, the rows
    /// already written (spec §5.5) and the array Formulas (§5.2).
    pub(crate) fn check_merge(&self, range: CellRange) -> Result<()> {
        self.merges.check(range, self.last_row, GRID)?;
        self.arrays.check_merge(range)
    }

    pub(crate) fn add_merge(&mut self, range: CellRange, budget: &mut MemoryBudget) -> Result<()> {
        self.merges.add(range, budget)
    }

    /// Before the Cells of a row of the caller.
    pub(crate) fn start_row(&mut self) {
        self.arrays.start_row(self.last_row);
    }

    /// Checks a Cell of that row against the array Formulas and the merged
    /// ranges, and takes its array range.
    pub(crate) fn take_array(
        &mut self,
        at: (u32, u16),
        input: &CellInput<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.arrays.take(at, input, GRID, &self.merges, budget)
    }

    /// Appends a row of the caller, after the rows between it and the last
    /// one that an array range covers.
    pub(crate) fn add_row(
        &mut self,
        row: u32,
        cells: Vec<CellRecord>,
        out: &mut impl Write,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.fill_array_rows(row, out, budget)?;
        self.write_row(row, cells, out, budget)
    }

    /// Writes the rows before `until` that hold Cells of an array range only.
    fn fill_array_rows(
        &mut self,
        until: u32,
        out: &mut impl Write,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut row = self.last_row.map_or(0, |last| last + 1);
        // Every open range starts at a row already written, or at `until`:
        // the rows they cover follow one another.
        while row < until
            && self
                .arrays
                .ranges()
                .iter()
                .any(|range| (range.first_row()..=range.last_row()).contains(&row))
        {
            self.write_row(row, Vec::new(), out, budget)?;
            row += 1;
        }
        Ok(())
    }

    /// Adds to `cells` the Cells of the array ranges in `row` that the caller
    /// did not write: a `Formula` without result (spec §9.2). The first Cell
    /// of a range is always among `cells`.
    fn fill_array_cells(&self, row: u32, cells: &mut Vec<CellRecord>) -> Result<()> {
        let given = cells.len();
        for range in self.arrays.ranges() {
            if !(range.first_row()..=range.last_row()).contains(&row) {
                continue;
            }
            let exp = ptg_exp(fit(range.first_row(), "rw")?, range.first_column());
            for column in range.first_column()..=range.last_column() {
                let written = cells
                    .get(..given)
                    .is_some_and(|c| c.binary_search_by_key(&column, |c| c.column).is_ok());
                if written {
                    continue;
                }
                let records = formula_records(FormulaCell {
                    row: fit(row, "rw")?,
                    column,
                    xf: DEFAULT_XF,
                    result: CachedResult::Empty,
                    rgce: &exp,
                    extra: &[],
                    units: &[],
                    fill: false,
                    always_calc: false,
                })?;
                cells.push(CellRecord::new(column, records));
            }
        }
        if cells.len() > given {
            cells.sort_unstable_by_key(|cell| cell.column);
        }
        Ok(())
    }

    /// Appends a non-empty row; flushes the previous block to `out` when
    /// `row` starts a new one.
    fn write_row(
        &mut self,
        row: u32,
        mut cells: Vec<CellRecord>,
        out: &mut impl Write,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.fill_array_cells(row, &mut cells)?;
        self.last_row = Some(row);
        let (Some(first), Some(last)) = (cells.first(), cells.last()) else {
            return Ok(());
        };
        let (first, last) = (first.column, last.last_column);
        if self.block.rows.is_empty() {
            self.block.number = row / BLOCK_ROWS;
        } else if row / BLOCK_ROWS != self.block.number {
            self.flush(out, budget)?;
            self.block.number = row / BLOCK_ROWS;
        }
        let bytes: usize = cells
            .iter()
            .flat_map(|c| &c.records)
            .map(|record| 4 + record.data.len())
            .sum();
        let reserve = bytes + ROW_RECORD_LEN;
        budget.reserve(reserve)?;
        self.block.reserved += reserve;
        let start = self.block.cells.len();
        for record in cells.iter().flat_map(|c| &c.records) {
            record
                .write_to(&mut self.block.cells)
                .map_err(|e| Error::io("cannot buffer a row", e))?;
        }
        self.block.rows.push(BlockRow {
            row: fit(row, "rw")?,
            first_column: first,
            end_column: last + 1,
            start,
        });
        self.used = Some(match self.used {
            None => UsedRange {
                first_row: row,
                last_row: row,
                first_column: first,
                last_column: last,
            },
            Some(used) => UsedRange {
                last_row: row,
                first_column: used.first_column.min(first),
                last_column: used.last_column.max(last),
                ..used
            },
        });
        Ok(())
    }

    /// Writes the block: its Row records, its cells and a `DBCell` record.
    fn flush(&mut self, out: &mut impl Write, budget: &mut MemoryBudget) -> Result<()> {
        if self.block.rows.is_empty() {
            return Ok(());
        }
        let failed = |source| Error::io("cannot write a Sheet to a temporary file", source);
        let mut bytes = Vec::with_capacity(
            ROW_RECORD_LEN * self.block.rows.len() + self.block.cells.len() + DB_CELL_LEN,
        );
        for row in &self.block.rows {
            // [MS-XLS] 2.4.221 Row: default height, reserved3 1, ixfe 15.
            Record::new(kind::ROW)
                .u16(row.row)
                .u16(row.first_column)
                .u16(row.end_column)
                .u16(ROW_HEIGHT)
                .u16(0)
                .u16(0)
                .u32((u32::from(DEFAULT_XF) << 16) | ROW_RESERVED3)
                .write_to(&mut bytes)
                .map_err(failed)?;
        }
        bytes.extend(&self.block.cells);
        // [MS-XLS] 2.4.78 DBCell: back to the first Row record, then from
        // the end of the first Row record to the first cell of each row.
        let rows = self.block.rows.len();
        let to_first_row: u32 = fit(bytes.len(), "dbRtrw")?;
        let mut db_cell = Record::new(kind::DB_CELL).u32(to_first_row);
        let mut previous = None;
        for &BlockRow { start, .. } in &self.block.rows {
            let offset = match previous {
                None => (rows - 1) * ROW_RECORD_LEN,
                Some(previous) => start - previous,
            };
            // Spec §9.2: past 65,535 bytes of cells in the previous row (a
            // long Cached Result String), 0, as Excel writes it
            // (excel-rgdb-overflow.xls); [MS-XLS] does not say.
            let offset = u16::try_from(offset).ok().unwrap_or_default();
            db_cell = db_cell.u16(offset);
            previous = Some(start);
        }
        db_cell.write_to(&mut bytes).map_err(failed)?;
        self.db_cells.push(fit(
            self.written + bytes.len() as u64 - db_cell.len(),
            "the offset of a DBCell",
        )?);
        out.write_all(&bytes).map_err(failed)?;
        self.written += bytes.len() as u64;
        budget.release(self.block.reserved);
        budget.reserve(4)?;
        self.block = Block::default();
        Ok(())
    }

    /// Writes the last block and the records after the
    /// [`window`](SheetSummary::window) that follows the cell table, and
    /// returns what the assembly needs.
    pub(crate) fn close(
        mut self,
        out: &mut impl Write,
        budget: &mut MemoryBudget,
    ) -> Result<SheetSummary> {
        self.fill_array_rows(MAX_ROW + 1, out, budget)?;
        self.arrays.release(budget);
        self.flush(out, budget)?;
        let failed = |source| Error::io("cannot write a Sheet to a temporary file", source);
        let mut tail = Vec::new();
        // [MS-XLS] 2.4.98 DxGCol: as Excel, only when the default width is
        // not the one of DefColWidth, 64 or 72 px (spec §9.2).
        if self.default_width != self.digit.default_pixels() {
            let width = self.digit.width_256ths(self.default_width);
            Record::new(kind::DX_GCOL)
                .u16(fit(width, "dxgCol")?)
                .write_to(&mut tail)
                .map_err(failed)?;
        }
        for record in merge_records(self.merges.ranges())? {
            record.write_to(&mut tail).map_err(failed)?;
        }
        Record::new(kind::EOF).write_to(&mut tail).map_err(failed)?;
        out.write_all(&tail).map_err(failed)?;
        self.merges.release(budget);
        Ok(SheetSummary {
            name: self.name,
            visibility: self.visibility,
            frozen_panes: self.frozen_panes,
            page_orientation: self.page_orientation,
            col_infos: self.col_infos,
            used: self.used,
            db_cells: self.db_cells,
            cells_len: self.written,
            tail_len: tail.len() as u64,
        })
    }
}

/// Spec §5.4: the `ColInfo` records of the widths in characters, adjacent
/// equal columns in one record, the default width, in pixels, left out.
fn col_infos(widths: &[(u16, f64)], default: u16, digit: DigitWidth) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for WidthRange {
        first,
        last,
        pixels: px,
    } in digit.runs(widths, default)
    {
        let coldx: u16 = fit(digit.width_256ths(px), "coldx")?;
        // [MS-XLS] 2.4.53: fHidden for 0 characters, fUserSet always.
        let flags = if px == 0 {
            COL_INFO_HIDDEN | COL_INFO_USER_SET
        } else {
            COL_INFO_USER_SET
        };
        records.push(
            Record::new(kind::COL_INFO)
                .u16(first)
                .u16(last)
                .u16(coldx)
                .u16(DEFAULT_XF)
                .u16(flags)
                .u16(0),
        );
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;
    use crate::memory::budget;
    use crate::xls::record::MAX_DATA;

    // [MS-XLS] 2.4.21 BOF: verXLHigh and verLastXLSaved are 7 (Excel 2013).
    // With 0 Excel desktop repairs a `=""` Formula (phase 3 checklist).
    #[test]
    fn bof_declares_excel_2013() {
        let record = bof(WORKSHEET);
        assert_eq!(record.kind, kind::BOF);
        assert_eq!(
            record.data,
            [
                0x00, 0x06, // vers
                0x10, 0x00, // dt
                0x00, 0x00, // rupBuild
                0xCC, 0x07, // rupYear
                0x09, 0xC0, 0x01, 0x00, // fWin, fWinAny, verXLHigh 7
                0x06, 0x07, 0x00, 0x00, // verLowestBiff 6, verLastXLSaved 7
            ]
        );
    }

    // Spec §5.4, [MS-XLS] 2.4.53 ColInfo: the widths measured in the Excel
    // fixtures (tests/files/excel/README.md).
    #[test]
    fn widths_as_coldx() {
        let widths = [
            (0, 0.0),
            (1, 0.5),
            (2, 1.0),
            (3, 2.0),
            (4, 8.43),
            (5, 10.0),
            (6, 15.5),
            (7, 50.0),
            (8, 100.0),
            (9, 255.0),
        ];
        let records = col_infos(&widths, 64, DigitWidth::default()).unwrap();
        let coldx: Vec<(u16, u16, u16)> = records
            .iter()
            .map(|r| {
                let v = |i: usize| u16::from_le_bytes([r.data[i], r.data[i + 1]]);
                (v(0), v(4), v(8))
            })
            .collect();
        assert_eq!(
            coldx,
            [
                (0, 0, 0b11),
                (1, 219, 0b10),
                (2, 438, 0b10),
                (3, 694, 0b10),
                (5, 2742, 0b10),
                (6, 4169, 0b10),
                (7, 12982, 0b10),
                (8, 25782, 0b10),
                (9, 65462, 0b10),
            ]
        );
    }

    // Spec §5.4: adjacent equal widths share one [MS-XLS] 2.4.53 ColInfo.
    #[test]
    fn equal_adjacent_widths_share_a_record() {
        let widths = [(3, 10.0), (1, 10.0), (2, 10.0), (5, 10.0)];
        let records = col_infos(&widths, 64, DigitWidth::default()).unwrap();
        let ranges: Vec<(u8, u8)> = records.iter().map(|r| (r.data[0], r.data[2])).collect();
        assert_eq!(ranges, [(1, 3), (5, 5)]);
    }

    fn sheet(widths: &[(u16, f64)]) -> Sheet {
        Sheet::new("S".into(), widths, 64, DigitWidth::default()).unwrap()
    }

    fn cell(column: u16) -> CellRecord {
        CellRecord::new(
            column,
            vec![Record::new(kind::BLANK).u16(0).u16(column).u16(DEFAULT_XF)],
        )
    }

    // [MS-XLS] 2.4.78: one DBCell per block of 32 rows, with the offsets of
    // the first cell of each row.
    #[test]
    fn row_blocks_and_db_cells() {
        let mut budget = budget();
        let mut sheet = sheet(&[]);
        let mut out = Vec::new();
        sheet
            .add_row(0, vec![cell(0), cell(3)], &mut out, &mut budget)
            .unwrap();
        sheet
            .add_row(5, vec![cell(1)], &mut out, &mut budget)
            .unwrap();
        sheet
            .add_row(40, vec![cell(2)], &mut out, &mut budget)
            .unwrap();
        let summary = sheet.close(&mut out, &mut budget).unwrap();
        assert_eq!(
            summary.used,
            Some(UsedRange {
                first_row: 0,
                last_row: 40,
                first_column: 0,
                last_column: 3,
            })
        );
        assert_eq!(summary.db_cells.len(), 2);
        // First block: 2 Row records (40) and 3 Blank records (30).
        assert_eq!(summary.db_cells[0], 70);
        let db = &out[70..70 + 4 + 8];
        assert_eq!(u16::from_le_bytes([db[0], db[1]]), kind::DB_CELL);
        assert_eq!(u32::from_le_bytes(db[4..8].try_into().unwrap()), 70);
        assert_eq!(u16::from_le_bytes([db[8], db[9]]), 20);
        assert_eq!(u16::from_le_bytes([db[10], db[11]]), 20);
        assert_eq!(budget.used(), 2 * 4);
    }

    // [MS-XLS] 2.4.78 `rgdb` holds 2 bytes. Past 65,535 bytes of cells in a
    // row (a long Cached Result String), Excel writes 0, as cellstream
    // does: excel-rgdb-overflow.xls, spec §9.2.
    #[test]
    fn a_row_beyond_rgdb_gets_offset_0() {
        let mut budget = MemoryBudget::new(crate::DEFAULT_MEMORY_BUDGET).unwrap();
        let mut sheet = sheet(&[]);
        let mut out = Vec::new();
        let mut long = cell(0);
        for _ in 0..8 {
            long.records
                .push(Record::new(kind::CONTINUE).bytes(&[0; MAX_DATA]));
        }
        sheet.add_row(0, vec![long], &mut out, &mut budget).unwrap();
        for row in 1..3 {
            sheet
                .add_row(row, vec![cell(0)], &mut out, &mut budget)
                .unwrap();
        }
        let summary = sheet.close(&mut out, &mut budget).unwrap();
        let at = usize::try_from(summary.db_cells[0]).unwrap();
        let rgdb: Vec<u16> = out[at + 8..at + 14]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(rgdb, [40, 0, 10]);
    }

    // Spec §5.5, [MS-XLS] 2.2.1: a merged range inside the grid, apart from
    // the other ranges and below the rows already written.
    #[test]
    fn merges_are_checked() {
        let mut budget = budget();
        let mut sheet = sheet(&[]);
        let range = |r0, c0, r1, c1| CellRange::new(r0, c0, r1, c1).unwrap();
        sheet.check_merge(range(1, 0, 2, 1)).unwrap();
        sheet.add_merge(range(1, 0, 2, 1), &mut budget).unwrap();
        for (bad, kind) in [
            (range(2, 1, 3, 2), ErrorKind::LimitExceeded),
            (range(4, 4, 4, 4), ErrorKind::LimitExceeded),
            (range(0, 0, 65_536, 0), ErrorKind::LimitExceeded),
            (range(0, 255, 0, 256), ErrorKind::LimitExceeded),
        ] {
            assert_eq!(sheet.check_merge(bad).unwrap_err().kind(), kind);
        }
        // A tall range, then ranges that touch it from every side.
        sheet.add_merge(range(20, 5, 40, 6), &mut budget).unwrap();
        for (bad, ok) in [
            (range(40, 6, 41, 7), false),
            (range(10, 4, 20, 5), false),
            (range(30, 0, 30, 255), false),
            (range(41, 5, 42, 6), true),
            (range(20, 7, 40, 8), true),
            (range(10, 5, 19, 6), true),
        ] {
            assert_eq!(sheet.check_merge(bad).is_ok(), ok, "{bad:?}");
        }
        let mut out = Vec::new();
        sheet
            .add_row(10, vec![cell(0)], &mut out, &mut budget)
            .unwrap();
        assert_eq!(
            sheet.check_merge(range(10, 5, 11, 6)).unwrap_err().kind(),
            ErrorKind::Usage
        );
        sheet.check_merge(range(11, 5, 12, 6)).unwrap();
    }

    // [MS-XLS] 2.4.144: the Index points at DefColWidth and at each DBCell.
    #[test]
    fn index_points_into_the_stream() {
        let mut budget = budget();
        let mut sheet = sheet(&[(1, 20.0)]);
        let mut out = Vec::new();
        for row in [0, 33] {
            sheet
                .add_row(row, vec![cell(0)], &mut out, &mut budget)
                .unwrap();
        }
        let summary = sheet.close(&mut out, &mut budget).unwrap();
        let start = 1000;
        let head = summary.head(start).unwrap();
        let mut stream = vec![0; 1000];
        for record in &head {
            record.write_to(&mut stream).unwrap();
        }
        let cell_table = stream.len();
        stream.extend(&out);
        let index = &head[1];
        let at = |i: usize| u32::from_le_bytes(index.data[i..i + 4].try_into().unwrap()) as usize;
        assert_eq!((at(4), at(8)), (0, 34));
        assert_eq!(
            u16::from_le_bytes([stream[at(12)], stream[at(12) + 1]]),
            kind::DEF_COL_WIDTH
        );
        for k in 0..2 {
            let db = at(16 + 4 * k);
            assert!(db > cell_table);
            assert_eq!(
                u16::from_le_bytes([stream[db], stream[db + 1]]),
                kind::DB_CELL
            );
        }
    }
}
