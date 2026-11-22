//! The rows of Streaming Read: the buffer a reader fills and reuses, the
//! borrowed row it lends, and the owned copy (spec §6).

use std::borrow::Cow;
use std::ops::Range;

use crate::memory::MemoryBudget;
use crate::{
    Date, DateTime, Duration, Error, ErrorKind, ErrorValue, Location, Result, StyleId, Value,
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
    formula: Option<(Range<usize>, Shift)>,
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
    index: u32,
    cells: Vec<Entry>,
    text: String,
}

impl RowBuffer {
    /// Starts row `index` (0-based) with no Cells, keeping the capacity.
    pub(crate) fn start(&mut self, index: u32) {
        self.index = index;
        self.cells.clear();
        self.text.clear();
    }

    /// Appends the Cell at `column` (0-based) to the row; `formula` is the
    /// text of the file and how far its references move, translated only
    /// when asked (spec §5.2).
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
        formula: Option<(&str, Shift)>,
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
            Value::String(text) => text.len(),
            Value::Error(ErrorValue::Other(text)) => text.len(),
            _ => 0,
        } + formula.map_or(0, |(text, _)| text.len());
        self.reserve(text_len, budget)?;
        let value = match value {
            Value::String(text) => Stored::String(self.append(text)),
            Value::Error(ErrorValue::Other(text)) => Stored::ErrorOther(self.append(&text)),
            Value::Error(error) => Stored::Error(error),
            Value::Number(n) => Stored::Number(n),
            Value::Bool(b) => Stored::Bool(b),
            Value::Date(d) => Stored::Date(d),
            Value::DateTime(d) => Stored::DateTime(d),
            Value::Duration(d) => Stored::Duration(d),
            Value::Empty => Stored::Empty,
        };
        let formula = formula.map(|(text, shift)| (self.append(text), shift));
        self.cells.push(Entry {
            column,
            value,
            style,
            formula,
        });
        Ok(())
    }

    /// Whether the row has no present Cell.
    pub(crate) fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// The row as the readers lend it.
    pub(crate) fn as_row(&self) -> RowRef<'_> {
        RowRef {
            index: self.index,
            cells: &self.cells,
            text: &self.text,
        }
    }

    /// Appends `text` to the string of the row and returns where it is.
    fn append(&mut self, text: &str) -> Range<usize> {
        let start = self.text.len();
        self.text.push_str(text);
        start..self.text.len()
    }

    /// Makes room for one more Cell and `text_len` more bytes of text,
    /// accounting the grown capacity in the budget.
    fn reserve(&mut self, text_len: usize, budget: &mut MemoryBudget) -> Result<()> {
        let grown = |capacity: usize, need: usize| {
            if need <= capacity {
                capacity
            } else {
                need.max(capacity.saturating_mul(2))
            }
        };
        let text_need = self.text.len().saturating_add(text_len);
        let cells_need = self.cells.len().saturating_add(1);
        let text = grown(self.text.capacity(), text_need);
        let cells = grown(self.cells.capacity(), cells_need);
        let bytes = (text - self.text.capacity())
            .saturating_add((cells - self.cells.capacity()).saturating_mul(size_of::<Entry>()));
        if bytes > 0 {
            budget.reserve(bytes)?;
            self.text.reserve_exact(text - self.text.len());
            self.cells.reserve_exact(cells - self.cells.len());
        }
        Ok(())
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
    index: u32,
    cells: &'a [Entry],
    text: &'a str,
}

impl<'a> RowRef<'a> {
    /// The 0-based index of the row.
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The present Cells with their 0-based column, in increasing columns.
    pub fn cells(&self) -> impl Iterator<Item = (u16, CellRef<'a>)> + 'a {
        let text = self.text;
        self.cells
            .iter()
            .map(move |entry| (entry.column, CellRef { entry, text }))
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
            text: self.text,
        })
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
            index: self.index,
            cells: self
                .cells()
                .map(|(column, cell)| {
                    let owned = Cell {
                        value: cell.value().into(),
                        style: cell.style(),
                        has_formula: cell.has_formula(),
                        formula: cell.formula().map(Cow::into_owned),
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
///         Some(formula) => format!("={formula}"),
///         None => format!("{:?}", cell.value()),
///     }
/// }
/// # let _ = describe;
/// ```
#[derive(Debug, Clone, Copy)]
pub struct CellRef<'a> {
    entry: &'a Entry,
    text: &'a str,
}

impl<'a> CellRef<'a> {
    /// The Value of the Cell; its text is borrowed from the row.
    pub fn value(&self) -> Value<'a> {
        let text = |range: &Range<usize>| self.text.get(range.clone()).unwrap_or_default();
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

    /// The Style of the Cell.
    pub fn style(&self) -> StyleId {
        self.entry.style
    }

    /// `true` if the Cell has a Formula, even one [`formula`](Self::formula)
    /// cannot give as text.
    pub fn has_formula(&self) -> bool {
        self.entry.formula.is_some()
    }

    /// The Formula in Canonical Formula Syntax, with its `=`: translated at
    /// each call, `None` if it cannot be translated (spec §5.2).
    pub fn formula(&self) -> Option<Cow<'a, str>> {
        let (range, shift) = self.entry.formula.clone()?;
        crate::xlsx::read_formula(self.text.get(range)?, shift).map(Cow::Owned)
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
    style: StyleId,
    has_formula: bool,
    formula: Option<String>,
}

impl Cell {
    /// The Value of the Cell.
    pub fn value(&self) -> Value<'_> {
        match &self.value {
            Owned::String(text) => Value::String(text),
            Owned::Other(value) => value.clone(),
        }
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
    use crate::memory::MemoryBudget;
    use crate::{Date, ErrorKind, ErrorValue, StyleId, Value};

    fn budget() -> MemoryBudget {
        MemoryBudget::new(MemoryBudget::MIN).unwrap()
    }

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
                Some(("A2&\"à\"", Shift::default())),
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
        assert_eq!(row.get(5).unwrap().style(), style(2));
        assert_eq!(row.get(7).unwrap().value(), Value::Empty);
        for column in [1, 4, 6, 8, u16::MAX] {
            assert!(row.get(column).is_none(), "{column}");
        }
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
        assert_eq!(a.style(), style(1));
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
