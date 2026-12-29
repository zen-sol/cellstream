//! The rows of an xls Sheet when reading: the Cell records of the
//! worksheet substream ([MS-XLS] 2.1.7.20.5; spec §9.0, §9.2).
//!
//! A record can hold several Cells (`MulRk`, `MulBlank`) and the first
//! record of the next row is only known once read, so the Cells read and
//! not yet placed wait in a queue, bounded by the size of one record.

use std::collections::VecDeque;
use std::io::{BufReader, Read, Seek};
use std::sync::Arc;

use super::cell::{
    BLANK_RESULT, BOOL_RESULT, ERROR_RESULT, NOT_A_NUMBER, RK_INT, RK_X100, STRING_RESULT,
    error_value,
};
use super::cell_order::{CellSorter, cells_in_order, is_cell, width_len};
use super::formula::{FormulaContext, FormulaMasters, MasterKind};
use super::record::kind;
use super::records::{Records, broken};
use super::sheet::{MAX_COLUMN, SETUP_NO_ORIENT, SETUP_NO_PLS, SETUP_PORTRAIT};
use super::string_table::StringTable;
use super::strings::xl_unicode_string;
use super::stylesheet::{DEFAULT_XF, RunFonts};
use crate::columns::{DigitWidth, FrozenPanes};
use crate::le::{get_u16, u16_at};
use crate::memory::{Charge, MemoryBudget};
use crate::options::FirstPageSetup;
use crate::reader::{WidthRange, sort_widths};
use crate::row::{FormulaSource, RowBuffer};
use crate::serial::{DateKind, DateSystem, serial_value};
use crate::temp::{TempDir, TempFile};
use crate::{
    ArrayKind, CellRange, ColumnWidths, Error, ErrorKind, ErrorValue, Location, PageOrientation,
    Result, Style, StyleId, Value,
};

/// The `fHidden` bit of the options of [MS-XLS] 2.4.53 `ColInfo`.
const HIDDEN: u16 = 0x0001;
/// The `fFrozenRt` bit of the flags of [MS-XLS] 2.4.346 `Window2`.
const FROZEN: u16 = 0x0008;
/// The offset of the flags in an [MS-XLS] 2.4.257 `Setup`.
const SETUP_FLAGS: usize = 10;
/// Bytes accounted for each column width.
const WIDTH_ESTIMATE: usize = 12;
/// Bytes accounted for each merged range.
const RANGE_ESTIMATE: usize = 12;
/// The size of [MS-XLS] 2.5.208 `Ref8`.
const REF8: usize = 8;
/// Why a Cell past the grid is broken.
pub(super) const GRID: &str = "a Cell is past the grid of 65,536 rows by 256 columns";
/// The size of [MS-XLS] 2.5.218 `RkRec`: an XF index and an `RkNumber`.
pub(super) const RK_REC: usize = 6;
/// The bytes read of [MS-XLS] 2.4.53 `ColInfo`, up to its options.
pub(super) const COL_INFO: usize = 10;
/// The size of [MS-XLS] 2.5.19 `Cell`: row, column and XF index.
const CELL: usize = 6;
/// The size of an [MS-XLS] 2.4.127 `Formula` up to its `rgce`: the Cell,
/// the `FormulaValue`, the flags, `chn` and `cce`.
const FORMULA_HEAD: usize = 22;
/// The offset of `cce` in an [MS-XLS] 2.4.260 `ShrFmla`: `ref`, a
/// reserved byte and `cUse`.
const SHR_FMLA_CCE: usize = 8;
/// The offset of `cce` in an [MS-XLS] 2.4.4 `Array`: `ref`, the flags and
/// four unused bytes.
const ARRAY_CCE: usize = 12;

/// What the rows need from the Globals Substream.
pub(super) struct Context<'a> {
    pub(super) styles: &'a [Style],
    pub(super) date_kinds: &'a [Option<DateKind>],
    pub(super) run_fonts: &'a RunFonts,
    pub(super) system: DateSystem,
    /// Numbers stay Numbers whatever their Number Format (spec §6).
    pub(super) raw_dates: bool,
}

/// The value of a Cell record, before the Number Format makes a date of
/// it.
#[derive(Debug, Clone)]
enum Content {
    Number(f64),
    Bool(bool),
    Error(ErrorValue),
    /// The text of a `Label` or an `RString`.
    Text(String),
    /// The index of a `LabelSst` in the Shared Strings Table.
    Shared(u32),
    Blank,
}

/// A Cell read and not yet placed in its row.
#[derive(Debug, Clone)]
struct Pending {
    row: u16,
    column: u16,
    xf: u16,
    content: Content,
    /// The Ptg tokens of a Formula: `rgce`, then its `RgbExtra` from
    /// `extra` on.
    formula: Option<Ptgs>,
}

/// The [MS-XLS] 2.5.198.3 `CellParsedFormula` of a Formula record.
#[derive(Debug, Clone)]
struct Ptgs {
    bytes: Vec<u8>,
    extra: usize,
}

/// What was read of the first window of the Sheet: [MS-XLS] 2.4.346
/// `Window2`, then its 2.4.189 `Pane`; a Workbook open in more windows has
/// the records of each.
#[derive(Clone, Copy)]
enum Window {
    Unread,
    /// Its panes are frozen, and its `Pane` is still to come.
    Frozen,
    /// Its frozen rows and columns are known.
    Read(FrozenPanes),
}

/// The reading of the rows of one Sheet.
pub(super) struct SheetRows {
    sheet: String,
    queue: VecDeque<Pending>,
    /// The records of the Cells in order, when those of the Sheet are not
    /// (spec §9.2).
    sorted: Option<Records<BufReader<TempFile>>>,
    /// The row and column of the last Cell record, for the order (spec
    /// §9.0).
    last: Option<(u16, u16)>,
    done: bool,
    /// The column widths, and the default one of the last [MS-XLS] 2.4.89
    /// `DefColWidth` and 2.4.98 `DxGCol`.
    widths: Vec<WidthRange>,
    def_col_width: Option<u16>,
    dx_gcol: Option<u16>,
    /// The digits of the Normal font, which give the pixels.
    digit: DigitWidth,
    /// The merged ranges, read with the rows (spec §5.5).
    merges: Vec<CellRange>,
    window: Window,
    page_setup: FirstPageSetup,
    /// The masters of the shared and array Formulas (spec §5.2).
    masters: FormulaMasters,
    /// The row and column of the Formula record just read, which a
    /// `ShrFmla` or an `Array` follows.
    last_formula: Option<(u16, u16)>,
    /// What the widths and the merged ranges accounted in the budget.
    ranges_charge: Charge,
    /// What the queue accounted in the budget: its capacity and the text
    /// and Ptg tokens of its Cells (spec §10.1, a row buffer).
    queue_charge: Charge,
}

impl SheetRows {
    /// The rows of the Sheet `sheet`, whose records come next, with
    /// Formulas pointing to `formulas` and widths in digits of `digit`.
    pub(super) fn new(sheet: &str, formulas: Arc<FormulaContext>, digit: DigitWidth) -> Self {
        Self {
            sheet: sheet.to_owned(),
            queue: VecDeque::new(),
            sorted: None,
            last: None,
            done: false,
            widths: Vec::new(),
            def_col_width: None,
            dx_gcol: None,
            digit,
            merges: Vec::new(),
            window: Window::Unread,
            page_setup: FirstPageSetup::default(),
            masters: FormulaMasters::new(formulas),
            last_formula: None,
            ranges_charge: Charge::default(),
            queue_charge: Charge::default(),
        }
    }

    /// The masters of the shared and array Formulas read so far, which
    /// translate the Formulas of the rows.
    pub(super) fn masters(&self) -> &FormulaMasters {
        &self.masters
    }

    /// Gives back what the widths, the merged ranges and the masters of the
    /// Formulas accounted in `budget`, when a Sheet is chosen.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.masters.release(budget);
        self.ranges_charge.clear(budget);
        self.queue_charge.clear(budget);
        self.queue = VecDeque::new();
        self.widths = Vec::new();
        self.merges = Vec::new();
    }

    /// Fills `row` with the next row that has a present Cell; `false` at
    /// the end of the Sheet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a present Cell past the grid, a value that
    /// cannot be read or a Sheet without EOF;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn next_row<R: Read + Seek>(
        &mut self,
        records: &mut Records<R>,
        context: &Context<'_>,
        strings: &mut StringTable,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let mut current: Option<u16> = None;
        // The last Cell placed, if its Ptg may point to its own `Array`:
        // the record follows the Cell, so it is read by the time of the next
        // one.
        let mut array: Option<Pending> = None;
        loop {
            let Some(next) = self.queue.front() else {
                if self.done || !self.read_record(records, budget)? {
                    self.done = true;
                    self.set_array(array.take(), row, budget)?;
                    return Ok(current.is_some());
                }
                continue;
            };
            if current.is_some_and(|index| index != next.row) {
                self.set_array(array.take(), row, budget)?;
                return Ok(true);
            }
            let Some(cell) = self.queue.pop_front() else {
                continue;
            };
            self.check_order(&cell)?;
            let mut runs = "";
            let (value, style) = if let Content::Shared(index) = cell.content {
                // Spec §9.2, §10.2: the table loads at the first string
                // asked; an index past it is broken, with the Cell.
                let shared;
                (shared, runs) = strings
                    .get(index, records, context.run_fonts, budget)
                    .map_err(|error| {
                        if error.kind() == ErrorKind::Corrupt && error.location().row().is_none() {
                            self.fault(&cell, &error.to_string())
                        } else {
                            error
                        }
                    })?;
                let (xf, _) = known_xf(&cell, context);
                (Value::String(shared), StyleId::from_index(u32::from(xf)))
            } else {
                match present(&cell, context) {
                    Some(present) => present,
                    None => continue,
                }
            };
            let column = cell.column;
            // Spec §9.0: a present Cell past the grid is broken.
            if column > MAX_COLUMN {
                return Err(self.fault(&cell, GRID));
            }
            if current.is_none() {
                row.start(u32::from(cell.row));
                current = Some(cell.row);
            }
            let formula = cell.formula.as_ref().and_then(|ptgs| {
                let (rgce, rgb_extra) = ptgs.bytes.split_at(ptgs.extra);
                // Spec §5.2: an array Formula has no text but in its top
                // left Cell.
                (!self.masters.not_first(rgce, cell.row, column))
                    .then_some(FormulaSource::Bytes(rgce, rgb_extra))
            });
            self.set_array(array.take(), row, budget)?;
            row.push(column, value, style, formula, budget)
                .and_then(|()| {
                    let (_, style) = known_xf(&cell, context);
                    let font = style.map(|style| &style.font);
                    row.push_runs(runs, font, &context.run_fonts.cell, budget)
                })
                .map_err(|error| error.with_location(self.place(&cell)))?;
            array = cell.formula.is_some().then_some(cell);
        }
    }

    /// Gives the last Cell of `row`, `cell`, its array Formula, if its
    /// `Array` record was read (spec §5.2).
    fn set_array(
        &self,
        cell: Option<Pending>,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some(cell) = cell else { return Ok(()) };
        let range = cell.formula.as_ref().and_then(|ptgs| {
            let rgce = ptgs.bytes.get(..ptgs.extra)?;
            self.masters.array_range(rgce, cell.row, cell.column)
        });
        match range {
            Some(range) => row
                .set_array(ArrayKind::Classic, range, budget)
                .map_err(|error| error.with_location(self.place(&cell))),
            None => Ok(()),
        }
    }

    /// Reads the column widths, from the start of the Sheet up to its first
    /// record of data, which goes to the queue, then those after it, with
    /// the pass on the Cells; Cells out of order are sorted here, with their
    /// temporary files in `temp_dir` (spec §5.4, §9.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a `ColInfo` that cannot be read or
    /// overlaps another, or for a Sheet without EOF;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the widths do not fit;
    /// [`ErrorKind::Io`] if reading fails; the errors of
    /// [`sort_cells`](Self::sort_cells).
    pub(super) fn read_widths<R: Read + Seek>(
        &mut self,
        records: &mut Records<R>,
        temp_dir: &TempDir,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        loop {
            match records.next()? {
                Some(record) if width_len(record).is_some() => {
                    self.read_width(record, records, budget)?;
                }
                // `Setup` is always here, and the last two in a Sheet without
                // rows.
                Some(
                    record @ (kind::BOF
                    | kind::SETUP
                    | kind::MERGE_CELLS
                    | kind::WINDOW2
                    | kind::PANE),
                ) => {
                    self.take(Some(record), records, budget)?;
                }
                Some(record) if matches!(record, kind::EOF | kind::ROW) || is_cell(record) => {
                    let before = self.widths.len();
                    let in_order =
                        cells_in_order(records, |record, data| self.width(record, data, budget))
                            .map_err(|error| self.in_sheet(error))?;
                    if !in_order {
                        // The sort reads them again, up to the EOF.
                        let again = self.widths.len() - before;
                        self.widths.truncate(before);
                        self.ranges_charge.give_back(budget, again * WIDTH_ESTIMATE);
                        self.sort_cells(record, records, temp_dir, budget)
                            .map_err(|error| self.in_sheet(error))?;
                    }
                    // Spec §9.1, §9.2: sorted, two ranges that overlap are
                    // broken.
                    if let Some(range) = sort_widths(&mut self.widths) {
                        return Err(broken(&format!(
                            "the columns {} to {} overlap others",
                            u32::from(range.first) + 1,
                            u32::from(range.last) + 1
                        ))
                        .with_location(self.location()));
                    }
                    if in_order {
                        self.done = !self.take(Some(record), records, budget)?;
                    }
                    return Ok(());
                }
                Some(_) => {}
                None => return Err(self.no_eof()),
            }
        }
    }

    /// Sorts the Cells of the Sheet from `record`, the current one of
    /// `records`, to its EOF (spec §9.2): the rows then come from the sorted
    /// records, and the merged ranges and the column widths are read here.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a record that cannot be read or a Sheet
    /// without EOF; [`ErrorKind::MemoryBudgetExceeded`] if a Cell, the
    /// merged ranges or the widths do not fit; [`ErrorKind::Io`] if reading,
    /// or a temporary file, fails.
    fn sort_cells<R: Read>(
        &mut self,
        record: u16,
        records: &mut Records<R>,
        temp_dir: &TempDir,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut sorter = CellSorter::new(temp_dir, budget)?;
        let mut next = Some(record);
        loop {
            next = match next {
                Some(record) if is_cell(record) => sorter.add(record, records, budget)?,
                Some(record) if width_len(record).is_some() => {
                    self.read_width(record, records, budget)?;
                    records.next()?
                }
                _ if self.take(next, records, budget)? => records.next()?,
                _ => break,
            };
        }
        self.sorted = Some(sorter.finish(budget)?);
        Ok(())
    }

    /// The widths read by [`read_widths`](Self::read_widths). Spec §9.2 (user
    /// decision, #827 11.3d; `default-width-xls.xls`): for the default one
    /// `DxGCol` wins, in 1/256 of a character as `coldx`, over the whole
    /// characters of `DefColWidth`.
    pub(super) fn widths(&self) -> ColumnWidths {
        let digit = self.digit;
        let precise = |width: u16| digit.stored_width_pixels(f64::from(width) / 256.0);
        let default = self.dx_gcol.and_then(precise).or_else(|| {
            self.def_col_width
                .map(|chars| digit.base_width_pixels(chars))
        });
        ColumnWidths::from_pixels(self.widths.clone(), default, digit)
    }

    /// Reads `record`, the current one of `records`, which gives widths.
    fn read_width<R: Read>(
        &mut self,
        record: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut data = [0; COL_INFO];
        let data = &mut data[..width_len(record).unwrap_or(0)];
        records.read(data).map_err(|error| self.in_sheet(error))?;
        self.width(record, data, budget)
    }

    /// The `data`, of [`width_len`] bytes, of a `record` that gives widths:
    /// of two default ones the last counts, as in Excel.
    fn width(&mut self, record: u16, data: &[u8], budget: &mut MemoryBudget) -> Result<()> {
        match record {
            kind::DEF_COL_WIDTH => self.def_col_width = Some(u16_at(data, 0)),
            kind::DX_GCOL => self.dx_gcol = Some(u16_at(data, 0)),
            _ => self.col_info(data, budget)?,
        }
        Ok(())
    }

    /// The `data` of an [MS-XLS] 2.4.53 `ColInfo`, [`COL_INFO`] bytes: as
    /// `<col>` in xlsx (spec §9.1), a backward range is ignored, one that
    /// starts past the grid is skipped and one that ends past it stops at
    /// it. `coldx` is the xlsx `width` × 256 (spec §5.4); `fHidden` is 0
    /// pixels; `fUserSet` does not count, like `customWidth` in xlsx.
    fn col_info(&mut self, data: &[u8], budget: &mut MemoryBudget) -> Result<()> {
        let (first, last, coldx) = (u16_at(data, 0), u16_at(data, 2), u16_at(data, 4));
        // Spec §9.2 (user decision, #296), as `<col>`: backwards is ignored;
        // out of order is sorted when the widths end.
        if first > last || first > MAX_COLUMN {
            return Ok(());
        }
        let pixels = if u16_at(data, 8) & HIDDEN != 0 {
            0
        } else {
            let width = f64::from(coldx) / 256.0;
            self.digit.stored_width_pixels(width).unwrap_or(0)
        };
        self.ranges_charge
            .add(budget, WIDTH_ESTIMATE)
            .map_err(|error| error.with_location(self.location()))?;
        self.widths.push(WidthRange {
            first,
            last: last.min(MAX_COLUMN),
            pixels,
        });
        Ok(())
    }

    /// Whether the rows reached the EOF of the Sheet.
    pub(super) fn is_done(&self) -> bool {
        self.done && self.queue.is_empty()
    }

    /// The merged ranges read so far.
    pub(super) fn merges(&self) -> &[CellRange] {
        &self.merges
    }

    /// The frozen rows and columns read so far.
    pub(super) fn frozen_panes(&self) -> FrozenPanes {
        match self.window {
            Window::Read(panes) => panes,
            Window::Unread | Window::Frozen => FrozenPanes::default(),
        }
    }

    /// The page orientation read so far.
    pub(super) fn page_orientation(&self) -> Option<PageOrientation> {
        self.page_setup.orientation()
    }

    /// An [MS-XLS] 2.4.257 `Setup`: `fPortrait`, unless `fNoPls` or
    /// `fNoOrient` make it undefined; a record too short to have them says
    /// nothing (spec §9.2).
    fn setup<R: Read>(&mut self, records: &mut Records<R>) -> Result<()> {
        let mut data = [0; SETUP_FLAGS + 2];
        let mut flags = SETUP_NO_PLS;
        if records.left() >= data.len() {
            records.read(&mut data)?;
            flags = u16_at(&data, SETUP_FLAGS);
        }
        self.page_setup
            .meet(if flags & (SETUP_NO_PLS | SETUP_NO_ORIENT) != 0 {
                None
            } else if flags & SETUP_PORTRAIT != 0 {
                Some(PageOrientation::Portrait)
            } else {
                Some(PageOrientation::Landscape)
            });
        Ok(())
    }

    /// A `Window2`: `fFrozenRt` says whether the panes are frozen; a record
    /// too short to have it says nothing (spec §9.2).
    fn window2<R: Read>(&mut self, records: &mut Records<R>) -> Result<()> {
        self.window = match self.window {
            Window::Unread if records.left() >= 2 => {
                let mut flags = [0; 2];
                records.read(&mut flags)?;
                if u16::from_le_bytes(flags) & FROZEN == 0 {
                    Window::Read(FrozenPanes::default())
                } else {
                    Window::Frozen
                }
            }
            Window::Unread | Window::Frozen => Window::Read(FrozenPanes::default()),
            read @ Window::Read(_) => read,
        };
        Ok(())
    }

    /// The `Pane` of a frozen window: `x` columns and `y` rows; a record too
    /// short to have them says nothing, and an `x` past 255, the most it can
    /// be, is none (spec §9.2).
    fn pane<R: Read>(&mut self, records: &mut Records<R>) -> Result<()> {
        if matches!(self.window, Window::Frozen) {
            self.window = Window::Read(FrozenPanes::default());
            if records.left() >= 4 {
                let mut data = [0; 4];
                records.read(&mut data)?;
                let columns = Some(u16_at(&data, 0)).filter(|&x| x <= MAX_COLUMN);
                self.window = Window::Read(FrozenPanes {
                    rows: u32::from(u16_at(&data, 2)),
                    columns: columns.unwrap_or(0),
                });
            }
        }
        Ok(())
    }

    /// An [MS-XLS] 2.4.168 `MergeCells`: the ranges present count, not
    /// `cmcs`; as `<mergeCell>` in xlsx (spec §9.1), a range past the grid
    /// is broken, a backward one is normalised, one of a single Cell is
    /// skipped.
    fn merge_cells<R: Read>(
        &mut self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut cmcs = [0; 2];
        records.read(&mut cmcs)?;
        while records.left() >= REF8 {
            let mut data = [0; REF8];
            records.read(&mut data)?;
            let field = |at: usize| u16_at(&data, at);
            let (rows, columns) = ((field(0), field(2)), (field(4), field(6)));
            let (first_row, last_row) = (rows.0.min(rows.1), rows.0.max(rows.1));
            let (first_column, last_column) = (columns.0.min(columns.1), columns.0.max(columns.1));
            if last_column > MAX_COLUMN {
                return Err(broken(&format!(
                    "the merged range of columns {first_column} to {last_column} is past the grid"
                ))
                .with_location(self.location()));
            }
            if (first_row, first_column) == (last_row, last_column) {
                continue;
            }
            let range = CellRange::new(
                u32::from(first_row),
                first_column,
                u32::from(last_row),
                last_column,
            );
            if let Some(range) = range {
                self.ranges_charge
                    .add(budget, RANGE_ESTIMATE)
                    .map_err(|error| error.with_location(self.location()))?;
                self.merges.push(range);
            }
        }
        Ok(())
    }

    /// Skips the substream whose BOF was just read, up to its EOF, with the
    /// substreams nested in it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the stream ends first.
    fn skip_substream<R: Read>(&self, records: &mut Records<R>) -> Result<()> {
        let mut depth = 1_usize;
        while depth > 0 {
            match records.next()? {
                Some(kind::BOF) => depth += 1,
                Some(kind::EOF) => depth -= 1,
                Some(_) => {}
                None => return Err(self.no_eof()),
            }
        }
        Ok(())
    }

    /// Makes room in the queue, empty, for the `count` Cells of one record:
    /// what the Cells of the record before held goes back, and so does a
    /// capacity past `count`, left by a `MulRk` or a `MulBlank` (spec
    /// §10.1).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the Cells do not fit.
    fn make_room(&mut self, count: usize, budget: &mut MemoryBudget) -> Result<()> {
        debug_assert!(
            self.queue.is_empty(),
            "a record read before its Cells are placed"
        );
        self.queue_charge.clear(budget);
        if self.queue.capacity() > count {
            self.queue = VecDeque::new();
        }
        self.queue_charge
            .add(budget, count.saturating_mul(size_of::<Pending>()))?;
        self.queue.reserve_exact(count);
        Ok(())
    }

    /// Queues `cell`, the only Cell of its record, with its text and Ptg
    /// tokens in the budget.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the Cell does not fit.
    fn enqueue(&mut self, cell: Pending, budget: &mut MemoryBudget) -> Result<()> {
        self.make_room(1, budget)?;
        let text = match &cell.content {
            Content::Text(text) => text.capacity(),
            _ => 0,
        };
        let ptgs = cell
            .formula
            .as_ref()
            .map_or(0, |ptgs| ptgs.bytes.capacity());
        self.queue_charge.add(budget, text.saturating_add(ptgs))?;
        self.queue.push_back(cell);
        Ok(())
    }

    /// Reads the next record into the queue; `false` at the EOF of the
    /// Sheet.
    fn read_record<R: Read>(
        &mut self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        if let Some(mut sorted) = self.sorted.take() {
            let record = sorted.next()?;
            let more = self.take(record, &mut sorted, budget);
            self.sorted = Some(sorted);
            return more;
        }
        let record = records.next()?;
        self.take(record, records, budget)
    }

    /// Puts the data of `record`, just read, into the queue; `false` at the
    /// EOF of the Sheet. Spec §8.3 (user decision, #296): a record cut
    /// short is Corrupt in its Sheet, and in its Cell once the Cell is
    /// read.
    fn take<R: Read>(
        &mut self,
        record: Option<u16>,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        self.take_record(record, records, budget)
            .map_err(|error| self.in_sheet(error))
    }

    /// `error` in this Sheet if it is Corrupt and names no Sheet yet.
    fn in_sheet(&self, error: Error) -> Error {
        if error.kind() == ErrorKind::Corrupt && error.location().sheet().is_none() {
            error.with_location(self.location())
        } else {
            error
        }
    }

    /// Reads `buffer` from the record of the Cell at `row`, `column`: data
    /// cut short is Corrupt in that Cell (spec §8.3).
    fn read_at<R: Read>(
        &self,
        records: &mut Records<R>,
        buffer: &mut [u8],
        (row, column): (u16, u16),
    ) -> Result<()> {
        records
            .read(buffer)
            .map_err(|error| self.locate(error, (row, column)))
    }

    /// Reads `data` from the record of a Cell, which starts with an
    /// [MS-XLS] 2.5.19 Cell, and returns its row, column and XF: data cut
    /// short after the row and column is Corrupt in that Cell (spec §8.3).
    fn read_cell<R: Read>(
        &self,
        records: &mut Records<R>,
        data: &mut [u8],
    ) -> Result<(u16, u16, u16)> {
        let at = |data: &[u8], i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
        records.read(&mut data[..4])?;
        let (row, column) = (at(data, 0), at(data, 2));
        self.read_at(records, &mut data[4..], (row, column))?;
        Ok((row, column, at(data, 4)))
    }

    /// Queues the Cell of a record holding an [MS-XLS] 2.5.19 Cell and
    /// `size` bytes of value, which `content` decodes.
    fn single<R: Read>(
        &mut self,
        records: &mut Records<R>,
        size: usize,
        budget: &mut MemoryBudget,
        content: impl FnOnce(&Self, &Pending, &[u8]) -> Result<Content>,
    ) -> Result<bool> {
        let mut data = [0; CELL + 8];
        let (row, column, xf) = self.read_cell(records, &mut data[..CELL + size])?;
        let mut cell = Pending {
            row,
            column,
            xf,
            content: Content::Blank,
            formula: None,
        };
        cell.content = content(self, &cell, &data[CELL..CELL + size])?;
        self.enqueue(cell, budget).map(|()| true)
    }

    /// `error` in the Cell at `row`, `column` if it is Corrupt.
    fn locate(&self, error: Error, (row, column): (u16, u16)) -> Error {
        if error.kind() == ErrorKind::Corrupt {
            let location = self.location().with_row(u32::from(row)).with_column(column);
            error.with_location(location)
        } else {
            error
        }
    }

    fn take_record<R: Read>(
        &mut self,
        record: Option<u16>,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let after_formula = self.last_formula.take();
        match record {
            Some(kind::EOF) => Ok(false),
            // [MS-XLS] 2.4.260 ShrFmla and 2.4.4 Array, right after the
            // Formula of their first Cell; after another record ignored.
            Some(kind::SHR_FMLA) => {
                self.master(MasterKind::Shared, after_formula, records, budget)?;
                Ok(true)
            }
            Some(kind::ARRAY) => {
                self.master(MasterKind::Array, after_formula, records, budget)?;
                Ok(true)
            }
            // [MS-XLS] 2.4.319 Table, likewise.
            Some(kind::TABLE) => {
                self.master(MasterKind::Table, after_formula, records, budget)?;
                Ok(true)
            }
            // Spec §9.2: a nested substream (an embedded chart) is skipped
            // to its EOF without touching the Cells.
            Some(kind::BOF) => {
                self.skip_substream(records)?;
                Ok(true)
            }
            // [MS-XLS] 2.4.168 MergeCells, after the Cells.
            Some(kind::MERGE_CELLS) => {
                self.merge_cells(records, budget)?;
                Ok(true)
            }
            Some(kind::SETUP) => self.setup(records).map(|()| true),
            Some(kind::WINDOW2) => self.window2(records).map(|()| true),
            Some(kind::PANE) => self.pane(records).map(|()| true),
            // Spec §9.2: `read_widths` took it already, unless cut short.
            Some(record) if let Some(len) = width_len(record) => {
                records.read(&mut [0; COL_INFO][..len])?;
                Ok(true)
            }
            // [MS-XLS] 2.4.180 Number, 2.4.220 RK, 2.4.24 BoolErr, 2.4.20
            // Blank: one Cell, then its value.
            Some(kind::NUMBER) => self.single(records, 8, budget, |rows, cell, value| {
                rows.finite(
                    cell,
                    f64::from_le_bytes(value.try_into().unwrap_or_default()),
                )
            }),
            Some(kind::RK) => self.single(records, 4, budget, |rows, cell, value| {
                rows.finite(cell, rk_number(value))
            }),
            Some(kind::BOOL_ERR) => self.single(records, 2, budget, |rows, cell, value| {
                rows.bool_err(cell, value[0], value[1])
            }),
            Some(kind::BLANK) => self.single(records, 0, budget, |_, _, _| Ok(Content::Blank)),
            // [MS-XLS] 2.4.175 MulRk, 2.4.174 MulBlank.
            Some(kind::MUL_RK) => self.read_many(records, true, budget),
            Some(kind::MUL_BLANK) => self.read_many(records, false, budget),
            // [MS-XLS] 2.4.149 LabelSst: the string is read when the Cell is
            // placed.
            Some(kind::LABEL_SST) => self.single(records, 4, budget, |_, _, value| {
                Ok(Content::Shared(u32::from_le_bytes(
                    value.try_into().unwrap_or_default(),
                )))
            }),
            // Spec §9.2 (user decision 4.28): Label ([MS-XLS] 2.4.148) and
            // RString (documentation of OpenOffice.org), outside the ABNF of
            // BIFF8 but written by some producers: a Cell and an
            // `XLUnicodeString`; the format runs of RString are ignored.
            Some(kind::LABEL | kind::RSTRING) => {
                let mut data = [0; CELL];
                let (row, column, xf) = self.read_cell(records, &mut data)?;
                let text = xl_unicode_string(records, budget)
                    .map_err(|error| self.locate(error, (row, column)))?;
                let cell = Pending {
                    row,
                    column,
                    xf,
                    content: Content::Text(text),
                    formula: None,
                };
                self.enqueue(cell, budget).map(|()| true)
            }
            Some(kind::FORMULA) => {
                let cell = self.formula(records, budget)?;
                self.enqueue(cell, budget).map(|()| true)
            }
            Some(_) => Ok(true),
            None => Err(self.no_eof()),
        }
    }

    /// An [MS-XLS] 2.4.127 `Formula`: the Cell, the `FormulaValue`, the
    /// flags and `chn`, then the `CellParsedFormula`. A `cce` past the
    /// record keeps no Ptg, so the Formula cannot be translated (spec
    /// §5.2); a String Cached Result comes from the String record after it.
    fn formula<R: Read>(
        &mut self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Pending> {
        let mut head = [0; FORMULA_HEAD];
        let (row, column, xf) = self.read_cell(records, &mut head)?;
        let mut rest = ptgs_data(records, budget)?;
        let cce = usize::from(u16::from_le_bytes([head[20], head[21]]));
        if cce > rest.len() {
            rest.clear();
        }
        let mut cell = Pending {
            row,
            column,
            xf,
            content: Content::Blank,
            formula: Some(Ptgs {
                extra: cce.min(rest.len()),
                bytes: rest,
            }),
        };
        let value = &head[6..14];
        cell.content = self.formula_value(&cell, value, records, budget)?;
        // Spec §9.2: a ShrFmla, Array or Table right after the Formula, or
        // between it and its String record, is the master of its Cell;
        // after the String record it comes after another record.
        let string_read = value[6..8] == NOT_A_NUMBER && value[0] == STRING_RESULT;
        self.last_formula = (!string_read).then_some((row, column));
        Ok(cell)
    }

    /// An [MS-XLS] 2.4.260 `ShrFmla` (`ref`, a reserved byte and `cUse`,
    /// then a `SharedParsedFormula`) or 2.4.4 `Array` (`ref`, the flags and
    /// four unused bytes, then an `ArrayParsedFormula`) after the Formula of
    /// the Cell at `master`: its `cce`, `rgce` and `RgbExtra` are kept as the
    /// master of that Cell. A 2.4.319 `Table` keeps no Ptg: a data table has
    /// no text. Spec §9.2 (user decisions 4.33, 4.34): `ref` is ignored; a
    /// `cce` past the record keeps no Ptg, so the Formulas of the group
    /// cannot be translated. Without a Formula before it, it is ignored.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the master does not fit.
    fn master<R: Read>(
        &mut self,
        kind: MasterKind,
        master: Option<(u16, u16)>,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut ptgs = ptgs_data(records, budget)?;
        let Some((row, column)) = master else {
            return Ok(());
        };
        // An `Array` starts with its [MS-XLS] 2.5.209 `Ref`.
        let range = match ptgs.get(..6) {
            Some(&[a, b, c, d, first, last]) if kind == MasterKind::Array => CellRange::new(
                u32::from(u16::from_le_bytes([a, b])),
                u16::from(first),
                u32::from(u16::from_le_bytes([c, d])),
                u16::from(last),
            ),
            _ => None,
        };
        // The offset of `cce`; a Table keeps nothing.
        let at = match kind {
            MasterKind::Shared => Some(SHR_FMLA_CCE),
            MasterKind::Array => Some(ARRAY_CCE),
            MasterKind::Table => None,
        };
        let (ptgs, extra) = match at {
            Some(at) => {
                let cce = get_u16(&ptgs, at).map_or(usize::MAX, usize::from);
                let ptgs = ptgs.split_off(ptgs.len().min(at + 2));
                let ptgs = if cce > ptgs.len() { Vec::new() } else { ptgs };
                let extra = cce.min(ptgs.len());
                (ptgs, extra)
            }
            None => (Vec::new(), 0),
        };
        self.masters
            .keep(kind, (row, column), ptgs, extra, range, budget)
            .map_err(|error| {
                error.with_location(self.location().with_row(u32::from(row)).with_column(column))
            })
    }

    /// The Cached Result of a [MS-XLS] 2.5.133 `FormulaValue`. Spec §9.2
    /// (user decisions 4.32): an unknown type or value, or a number that is
    /// not finite, is broken, as in `BoolErr` and `Number`; the blank
    /// string is the empty String (spec §5.2).
    fn formula_value<R: Read>(
        &mut self,
        cell: &Pending,
        value: &[u8],
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Content> {
        if value[6..8] != NOT_A_NUMBER {
            let number = f64::from_le_bytes(value.try_into().unwrap_or_default());
            if !number.is_finite() {
                return Err(self.fault(cell, "a number is not finite"));
            }
            return Ok(Content::Number(number));
        }
        match value[0] {
            STRING_RESULT => self.cached_text(cell, records, budget).map(Content::Text),
            BOOL_RESULT => self.bool_err(cell, value[2], 0),
            ERROR_RESULT => self.bool_err(cell, value[2], 1),
            BLANK_RESULT => Ok(Content::Text(String::new())),
            other => Err(self.fault(
                cell,
                &format!("the type {other} of a Cached Result is unknown"),
            )),
        }
    }

    /// The text of the [MS-XLS] 2.4.268 `String` record after the Formula
    /// of `cell`, past an `Array`, `Table` or `ShrFmla` record
    /// (`FORMULA = Formula [Array / Table / ShrFmla / SUB] [String
    /// *Continue]`), as an `XLUnicodeString` that goes on in `Continue`
    /// records. Spec §9.2 (user decision 4.32): without it, broken. A
    /// `ShrFmla`, an `Array` or a `Table` there is the master of `cell`.
    fn cached_text<R: Read>(
        &mut self,
        cell: &Pending,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<String> {
        let at = Some((cell.row, cell.column));
        loop {
            match records.next()? {
                Some(kind::TABLE) => self.master(MasterKind::Table, at, records, budget)?,
                Some(kind::SHR_FMLA) => self.master(MasterKind::Shared, at, records, budget)?,
                Some(kind::ARRAY) => self.master(MasterKind::Array, at, records, budget)?,
                Some(kind::STRING) => {
                    return xl_unicode_string(records, budget).map_err(|error| {
                        if error.kind() == ErrorKind::Corrupt {
                            self.fault(cell, &error.to_string())
                        } else {
                            error
                        }
                    });
                }
                _ => return Err(self.fault(cell, "a text Cached Result has no String record")),
            }
        }
    }

    /// The Cells of a `MulRk` (`numbers`) or a `MulBlank`: the entries
    /// present count, from `colFirst`, and the closing `colLast` is ignored
    /// (user decision 4.28).
    fn read_many<R: Read>(
        &mut self,
        records: &mut Records<R>,
        numbers: bool,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let mut head = [0; 4];
        records.read(&mut head)?;
        let row = u16::from_le_bytes([head[0], head[1]]);
        let mut column = u16::from_le_bytes([head[2], head[3]]);
        // An `RkRec` or an XF index, then the two bytes of `colLast`.
        let size = if numbers { RK_REC } else { 2 };
        self.make_room(records.left().saturating_sub(2) / size, budget)?;
        while records.left() >= size + 2 {
            let mut entry = [0; RK_REC];
            records.read(&mut entry[..size])?;
            let mut cell = Pending {
                row,
                column,
                xf: u16::from_le_bytes([entry[0], entry[1]]),
                content: Content::Blank,
                formula: None,
            };
            if numbers {
                cell.content = self.finite(&cell, rk_number(&entry[2..6]))?;
            }
            self.queue.push_back(cell);
            // Spec §9.0, §9.2 (user decision, #296): an entry past column
            // 65,535 is past the grid.
            column = match column.checked_add(1) {
                Some(next) => next,
                None if records.left() >= size + 2 => {
                    return Err(
                        broken(GRID).with_location(self.location().with_row(u32::from(row)))
                    );
                }
                None => break,
            };
        }
        Ok(true)
    }

    /// The Number `number` of `cell`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if it is not finite (spec §8.4, user decision
    /// 4.28, as in xlsx §9.1): an infinity or a NaN of a `Number`, or of the
    /// 30 high bits of an [MS-XLS] 2.5.217 `RkNumber`.
    fn finite(&self, cell: &Pending, number: f64) -> Result<Content> {
        if number.is_finite() {
            Ok(Content::Number(number))
        } else {
            Err(self.fault(cell, "a number is not finite"))
        }
    }

    /// The value of a `BoolErr` ([MS-XLS] 2.5.10 Bes): `value` is the
    /// boolean or the error code, as `error` says.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for an unknown error code, or a boolean or
    /// flag other than 0 and 1 (spec §8.4, user decision 4.28).
    fn bool_err(&self, cell: &Pending, value: u8, error: u8) -> Result<Content> {
        match (error, value) {
            (0, 0 | 1) => Ok(Content::Bool(value == 1)),
            (1, code) => error_value(code)
                .map(Content::Error)
                .ok_or_else(|| self.fault(cell, &format!("the error code {code:#04X} is unknown"))),
            _ => Err(self.fault(cell, &format!("the boolean {value} cannot be read"))),
        }
    }

    /// Spec §9.0: a row does not go back, a Cell does not go back in its
    /// row nor repeat. The pass of `read_widths` found or put the Cells in
    /// order, so only a source that changed since then fails here.
    fn check_order(&mut self, cell: &Pending) -> Result<()> {
        if self
            .last
            .is_some_and(|last| (cell.row, cell.column) <= last)
        {
            return Err(self.fault(cell, "a Cell does not come after the previous one"));
        }
        self.last = Some((cell.row, cell.column));
        Ok(())
    }

    fn location(&self) -> Location {
        Location::default().with_sheet(&self.sheet)
    }

    fn no_eof(&self) -> Error {
        broken("a Sheet has no EOF").with_location(self.location())
    }

    fn place(&self, cell: &Pending) -> Location {
        self.location()
            .with_row(u32::from(cell.row))
            .with_column(cell.column)
    }

    fn fault(&self, cell: &Pending, why: &str) -> Error {
        broken(why).with_location(self.place(cell))
    }
}

/// What is left of the record of a Formula, a `ShrFmla` or an `Array`, with
/// the `Continue` records after it, where the `RgbExtra` goes on (spec
/// §9.2). The caller accounts the bytes it keeps.
///
/// # Errors
///
/// [`ErrorKind::MemoryBudgetExceeded`] if they do not fit; the errors of
/// [`Records`].
fn ptgs_data<R: Read>(records: &mut Records<R>, budget: &mut MemoryBudget) -> Result<Vec<u8>> {
    let mut data = vec![0; records.left()];
    records.read(&mut data)?;
    let mut charge = Charge::default();
    while records.next_fragment()? {
        charge.reserve(&mut data, records.left(), budget)?;
        let start = data.len();
        data.resize(start + records.left(), 0);
        records.read(&mut data[start..])?;
    }
    charge.clear(budget);
    Ok(data)
}

/// The number of an [MS-XLS] 2.5.217 `RkNumber`: with `fInt` a signed
/// 30-bit integer, otherwise the 30 high bits of an `f64`; divided by 100
/// with `fX100`.
/// Whether `record` is of a cell table ([MS-XLS] 2.1.7.20.6 `CELLTABLE`).
pub(super) fn is_table_record(record: u16) -> bool {
    is_cell(record)
        || matches!(
            record,
            kind::ROW | kind::DB_CELL | kind::STRING | kind::ARRAY | kind::SHR_FMLA | kind::TABLE
        )
}

fn rk_number(bytes: &[u8]) -> f64 {
    let rk = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let number = if rk & RK_INT != 0 {
        f64::from(i32::from_le_bytes(rk.to_le_bytes()) >> 2)
    } else {
        f64::from_bits(u64::from(rk & !(RK_INT | RK_X100)) << 32)
    };
    if rk & RK_X100 != 0 {
        number / 100.0
    } else {
        number
    }
}

/// The Value and Style of `cell` if it is present (spec §9.0). The Value
/// of a `LabelSst`, from the Shared Strings Table, is not here: the caller
/// reads it.
fn present<'a>(cell: &'a Pending, context: &Context<'_>) -> Option<(Value<'a>, StyleId)> {
    let (xf, style) = known_xf(cell, context);
    let styled = style.is_some_and(|style| *style != Style::default());
    let value = match &cell.content {
        Content::Bool(value) => Value::Bool(*value),
        Content::Error(error) => Value::Error(error.clone()),
        Content::Text(text) => Value::String(text),
        Content::Blank if styled => Value::Empty,
        Content::Blank | Content::Shared(_) => return None,
        &Content::Number(number) => {
            let kind = context
                .date_kinds
                .get(usize::from(xf))
                .copied()
                .flatten()
                .filter(|_| !context.raw_dates);
            match kind {
                Some(kind) => serial_value(number, kind, context.system),
                None => Value::Number(number),
            }
        }
    };
    Some((value, StyleId::from_index(u32::from(xf))))
}

/// The XF of `cell` and its Style. Spec §8.4, §9.2: an XF index past the
/// XF records is XF 15, for the date too, with the default Style.
fn known_xf<'a>(cell: &Pending, context: &Context<'a>) -> (u16, Option<&'a Style>) {
    match context.styles.get(usize::from(cell.xf)) {
        Some(style) => (cell.xf, Some(style)),
        None => (DEFAULT_XF, None),
    }
}
