//! The rows of one Sheet of an ods, read from `content.xml` (ODF 1.4 Part 3
//! §9.1; spec §9.0, §9.3).

use std::io::{BufReader, Read, Seek};

use super::styles::CellStyles;
use super::{CONTENT, OFFICE_NS, TABLE_NS, TEXT_NS, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::row::RowBuffer;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::{ZipEntry, ZipSource};
use crate::{Error, ErrorKind, Location, Result, Style, StyleId, Value};

/// The depth of a `table:table` of the spreadsheet: `office:document-content`,
/// `office:body`, `office:spreadsheet`, `table:table`.
const TABLE_DEPTH: usize = 4;

/// The last row and the last column of the grid (spec §9.0).
const MAX_ROW: u32 = 1_048_575;
const MAX_COLUMN: u64 = 16_383;
const PAST_THE_GRID: &str = "a Cell is past the grid of 1,048,576 rows by 16,384 columns";

/// The reader of the rows of one Sheet.
pub(super) struct SheetReader<R> {
    xml: XmlReader<BufReader<ZipEntry<R>>>,
    sheet: String,
    depth: usize,
    /// The table has closed.
    done: bool,
    /// The index of the next row, past the grid too.
    next_index: u64,
    /// The copies of the last row still to give, and the index of the last
    /// one given (spec §9.0).
    copies: u64,
    copy_index: u64,
    /// The text of the current Cell, accounted in the budget.
    text: String,
    text_charge: Charge,
    /// The repeated empty Cells with a Style of the current row that wait
    /// for a present Cell, accounted in the budget.
    pending: Vec<Pending>,
    pending_charge: Charge,
}

/// The Cell being read.
struct CellState {
    depth: usize,
    /// The first column of the Cell, past the grid too.
    column: u64,
    /// How many columns the Cell fills (ODF 1.4 Part 3 §19.679).
    repeat: u64,
    kind: Option<String>,
    value: Option<String>,
    boolean: Option<String>,
    string: Option<String>,
    style: StyleId,
    /// The `text:p` read so far.
    paragraphs: usize,
    /// Inside a `text:p`, at this depth.
    in_paragraph: Option<usize>,
}

impl<R: Read + Seek> SheetReader<R> {
    /// The reader of the table at `position` among the `table:table` of the
    /// spreadsheet, the Sheet `sheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if `content.xml` is missing or broken,
    /// [`ErrorKind::MemoryBudgetExceeded`] for an XML event that does not
    /// fit, [`ErrorKind::Io`] if reading fails.
    pub(super) fn open(
        zip: &mut ZipSource<R>,
        position: usize,
        sheet: &str,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let entry = zip
            .entry(CONTENT)?
            .ok_or_else(|| corrupt(CONTENT, "the part is missing"))?;
        let mut reader = Self {
            xml: XmlReader::new(BufReader::new(entry), CONTENT),
            sheet: sheet.to_owned(),
            depth: 0,
            done: false,
            next_index: 0,
            copies: 0,
            copy_index: 0,
            text: String::new(),
            text_charge: Charge::default(),
            pending: Vec::new(),
            pending_charge: Charge::default(),
        };
        if let Err(error) = reader.skip_to(position, budget) {
            reader.release(budget);
            return Err(error);
        }
        Ok(reader)
    }

    /// Reads up to the start of the table at `position`.
    fn skip_to(&mut self, position: usize, budget: &mut MemoryBudget) -> Result<()> {
        let mut in_spreadsheet = false;
        let mut seen = 0_usize;
        loop {
            match self.xml.next(budget)? {
                XmlEvent::Start(element) => {
                    self.depth += 1;
                    match self.depth {
                        3 => in_spreadsheet = element.is(OFFICE_NS, "spreadsheet"),
                        TABLE_DEPTH if in_spreadsheet && element.is(TABLE_NS, "table") => {
                            if seen == position {
                                return Ok(());
                            }
                            seen += 1;
                        }
                        _ => {}
                    }
                }
                XmlEvent::End => self.depth = self.depth.saturating_sub(1),
                XmlEvent::Eof => return Err(corrupt(CONTENT, "the table of the Sheet is missing")),
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    }

    /// Reads the next row with present Cells into `row`; `false` at the end
    /// of the table.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a broken part or a value that cannot be
    /// read; [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit;
    /// [`ErrorKind::Io`] if reading fails.
    #[expect(
        clippy::too_many_lines,
        reason = "one loop over the elements of the table reads best whole, as in xlsx"
    )]
    pub(super) fn next_row(
        &mut self,
        styles: &CellStyles,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        // Spec §9.0: a repeated row with present Cells is expanded.
        if self.copies > 0 {
            self.copies -= 1;
            self.copy_index += 1;
            row.move_to(self.row_index(self.copy_index)?);
            return Ok(true);
        }
        if self.done {
            return Ok(false);
        }
        // The depth of the open row, how many rows it fills, and the column
        // of its next Cell.
        let mut row_depth: Option<usize> = None;
        let mut rows_repeat = 1_u64;
        let mut column = 0_u64;
        let mut cell: Option<CellState> = None;
        loop {
            match self.xml.next(budget)? {
                XmlEvent::Start(element) => {
                    self.depth += 1;
                    if let Some(cell) = cell.as_mut() {
                        // §6.1.1 text:p, the paragraphs of the Cell.
                        if self.depth == cell.depth + 1 && element.is(TEXT_NS, "p") {
                            if cell.paragraphs > 0 {
                                self.text_charge.push_str(&mut self.text, "\n", budget)?;
                            }
                            cell.paragraphs += 1;
                            cell.in_paragraph = Some(self.depth);
                        }
                    } else if let Some(depth) = row_depth {
                        // §9.1.4 table:table-cell; spec §9.3: §9.1.5
                        // table:covered-table-cell reads the same.
                        if self.depth == depth + 1
                            && (element.is(TABLE_NS, "table-cell")
                                || element.is(TABLE_NS, "covered-table-cell"))
                        {
                            self.text.clear();
                            let repeat = repeated(&element, "number-columns-repeated")?
                                .ok_or_else(|| {
                                    fault(
                                        &self.sheet,
                                        self.next_index,
                                        Some(column),
                                        "number-columns-repeated is not a positive integer",
                                    )
                                })?;
                            let mut state = open_cell(&element, self.depth, column, styles)?;
                            state.repeat = repeat;
                            cell = Some(state);
                        }
                    } else if element.is(TABLE_NS, "table-row") {
                        // §9.1.3 table:table-row.
                        rows_repeat =
                            repeated(&element, "number-rows-repeated")?.ok_or_else(|| {
                                fault(
                                    &self.sheet,
                                    self.next_index,
                                    None,
                                    "number-rows-repeated is not a positive integer",
                                )
                            })?;
                        row_depth = Some(self.depth);
                        row.start(u32::try_from(self.next_index).unwrap_or(u32::MAX));
                    }
                }
                XmlEvent::Text(text) => {
                    if cell
                        .as_ref()
                        .is_some_and(|cell| cell.in_paragraph.is_some())
                    {
                        self.text_charge.push_str(&mut self.text, &text, budget)?;
                    }
                }
                XmlEvent::End => {
                    let depth = self.depth;
                    self.depth = depth.saturating_sub(1);
                    if let Some(state) = cell.as_mut() {
                        if state.in_paragraph == Some(depth) {
                            state.in_paragraph = None;
                        }
                        if state.depth == depth
                            && let Some(state) = cell.take()
                        {
                            self.finish_cell(&state, styles, row, budget)?;
                            column = column.saturating_add(state.repeat);
                        }
                    } else if row_depth == Some(depth) {
                        self.drop_pending(budget);
                        let index = self.next_index;
                        self.next_index = index.saturating_add(rows_repeat);
                        if !row.is_empty() {
                            self.copies = rows_repeat - 1;
                            self.copy_index = index;
                            return Ok(true);
                        }
                        row_depth = None;
                        column = 0;
                    } else if depth == TABLE_DEPTH {
                        self.done = true;
                        return Ok(false);
                    }
                }
                XmlEvent::Eof => {
                    self.done = true;
                    return Ok(false);
                }
                XmlEvent::Other => {}
            }
        }
    }

    /// Adds the Cell `state`, whose text is read, to `row` if it is present
    /// (spec §9.0).
    fn finish_cell(
        &mut self,
        state: &CellState,
        styles: &CellStyles,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let value = cell_value(state, &self.text).map_err(|error| {
            error.with_location(place(&self.sheet, self.next_index, Some(state.column)))
        })?;
        let formatted = styles
            .style(state.style)
            .is_some_and(|found| *found != Style::default());
        let empty = matches!(value, Value::Empty);
        if empty && !formatted {
            return Ok(());
        }
        // Spec §9.0 (user decision in 6.12): repeated empty Cells with a
        // Style wait for a present Cell after them in the row.
        if empty && state.repeat > 1 {
            self.pending_charge.add(budget, size_of::<Pending>())?;
            self.pending.push(Pending {
                column: state.column,
                repeat: state.repeat,
                style: state.style,
            });
            return Ok(());
        }
        let at = Run {
            sheet: &self.sheet,
            row: self.next_index,
        };
        for pending in self.pending.drain(..) {
            let empty = Value::Empty;
            at.push(
                row,
                pending.column,
                pending.repeat,
                &empty,
                pending.style,
                budget,
            )?;
        }
        self.pending_charge.clear(budget);
        // Spec §9.0: a repeated Cell with a Value is expanded.
        at.push(row, state.column, state.repeat, &value, state.style, budget)
    }

    /// Drops the repeated empty Cells at the end of the row (spec §9.0).
    fn drop_pending(&mut self, budget: &mut MemoryBudget) {
        self.pending.clear();
        self.pending_charge.clear(budget);
    }

    /// The row at `index`, which has present Cells.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] past the grid (spec §9.0).
    fn row_index(&self, index: u64) -> Result<u32> {
        u32::try_from(index)
            .ok()
            .filter(|&index| index <= MAX_ROW)
            .ok_or_else(|| fault(&self.sheet, index, None, PAST_THE_GRID))
    }

    /// Gives back what the reader holds in the budget.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.xml.release(budget);
        self.text_charge.clear(budget);
        self.text = String::new();
        self.drop_pending(budget);
    }
}

/// The Value of the Cell `state` with the text `text` (ODF 1.4 Part 3
/// §19.385 office:value-type; spec §9.3, Q5, Q8).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a value that cannot be read.
fn cell_value<'a>(state: &'a CellState, text: &'a str) -> Result<Value<'a>> {
    let broken = |why: String| Error::new(ErrorKind::Corrupt, format!("the ods is broken: {why}"));
    Ok(match state.kind.as_deref() {
        Some("float" | "percentage" | "currency") => {
            // §19.384 office:value.
            let text = state.value.as_deref().unwrap_or_default();
            let number = text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .ok_or_else(|| broken(format!("the number {text:?} cannot be read")))?;
            Value::Number(number)
        }
        // §19.367 office:boolean-value.
        Some("boolean") => match state.boolean.as_deref().map(str::trim) {
            Some("true" | "1") => Value::Bool(true),
            Some("false" | "0") => Value::Bool(false),
            other => return Err(broken(format!("the boolean {other:?} cannot be read"))),
        },
        // §19.381 office:string-value, otherwise the paragraphs.
        Some("string") => Value::String(state.string.as_deref().unwrap_or(text)),
        None if text.is_empty() => Value::Empty,
        None => Value::String(text),
        Some(other) => {
            return Err(Error::new(
                ErrorKind::UnsupportedFormat,
                format!("reading the value type {other:?} of ods is not available yet"),
            ));
        }
    })
}

/// Repeated empty Cells with a Style, waiting for a present Cell after them
/// in the row (spec §9.0).
struct Pending {
    column: u64,
    repeat: u64,
    style: StyleId,
}

/// The row of the Sheet where Cells are expanded.
struct Run<'a> {
    sheet: &'a str,
    row: u64,
}

impl Run<'_> {
    /// Pushes `value` with `style` to `row` in the `repeat` columns from
    /// `column` (spec §9.0).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a row or a column past the grid,
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit.
    fn push(
        &self,
        row: &mut RowBuffer,
        column: u64,
        repeat: u64,
        value: &Value<'_>,
        style: StyleId,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if self.row > u64::from(MAX_ROW) {
            return Err(fault(self.sheet, self.row, Some(column), PAST_THE_GRID));
        }
        for column in column..column.saturating_add(repeat) {
            let index = u16::try_from(column)
                .ok()
                .filter(|_| column <= MAX_COLUMN)
                .ok_or_else(|| fault(self.sheet, self.row, Some(column), PAST_THE_GRID))?;
            row.push(index, value.clone(), style, None, budget)
                .map_err(|error| error.with_location(place(self.sheet, self.row, Some(column))))?;
        }
        Ok(())
    }
}

/// Where the row `row`, or its Cell at `column`, of the Sheet `sheet` is;
/// an index past the grid is left out.
fn place(sheet: &str, row: u64, column: Option<u64>) -> Location {
    let mut at = Location::default().with_sheet(sheet).with_part(CONTENT);
    if let Ok(row) = u32::try_from(row) {
        at = at.with_row(row);
    }
    match column.and_then(|column| u16::try_from(column).ok()) {
        Some(column) => at.with_column(column),
        None => at,
    }
}

/// The [`ErrorKind::Corrupt`] error of the Cell at `row` and `column` of
/// the Sheet `sheet`, for `why`.
fn fault(sheet: &str, row: u64, column: Option<u64>, why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the ods is broken: {why}"))
        .with_location(place(sheet, row, column))
}

/// The repetition `name` of `element` (ODF 1.4 Part 3 §19.679, §19.681): 1
/// without it, `None` if it is not a positive integer (§18.2; spec §9.0,
/// user decision in 6.12).
fn repeated(element: &Element<'_>, name: &str) -> Result<Option<u64>> {
    Ok(match element.attribute(Some(TABLE_NS), name)? {
        None => Some(1),
        Some(text) => text.trim().parse::<u64>().ok().filter(|&count| count > 0),
    })
}

/// The Cell that `element`, a `table:table-cell`, opens at `column`.
fn open_cell(
    element: &Element<'_>,
    depth: usize,
    column: u64,
    styles: &CellStyles,
) -> Result<CellState> {
    let owned = |name: &str, namespace: &str| -> Result<Option<String>> {
        Ok(element
            .attribute(Some(namespace), name)?
            .map(std::borrow::Cow::into_owned))
    };
    // §19.615 table:style-name.
    let style = owned("style-name", TABLE_NS)?.map_or(StyleId::DEFAULT, |name| styles.id(&name));
    Ok(CellState {
        depth,
        column,
        repeat: 1,
        kind: owned("value-type", OFFICE_NS)?,
        value: owned("value", OFFICE_NS)?,
        boolean: owned("boolean-value", OFFICE_NS)?,
        string: owned("string-value", OFFICE_NS)?,
        style,
        paragraphs: 0,
        in_paragraph: None,
    })
}
