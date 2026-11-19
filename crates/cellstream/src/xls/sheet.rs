//! One Worksheet Substream being written ([MS-XLS] 2.1.7.20.5).
//!
//! The cell table (Row, cells and `DBCell` records) and the records after it
//! (`Window2`, `MergeCells`, EOF) go to the temporary file while the Sheet is
//! written. The records before the cell table need what is known only at
//! the end (Dimensions, the positions of the `DBCell` records in the
//! `Workbook` stream), so they are generated when the stream is assembled,
//! from a small summary kept in RAM.

use std::collections::BTreeMap;
use std::io::Write;

use super::record::{Record, kind};
use crate::memory::MemoryBudget;
use crate::{CellRange, Error, ErrorKind, Result};

/// [MS-XLS] 2.2.1: the grid of BIFF8.
pub(crate) const MAX_ROW: u32 = 65_535;
pub(crate) const MAX_COLUMN: u16 = 255;
/// [MS-XLS] 2.4.78 `DBCell`: rows per block.
const BLOCK_ROWS: u32 = 32;
/// [MS-XLS] 2.4.168: ranges per `MergeCells` record.
const MERGES_PER_RECORD: usize = 1026;
/// Spec §5.5: 12 bytes per merged range in the Memory Budget.
const MERGE_ESTIMATE: usize = 12;
/// Spec §5.5: bytes per column of a merged range in the overlap index.
const MERGE_INDEX_ESTIMATE: usize = 32;
/// Row height of an Arial 10 sheet, in twips.
const ROW_HEIGHT: u16 = 255;
/// Bytes of a Row record, header included.
const ROW_RECORD_LEN: usize = 20;
/// Bytes kept for a Sheet until `finish` besides its name and its
/// `ColInfo` records: the summary and its offsets.
const SHEET_ESTIMATE: usize = 64;
/// Bytes of one `ColInfo` record kept until `finish`: the record, its data
/// and the allocator header.
const COL_INFO_ESTIMATE: usize = 64;

/// A cell record of a row, ready to write.
pub(crate) struct CellRecord {
    pub(crate) column: u16,
    pub(crate) record: Record,
}

/// The current row block: up to 32 consecutive rows ([MS-XLS] 2.4.78).
#[derive(Default)]
struct Block {
    /// `row / 32` of its rows.
    number: u32,
    /// Row index, first and one past the last column, start in `cells`.
    rows: Vec<(u16, u16, u16, usize)>,
    cells: Vec<u8>,
    /// Bytes reserved in the Memory Budget.
    reserved: usize,
}

/// What the assembly needs of a closed Sheet.
pub(crate) struct SheetSummary {
    pub(crate) name: String,
    col_infos: Vec<Record>,
    /// First and last row, first and last column with a cell.
    used: Option<(u32, u32, u16, u16)>,
    /// Offsets of the `DBCell` records from the start of the cell table.
    db_cells: Vec<u32>,
    /// Bytes in the temporary file: cell table, then the records after it.
    pub(crate) body_len: u64,
}

impl SheetSummary {
    /// The records before the cell table, for a Sheet whose BOF is at
    /// `start` in the `Workbook` stream.
    pub(crate) fn head(&self, start: u64) -> Vec<Record> {
        let mut records = vec![
            bof(0x0010),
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
            // fShowAutoBreaks, fRowSumsBelow, fColSumsRight.
            Record::new(kind::WS_BOOL).u16(0x00C1),
            // PAGESETUP: empty Header and Footer, no printer settings.
            Record::new(kind::HEADER),
            Record::new(kind::FOOTER),
            Record::new(kind::H_CENTER).u16(0),
            Record::new(kind::V_CENTER).u16(0),
            setup(),
        ];
        let def_col_width = records.len();
        // COLUMNS: DefColWidth then ColInfo (spec §5.4: 8 characters).
        records.push(Record::new(kind::DEF_COL_WIDTH).u16(8));
        records.extend(self.col_infos.iter().cloned());
        let (first_row, end_row, first_column, end_column) = self
            .used
            .map_or((0, 0, 0, 0), |(r0, r1, c0, c1)| (r0, r1 + 1, c0, c1 + 1));
        // [MS-XLS] 2.4.90 Dimensions, never 1-based (spec §9.2).
        records.push(
            Record::new(kind::DIMENSIONS)
                .u32(first_row)
                .u32(end_row)
                .u16(first_column)
                .u16(end_column)
                .u16(0),
        );
        let index_len = 4 + 16 + 4 * self.db_cells.len() as u64;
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
            .u32(file_pointer(def_col_width_at));
        for &offset in &self.db_cells {
            index = index.u32(file_pointer(cell_table + u64::from(offset)));
        }
        records[1] = index;
        records
    }
}

/// [MS-OSHARED] 2.2.1.5 `FilePointer`: the stream stays below 2 GiB.
fn file_pointer(offset: u64) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

/// [MS-XLS] 2.4.21 BOF of a substream of type `dt`.
pub(crate) fn bof(dt: u16) -> Record {
    // fWin and fWinAny; verXLHigh 0. Then verLowestBiff 6, verLastXLSaved 0.
    Record::new(kind::BOF)
        .u16(0x0600)
        .u16(dt)
        .u16(0) // rupBuild
        .u16(0x07CC) // rupYear
        .u32(0b1001)
        .u32(6)
}

/// [MS-XLS] 2.4.257 Setup with fNoPls: no printer settings.
fn setup() -> Record {
    Record::new(kind::SETUP)
        .u16(0) // iPaperSize
        .u16(100) // iScale
        .u16(1) // iPageStart
        .u16(1) // iFitWidth
        .u16(1) // iFitHeight
        .u16(0b0110) // fPortrait, fNoPls
        .u16(0) // iRes
        .u16(0) // iVRes
        .f64(0.5) // numHdr
        .f64(0.5) // numFtr
        .u16(1) // iCopies
}

/// The Sheet being written.
pub(crate) struct Sheet {
    name: String,
    selected: bool,
    col_infos: Vec<Record>,
    merges: Vec<CellRange>,
    /// Per column, the row intervals of the merged ranges: first row to
    /// last row. Ranges never overlap, so neither do the intervals of one
    /// column.
    merged_rows: Vec<BTreeMap<u32, u32>>,
    block: Block,
    db_cells: Vec<u32>,
    used: Option<(u32, u32, u16, u16)>,
    last_row: Option<u32>,
    /// Bytes of the cell table written so far.
    written: u64,
}

impl Sheet {
    /// A new Sheet. `selected` is true for the first Sheet of the Workbook.
    /// `widths` are already validated.
    pub(crate) fn new(name: String, selected: bool, widths: &[(u16, f64)]) -> Self {
        Self {
            name,
            selected,
            col_infos: col_infos(widths),
            merges: Vec::new(),
            merged_rows: Vec::new(),
            block: Block::default(),
            db_cells: Vec::new(),
            used: None,
            last_row: None,
            written: 0,
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Bytes this Sheet keeps until `finish`, for the Memory Budget.
    pub(crate) fn estimate(&self) -> usize {
        self.name.len() + SHEET_ESTIMATE + self.col_infos.len() * COL_INFO_ESTIMATE
    }

    /// The last row written, if any.
    pub(crate) fn last_row(&self) -> Option<u32> {
        self.last_row
    }

    /// Checks a merged range against the grid, the other ranges and the
    /// rows already written (spec §5.5).
    pub(crate) fn check_merge(&self, range: CellRange) -> Result<()> {
        if self.last_row.is_some_and(|last| range.first_row() <= last) {
            return Err(Error::new(
                ErrorKind::Usage,
                "cells must be merged before writing the first row of the range",
            ));
        }
        if range.last_row() > MAX_ROW || range.last_column() > MAX_COLUMN {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "the merged range is outside the 65,536 rows and 256 columns of xls",
            ));
        }
        if range.first_row() == range.last_row() && range.first_column() == range.last_column() {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "a merged range needs more than one cell",
            ));
        }
        // In each column, only the interval starting last at or before the
        // last row of the range can reach it.
        let overlaps = (range.first_column()..=range.last_column()).any(|column| {
            self.merged_rows
                .get(usize::from(column))
                .and_then(|rows| rows.range(..=range.last_row()).next_back())
                .is_some_and(|(_, &last)| last >= range.first_row())
        });
        if overlaps {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "the merged range overlaps one already declared",
            ));
        }
        Ok(())
    }

    pub(crate) fn add_merge(&mut self, range: CellRange, budget: &mut MemoryBudget) -> Result<()> {
        let columns = usize::from(range.last_column() - range.first_column()) + 1;
        budget.reserve(MERGE_ESTIMATE + columns * MERGE_INDEX_ESTIMATE)?;
        let last = usize::from(range.last_column());
        if self.merged_rows.len() <= last {
            self.merged_rows.resize_with(last + 1, BTreeMap::new);
        }
        for rows in &mut self.merged_rows[usize::from(range.first_column())..=last] {
            rows.insert(range.first_row(), range.last_row());
        }
        self.merges.push(range);
        Ok(())
    }

    /// Appends a non-empty row; flushes the previous block to `out` when
    /// `row` starts a new one.
    pub(crate) fn add_row(
        &mut self,
        row: u32,
        cells: &[CellRecord],
        out: &mut impl Write,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.last_row = Some(row);
        let (Some(first), Some(last)) = (cells.first(), cells.last()) else {
            return Ok(());
        };
        let (first, last) = (first.column, last.column);
        if self.block.rows.is_empty() {
            self.block.number = row / BLOCK_ROWS;
        } else if row / BLOCK_ROWS != self.block.number {
            self.flush(out, budget)?;
            self.block.number = row / BLOCK_ROWS;
        }
        let bytes: usize = cells.iter().map(|c| 4 + c.record.data.len()).sum();
        let reserve = bytes + ROW_RECORD_LEN;
        budget.reserve(reserve)?;
        self.block.reserved += reserve;
        let start = self.block.cells.len();
        for cell in cells {
            cell.record
                .write_to(&mut self.block.cells)
                .map_err(|e| Error::io("cannot buffer a row", e))?;
        }
        let row16 = u16::try_from(row).unwrap_or(u16::MAX);
        self.block.rows.push((row16, first, last + 1, start));
        self.used = Some(match self.used {
            None => (row, row, first, last),
            Some((r0, _, c0, c1)) => (r0, row, c0.min(first), c1.max(last)),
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
            ROW_RECORD_LEN * self.block.rows.len() + self.block.cells.len() + 72,
        );
        for &(row, col_mic, col_mac, _) in &self.block.rows {
            // [MS-XLS] 2.4.221 Row: default height, reserved3 1, ixfe 15.
            Record::new(kind::ROW)
                .u16(row)
                .u16(col_mic)
                .u16(col_mac)
                .u16(ROW_HEIGHT)
                .u16(0)
                .u16(0)
                .u32(0x000F_0100)
                .write_to(&mut bytes)
                .map_err(failed)?;
        }
        bytes.extend(&self.block.cells);
        // [MS-XLS] 2.4.78 DBCell: back to the first Row record, then from
        // the end of the first Row record to the first cell of each row.
        let rows = self.block.rows.len();
        let to_first_row = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let mut db_cell = Record::new(kind::DB_CELL).u32(to_first_row);
        let mut previous = None;
        for &(_, _, _, start) in &self.block.rows {
            let offset = match previous {
                None => (rows - 1) * ROW_RECORD_LEN,
                Some(previous) => start - previous,
            };
            db_cell = db_cell.u16(u16::try_from(offset).unwrap_or(u16::MAX));
            previous = Some(start);
        }
        db_cell.write_to(&mut bytes).map_err(failed)?;
        self.db_cells.push(
            u32::try_from(self.written + bytes.len() as u64 - db_cell.len()).unwrap_or(u32::MAX),
        );
        out.write_all(&bytes).map_err(failed)?;
        self.written += bytes.len() as u64;
        budget.release(self.block.reserved);
        budget.reserve(4)?;
        self.block = Block::default();
        Ok(())
    }

    /// Writes the last block and the records after the cell table, and
    /// returns what the assembly needs.
    pub(crate) fn close(
        mut self,
        out: &mut impl Write,
        budget: &mut MemoryBudget,
    ) -> Result<SheetSummary> {
        self.flush(out, budget)?;
        let failed = |source| Error::io("cannot write a Sheet to a temporary file", source);
        let mut tail = Vec::new();
        // [MS-XLS] 2.4.346 Window2: gridlines, headings, zeros, default
        // gridline colour, outline symbols; the first Sheet is selected.
        let mut flags: u16 = 0x00B6;
        if self.selected {
            flags |= 0x0600;
        }
        let window2 = Record::new(kind::WINDOW2)
            .u16(flags)
            .u16(0) // rwTop
            .u16(0) // colLeft
            .u16(0x40) // icvHdr
            .u16(0)
            .u16(0) // wScaleSLV
            .u16(0) // wScaleNormal
            .u16(0)
            .u16(0);
        window2.write_to(&mut tail).map_err(failed)?;
        for chunk in self.merges.chunks(MERGES_PER_RECORD) {
            let count = u16::try_from(chunk.len()).unwrap_or(0);
            let mut record = Record::new(kind::MERGE_CELLS).u16(count);
            for range in chunk {
                // [MS-XLS] 2.5.208 Ref8.
                record = record
                    .u16(u16::try_from(range.first_row()).unwrap_or(u16::MAX))
                    .u16(u16::try_from(range.last_row()).unwrap_or(u16::MAX))
                    .u16(range.first_column())
                    .u16(range.last_column());
            }
            record.write_to(&mut tail).map_err(failed)?;
        }
        Record::new(kind::EOF).write_to(&mut tail).map_err(failed)?;
        out.write_all(&tail).map_err(failed)?;
        let indexed: usize = self.merged_rows.iter().map(BTreeMap::len).sum();
        budget.release(self.merges.len() * MERGE_ESTIMATE + indexed * MERGE_INDEX_ESTIMATE);
        Ok(SheetSummary {
            name: self.name,
            col_infos: self.col_infos,
            used: self.used,
            db_cells: self.db_cells,
            body_len: self.written + tail.len() as u64,
        })
    }
}

/// Spec §5.4: the `ColInfo` records of the widths in characters, adjacent
/// equal columns in one record, the default width left out.
fn col_infos(widths: &[(u16, f64)]) -> Vec<Record> {
    let mut columns: Vec<(u16, u16)> = widths
        .iter()
        .filter_map(|&(column, chars)| {
            let px = pixels(chars);
            // 64 px is the default width of 8.43 characters.
            (px != 64).then_some((column, px))
        })
        .collect();
    columns.sort_unstable();
    let mut records = Vec::new();
    let mut i = 0;
    while i < columns.len() {
        let (first, px) = columns[i];
        let mut last = first;
        while i + 1 < columns.len() && columns[i + 1] == (last + 1, px) {
            last += 1;
            i += 1;
        }
        // coldx = trunc(px / MDW × 256), padding included.
        let coldx = u16::try_from(u32::from(px) * 256 / 7).unwrap_or(u16::MAX);
        // [MS-XLS] 2.4.53: fHidden for 0 characters, fUserSet always.
        let flags = if px == 0 { 0b11 } else { 0b10 };
        records.push(
            Record::new(kind::COL_INFO)
                .u16(first)
                .u16(last)
                .u16(coldx)
                .u16(15)
                .u16(flags)
                .u16(0),
        );
        i += 1;
    }
    records
}

/// Spec §5.4: pixels of a width in characters, with a Maximum Digit Width
/// of 7 px: `round(chars × 7) + 5` from 1 character, `round(chars × 12)`
/// below.
fn pixels(chars: f64) -> u16 {
    let px = if chars >= 1.0 {
        (chars * 7.0).round() + 5.0
    } else {
        (chars * 12.0).round()
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "chars is validated to 0..=255, so px is 0..=1790"
    )]
    let px = px as u16;
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget() -> MemoryBudget {
        MemoryBudget::new(MemoryBudget::MIN).unwrap()
    }

    // The widths measured in the Excel fixtures (tests/files/excel/README.md).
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
        let records = col_infos(&widths);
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

    #[test]
    fn equal_adjacent_widths_share_a_record() {
        let records = col_infos(&[(3, 10.0), (1, 10.0), (2, 10.0), (5, 10.0)]);
        let ranges: Vec<(u8, u8)> = records.iter().map(|r| (r.data[0], r.data[2])).collect();
        assert_eq!(ranges, [(1, 3), (5, 5)]);
    }

    fn cell(column: u16) -> CellRecord {
        CellRecord {
            column,
            record: Record::new(kind::BLANK).u16(0).u16(column).u16(15),
        }
    }

    // [MS-XLS] 2.4.78: one DBCell per block of 32 rows, with the offsets of
    // the first cell of each row.
    #[test]
    fn row_blocks_and_db_cells() {
        let mut budget = budget();
        let mut sheet = Sheet::new("S".into(), true, &[]);
        let mut out = Vec::new();
        sheet
            .add_row(0, &[cell(0), cell(3)], &mut out, &mut budget)
            .unwrap();
        sheet.add_row(5, &[cell(1)], &mut out, &mut budget).unwrap();
        sheet
            .add_row(40, &[cell(2)], &mut out, &mut budget)
            .unwrap();
        let summary = sheet.close(&mut out, &mut budget).unwrap();
        assert_eq!(summary.used, Some((0, 40, 0, 3)));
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

    #[test]
    fn merges_are_checked() {
        let mut budget = budget();
        let mut sheet = Sheet::new("S".into(), false, &[]);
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
            .add_row(10, &[cell(0)], &mut out, &mut budget)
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
        let mut sheet = Sheet::new("S".into(), true, &[(1, 20.0)]);
        let mut out = Vec::new();
        sheet.add_row(0, &[cell(0)], &mut out, &mut budget).unwrap();
        sheet
            .add_row(33, &[cell(0)], &mut out, &mut budget)
            .unwrap();
        let summary = sheet.close(&mut out, &mut budget).unwrap();
        let start = 1000;
        let head = summary.head(start);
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
