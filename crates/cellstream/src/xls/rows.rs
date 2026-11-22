//! The rows of an xls Sheet when reading: the Cell records of the
//! worksheet substream ([MS-XLS] 2.1.7.20.5; spec §9.0, §9.2).
//!
//! A record can hold several Cells (`MulRk`, `MulBlank`) and the first
//! record of the next row is only known once read, so the Cells read and
//! not yet placed wait in a queue, bounded by the size of one record.

use std::collections::VecDeque;
use std::io::{Read, Seek};

use super::container::BOF;
use super::record::kind;
use super::records::{Records, broken};
use super::string_table::StringTable;
use super::strings::xl_unicode_string;
use crate::columns::xlsx_pixels;
use crate::memory::MemoryBudget;
use crate::row::RowBuffer;
use crate::serial::{DateKind, DateSystem, serial_value};
use crate::{CellRange, Error, ErrorKind, ErrorValue, Location, Result, Style, StyleId, Value};

/// The `fHidden` bit of the options of [MS-XLS] 2.4.53 `ColInfo`.
const HIDDEN: u16 = 0x0001;
/// Bytes accounted for each column width.
const WIDTH_ESTIMATE: usize = 12;
/// Bytes accounted for each merged range.
const RANGE_ESTIMATE: usize = 12;
/// The size of [MS-XLS] 2.5.208 `Ref8`.
const REF8: usize = 8;
/// The last column of the grid of xls (spec §9.0).
const MAX_COLUMN: u16 = 255;
/// The size of [MS-XLS] 2.5.218 `RkRec`: an XF index and an `RkNumber`.
const RK_REC: usize = 6;
/// XF 15, the Cell without format ([MS-XLS] 2.5.282): the Style of an XF
/// index past the XF records (spec §8.4).
const DEFAULT_XF: u16 = 15;

/// What the rows need from the Globals Substream.
pub(super) struct Context<'a> {
    pub(super) styles: &'a [Style],
    pub(super) date_kinds: &'a [Option<DateKind>],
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
}

/// The reading of the rows of one Sheet.
pub(super) struct SheetRows {
    sheet: String,
    queue: VecDeque<Pending>,
    /// The row and column of the last Cell record, for the order (spec
    /// §9.0).
    last: Option<(u16, u16)>,
    done: bool,
    /// The column widths as (first column, last column, pixels).
    widths: Vec<(u16, u16, u16)>,
    /// The last column of the last `ColInfo`, for the order.
    last_width: Option<u16>,
    /// The merged ranges, read with the rows (spec §5.5).
    merges: Vec<CellRange>,
}

impl SheetRows {
    /// The rows of the Sheet `sheet`, whose records come next.
    pub(super) fn new(sheet: &str) -> Self {
        Self {
            sheet: sheet.to_owned(),
            queue: VecDeque::new(),
            last: None,
            done: false,
            widths: Vec::new(),
            last_width: None,
            merges: Vec::new(),
        }
    }

    /// Fills `row` with the next row that has a present Cell; `false` at
    /// the end of the Sheet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for Cells out of order, a present Cell past
    /// the grid, a value that cannot be read or a Sheet without EOF;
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
        loop {
            let Some(next) = self.queue.front() else {
                if self.done || !self.read_record(records, budget)? {
                    self.done = true;
                    return Ok(current.is_some());
                }
                continue;
            };
            if current.is_some_and(|index| index != next.row) {
                return Ok(true);
            }
            let Some(cell) = self.queue.pop_front() else {
                continue;
            };
            self.check_order(&cell)?;
            let shared;
            let (value, style) = if let Content::Shared(index) = cell.content {
                // Spec §9.2, §10.2: the table loads at the first string
                // asked; an index past it is broken, with the Cell.
                shared = strings.get(index, records, budget).map_err(|error| {
                    if error.kind() == ErrorKind::Corrupt && error.location().row().is_none() {
                        self.fault(&cell, &error.to_string())
                    } else {
                        error
                    }
                })?;
                (Value::String(&shared), style_of(&cell, context).0)
            } else {
                match present(&cell, context) {
                    Some(present) => present,
                    None => continue,
                }
            };
            let column = cell.column;
            // Spec §9.0: a present Cell past the grid is broken.
            if column > MAX_COLUMN {
                return Err(self.fault(
                    &cell,
                    "a Cell is past the grid of 65,536 rows by 256 columns",
                ));
            }
            if current.is_none() {
                row.start(u32::from(cell.row));
                current = Some(cell.row);
            }
            row.push(column, value, style, None, budget)
                .map_err(|error| error.with_location(self.place(&cell)))?;
        }
    }

    /// Reads the column widths, from the start of the Sheet up to its first
    /// record of data, which goes to the queue (spec §5.4: the widths come
    /// before the data).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a `ColInfo` that cannot be read, is
    /// empty, overlaps or goes back, or for a Sheet without EOF;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the widths do not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn read_widths<R: Read>(
        &mut self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        loop {
            match records.next()? {
                Some(kind::COL_INFO) => self.col_info(records, budget)?,
                Some(record @ (BOF | kind::MERGE_CELLS)) => {
                    self.take(Some(record), records, budget)?;
                }
                Some(
                    record @ (kind::EOF
                    | kind::ROW
                    | kind::FORMULA
                    | kind::NUMBER
                    | kind::RK
                    | kind::MUL_RK
                    | kind::BOOL_ERR
                    | kind::BLANK
                    | kind::MUL_BLANK
                    | kind::LABEL_SST
                    | kind::LABEL
                    | kind::RSTRING),
                ) => {
                    self.done = !self.take(Some(record), records, budget)?;
                    return Ok(());
                }
                Some(_) => {}
                None => return Err(self.no_eof()),
            }
        }
    }

    /// The widths read by [`read_widths`](Self::read_widths), as (first
    /// column, last column, pixels).
    pub(super) fn widths(&self) -> &[(u16, u16, u16)] {
        &self.widths
    }

    /// An [MS-XLS] 2.4.53 `ColInfo`: as `<col>` in xlsx (spec §9.1), a range
    /// that is empty, overlaps or goes back is broken, one that starts past
    /// the grid is skipped and one that ends past it stops at it. `coldx` is
    /// the xlsx `width` × 256 (spec §5.4); `fHidden` is 0 pixels; `fUserSet`
    /// does not count, like `customWidth` in xlsx.
    fn col_info<R: Read>(
        &mut self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut data = [0; 10];
        records.read(&mut data)?;
        let field = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
        let (first, last, coldx) = (field(0), field(2), field(4));
        if first > last || self.last_width.is_some_and(|previous| first <= previous) {
            return Err(Error::new(
                ErrorKind::Corrupt,
                format!(
                    "the xls is broken: the column widths of columns {first} to {last} are empty, overlap or go back"
                ),
            )
            .with_location(self.location()));
        }
        self.last_width = Some(last);
        if first > MAX_COLUMN {
            return Ok(());
        }
        let pixels = if field(8) & HIDDEN != 0 {
            0
        } else {
            xlsx_pixels(f64::from(coldx) / 256.0).unwrap_or(0)
        };
        budget
            .reserve(WIDTH_ESTIMATE)
            .map_err(|error| error.with_location(self.location()))?;
        self.widths.push((first, last.min(MAX_COLUMN), pixels));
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
            let field = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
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
                budget
                    .reserve(RANGE_ESTIMATE)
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
                Some(BOF) => depth += 1,
                Some(kind::EOF) => depth -= 1,
                Some(_) => {}
                None => return Err(self.no_eof()),
            }
        }
        Ok(())
    }

    /// Reads the next record into the queue; `false` at the EOF of the
    /// Sheet.
    fn read_record<R: Read>(
        &mut self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let record = records.next()?;
        self.take(record, records, budget)
    }

    /// Puts the data of `record`, just read, into the queue; `false` at the
    /// EOF of the Sheet.
    fn take<R: Read>(
        &mut self,
        record: Option<u16>,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        match record {
            Some(kind::EOF) => Ok(false),
            // Spec §9.2: a nested substream (an embedded chart) is skipped
            // to its EOF without touching the Cells.
            Some(BOF) => {
                self.skip_substream(records)?;
                Ok(true)
            }
            // [MS-XLS] 2.4.168 MergeCells, after the Cells.
            Some(kind::MERGE_CELLS) => {
                self.merge_cells(records, budget)?;
                Ok(true)
            }
            // Spec §5.4: the widths come before the data.
            Some(kind::COL_INFO) => Err(Error::new(
                ErrorKind::Corrupt,
                "the xls is broken: the column widths come after the data",
            )
            .with_location(self.location())),
            // [MS-XLS] 2.4.180 Number, 2.4.220 RK, 2.4.24 BoolErr, 2.4.20
            // Blank: one Cell, then its value.
            Some(record @ (kind::NUMBER | kind::RK | kind::BOOL_ERR | kind::BLANK)) => {
                let mut data = [0; 14];
                let size = match record {
                    kind::NUMBER => 14,
                    kind::RK => 10,
                    kind::BOOL_ERR => 8,
                    _ => 6,
                };
                records.read(&mut data[..size])?;
                let (row, column, xf) = cell_header(&data);
                let mut cell = Pending {
                    row,
                    column,
                    xf,
                    content: Content::Blank,
                };
                cell.content = match record {
                    kind::NUMBER => {
                        let number = f64::from_le_bytes(data[6..14].try_into().unwrap_or_default());
                        // Spec §8.4 (user decision 4.28), as in xlsx (§9.1).
                        if !number.is_finite() {
                            return Err(self.fault(&cell, "a number is not finite"));
                        }
                        Content::Number(number)
                    }
                    kind::RK => Content::Number(rk_number(&data[6..10])),
                    kind::BOOL_ERR => self.bool_err(&cell, data[6], data[7])?,
                    _ => Content::Blank,
                };
                self.queue.push_back(cell);
                Ok(true)
            }
            // [MS-XLS] 2.4.175 MulRk, 2.4.174 MulBlank.
            Some(kind::MUL_RK) => self.read_many(records, true),
            Some(kind::MUL_BLANK) => self.read_many(records, false),
            // [MS-XLS] 2.4.149 LabelSst: the string is read when the Cell is
            // placed.
            Some(kind::LABEL_SST) => {
                let mut data = [0; 10];
                records.read(&mut data)?;
                let (row, column, xf) = cell_header(&data);
                self.queue.push_back(Pending {
                    row,
                    column,
                    xf,
                    content: Content::Shared(u32::from_le_bytes([
                        data[6], data[7], data[8], data[9],
                    ])),
                });
                Ok(true)
            }
            // Spec §9.2 (user decision 4.28): Label ([MS-XLS] 2.4.148) and
            // RString (documentation of OpenOffice.org), outside the ABNF of
            // BIFF8 but written by some producers: a Cell and an
            // `XLUnicodeString`; the format runs of RString are ignored.
            Some(kind::LABEL | kind::RSTRING) => {
                let mut data = [0; 6];
                records.read(&mut data)?;
                let (row, column, xf) = cell_header(&data);
                let text = xl_unicode_string(records)?;
                self.queue.push_back(Pending {
                    row,
                    column,
                    xf,
                    content: Content::Text(text),
                });
                Ok(true)
            }
            Some(_) => Ok(true),
            None => Err(self.no_eof()),
        }
    }

    /// The Cells of a `MulRk` (`numbers`) or a `MulBlank`: the entries
    /// present count, from `colFirst`, and the closing `colLast` is ignored
    /// (user decision 4.28).
    fn read_many<R: Read>(&mut self, records: &mut Records<R>, numbers: bool) -> Result<bool> {
        let mut head = [0; 4];
        records.read(&mut head)?;
        let row = u16::from_le_bytes([head[0], head[1]]);
        let mut column = u16::from_le_bytes([head[2], head[3]]);
        // An `RkRec` or an XF index, then the two bytes of `colLast`.
        let size = if numbers { RK_REC } else { 2 };
        while records.left() >= size + 2 {
            let mut entry = [0; RK_REC];
            records.read(&mut entry[..size])?;
            self.queue.push_back(Pending {
                row,
                column,
                xf: u16::from_le_bytes([entry[0], entry[1]]),
                content: if numbers {
                    Content::Number(rk_number(&entry[2..6]))
                } else {
                    Content::Blank
                },
            });
            column = column.saturating_add(1);
        }
        Ok(true)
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
    /// row nor repeat.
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
        Error::new(ErrorKind::Corrupt, format!("the xls is broken: {why}"))
            .with_location(self.place(cell))
    }
}

/// The row, column and XF of [MS-XLS] 2.5.19 Cell at the start of `data`.
fn cell_header(data: &[u8]) -> (u16, u16, u16) {
    let field = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
    (field(0), field(2), field(4))
}

/// The Error Value of an [MS-XLS] 2.5.198.2 `BErr`.
fn error_value(code: u8) -> Option<ErrorValue> {
    Some(match code {
        0x00 => ErrorValue::Null,
        0x07 => ErrorValue::Div0,
        0x0F => ErrorValue::Value,
        0x17 => ErrorValue::Ref,
        0x1D => ErrorValue::Name,
        0x24 => ErrorValue::Num,
        0x2A => ErrorValue::Na,
        0x2B => ErrorValue::GettingData,
        _ => return None,
    })
}

/// The number of an [MS-XLS] 2.5.217 `RkNumber`: with `fInt` a signed
/// 30-bit integer, otherwise the 30 high bits of an `f64`; divided by 100
/// with `fX100`.
fn rk_number(bytes: &[u8]) -> f64 {
    let rk = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let number = if rk & 0x02 != 0 {
        f64::from(i32::from_le_bytes(rk.to_le_bytes()) >> 2)
    } else {
        f64::from_bits(u64::from(rk & !0x03) << 32)
    };
    if rk & 0x01 != 0 {
        number / 100.0
    } else {
        number
    }
}

/// The Value and Style of `cell` if it is present (spec §9.0). The Value
/// of a `LabelSst`, from the Shared Strings Table, is not here: the caller
/// reads it.
fn present<'a>(cell: &'a Pending, context: &Context<'_>) -> Option<(Value<'a>, StyleId)> {
    let xf = usize::from(cell.xf);
    let (style, styled) = style_of(cell, context);
    let value = match &cell.content {
        Content::Bool(value) => Value::Bool(*value),
        Content::Error(error) => Value::Error(error.clone()),
        Content::Text(text) => Value::String(text),
        Content::Blank if styled => Value::Empty,
        Content::Blank | Content::Shared(_) => return None,
        &Content::Number(number) => {
            let kind = context
                .date_kinds
                .get(xf)
                .copied()
                .flatten()
                .filter(|_| !context.raw_dates);
            match kind {
                Some(kind) => serial_value(number, kind, context.system),
                None => Value::Number(number),
            }
        }
    };
    Some((value, style))
}

/// The Style of `cell`, and whether it differs from the default; an XF
/// index past the XF records is the default (spec §8.4).
fn style_of(cell: &Pending, context: &Context<'_>) -> (StyleId, bool) {
    match context.styles.get(usize::from(cell.xf)) {
        Some(style) => (
            StyleId::from_index(u32::from(cell.xf)),
            *style != Style::default(),
        ),
        None => (StyleId::from_index(u32::from(DEFAULT_XF)), false),
    }
}
