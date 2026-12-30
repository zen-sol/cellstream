//! The rows of one Sheet of an ods, read from `content.xml` (ODF 1.4 Part 3
//! §9.1; spec §9.0, §9.3).

use std::borrow::Cow;
use std::io::{BufReader, Read, Seek};
use std::sync::Arc;

use super::columns::{ColumnStyles, Width};
use super::error_codes::error_value;
use super::styles::CellStyles;
use super::{CALCEXT_NS, CONTENT, OF_NS, OFFICE_NS, TABLE_NS, TEXT_NS, corrupt};
use crate::columns::DigitWidth;
use crate::grid::{MAX_COLUMN, MAX_ROW, PAST_THE_GRID};
use crate::memory::{Charge, MemoryBudget};
use crate::reader::WidthRange;
use crate::row::{FormulaSource, RowBuffer};
use crate::serial::{DateKind, DateSystem, serial_value};
use crate::style::from_ods::TextStyle;
use crate::xml_reader::{Attribute, Element, XmlEvent, XmlReader, xsd_boolean};
use crate::zip_source::{ZipEntry, ZipSource};
use crate::{
    ArrayKind, CellRange, ColumnWidths, DateTime, Font, Location, Result, Style, StyleId, Value,
};
use crate::{iso8601, number_format};

// The errors of the docs.
#[cfg(doc)]
use crate::ErrorKind;

/// The depth of a `table:table` of the spreadsheet: `office:document-content`,
/// `office:body`, `office:spreadsheet`, `table:table`.
pub(super) const TABLE_DEPTH: usize = 4;

/// The reader of the rows of one Sheet.
pub(super) struct SheetReader<R> {
    xml: XmlReader<BufReader<ZipEntry<R>>>,
    /// The Sheet and its next row.
    next: NextRow,
    depth: usize,
    /// The table has closed.
    done: bool,
    /// The copies of the last row still to give, and the index of the last
    /// one given (spec §9.0).
    copies: u64,
    copy_index: u64,
    /// The text of the current Cell.
    text: CellText,
    /// The repeated empty Cells with a Style of the current row that wait
    /// for a present Cell, accounted in the budget.
    pending: Vec<Pending>,
    pending_charge: Charge,
    /// The columns with a default cell style, in order, accounted in the
    /// budget; and the columns of the table met so far.
    columns: Vec<ColumnStyle>,
    columns_charge: Charge,
    column_count: u64,
    /// The default cell style of the current row.
    row_style: Option<StyleId>,
    /// The column widths, in increasing columns, accounted in the budget.
    widths: Vec<WidthRange>,
    widths_charge: Charge,
    /// The pixels of the last `table:table-column`, if it stands for the
    /// default width.
    default_width: Option<u16>,
    /// The first row, met by `open` after the columns, for `next_row`.
    first_row: Option<Result<RowStart>>,
    /// The spans of the current row, and the merged ranges of the rows read,
    /// in the order of the file, accounted in the budget (spec §9.3, Q10).
    spans: Vec<Span>,
    spans_charge: Charge,
    merges: Vec<CellRange>,
    merges_charge: Charge,
    /// The attributes of the current Cell copied in its [`CellState`],
    /// accounted in the budget until the Cell ends (spec §10).
    cell_charge: Charge,
}

/// A Cell of the current row that spans more than one Cell (ODF 1.4 Part 3
/// §19.680, §19.682).
struct Span {
    /// The columns of the Cell.
    run: ColumnRun,
    /// How many columns and rows it spans.
    columns: u64,
    rows: u64,
}

/// The columns that a Cell fills: its first column and how many (ODF 1.4
/// Part 3 §19.679), past the grid too.
#[derive(Clone, Copy)]
struct ColumnRun {
    column: u64,
    repeat: u64,
}

impl ColumnRun {
    /// The column after the last one.
    fn end(self) -> u64 {
        self.column.saturating_add(self.repeat)
    }

    /// Each column of the run, in order.
    fn columns(self) -> std::ops::Range<u64> {
        self.column..self.end()
    }
}

/// The attributes of a `table:table-row` (ODF 1.4 Part 3 §9.1.3).
pub(super) struct RowStart {
    /// §19.615 table:default-cell-style-name.
    pub(super) style: Option<StyleId>,
    /// §19.684 table:number-rows-repeated.
    pub(super) repeat: u64,
}

/// The Cell being read.
struct CellState {
    depth: usize,
    /// The columns the Cell fills.
    run: ColumnRun,
    /// The columns and rows it spans, if more than one Cell (§19.680,
    /// §19.682).
    span: Option<(u64, u64)>,
    kind: Option<Cow<'static, str>>,
    value: Option<String>,
    boolean: Option<String>,
    string: Option<String>,
    date: Option<String>,
    time: Option<String>,
    /// `calcext:value-type="error"`.
    calc_error: bool,
    /// The style of its `table:style-name`.
    style: Option<StyleId>,
    /// Its `table:formula`.
    formula: Option<CellFormula>,
    /// Its `table:number-matrix-*-spanned`.
    matrix: Option<(u64, u64)>,
}

/// The types of a Value that writers use (ODF 1.4 Part 3 §19.389).
const VALUE_TYPES: [&str; 7] = [
    "float",
    "string",
    "date",
    "boolean",
    "time",
    "percentage",
    "currency",
];

impl CellState {
    /// Whether [`cell_value`] may need the text of the paragraphs: not for a
    /// Value that is whole in its attributes.
    fn needs_text(&self) -> bool {
        self.calc_error
            || !matches!(
                self.kind.as_deref(),
                Some("float" | "percentage" | "currency" | "boolean" | "date" | "time")
            )
    }
}

/// The `table:formula` of a Cell (ODF 1.4 Part 3 §19.646).
enum CellFormula {
    /// The OpenFormula text after the prefix.
    Open(String),
    /// A Formula in another syntax.
    Other,
}

/// The text of a Cell from its paragraphs (ODF 1.4 Part 3 §6.1; spec §9.3,
/// Q5), accounted in the budget.
#[derive(Default)]
struct CellText {
    text: RunText,
    /// The `text:p` of the Cell read so far.
    paragraphs: usize,
    /// The paragraph open now.
    paragraph: Option<Paragraph>,
    /// The `text:span` with a known style open now, by depth, each with the
    /// style of the text in it.
    spans: Vec<(usize, Arc<TextStyle>)>,
    spans_charge: Charge,
    /// The styles made for the spans inside others.
    styles_charge: Charge,
}

/// A text and the styles of its runs, accounted in the budget.
#[derive(Default)]
struct RunText {
    text: String,
    charge: Charge,
    /// The runs of the whole text; none while no text has a style.
    runs: Vec<Run>,
    runs_charge: Charge,
}

/// A run of the text of a Cell (ODF 1.4 Part 3 §6.1.7 text:span).
struct Run {
    /// Where it ends in the text, in bytes.
    end: usize,
    /// Its style; none for the Font of the Cell.
    style: Option<Arc<TextStyle>>,
}

impl RunText {
    /// Appends `piece` with `style`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    fn push(
        &mut self,
        piece: &str,
        style: Option<&Arc<TextStyle>>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let start = self.text.len();
        self.charge.push_str(&mut self.text, piece, budget)?;
        if self.runs.is_empty() {
            if style.is_none() {
                return Ok(());
            }
            let before = Run {
                end: start,
                style: None,
            };
            self.runs_charge.push(&mut self.runs, before, budget)?;
        }
        let end = self.text.len();
        match self.runs.last_mut() {
            Some(last) if last.style.as_ref().map(Arc::as_ptr) == style.map(Arc::as_ptr) => {
                last.end = end;
                Ok(())
            }
            _ => {
                let style = style.cloned();
                self.runs_charge
                    .push(&mut self.runs, Run { end, style }, budget)
            }
        }
    }
}

/// The bytes of each of `runs`, those of a whole text, and what differs from
/// `cell`, the whole Font of the Cell; the ones next to each other that say
/// the same are one (spec §5.1, §9.3).
fn own_runs<'r>(
    runs: &'r [Run],
    cell: &'r Font,
) -> impl Iterator<Item = (usize, Option<Font>)> + Clone + 'r {
    let mut start = 0;
    let runs = runs.iter().map(move |run| {
        let len = run.end - start;
        start = run.end;
        let style = run.style.as_ref();
        (len, style.and_then(|style| style.whole(cell).of_run(cell)))
    });
    let mut runs = runs.filter(|&(len, _)| len > 0).peekable();
    std::iter::from_fn(move || {
        let (mut len, font) = runs.next()?;
        while let Some((more, _)) = runs.next_if(|(_, next)| *next == font) {
            len += more;
        }
        Some((len, font))
    })
}

/// A `text:p` being read, with its white space collapsed as in ODF 1.4 Part
/// 3 §6.1.2.
struct Paragraph {
    depth: usize,
    /// Nothing is in the paragraph yet: white space here goes.
    at_start: bool,
    /// White space waits for what comes next: none at the end.
    space: bool,
    /// The style of its first character.
    space_style: Option<Arc<TextStyle>>,
    /// Inside an element whose text goes, at this depth.
    skip: Option<usize>,
}

/// Spaces for `text:s`, given a slice at a time.
const SPACES: &str = "                                                                ";

impl CellText {
    /// Starts the text of a new Cell, keeping the capacity.
    fn clear(&mut self, budget: &mut MemoryBudget) {
        self.text.text.clear();
        self.text.runs.clear();
        self.paragraphs = 0;
        self.paragraph = None;
        self.spans.clear();
        self.styles_charge.clear(budget);
    }

    /// Reads `element`, which opens at `depth` inside the Cell opened at
    /// `cell_depth`; `styles` has the styles of its runs.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a `text:c` that is not a non-negative
    /// integer, [`ErrorKind::MemoryBudgetExceeded`] if the text does not
    /// fit.
    fn start(
        &mut self,
        element: &Element<'_>,
        (depth, cell_depth): (usize, usize),
        styles: &CellStyles,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some(paragraph) = self.paragraph.as_mut() else {
            // §5.1.3 text:p, the paragraphs of the Cell, joined by LF; a
            // §5.1.2 text:h heading is one too (spec §9.3, user decision in
            // 6.25), and the paragraphs of a §5.3 text:list do not count.
            let paragraph = element.is(TEXT_NS, "p") || element.is(TEXT_NS, "h");
            if depth == cell_depth + 1 && paragraph {
                if self.paragraphs > 0 {
                    // Spec §9.3: with the Font of what comes before it.
                    let last = self.text.runs.last();
                    let style = last.and_then(|run| run.style.clone());
                    self.text.push("\n", style.as_ref(), budget)?;
                }
                self.paragraphs += 1;
                self.paragraph = Some(Paragraph {
                    depth,
                    at_start: true,
                    space: false,
                    space_style: None,
                    skip: None,
                });
            }
            return Ok(());
        };
        if paragraph.skip.is_some() {
            return Ok(());
        }
        // Spec §9.3 (user decision in 6.12): a note, the ruby text and an
        // annotation go with their text; the text of the fields stays.
        if element.is(TEXT_NS, "note")
            || element.is(TEXT_NS, "ruby-text")
            || element.is(OFFICE_NS, "annotation")
        {
            paragraph.skip = Some(depth);
            return Ok(());
        }
        let outer = self.spans.last().map(|(_, style)| style);
        if element.is(TEXT_NS, "span") {
            // Spec §9.3: a style that is not there says nothing.
            let name = element.attribute(Some(TEXT_NS), "style-name")?;
            if let Some(own) = name.and_then(|name| styles.text(&name)) {
                let style = match outer {
                    Some(outer) => {
                        let style = own.inside(outer);
                        self.styles_charge.add(budget, style.bytes())?;
                        Arc::new(style)
                    }
                    None => Arc::clone(own),
                };
                self.spans_charge
                    .push(&mut self.spans, (depth, style), budget)?;
            }
            return Ok(());
        }
        let mut count = 1_u64;
        let piece = if element.is(TEXT_NS, "s") {
            // §6.1.3 text:s, §19.768 text:c.
            if let Some(c) = element.attribute(Some(TEXT_NS), "c")? {
                count = c.trim().parse().map_err(|_| {
                    corrupt(
                        Location::default(),
                        format!("the space count {c:?} cannot be read"),
                    )
                })?;
            }
            " "
        } else if element.is(TEXT_NS, "tab") {
            // §6.1.4 text:tab.
            "\t"
        } else if element.is(TEXT_NS, "line-break") {
            // §6.1.5 text:line-break.
            "\n"
        } else {
            return Ok(());
        };
        if std::mem::take(&mut paragraph.space) {
            let style = paragraph.space_style.as_ref();
            self.text.push(" ", style, budget)?;
        }
        paragraph.at_start = false;
        if piece == " " {
            while count > 0 {
                let take = usize::try_from(count)
                    .unwrap_or(usize::MAX)
                    .min(SPACES.len());
                self.text.push(&SPACES[..take], outer, budget)?;
                count -= take as u64;
            }
            Ok(())
        } else {
            self.text.push(piece, outer, budget)
        }
    }

    /// Reads a piece of character data.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the text does not fit.
    fn characters(&mut self, piece: &str, budget: &mut MemoryBudget) -> Result<()> {
        let Some(paragraph) = self.paragraph.as_mut() else {
            return Ok(());
        };
        if paragraph.skip.is_some() {
            return Ok(());
        }
        // §6.1.2: TAB, CR and LF are a space, and a run of spaces is one.
        let white = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
        let style = self.spans.last().map(|(_, style)| style);
        for (i, part) in piece.split(white).enumerate() {
            if i > 0 && !paragraph.at_start && !paragraph.space {
                paragraph.space = true;
                paragraph.space_style = style.cloned();
            }
            if !part.is_empty() {
                if std::mem::take(&mut paragraph.space) {
                    let style = paragraph.space_style.as_ref();
                    self.text.push(" ", style, budget)?;
                }
                self.text.push(part, style, budget)?;
                paragraph.at_start = false;
            }
        }
        Ok(())
    }

    /// Closes the element open at `depth`.
    fn end(&mut self, depth: usize) {
        if let Some(paragraph) = self.paragraph.as_mut() {
            if paragraph.skip == Some(depth) {
                paragraph.skip = None;
            } else if paragraph.depth == depth {
                // §6.1.2: the spaces at the end of the paragraph go.
                self.paragraph = None;
            }
        }
        self.spans.pop_if(|&mut (open, _)| open == depth);
    }

    fn release(&mut self, budget: &mut MemoryBudget) {
        self.text.charge.clear(budget);
        self.text.runs_charge.clear(budget);
        self.spans_charge.clear(budget);
        self.styles_charge.clear(budget);
        *self = Self::default();
    }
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
        (position, sheet): (usize, &str),
        styles: &CellStyles,
        columns: &ColumnStyles,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let entry = zip
            .entry(CONTENT)?
            .ok_or_else(|| corrupt(Location::in_part(CONTENT), "the part is missing"))?;
        let mut reader = Self {
            xml: XmlReader::new(BufReader::new(entry), CONTENT),
            next: NextRow {
                sheet: sheet.to_owned(),
                index: 0,
            },
            depth: 0,
            done: false,
            copies: 0,
            copy_index: 0,
            text: CellText::default(),
            pending: Vec::new(),
            pending_charge: Charge::default(),
            columns: Vec::new(),
            columns_charge: Charge::default(),
            column_count: 0,
            row_style: None,
            widths: Vec::new(),
            widths_charge: Charge::default(),
            default_width: None,
            first_row: None,
            spans: Vec::new(),
            spans_charge: Charge::default(),
            merges: Vec::new(),
            merges_charge: Charge::default(),
            cell_charge: Charge::default(),
        };
        let read = reader
            .skip_to(position, budget)
            .and_then(|()| reader.read_columns(styles, columns, budget));
        if let Err(error) = read {
            reader.release(budget);
            return Err(error);
        }
        Ok(reader)
    }

    /// Reads the `table:table-column` of the table up to its first row
    /// (ODF 1.4 Part 3 §9.1.6), with their widths and default cell styles:
    /// in ods the columns come before the rows (spec §5.4, §9.3).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a broken part, a repetition that is not a
    /// positive integer or a width that cannot be read;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the columns do not fit;
    /// [`ErrorKind::Io`] if reading fails.
    fn read_columns(
        &mut self,
        styles: &CellStyles,
        columns: &ColumnStyles,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        loop {
            match self.xml.next(budget)? {
                XmlEvent::Start(element) => {
                    self.depth += 1;
                    let at = || self.next.at(None);
                    if element.is(TABLE_NS, "table-row") {
                        self.first_row = Some(row_start(&element, styles, at));
                        return Ok(());
                    }
                    if element.is(TABLE_NS, "table-column") {
                        let name = "number-columns-repeated";
                        let repeat = element.attribute(Some(TABLE_NS), name)?;
                        let repeat = repeated(repeat, name, at)?;
                        let style = default_style(&element, styles)?;
                        let width = column_width(&element, columns, at())?;
                        // Spec §9.3 (user decision, #827 11.3d), as Excel:
                        // the last element, if it ends with the grid and
                        // covers more than half of it.
                        let grid = u64::from(MAX_COLUMN) + 1;
                        self.default_width = width.filter(|_| {
                            repeat > grid / 2 && self.column_count.checked_add(repeat) == Some(grid)
                        });
                        self.add_width(width, repeat, budget)?;
                        self.add_column(repeat, style, budget)?;
                    }
                }
                XmlEvent::End => {
                    let depth = self.depth;
                    self.depth = depth.saturating_sub(1);
                    if depth == TABLE_DEPTH {
                        self.done = true;
                        return Ok(());
                    }
                }
                XmlEvent::Eof => {
                    self.done = true;
                    return Ok(());
                }
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    }

    /// Adds the width `pixels` of the `repeat` columns of the next
    /// `table:table-column`, up to the end of the grid (spec §9.3, Q11).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the width does not fit.
    fn add_width(
        &mut self,
        pixels: Option<u16>,
        repeat: u64,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let first = self.column_count;
        let (Some(pixels), Ok(first)) = (pixels, u16::try_from(first)) else {
            return Ok(());
        };
        if first > MAX_COLUMN {
            return Ok(());
        }
        let last = u64::from(first)
            .saturating_add(repeat - 1)
            .min(u64::from(MAX_COLUMN));
        let range = WidthRange {
            first,
            last: u16::try_from(last).unwrap_or(u16::MAX),
            pixels,
        };
        self.widths_charge.push(&mut self.widths, range, budget)
    }

    /// The merged ranges of the table, once all its rows are read.
    pub(super) fn merges(&self) -> Option<&[CellRange]> {
        self.done.then_some(&self.merges[..])
    }

    /// The allocated bytes of `widths`, `columns`, `spans`, `pending` and
    /// `merges`.
    #[cfg(test)]
    pub(super) fn capacities(&self) -> [usize; 5] {
        [
            self.widths.capacity() * size_of::<WidthRange>(),
            self.columns.capacity() * size_of::<ColumnStyle>(),
            self.spans.capacity() * size_of::<Span>(),
            self.pending.capacity() * size_of::<Pending>(),
            self.merges.capacity() * size_of::<CellRange>(),
        ]
    }

    /// The column widths read by `open` in pixels, and the default one.
    pub(super) fn width_pixels(&self) -> (&[WidthRange], Option<u16>) {
        (&self.widths, self.default_width)
    }

    /// The column widths read by `open`, with the digits of the Normal font.
    pub(super) fn widths(&self, digit: DigitWidth) -> ColumnWidths {
        ColumnWidths::from_pixels(self.widths.clone(), self.default_width, digit)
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
                XmlEvent::Eof => {
                    return Err(corrupt(
                        Location::in_part(CONTENT),
                        "the table of the Sheet is missing",
                    ));
                }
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
        // Spec §9.0: a repeated row with present Cells is expanded.
        while self.copies > 0 {
            self.copies -= 1;
            self.copy_index += 1;
            row.move_to(self.row_index(self.copy_index)?);
            // A copy inside an array Formula may have no present Cell.
            if !row.is_empty() {
                return Ok(true);
            }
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
        // The first row, whose element `open` read.
        if let Some(start) = self.first_row.take() {
            (row_depth, rows_repeat) = (Some(self.depth), self.begin_row(&start?, row));
        }
        loop {
            match self.xml.next(budget)? {
                XmlEvent::Start(element) => {
                    self.depth += 1;
                    if let Some(cell) = cell.as_ref() {
                        self.text
                            .start(&element, (self.depth, cell.depth), styles, budget)
                            .map_err(|error| {
                                error.with_location(self.next.at(Some(cell.run.column)))
                            })?;
                    } else if let Some(depth) = row_depth {
                        // §9.1.4 table:table-cell; spec §9.3: §9.1.5
                        // table:covered-table-cell reads the same.
                        if self.depth == depth + 1
                            && (element.is(TABLE_NS, "table-cell")
                                || element.is(TABLE_NS, "covered-table-cell"))
                        {
                            self.text.clear(budget);
                            self.cell_charge.clear(budget);
                            let place = (self.depth, column, &self.next);
                            let charge = &mut self.cell_charge;
                            let opened = open_cell(&element, place, styles, charge, budget)?;
                            if !opened.needs_text() {
                                self.xml.skip_plain_children()?;
                            }
                            cell = Some(opened);
                        }
                    } else if element.is(TABLE_NS, "table-column") {
                        // Spec §5.4: the columns come before the rows.
                        return Err(corrupt(
                            self.next.at(None),
                            "a table-column comes after the rows",
                        ));
                    } else if element.is(TABLE_NS, "table-row") {
                        let start = row_start(&element, styles, || self.next.at(None))?;
                        (row_depth, rows_repeat) = (Some(self.depth), self.begin_row(&start, row));
                    }
                }
                XmlEvent::Text(text) => {
                    if let Some(cell) = cell.as_ref() {
                        self.text.characters(&text, budget).map_err(|error| {
                            error.with_location(self.next.at(Some(cell.run.column)))
                        })?;
                    }
                }
                XmlEvent::End => {
                    let depth = self.depth;
                    self.depth = depth.saturating_sub(1);
                    if let Some(state) = cell.as_ref() {
                        self.text.end(depth);
                        if state.depth == depth
                            && let Some(state) = cell.take()
                        {
                            self.finish_cell(&state, styles, row, budget)?;
                            self.cell_charge.clear(budget);
                            column = state.run.end();
                        }
                    } else if row_depth == Some(depth) {
                        self.drop_pending();
                        let index = self.next.index;
                        self.add_merges(index, rows_repeat, budget)?;
                        self.next.index = index.saturating_add(rows_repeat);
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
        // Spec §9.3 (Q10): the span counts even if the Cell is not present.
        if let Some((columns, rows)) = state.span {
            let span = Span {
                run: state.run,
                columns,
                rows,
            };
            self.spans_charge.push(&mut self.spans, span, budget)?;
        }
        let text = std::mem::take(&mut self.text);
        let finished = self.place_cell(state, &text.text, styles, row, budget);
        self.text = text;
        finished
    }

    fn place_cell(
        &mut self,
        state: &CellState,
        text: &RunText,
        styles: &CellStyles,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let value = cell_value(state, &text.text)
            .map_err(|error| error.with_location(self.next.at(Some(state.run.column))))?;
        // Spec §9.3: as Excel and LibreOffice, no runs with an
        // `office:string-value`, even of the same text; a Cached Result has
        // none (§5.1).
        let rich =
            matches!(value, Value::String(_)) && state.string.is_none() && state.formula.is_none();
        let content = Content {
            value: &value,
            runs: if rich { &text.runs } else { &[] },
            formula: state
                .formula
                .as_ref()
                .filter(|formula| {
                    !matches!((formula, &value), (CellFormula::Open(text), Value::Error(error))
                    if is_constant(text, error.code()))
                })
                .map(|formula| match formula {
                    CellFormula::Open(text) => FormulaSource::Ods(text),
                    CellFormula::Other => FormulaSource::Opaque,
                }),
            repeated: state.run.repeat > 1,
            matrix: state.matrix,
        };
        // Spec §9.3 (user decision in 6.11): the style of the Cell, else the
        // default cell style of its row, else of its column.
        if let Some(style) = state.style.or(self.row_style) {
            let first = state.run.column;
            return self.place_copies(first, state.run, style, &content, styles, row, budget);
        }
        let end = state.run.end();
        let mut column = state.run.column;
        let mut next = self.columns.partition_point(|range| range.end <= column);
        while column < end {
            let (until, style) = match self.columns.get(next).copied() {
                Some(range) if range.first <= column => {
                    next += 1;
                    (range.end.min(end), range.style)
                }
                Some(range) => (range.first.min(end), StyleId::DEFAULT),
                None => (end, StyleId::DEFAULT),
            };
            let run = ColumnRun {
                column,
                repeat: until - column,
            };
            self.place_copies(state.run.column, run, style, &content, styles, row, budget)?;
            column = until;
        }
        Ok(())
    }

    /// Places `run`, columns of the Cell whose element starts at the column
    /// `first`: of a repeated array Formula, a copy inside the range of one
    /// before it gives its Value only (spec §9.3).
    #[expect(
        clippy::too_many_arguments,
        reason = "those of `place_run` and the first column"
    )]
    fn place_copies(
        &mut self,
        first: u64,
        run: ColumnRun,
        style: StyleId,
        content: &Content<'_>,
        styles: &CellStyles,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        // A range that cannot be used covers nothing.
        let matrix = content
            .matrix
            .filter(|_| content.formula.is_some() && content.repeated);
        let width = matrix.and_then(|matrix| {
            let range = matrix_range(self.next.index, u16::try_from(first).ok()?, matrix)?;
            (range.last_row() <= MAX_ROW && range.last_column() <= MAX_COLUMN).then_some(matrix.0)
        });
        let Some(width) = width else {
            return self.place_run(run, style, content, styles, row, budget);
        };
        let covered = Content {
            value: content.value,
            runs: &[],
            formula: None,
            matrix: None,
            repeated: true,
        };
        let mut column = run.column;
        // Each turn places a present Cell or ends, so a huge repetition
        // stops at the end of the grid.
        while column < run.end() {
            let offset = (column - first) % width;
            let (repeat, content) = if offset == 0 {
                (1, content)
            } else {
                ((width - offset).min(run.end() - column), &covered)
            };
            let part = ColumnRun { column, repeat };
            self.place_run(part, style, content, styles, row, budget)?;
            column = part.end();
        }
        Ok(())
    }

    /// Adds `content` with `style` to `row` in the columns of `run`, if it
    /// is present (spec §9.0).
    fn place_run(
        &mut self,
        run: ColumnRun,
        style: StyleId,
        content: &Content<'_>,
        styles: &CellStyles,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let value = content.value;
        let formatted = styles
            .style(style)
            .is_some_and(|found| *found != Style::default());
        // Spec §9.0: a Cell with a Formula is present even when Empty.
        let empty = matches!(value, Value::Empty) && content.formula.is_none();
        if empty && !formatted {
            return Ok(());
        }
        // Spec §9.0 (user decision in 6.12): repeated empty Cells with a
        // Style wait for a present Cell after them in the row; a repeated
        // Cell counts as such in each run of its columns.
        if empty && content.repeated {
            let pending = Pending { run, style };
            return self.pending_charge.push(&mut self.pending, pending, budget);
        }
        let at = &self.next;
        for pending in self.pending.drain(..) {
            let empty = Value::Empty;
            let cell = Content {
                value: &empty,
                runs: &[],
                formula: None,
                repeated: true,
                matrix: None,
            };
            at.push(row, pending.run, &cell, pending.style, styles, budget)?;
        }
        // Spec §9.0: a repeated Cell with a Value is expanded.
        if let Some(value) = retyped(value, styles.style(style)) {
            let content = Content {
                value: &value,
                ..*content
            };
            return at.push(row, run, &content, style, styles, budget);
        }
        at.push(row, run, content, style, styles, budget)
    }

    /// Adds the `repeat` columns of a `table:table-column` with the default
    /// cell style `style` (ODF 1.4 Part 3 §9.1.6, §19.619).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the columns do not fit.
    fn add_column(
        &mut self,
        repeat: u64,
        style: Option<StyleId>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let first = self.column_count;
        self.column_count = first.saturating_add(repeat);
        // Past the grid no Cell is read (spec §9.0).
        if let Some(style) = style.filter(|_| first <= u64::from(MAX_COLUMN)) {
            let column = ColumnStyle {
                first,
                end: self.column_count,
                style,
            };
            self.columns_charge
                .push(&mut self.columns, column, budget)?;
        }
        Ok(())
    }

    /// Adds the merged ranges of the spans of the row at `first_row`, which
    /// repeats `rows_repeat` times: one per repetition of the row and of
    /// the Cell (spec §9.3, Q10, user decision in 6.14).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a range past the grid,
    /// [`ErrorKind::MemoryBudgetExceeded`] if the ranges do not fit.
    fn add_merges(
        &mut self,
        first_row: u64,
        rows_repeat: u64,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        // Without spans the repetitions add nothing: a huge repetition
        // costs nothing (spec §9.0).
        if self.spans.is_empty() {
            return Ok(());
        }
        // The capacity of `spans` stays, and with it its charge.
        let spans = std::mem::take(&mut self.spans);
        // Each repetition adds a range or stops past the grid, so the
        // loops end within the grid or the budget.
        for row in (0..rows_repeat).map(|copy| first_row.saturating_add(copy)) {
            for span in &spans {
                for column in span.run.columns() {
                    let last_row = row.saturating_add(span.rows - 1);
                    let last_column = column.saturating_add(span.columns - 1);
                    let range = u32::try_from(row)
                        .ok()
                        .zip(u32::try_from(last_row).ok().filter(|&last| last <= MAX_ROW))
                        .zip(u16::try_from(column).ok())
                        .zip(
                            u16::try_from(last_column)
                                .ok()
                                .filter(|&last| last <= MAX_COLUMN),
                        )
                        .and_then(|(((first_row, last_row), first), last)| {
                            CellRange::new(first_row, first, last_row, last)
                        })
                        .ok_or_else(|| {
                            corrupt(
                                place(&self.next.sheet, row, Some(column)),
                                "a merged range is past the grid",
                            )
                        })?;
                    self.merges_charge.push(&mut self.merges, range, budget)?;
                }
            }
        }
        self.spans = spans;
        self.spans.clear();
        Ok(())
    }

    /// Starts the row `start` in `row`; how many rows it fills.
    fn begin_row(&mut self, start: &RowStart, row: &mut RowBuffer) -> u64 {
        self.row_style = start.style;
        row.start(u32::try_from(self.next.index).unwrap_or(u32::MAX));
        start.repeat
    }

    /// Drops the repeated empty Cells at the end of the row (spec §9.0).
    /// Their capacity stays, and with it its charge.
    fn drop_pending(&mut self) {
        self.pending.clear();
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
            .ok_or_else(|| corrupt(place(&self.next.sheet, index, None), PAST_THE_GRID))
    }

    /// Gives back what the reader holds in the budget.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.xml.release(budget);
        self.text.release(budget);
        self.pending_charge.clear(budget);
        self.pending = Vec::new();
        self.columns_charge.clear(budget);
        self.columns = Vec::new();
        self.widths_charge.clear(budget);
        self.widths = Vec::new();
        self.spans_charge.clear(budget);
        self.spans = Vec::new();
        self.merges_charge.clear(budget);
        self.merges = Vec::new();
        self.cell_charge.clear(budget);
    }
}

/// The Value and the Formula of a Cell, and whether its element repeats
/// it.
struct Content<'v> {
    value: &'v Value<'v>,
    /// The runs of its text; none for a plain one.
    runs: &'v [Run],
    formula: Option<FormulaSource<'v>>,
    repeated: bool,
    /// The columns and rows of its array Formula (ODF 1.4 Part 3 §19.683,
    /// §19.684).
    matrix: Option<(u64, u64)>,
}

/// The range of the array Formula of `columns` and `rows` from the Cell at
/// `row`, `column`; none past what a [`CellRange`] holds.
fn matrix_range(row: u64, column: u16, (columns, rows): (u64, u64)) -> Option<CellRange> {
    let last_row = row.checked_add(rows.checked_sub(1)?)?;
    let last_column = u64::from(column).checked_add(columns.checked_sub(1)?)?;
    CellRange::new(
        u32::try_from(row).ok()?,
        column,
        u32::try_from(last_row).ok()?,
        u16::try_from(last_column).ok()?,
    )
}

/// The columns and rows of the array Formula of `element`, 1 for the one it
/// does not say; none without either, or if one is not a positive integer.
fn matrix(element: &Element<'_>) -> Result<Option<(u64, u64)>> {
    let span = |name: &str| -> Result<Option<Option<u64>>> {
        let text = element.attribute(Some(TABLE_NS), name)?;
        Ok(text.map(|text| text.trim().parse().ok().filter(|&count| count > 0)))
    };
    let columns = span("number-matrix-columns-spanned")?;
    let rows = span("number-matrix-rows-spanned")?;
    Ok(match (columns, rows) {
        (None, None) => None,
        (columns, rows) => columns.unwrap_or(Some(1)).zip(rows.unwrap_or(Some(1))),
    })
}

/// The columns from `first` to before `end` with a default cell style.
#[derive(Clone, Copy)]
struct ColumnStyle {
    first: u64,
    end: u64,
    style: StyleId,
}

/// Whether the OpenFormula `formula` is only the constant of the Error Value
/// `code` (spec §9.3, user decision in #792 10.2f).
pub(super) fn is_constant(formula: &str, code: &str) -> bool {
    // ODF 1.4 Part 4 §5.2: a second `=` forces the recalculation.
    let body = formula.strip_prefix('=').unwrap_or(formula);
    let body = body.strip_prefix('=').unwrap_or(body);
    // Excel saves a `#REF!` constant as the reference `[.#REF!]`.
    body == code || (code == "#REF!" && body == "[.#REF!]")
}

/// The Value of the Cell `state` with the text `text` (ODF 1.4 Part 3
/// §19.389 office:value-type; spec §9.3, Q5, Q8).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a value that cannot be read.
fn cell_value<'a>(state: &'a CellState, text: &'a str) -> Result<Value<'a>> {
    // The caller adds where the Cell is.
    let broken = |why: String| corrupt(Location::default(), why);
    // Spec §9.3 (Q23): the code comes from office:string-value, otherwise
    // from the text; an empty string-value, as LibreOffice writes it, is
    // none (my choice in 6.12).
    if state.kind.as_deref() == Some("error") || state.calc_error {
        let code = state.string.as_deref().filter(|code| !code.is_empty());
        return Ok(Value::Error(error_value(code.unwrap_or(text))));
    }
    Ok(match state.kind.as_deref() {
        Some("float" | "percentage" | "currency") => {
            // §19.388 office:value.
            let text = state.value.as_deref().unwrap_or_default();
            let number = text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .ok_or_else(|| broken(format!("the number {text:?} cannot be read")))?;
            Value::Number(number)
        }
        // §19.371 office:boolean-value.
        Some("boolean") => {
            let text = state.boolean.as_deref();
            Value::Bool(text.and_then(xsd_boolean).ok_or_else(|| {
                broken(format!(
                    "the boolean {:?} cannot be read",
                    text.map(str::trim)
                ))
            })?)
        }
        // §19.374 office:date-value.
        Some("date") => {
            // Spec §9.3 (user decision in 6.25): without the white space
            // around, which XML Schema collapses, like the other values.
            let text = state.date.as_deref().unwrap_or_default();
            date_value(text.trim())
                .ok_or_else(|| broken(format!("the date {text:?} cannot be read")))?
        }
        // §19.386 office:time-value.
        Some("time") => {
            let text = state.time.as_deref().unwrap_or_default();
            let duration = iso8601::duration(text.trim())
                .ok_or_else(|| broken(format!("the duration {text:?} cannot be read")))?;
            Value::Duration(duration)
        }
        // §19.383 office:string-value, otherwise the paragraphs.
        Some("string") => Value::String(state.string.as_deref().unwrap_or(text)),
        None if text.is_empty() => Value::Empty,
        None => Value::String(text),
        // Table 14: a void Cell has no value (spec §9.3, user decision in
        // 6.12); another type is outside the table.
        Some("void") => Value::Empty,
        Some(other) => return Err(broken(format!("the value type {other:?} is unknown"))),
    })
}

/// The Value that the Number Format of `style` makes of `value`, if another,
/// as Excel writes them (spec §9.3): a Date for a `DateTime` at midnight with
/// the format of a date without time, since each Date has `T00:00:00` (user
/// decision in 6.15); a Duration for a negative Number, in days, with the
/// format of a time (user decision in #792 10.2c).
fn retyped(value: &Value<'_>, style: Option<&Style>) -> Option<Value<'static>> {
    let is_kind = |kind| {
        let format = style.and_then(|style| style.number_format.as_deref());
        format.and_then(number_format::date_kind) == Some(kind)
    };
    match *value {
        Value::DateTime(at)
            if (at.hour(), at.minute(), at.second(), at.microsecond()) == (0, 0, 0, 0)
                && is_kind(DateKind::Date) =>
        {
            Some(Value::Date(at.date()))
        }
        // The Date System does not matter for a Duration (spec §5.1).
        Value::Number(days) if days < 0.0 && is_kind(DateKind::Duration) => {
            Some(serial_value(days, DateKind::Duration, DateSystem::Base1900))
        }
        _ => None,
    }
}

/// The Value of an `office:date-value`: a Date, or a `DateTime` with the
/// time (spec §9.3, Q8).
fn date_value(text: &str) -> Option<Value<'static>> {
    match text.split_once('T') {
        None => iso8601::date(text, false).map(Value::Date),
        Some((date, time)) => {
            let date = iso8601::date(date, false)?;
            // Spec §9.3: a `Z` after the time goes, like `t="d"` of xlsx.
            let (hour, minute, second, micros) =
                iso8601::time(time.strip_suffix('Z').unwrap_or(time))?;
            DateTime::new(date, hour, minute, second, micros).map(Value::DateTime)
        }
    }
}

/// Repeated empty Cells with a Style, waiting for a present Cell after them
/// in the row (spec §9.0).
struct Pending {
    run: ColumnRun,
    style: StyleId,
}

/// The Sheet and the index of its next row, past the grid too: where the
/// Cells of the row being read are expanded.
struct NextRow {
    sheet: String,
    index: u64,
}

impl NextRow {
    /// Where the row is, or its Cell at `column`.
    fn at(&self, column: Option<u64>) -> Location {
        place(&self.sheet, self.index, column)
    }

    /// Pushes `content` with `style` to `row` in the columns of `run` (spec
    /// §9.0).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a row or a column past the grid,
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit.
    fn push(
        &self,
        row: &mut RowBuffer,
        run: ColumnRun,
        content: &Content<'_>,
        style: StyleId,
        styles: &CellStyles,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if self.index > u64::from(MAX_ROW) {
            return Err(corrupt(self.at(Some(run.column)), PAST_THE_GRID));
        }
        let font = (!content.runs.is_empty())
            .then(|| Font::of_cell(styles.style(style).map(|style| &style.font), &styles.font));
        for column in run.columns() {
            let index = u16::try_from(column)
                .ok()
                .filter(|_| column <= u64::from(MAX_COLUMN))
                .ok_or_else(|| corrupt(self.at(Some(column)), PAST_THE_GRID))?;
            row.push(index, content.value.clone(), style, content.formula, budget)
                .and_then(|()| match &font {
                    Some(font) => row.push_own_runs(own_runs(content.runs, font), budget),
                    None => Ok(()),
                })
                .map_err(|error| error.with_location(self.at(Some(column))))?;
            let range = content
                .matrix
                .filter(|_| content.formula.is_some())
                .and_then(|matrix| matrix_range(self.index, index, matrix));
            if let Some(range) = range {
                row.set_array(ArrayKind::Classic, range, budget)
                    .map_err(|error| error.with_location(self.at(Some(column))))?;
            }
        }
        Ok(())
    }
}

/// Where the row `row`, or its Cell at `column`, of the Sheet `sheet` is;
/// an index past the grid is left out.
pub(super) fn place(sheet: &str, row: u64, column: Option<u64>) -> Location {
    let mut at = Location::default().with_sheet(sheet).with_part(CONTENT);
    if let Ok(row) = u32::try_from(row) {
        at = at.with_row(row);
    }
    match column.and_then(|column| u16::try_from(column).ok()) {
        Some(column) => at.with_column(column),
        None => at,
    }
}

/// The repetition `text` of the attribute `name` (ODF 1.4 Part 3 §19.679,
/// §19.681), 1 without it.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] at `at` if it is not a positive integer (§18.2;
/// spec §9.0, user decision in 6.12). A Location is a String to copy: `at`
/// makes it only then.
pub(super) fn repeated(
    text: Option<Cow<'_, str>>,
    name: &str,
    at: impl FnOnce() -> Location,
) -> Result<u64> {
    let Some(text) = text else {
        return Ok(1);
    };
    text.trim()
        .parse::<u64>()
        .ok()
        .filter(|&count| count > 0)
        .ok_or_else(|| corrupt(at(), format!("{name} {text:?} is not a positive integer")))
}

/// The attributes of the `table:table-row` `element`, at `at`.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for attributes that are not well formed or a
/// repetition that is not a positive integer.
pub(super) fn row_start(
    element: &Element<'_>,
    styles: &CellStyles,
    at: impl FnOnce() -> Location,
) -> Result<RowStart> {
    let [style, repeat] = element.attributes([
        (Some(TABLE_NS), "default-cell-style-name"),
        (Some(TABLE_NS), "number-rows-repeated"),
    ])?;
    let style = element.value(style.as_ref())?.map(|name| styles.id(&name));
    let repeat = element.value(repeat.as_ref())?;
    let repeat = repeated(repeat, "number-rows-repeated", at)?;
    Ok(RowStart { style, repeat })
}

/// The width in pixels of the `table:table-column` `element` (spec §9.3,
/// Q11): 0 for §19.754 `table:visibility` `collapse` or `filter`, else the
/// width of its style, if it has one.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for attributes that are not well formed or a
/// width that cannot be read (user decision in 6.14).
fn column_width(
    element: &Element<'_>,
    columns: &ColumnStyles,
    at: Location,
) -> Result<Option<u16>> {
    let visibility = element.attribute(Some(TABLE_NS), "visibility")?;
    if matches!(visibility.as_deref(), Some("collapse" | "filter")) {
        return Ok(Some(0));
    }
    let style = element.attribute(Some(TABLE_NS), "style-name")?;
    match style.and_then(|name| columns.width(&name).cloned()) {
        Some(Width::Pixels(pixels)) => Ok(Some(pixels)),
        Some(Width::Unreadable(text)) => Err(corrupt(
            at,
            format!("the column width {text:?} cannot be read"),
        )),
        None => Ok(None),
    }
}

/// The style that the `table:default-cell-style-name` of `element` names
/// (ODF 1.4 Part 3 §19.619).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for an attribute that cannot be read.
pub(super) fn default_style(element: &Element<'_>, styles: &CellStyles) -> Result<Option<StyleId>> {
    let name = element.attribute(Some(TABLE_NS), "default-cell-style-name")?;
    Ok(name.map(|name| styles.id(&name)))
}

/// The Cell that `element`, a `table:table-cell` or a
/// `table:covered-table-cell`, opens: its depth, its column and its row. The
/// attributes it copies are added to `charge`.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for attributes that are not well formed, or a
/// repetition or a span that is not a positive integer;
/// [`ErrorKind::MemoryBudgetExceeded`] if the copies do not fit.
fn open_cell(
    element: &Element<'_>,
    (depth, column, row): (usize, u64, &NextRow),
    styles: &CellStyles,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<CellState> {
    let at = || row.at(Some(column));
    let mut copy = |text: &str| -> Result<String> {
        charge
            .add(budget, text.len())
            .map_err(|error| error.with_location(at()))?;
        Ok(text.to_owned())
    };
    let [
        repeat,
        columns,
        rows,
        style,
        kind,
        value,
        boolean,
        string,
        date,
        time,
        formula,
        calc_kind,
    ] = element.attributes([
        (Some(TABLE_NS), "number-columns-repeated"),
        (Some(TABLE_NS), "number-columns-spanned"),
        (Some(TABLE_NS), "number-rows-spanned"),
        (Some(TABLE_NS), "style-name"),
        (Some(OFFICE_NS), "value-type"),
        (Some(OFFICE_NS), "value"),
        (Some(OFFICE_NS), "boolean-value"),
        (Some(OFFICE_NS), "string-value"),
        (Some(OFFICE_NS), "date-value"),
        (Some(OFFICE_NS), "time-value"),
        (Some(TABLE_NS), "formula"),
        (Some(CALCEXT_NS), "value-type"),
    ])?;
    let mut owned = |attribute: Option<Attribute<'_>>| -> Result<Option<String>> {
        element
            .value(attribute.as_ref())?
            .map(|text| copy(&text))
            .transpose()
    };
    let repeat = element.value(repeat.as_ref())?;
    let repeat = repeated(repeat, "number-columns-repeated", at)?;
    // The columns and rows spanned (ODF 1.4 Part 3 §19.680, §19.682), none
    // for one Cell. Spec §9.3 (Q10): a covered Cell spans nothing.
    let span = if element.is(TABLE_NS, "table-cell") {
        let columns = element.value(columns.as_ref())?;
        let columns = repeated(columns, "number-columns-spanned", at)?;
        let rows = element.value(rows.as_ref())?;
        let rows = repeated(rows, "number-rows-spanned", at)?;
        (columns > 1 || rows > 1).then_some((columns, rows))
    } else {
        None
    };
    // §19.730 table:style-name.
    let style = element.value(style.as_ref())?.map(|name| styles.id(&name));
    let value = owned(value)?;
    let boolean = owned(boolean)?;
    let string = owned(string)?;
    let date = owned(date)?;
    let time = owned(time)?;
    // Almost every Cell has one: only an unknown type is copied.
    let kind = match element.value(kind.as_ref())? {
        Some(kind) => Some(match VALUE_TYPES.iter().find(|&&known| known == kind) {
            Some(&known) => Cow::Borrowed(known),
            None => Cow::Owned(copy(&kind)?),
        }),
        None => None,
    };
    let formula = match element.value(formula.as_ref())? {
        Some(formula) => Some(match open_formula(element, &formula) {
            Some(text) => CellFormula::Open(copy(text)?),
            None => CellFormula::Other,
        }),
        None => None,
    };
    // Only a Formula has an array: each search costs every Cell of a large
    // Sheet.
    let matrix = match formula {
        Some(_) => matrix(element)?,
        None => None,
    };
    Ok(CellState {
        depth,
        run: ColumnRun { column, repeat },
        span,
        kind,
        value,
        boolean,
        string,
        date,
        time,
        // The calcext:value-type of LibreOffice, outside ODF (spec §9.3,
        // Q8).
        calc_error: element
            .value(calc_kind.as_ref())?
            .is_some_and(|kind| kind == "error"),
        style,
        formula,
        matrix,
    })
}

/// The OpenFormula of `text`, the `table:formula` of `element`, after its
/// prefix; `None` in another syntax (ODF 1.4 Part 3 §19.646: the namespace
/// bound to the prefix says the syntax, OpenFormula without a prefix).
/// Spec §9.3 (user decisions in 6.13): the prefix is resolved by URI, and
/// one that is not declared is another syntax, as `msoxl:` is. The same
/// for the `style:condition` of a `style:map` (§5.3.1).
pub(crate) fn open_formula<'t>(element: &Element<'_>, text: &'t str) -> Option<&'t str> {
    // A prefix is an NCName (Namespaces in XML §3) before a `:`.
    let name_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    let starts_name = text
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_');
    match text.find(|c: char| !name_char(c)) {
        Some(at) if starts_name && text[at..].starts_with(':') => {
            element.prefix_is(text, OF_NS).then(|| &text[at + 1..])
        }
        _ => Some(text),
    }
}
