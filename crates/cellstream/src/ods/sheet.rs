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

/// The reader of the rows of one Sheet.
pub(super) struct SheetReader<R> {
    xml: XmlReader<BufReader<ZipEntry<R>>>,
    sheet: String,
    depth: usize,
    /// The table has closed.
    done: bool,
    /// The index of the next row.
    next_index: u32,
    /// The text of the current Cell, accounted in the budget.
    text: String,
    text_charge: Charge,
}

/// The Cell being read.
struct CellState {
    depth: usize,
    column: u32,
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
            text: String::new(),
            text_charge: Charge::default(),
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
    pub(super) fn next_row(
        &mut self,
        styles: &CellStyles,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        if self.done {
            return Ok(false);
        }
        // The depth of the open row, and the column of its next Cell.
        let mut row_depth: Option<usize> = None;
        let mut column = 0_u32;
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
                        // §9.1.4 table:table-cell.
                        if self.depth == depth + 1 && element.is(TABLE_NS, "table-cell") {
                            self.text.clear();
                            cell = Some(open_cell(&element, self.depth, column, styles)?);
                        }
                    } else if element.is(TABLE_NS, "table-row") {
                        // §9.1.3 table:table-row.
                        row_depth = Some(self.depth);
                        row.start(self.next_index);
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
                        if state.depth == depth {
                            if let Some(state) = cell.take() {
                                self.finish_cell(&state, styles, row, budget)?;
                            }
                            column = column.saturating_add(1);
                        }
                    } else if row_depth == Some(depth) {
                        row_depth = None;
                        column = 0;
                        self.next_index = self.next_index.saturating_add(1);
                        if !row.is_empty() {
                            return Ok(true);
                        }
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
        &self,
        state: &CellState,
        styles: &CellStyles,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let at = |why: &str| self.fault(state.column, why);
        // ODF 1.4 Part 3 §19.385 office:value-type; spec §9.3 (Q5, Q8).
        let value = match state.kind.as_deref() {
            Some("float" | "percentage" | "currency") => {
                // §19.384 office:value.
                let text = state.value.as_deref().unwrap_or_default();
                let number = text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite())
                    .ok_or_else(|| at(&format!("the number {text:?} cannot be read")))?;
                Value::Number(number)
            }
            // §19.367 office:boolean-value.
            Some("boolean") => match state.boolean.as_deref().map(str::trim) {
                Some("true" | "1") => Value::Bool(true),
                Some("false" | "0") => Value::Bool(false),
                other => return Err(at(&format!("the boolean {other:?} cannot be read"))),
            },
            // §19.381 office:string-value, otherwise the paragraphs.
            Some("string") => Value::String(state.string.as_deref().unwrap_or(&self.text)),
            None if self.text.is_empty() => Value::Empty,
            None => Value::String(&self.text),
            Some(other) => {
                return Err(Error::new(
                    ErrorKind::UnsupportedFormat,
                    format!("reading the value type {other:?} of ods is not available yet"),
                ));
            }
        };
        let formatted = styles
            .style(state.style)
            .is_some_and(|found| *found != Style::default());
        if matches!(value, Value::Empty) && !formatted {
            return Ok(());
        }
        let column = u16::try_from(state.column).map_err(|_| at("a Cell is past the grid"))?;
        row.push(column, value, state.style, None, budget)
            .map_err(|error| error.with_location(self.place(Some(state.column))))
    }

    /// Where the Cell at `column` of the current row is.
    fn place(&self, column: Option<u32>) -> Location {
        let at = Location::default()
            .with_sheet(&self.sheet)
            .with_part(CONTENT)
            .with_row(self.next_index);
        match column.and_then(|column| u16::try_from(column).ok()) {
            Some(column) => at.with_column(column),
            None => at,
        }
    }

    /// The [`ErrorKind::Corrupt`] error of the Cell at `column`, for `why`.
    fn fault(&self, column: u32, why: &str) -> Error {
        Error::new(ErrorKind::Corrupt, format!("the ods is broken: {why}"))
            .with_location(self.place(Some(column)))
    }

    /// Gives back what the reader holds in the budget.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.xml.release(budget);
        self.text_charge.clear(budget);
        self.text = String::new();
    }
}

/// The Cell that `element`, a `table:table-cell`, opens at `column`.
fn open_cell(
    element: &Element<'_>,
    depth: usize,
    column: u32,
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
        kind: owned("value-type", OFFICE_NS)?,
        value: owned("value", OFFICE_NS)?,
        boolean: owned("boolean-value", OFFICE_NS)?,
        string: owned("string-value", OFFICE_NS)?,
        style,
        paragraphs: 0,
        in_paragraph: None,
    })
}
