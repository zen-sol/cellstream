//! The rows of Streaming Read: the buffer a reader fills and reuses, the
//! borrowed row it lends, and the owned copy (spec §6).

use std::borrow::Cow;
use std::ops::Range;

use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::rich_text::unpack_runs;
use crate::style::Owner;
use crate::{
    ArrayKind, CellRange, Date, DateTime, Duration, Error, ErrorKind, ErrorValue, Font, Location,
    Result, RichText, StyleId, TextRun, Value,
};

/// A Value kept in the row buffer: text lives in the buffer's string.
#[derive(Debug, Clone, PartialEq)]
enum Stored {
    Empty,
    String(Range<usize>),
    Number(f64),
    Bool(bool),
    /// A known Error Value; an `Other` keeps its text in the buffer.
    Error(ErrorValue),
    ErrorOther(Range<usize>),
    Date(Date),
    DateTime(DateTime),
    Duration(Duration),
}

/// One present Cell of the row buffer.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    column: u16,
    value: Stored,
    style: StyleId,
    formula: Option<Raw>,
}

/// A run of the Rich Text of a Cell of the row buffer.
#[derive(Debug, Clone, PartialEq)]
struct Run {
    column: u16,
    /// The bytes of the text of the Cell it takes, after the runs before it.
    len: usize,
    /// The Font, but for its name, which lives in the buffer's string.
    font: Option<(Font, Option<Range<usize>>)>,
}

/// A Formula as its file holds it, kept in the row buffer until asked.
#[derive(Debug, Clone, PartialEq)]
enum Raw {
    /// The text of an xlsx `<f>` in the buffer's string, and how far its
    /// references move.
    Xlsx(Range<usize>, Shift),
    /// The two parts of a Formula kept as bytes, in the buffer's bytes.
    Bytes(Range<usize>, Range<usize>),
    /// The OpenFormula text of an ods `table:formula` in the buffer's
    /// string, without its namespace prefix.
    Ods(Range<usize>),
    /// A Formula in a syntax the Reader does not translate.
    Opaque,
}

/// A Formula given to [`RowBuffer::push`], as its file holds it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FormulaSource<'s> {
    /// The text of an xlsx `<f>` and how far its references move.
    Xlsx(&'s str, Shift),
    /// A Formula kept as bytes, in two parts, which the [`Translate`] the
    /// row is lent with reads (the xls Ptg tokens).
    Bytes(&'s [u8], &'s [u8]),
    /// The OpenFormula text of an ods `table:formula`, without its
    /// namespace prefix (ODF 1.4 Part 3 §19.646).
    Ods(&'s str),
    /// A Formula in a syntax the Reader does not translate: `has_formula`
    /// without a text (spec §5.2).
    Opaque,
}

/// What turns a [`FormulaSource::Bytes`] into text when asked: the reader
/// that kept it lends the row with one (spec §5.2).
pub(crate) trait Translate: std::fmt::Debug + Sync {
    /// The Formula of the two parts `bytes` and `extra`, in the Cell at
    /// `row` and `column` (0-based), in Canonical Formula Syntax, with its
    /// `=`; `None` if it cannot be translated.
    fn formula(&self, bytes: &[u8], extra: &[u8], row: u32, column: u16) -> Option<String>;
}

/// How far the Cell of a shared Formula is from its master, by which its
/// relative references move (spec §5.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Shift {
    pub(crate) rows: i32,
    pub(crate) columns: i32,
}

/// The buffer of the current row, reused from row to row: the Cells and
/// one string with all their text. Its capacity counts in the Memory Budget
/// and never spills (spec §10.1).
#[derive(Debug, Default)]
pub(crate) struct RowBuffer {
    /// The identity of the Reader in the `StyleId`s it gives, a new one for
    /// each buffer.
    owner: Owner,
    index: u32,
    /// How many rows below the one pushed the row is now.
    moved: u32,
    cells: Vec<Entry>,
    text: String,
    /// The Formulas kept as bytes.
    bytes: Vec<u8>,
    /// The array Formulas, by column: apart from `cells`, since few rows
    /// have one.
    arrays: Vec<(u16, ArrayKind, CellRange)>,
    /// The runs of the Rich Texts, by column: apart as `arrays`.
    runs: Vec<Run>,
    /// The capacity of `text`, `cells`, `bytes`, `arrays` and `runs` in the
    /// budget, which goes with the Reader.
    charges: [Charge; 5],
}

impl RowBuffer {
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if the Reader of this buffer did not give `id`.
    pub(crate) fn check_owner(&self, id: StyleId) -> Result<()> {
        if id.is_of(self.owner) {
            Ok(())
        } else {
            Err(Error::style_of_another_reader())
        }
    }

    /// `id` as the Reader of this buffer gives it, for the tests of the File
    /// Formats.
    #[cfg(test)]
    pub(crate) fn give(&self, id: StyleId) -> StyleId {
        id.owned_by(self.owner)
    }

    /// Gives its bytes back to `budget`, for a buffer that no Reader has.
    pub(crate) fn release(mut self, budget: &mut MemoryBudget) {
        for charge in &mut self.charges {
            charge.clear(budget);
        }
    }

    /// Starts row `index` (0-based) with no Cells, keeping the capacity.
    pub(crate) fn start(&mut self, index: u32) {
        self.index = index;
        self.moved = 0;
        self.cells.clear();
        self.text.clear();
        self.bytes.clear();
        self.arrays.clear();
        self.runs.clear();
    }

    /// Moves the row, Cells and all, down to `index`: a repeated row of ods
    /// (spec §9.0). Its array Formulas move with it, and a copy inside the
    /// range of one before it gives its Value only (spec §9.3).
    pub(crate) fn move_to(&mut self, index: u32) {
        self.moved += index.saturating_sub(self.index);
        self.index = index;
    }

    /// Appends the Cell at `column` (0-based) to the row; `formula` is as
    /// the file holds it, translated only when asked (spec §5.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if `column` does not come after the previous
    /// Cell (spec §9.0); [`ErrorKind::MemoryBudgetExceeded`] if the row
    /// outgrows the budget.
    pub(crate) fn push(
        &mut self,
        column: u16,
        value: Value<'_>,
        style: StyleId,
        formula: Option<FormulaSource<'_>>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if self.cells.last().is_some_and(|last| last.column >= column) {
            return Err(Error::new(
                ErrorKind::Corrupt,
                "a Cell does not come after the previous one in its row",
            )
            .with_location(Location::default().with_row(self.index).with_column(column)));
        }
        let text_len = match &value {
            Value::Error(ErrorValue::Other(text)) => text.len(),
            other => other.text().map_or(0, str::len),
        } + match formula {
            Some(FormulaSource::Xlsx(text, _) | FormulaSource::Ods(text)) => text.len(),
            _ => 0,
        };
        let bytes_len = match formula {
            Some(FormulaSource::Bytes(bytes, extra)) => bytes.len().saturating_add(extra.len()),
            _ => 0,
        };
        self.reserve(text_len, bytes_len, budget)?;
        let value = match value {
            Value::String(text) => Stored::String(self.append(text)),
            Value::RichText(rich) => Stored::String(self.append(rich.text())),
            Value::Error(ErrorValue::Other(text)) => Stored::ErrorOther(self.append(&text)),
            Value::Error(error) => Stored::Error(error),
            Value::Number(n) => Stored::Number(n),
            Value::Bool(b) => Stored::Bool(b),
            Value::Date(d) => Stored::Date(d),
            Value::DateTime(d) => Stored::DateTime(d),
            Value::Duration(d) => Stored::Duration(d),
            Value::Empty => Stored::Empty,
        };
        let formula = formula.map(|formula| match formula {
            FormulaSource::Xlsx(text, shift) => Raw::Xlsx(self.append(text), shift),
            FormulaSource::Bytes(bytes, extra) => {
                Raw::Bytes(self.append_bytes(bytes), self.append_bytes(extra))
            }
            FormulaSource::Ods(text) => Raw::Ods(self.append(text)),
            FormulaSource::Opaque => Raw::Opaque,
        });
        self.cells.push(Entry {
            column,
            value,
            style,
            formula,
        });
        Ok(())
    }

    /// Makes the Formula of the last Cell pushed an array Formula over
    /// `range` (spec §5.2). A range that does not start at that Cell, or
    /// goes past the grid of 1,048,576 rows by 16,384 columns, is dropped:
    /// no Writer would take it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row outgrows the budget.
    pub(crate) fn set_array(
        &mut self,
        kind: ArrayKind,
        range: CellRange,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if let Some(last) = self.cells.last()
            && (range.first_row(), range.first_column()) == (self.index, last.column)
            && range.last_row() <= MAX_ROW
            && range.last_column() <= MAX_COLUMN
        {
            let [.., arrays, _] = &mut self.charges;
            arrays.reserve(&mut self.arrays, 1, budget)?;
            self.arrays.push((last.column, kind, range));
        }
        Ok(())
    }

    /// Appends a run to the last Cell pushed, which becomes a Rich Text
    /// (spec §5.1): the next `len` bytes of its String, with `font`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row outgrows the budget.
    pub(crate) fn push_run(
        &mut self,
        len: usize,
        font: Option<Font>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some(column) = self.cells.last().map(|last| last.column) else {
            return Ok(());
        };
        let [text, .., runs] = &mut self.charges;
        runs.reserve(&mut self.runs, 1, budget)?;
        let font = match font {
            Some(mut font) => {
                let name = font.name.take();
                let len = name.as_ref().map_or(0, String::len);
                text.reserve_str(&mut self.text, len, budget)?;
                Some((font, name.map(|name| self.append(&name))))
            }
            None => None,
        };
        self.runs.push(Run { column, len, font });
        Ok(())
    }

    /// Gives the last Cell pushed its `runs`, a text of
    /// [`PackedRuns`](crate::rich_text::PackedRuns), each with what differs
    /// from the whole Font of the Cell, `style`, that of its Style, over
    /// `default`, that of a Cell of the default one: none if nothing does
    /// (spec §5.1).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row outgrows the budget.
    pub(crate) fn push_runs(
        &mut self,
        runs: &str,
        style: Option<&Font>,
        default: &Font,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if runs.is_empty() {
            return Ok(());
        }
        let cell = &Font::of_cell(style, default);
        let own = unpack_runs(runs).map(|(len, font)| (len, font.and_then(|f| f.of_run(cell))));
        self.push_own_runs(own, budget)
    }

    /// Gives the last Cell pushed `runs`, the bytes of the text of each and
    /// what differs from the Font of the Cell: none if nothing does (spec
    /// §5.1).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row outgrows the budget.
    pub(crate) fn push_own_runs(
        &mut self,
        runs: impl Iterator<Item = (usize, Option<Font>)> + Clone,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if runs.clone().any(|(_, font)| font.is_some()) {
            for (len, font) in runs {
                self.push_run(len, font, budget)?;
            }
        }
        Ok(())
    }

    /// Whether the row has no present Cell.
    pub(crate) fn is_empty(&self) -> bool {
        self.as_row().cells().next().is_none()
    }

    /// The row as a reader without [`FormulaSource::Bytes`] lends it.
    pub(crate) fn as_row(&self) -> RowRef<'_> {
        self.lent(None)
    }

    /// The row as the xls reader lends it: its [`FormulaSource::Bytes`]
    /// translate with `formulas`.
    pub(crate) fn as_row_with<'a>(&'a self, formulas: &'a dyn Translate) -> RowRef<'a> {
        self.lent(Some(formulas))
    }

    fn lent<'a>(&'a self, formulas: Option<&'a dyn Translate>) -> RowRef<'a> {
        RowRef {
            cells: &self.cells,
            source: Source {
                owner: self.owner,
                row: self.index,
                moved: self.moved,
                text: &self.text,
                bytes: &self.bytes,
                arrays: &self.arrays,
                runs: &self.runs,
                formulas,
            },
        }
    }

    /// Appends `text` to the string of the row and returns where it is.
    fn append(&mut self, text: &str) -> Range<usize> {
        let start = self.text.len();
        self.text.push_str(text);
        start..self.text.len()
    }

    /// Appends `bytes` to the bytes of the row and returns where they are.
    fn append_bytes(&mut self, bytes: &[u8]) -> Range<usize> {
        let start = self.bytes.len();
        self.bytes.extend_from_slice(bytes);
        start..self.bytes.len()
    }

    /// Makes room for one more Cell, `text_len` more bytes of text and
    /// `bytes_len` more bytes of Ptg tokens, accounting the grown capacity
    /// in the budget.
    fn reserve(
        &mut self,
        text_len: usize,
        bytes_len: usize,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let [text, cells, bytes, ..] = &mut self.charges;
        text.reserve_str(&mut self.text, text_len, budget)?;
        cells.reserve(&mut self.cells, 1, budget)?;
        bytes.reserve(&mut self.bytes, bytes_len, budget)
    }
}

/// A row of a Sheet, lent by the Reader until the next call to
/// `next_row`: its present Cells in increasing columns (spec §6, §9.0).
///
/// # Examples
///
/// ```
/// use cellstream::{RowRef, Value};
///
/// fn first_text<'a>(row: &RowRef<'a>) -> Option<&'a str> {
///     row.cells().find_map(|(_, cell)| match cell.value() {
///         Value::String(text) => Some(text),
///         _ => None,
///     })
/// }
/// # let _ = first_text;
/// ```
#[derive(Debug, Clone, Copy)]
pub struct RowRef<'a> {
    cells: &'a [Entry],
    source: Source<'a>,
}

/// What the Cells of a lent row read their text and Formulas from.
#[derive(Debug, Clone, Copy)]
struct Source<'a> {
    /// The identity of the Reader.
    owner: Owner,
    /// The 0-based index of the row, also where its Formulas kept as bytes
    /// are translated.
    row: u32,
    /// How many rows below the one the Cells were read from.
    moved: u32,
    text: &'a str,
    bytes: &'a [u8],
    arrays: &'a [(u16, ArrayKind, CellRange)],
    runs: &'a [Run],
    /// What translates the Formulas kept as bytes.
    formulas: Option<&'a dyn Translate>,
}

impl<'a> RowRef<'a> {
    /// The 0-based index of the row.
    pub fn index(&self) -> u32 {
        self.source.row
    }

    /// The present Cells with their 0-based column, in increasing columns.
    pub fn cells(&self) -> impl Iterator<Item = (u16, CellRef<'a>)> + 'a {
        let source = self.source;
        self.cells
            .iter()
            .map(move |entry| (entry.column, CellRef { entry, source }))
            .filter(|(_, cell)| cell.is_present())
    }

    /// The Cell at `column` (0-based), if present.
    pub fn get(&self, column: u16) -> Option<CellRef<'a>> {
        let i = self
            .cells
            .binary_search_by_key(&column, |entry| entry.column)
            .ok()?;
        let entry = self.cells.get(i)?;
        Some(CellRef {
            entry,
            source: self.source,
        })
        .filter(CellRef::is_present)
    }

    /// The owned row of [`rows`](crate::Reader::rows): without the Empty
    /// Cells at its end, none if no Cell has a Value (spec §9.0).
    pub(crate) fn to_value_row(self) -> Option<Row> {
        let mut row = self.to_row();
        while row
            .cells
            .last()
            .is_some_and(|(_, cell)| matches!(cell.value(), Value::Empty))
        {
            row.cells.pop();
        }
        (!row.cells.is_empty()).then_some(row)
    }

    /// An owned copy of the row, slower than the borrowed one.
    pub fn to_row(&self) -> Row {
        Row {
            index: self.source.row,
            cells: self
                .cells()
                .map(|(column, cell)| {
                    let owned = Cell {
                        value: cell.value().into(),
                        rich_text: cell.rich_text(),
                        style: cell.style(),
                        has_formula: cell.has_formula(),
                        formula: cell.formula().map(Cow::into_owned),
                        array: cell.array(),
                    };
                    (column, owned)
                })
                .collect(),
        }
    }
}

/// A present Cell of a [`RowRef`].
///
/// # Examples
///
/// ```
/// use cellstream::CellRef;
///
/// fn describe(cell: CellRef<'_>) -> String {
///     match cell.formula() {
///         // The Formula comes with its `=`.
///         Some(formula) => formula.into_owned(),
///         None => format!("{:?}", cell.value()),
///     }
/// }
/// # let _ = describe;
/// ```
#[derive(Debug, Clone, Copy)]
pub struct CellRef<'a> {
    entry: &'a Entry,
    source: Source<'a>,
}

impl<'a> CellRef<'a> {
    /// The Value of the Cell; its text is borrowed from the row.
    pub fn value(&self) -> Value<'a> {
        let all = self.source.text;
        let text = |range: &Range<usize>| all.get(range.clone()).unwrap_or_default();
        match &self.entry.value {
            Stored::Empty => Value::Empty,
            Stored::String(range) => Value::String(text(range)),
            Stored::Number(n) => Value::Number(*n),
            Stored::Bool(b) => Value::Bool(*b),
            Stored::Error(error) => Value::Error(error.clone()),
            Stored::ErrorOther(range) => Value::Error(ErrorValue::Other(text(range).into())),
            Stored::Date(d) => Value::Date(*d),
            Stored::DateTime(d) => Value::DateTime(*d),
            Stored::Duration(d) => Value::Duration(*d),
        }
    }

    /// The runs of the String of the Cell, if they have Fonts of their own,
    /// each with what differs from the Font of the Cell: built at each call,
    /// `None` for any other Cell. To write the Cell back
    /// with them, give this as its Value (spec §5.1).
    pub fn rich_text(&self) -> Option<RichText> {
        let column = self.entry.column;
        let runs = self.source.runs;
        let start = runs.partition_point(|run| run.column < column);
        let runs = runs.get(start..)?;
        if runs.first()?.column != column {
            return None;
        }
        let Stored::String(range) = &self.entry.value else {
            return None;
        };
        let all = self.source.text;
        let mut rest = all.get(range.clone())?;
        let runs = runs.iter().take_while(|run| run.column == column);
        Some(RichText::new(runs.map(|run| {
            let (text, after) = rest.split_at_checked(run.len).unwrap_or((rest, ""));
            rest = after;
            let mut text = TextRun::new(text);
            text.font = run.font.as_ref().map(|(font, name)| Font {
                name: name
                    .as_ref()
                    .and_then(|name| all.get(name.clone()))
                    .map(str::to_owned),
                ..font.clone()
            });
            text
        })))
    }

    /// The Style of the Cell.
    pub fn style(&self) -> StyleId {
        self.entry.style.owned_by(self.source.owner)
    }

    /// `true` if the Cell has a Formula, even one [`formula`](Self::formula)
    /// cannot give as text.
    pub fn has_formula(&self) -> bool {
        self.entry.formula.is_some() && !self.is_covered()
    }

    /// The array Formula read for the column of the Cell, over the range of
    /// the row it was read from.
    fn read_array(&self) -> Option<(ArrayKind, CellRange)> {
        let arrays = self.source.arrays;
        let i = arrays
            .binary_search_by_key(&self.entry.column, |&(column, _, _)| column)
            .ok()?;
        arrays.get(i).map(|&(_, kind, range)| (kind, range))
    }

    /// Whether the Cell is a copy, in a repeated row, inside the range of
    /// an array Formula of a row above it.
    fn is_covered(&self) -> bool {
        self.read_array().is_some_and(|(_, range)| {
            let height = range.last_row() - range.first_row() + 1;
            !self.source.moved.is_multiple_of(height)
        })
    }

    /// Spec §9.0: a covered copy without a Value or a Style is not there.
    fn is_present(&self) -> bool {
        self.entry.value != Stored::Empty
            || self.entry.style != StyleId::DEFAULT
            || !self.is_covered()
    }

    /// The Formula in Canonical Formula Syntax, with its `=`: translated at
    /// each call, `None` if it cannot be translated (spec §5.2).
    pub fn formula(&self) -> Option<Cow<'a, str>> {
        let Source {
            row,
            text,
            bytes,
            formulas,
            ..
        } = self.source;
        if self.is_covered() {
            return None;
        }
        match self.entry.formula.clone()? {
            Raw::Xlsx(range, shift) => crate::xlsx::read_formula(text.get(range)?, shift),
            Raw::Bytes(first, extra) => {
                formulas?.formula(bytes.get(first)?, bytes.get(extra)?, row, self.entry.column)
            }
            Raw::Ods(range) => crate::formula::from_ods(text.get(range)?),
            Raw::Opaque => None,
        }
        .map(Cow::Owned)
    }

    /// The kind of the array Formula of the Cell, even one
    /// [`formula`](Self::formula) cannot give as text; `None` for any other
    /// Cell, also the other ones the array fills (spec §5.2).
    pub fn array_kind(&self) -> Option<ArrayKind> {
        self.array().map(|(kind, _)| kind)
    }

    /// The Cells the array Formula of the Cell fills, from this one; `None`
    /// where [`array_kind`](Self::array_kind) is.
    pub fn array_range(&self) -> Option<CellRange> {
        self.array().map(|(_, range)| range)
    }

    /// The kind and the range of the array Formula of the Cell, moved down
    /// with a repeated row; none for a range that would leave the grid.
    fn array(&self) -> Option<(ArrayKind, CellRange)> {
        let (kind, range) = self.read_array().filter(|_| !self.is_covered())?;
        let range = CellRange::new(
            range.first_row() + self.source.moved,
            range.first_column(),
            range
                .last_row()
                .checked_add(self.source.moved)
                .filter(|&row| row <= MAX_ROW)?,
            range.last_column(),
        )?;
        Some((kind, range))
    }
}

/// An owned row: the same content as a [`RowRef`], kept after the Reader
/// moves on.
///
/// # Examples
///
/// ```
/// use cellstream::{Row, Value};
///
/// fn numbers(row: &Row) -> Vec<f64> {
///     row.cells()
///         .filter_map(|(_, cell)| match cell.value() {
///             Value::Number(n) => Some(n),
///             _ => None,
///         })
///         .collect()
/// }
/// # let _ = numbers;
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    index: u32,
    cells: Vec<(u16, Cell)>,
}

impl Row {
    /// The 0-based index of the row.
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The present Cells with their 0-based column, in increasing columns.
    pub fn cells(&self) -> impl Iterator<Item = (u16, &Cell)> {
        self.cells.iter().map(|(column, cell)| (*column, cell))
    }

    /// The Cell at `column` (0-based), if present.
    pub fn get(&self, column: u16) -> Option<&Cell> {
        let i = self
            .cells
            .binary_search_by_key(&column, |(column, _)| *column)
            .ok()?;
        self.cells.get(i).map(|(_, cell)| cell)
    }
}

/// A present Cell of a [`Row`].
///
/// # Examples
///
/// ```
/// use cellstream::Cell;
///
/// fn formula_or_nothing(cell: &Cell) -> &str {
///     cell.formula().unwrap_or("")
/// }
/// # let _ = formula_or_nothing;
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    value: Owned,
    rich_text: Option<RichText>,
    style: StyleId,
    has_formula: bool,
    formula: Option<String>,
    array: Option<(ArrayKind, CellRange)>,
}

impl Cell {
    /// The Value of the Cell.
    pub fn value(&self) -> Value<'_> {
        match &self.value {
            Owned::String(text) => Value::String(text),
            Owned::Other(value) => value.clone(),
        }
    }

    /// The runs of the String of the Cell, if they have Fonts of their own;
    /// `None` for any other Cell. To write the Cell back with them, give
    /// this as its Value (spec §5.1).
    pub fn rich_text(&self) -> Option<&RichText> {
        self.rich_text.as_ref()
    }

    /// The Style of the Cell.
    pub fn style(&self) -> StyleId {
        self.style
    }

    /// `true` if the Cell has a Formula, even one [`formula`](Self::formula)
    /// cannot give as text.
    pub fn has_formula(&self) -> bool {
        self.has_formula
    }

    /// The Formula in Canonical Formula Syntax, with its `=`.
    pub fn formula(&self) -> Option<&str> {
        self.formula.as_deref()
    }

    /// The kind of the array Formula of the Cell, even one
    /// [`formula`](Self::formula) cannot give as text; `None` for any other
    /// Cell, also the other ones the array fills (spec §5.2).
    pub fn array_kind(&self) -> Option<ArrayKind> {
        self.array.map(|(kind, _)| kind)
    }

    /// The Cells the array Formula of the Cell fills, from this one; `None`
    /// where [`array_kind`](Self::array_kind) is.
    pub fn array_range(&self) -> Option<CellRange> {
        self.array.map(|(_, range)| range)
    }
}

/// The Value of an owned Cell: a String owns its text; any other Value
/// borrows nothing.
#[derive(Debug, Clone, PartialEq)]
enum Owned {
    String(String),
    Other(Value<'static>),
}

impl From<Value<'_>> for Owned {
    fn from(value: Value<'_>) -> Self {
        match value {
            Value::String(text) => Self::String(text.to_owned()),
            Value::RichText(rich) => Self::String(rich.text().to_owned()),
            Value::Empty => Self::Other(Value::Empty),
            Value::Number(n) => Self::Other(Value::Number(n)),
            Value::Bool(b) => Self::Other(Value::Bool(b)),
            Value::Error(error) => Self::Other(Value::Error(error)),
            Value::Date(d) => Self::Other(Value::Date(d)),
            Value::DateTime(d) => Self::Other(Value::DateTime(d)),
            Value::Duration(d) => Self::Other(Value::Duration(d)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;
    use crate::memory::{MemoryBudget, budget};
    use crate::{ArrayKind, Date, ErrorKind, ErrorValue, Font, RichText, StyleId, TextRun, Value};

    fn style(index: u32) -> StyleId {
        StyleId::from_test(index)
    }

    /// Row 7: a String with a Formula in A, a Number in C, an Error Value
    /// unknown to the model in D, a Date in F and an Empty with a Style in H.
    fn sample(buffer: &mut RowBuffer, budget: &mut MemoryBudget) {
        let other = Value::Error(ErrorValue::Other("#WHAT?".into()));
        let date = Value::Date(Date::new(2024, 2, 29).unwrap());
        buffer.start(7);
        buffer
            .push(
                0,
                Value::String("città"),
                style(1),
                Some(FormulaSource::Xlsx("A2&\"à\"", Shift::default())),
                budget,
            )
            .unwrap();
        buffer
            .push(2, Value::Number(1.5), style(0), None, budget)
            .unwrap();
        buffer.push(3, other, style(0), None, budget).unwrap();
        buffer.push(5, date, style(2), None, budget).unwrap();
        buffer
            .push(7, Value::Empty, style(3), None, budget)
            .unwrap();
    }

    // Spec §6: a row lends its present Cells in increasing columns, with
    // their Value, Style and Formula.
    #[test]
    fn a_row_lends_its_cells_in_column_order() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        sample(&mut buffer, &mut budget);
        let style = |index| style(index).owned_by(buffer.owner);
        let row = buffer.as_row();
        assert_eq!(row.index(), 7);
        let cells: Vec<_> = row
            .cells()
            .map(|(column, cell)| (column, cell.value(), cell.style(), cell.formula()))
            .collect();
        assert_eq!(
            cells,
            [
                (
                    0,
                    Value::String("città"),
                    style(1),
                    Some(Cow::Borrowed("=A2&\"à\""))
                ),
                (2, Value::Number(1.5), style(0), None),
                (
                    3,
                    Value::Error(ErrorValue::Other("#WHAT?".into())),
                    style(0),
                    None
                ),
                (
                    5,
                    Value::Date(Date::new(2024, 2, 29).unwrap()),
                    style(2),
                    None
                ),
                (7, Value::Empty, style(3), None),
            ]
        );
        assert!(row.get(0).unwrap().has_formula());
        assert!(!row.get(2).unwrap().has_formula());
    }

    // Spec §6: get finds a Cell by column; a column without a present Cell
    // has none.
    #[test]
    fn get_finds_a_cell_by_column() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        sample(&mut buffer, &mut budget);
        let row = buffer.as_row();
        assert_eq!(row.get(5).unwrap().style().index(), Some(2));
        assert_eq!(row.get(7).unwrap().value(), Value::Empty);
        for column in [1, 4, 6, 8, u16::MAX] {
            assert!(row.get(column).is_none(), "{column}");
        }
    }

    // Spec §5.2 (#176): the Cell of an array Formula has its kind and its
    // range, also in the owned row and when its Formula has no text; the
    // others, and the next row, have none.
    #[test]
    fn an_array_formula_has_its_kind_and_its_range() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        let range = "B4:B6".parse().unwrap();
        buffer.start(3);
        for column in 0..3 {
            let formula = (column > 0).then_some(FormulaSource::Opaque);
            buffer
                .push(column, Value::Number(1.0), style(0), formula, &mut budget)
                .unwrap();
            if column == 1 {
                buffer
                    .set_array(ArrayKind::Dynamic, range, &mut budget)
                    .unwrap();
            }
        }
        let row = buffer.as_row();
        let owned = row.to_row();
        for (column, kind, cells) in [
            (0, None, None),
            (1, Some(ArrayKind::Dynamic), Some(range)),
            (2, None, None),
        ] {
            let cell = row.get(column).unwrap();
            assert_eq!((cell.array_kind(), cell.array_range()), (kind, cells));
            let cell = owned.get(column).unwrap();
            assert_eq!((cell.array_kind(), cell.array_range()), (kind, cells));
        }
        buffer.start(4);
        buffer
            .push(1, Value::Number(2.0), style(0), None, &mut budget)
            .unwrap();
        assert_eq!(buffer.as_row().get(1).unwrap().array_kind(), None);
    }

    // Spec §5.1 (#827 11.9b): a Cell with a Rich Text has its runs, also in
    // the owned row, and its Value is their text; the others, and the next
    // row, have none.
    #[test]
    fn a_rich_text_has_its_runs() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        let font = Font {
            name: Some("Arial".into()),
            bold: Some(true),
            ..Font::default()
        };
        let runs = [TextRun::new("città "), TextRun::new("à").with_font(font)];
        buffer.start(0);
        for column in 0..3 {
            let text = if column == 1 { "città à" } else { "plain" };
            buffer
                .push(column, Value::String(text), style(0), None, &mut budget)
                .unwrap();
            if column == 1 {
                for run in &runs {
                    buffer
                        .push_run(run.text.len(), run.font.clone(), &mut budget)
                        .unwrap();
                }
            }
        }
        let row = buffer.as_row();
        let owned = row.to_row();
        for (column, text, rich) in [
            (0, "plain", None),
            (1, "città à", Some(RichText::new(runs))),
            (2, "plain", None),
        ] {
            let cell = row.get(column).unwrap();
            assert_eq!(
                (cell.value(), cell.rich_text()),
                (Value::String(text), rich.clone())
            );
            let cell = owned.get(column).unwrap();
            assert_eq!(
                (cell.value(), cell.rich_text()),
                (Value::String(text), rich.as_ref())
            );
        }
        buffer.start(1);
        buffer
            .push(1, Value::String("next"), style(0), None, &mut budget)
            .unwrap();
        assert_eq!(buffer.as_row().get(1).unwrap().rich_text(), None);
    }

    // Spec §10.1: the runs count in the budget with the names of their
    // Fonts, which a file can make as long as it likes.
    #[test]
    fn the_runs_count_in_the_budget() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        buffer.start(0);
        buffer
            .push(0, Value::String("x"), style(0), None, &mut budget)
            .unwrap();
        let named = |len| {
            Some(Font {
                name: Some("n".repeat(len)),
                ..Font::default()
            })
        };
        buffer.push_run(1, named(300_000), &mut budget).unwrap();
        assert!(budget.used() >= 300_000, "used {}", budget.used());
        let error = buffer
            .push_run(0, named(2_000_000), &mut budget)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        let mut runs = 0;
        let error = loop {
            match buffer.push_run(0, None, &mut budget) {
                Ok(()) => runs += 1,
                Err(error) => break error,
            }
        };
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(runs * size_of::<Run>() < 1024 * 1024, "{runs} runs");
    }

    // Spec §9.0: a Cell that goes back, or repeats, in the same row is a
    // broken file.
    #[test]
    fn a_column_that_does_not_increase_is_corrupt() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        buffer.start(3);
        buffer
            .push(4, Value::Bool(true), style(0), None, &mut budget)
            .unwrap();
        for column in [4, 2] {
            let error = buffer
                .push(column, Value::Bool(false), style(0), None, &mut budget)
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt);
            assert_eq!(error.location().row(), Some(3));
            assert_eq!(error.location().column(), Some(column));
        }
        assert_eq!(buffer.as_row().cells().count(), 1);
    }

    // Spec §6: the buffer is reused; a new row starts empty.
    #[test]
    fn a_new_row_starts_empty() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        sample(&mut buffer, &mut budget);
        buffer.start(8);
        buffer
            .push(0, Value::String("next"), style(0), None, &mut budget)
            .unwrap();
        let row = buffer.as_row();
        assert_eq!(row.index(), 8);
        let values: Vec<_> = row
            .cells()
            .map(|(column, cell)| (column, cell.value()))
            .collect();
        assert_eq!(values, [(0, Value::String("next"))]);
    }

    // Spec §10.1: the row buffer counts in the budget and cannot spill; once
    // grown, rows of the same size take no more.
    #[test]
    fn the_buffer_counts_in_the_budget() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        let text = "x".repeat(300_000);
        buffer.start(0);
        buffer
            .push(0, Value::String(&text), style(0), None, &mut budget)
            .unwrap();
        assert!(budget.used() >= 300_000, "used {}", budget.used());
        let used = budget.used();
        for row in 1..10 {
            buffer.start(row);
            buffer
                .push(0, Value::String(&text), style(0), None, &mut budget)
                .unwrap();
        }
        assert_eq!(budget.used(), used);
        let error = buffer
            .push(
                1,
                Value::String(&"y".repeat(1_000_000)),
                style(0),
                None,
                &mut budget,
            )
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §6: the owned copy of a row keeps the same content after the
    // buffer moves on.
    #[test]
    fn an_owned_row_outlives_the_buffer() {
        let mut budget = budget();
        let mut buffer = RowBuffer::default();
        sample(&mut buffer, &mut budget);
        let owned = buffer.as_row().to_row();
        drop(buffer);
        assert_eq!(owned.index(), 7);
        let a = owned.get(0).unwrap();
        assert_eq!(a.value(), Value::String("città"));
        assert_eq!(a.style().index(), Some(1));
        assert!(a.has_formula());
        assert_eq!(a.formula(), Some("=A2&\"à\""));
        let columns: Vec<_> = owned.cells().map(|(column, _)| column).collect();
        assert_eq!(columns, [0, 2, 3, 5, 7]);
        assert_eq!(
            owned.get(3).unwrap().value(),
            Value::Error(ErrorValue::Other("#WHAT?".into()))
        );
        assert!(owned.get(1).is_none());
        assert_eq!(owned.get(2).unwrap().formula(), None);
    }
}
