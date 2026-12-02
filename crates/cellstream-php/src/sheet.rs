//! `CellStream\Sheet` (§7): a Sheet chosen on a Reader, and its rows.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use std::borrow::Cow;

use cellstream::{DateTime, RowRef, StyleId, Value};
use ext_php_rs::convert::{FromZvalMut, IntoZval};
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendClassObject, Zval};
use ext_php_rs::zend::ce;

use crate::enums::SheetVisibility;
use crate::exception;
use crate::reader::Reader;
use crate::values::{self, Cell, ErrorValue};

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<Sheet>().class::<Rows>()
}

/// A Sheet of a Workbook open for Streaming Read.
#[php_class]
#[php(name = "CellStream\\Sheet")]
#[php(flags = ClassFlags::Final)]
pub struct Sheet {
    name: String,
    index: usize,
    visibility: SheetVisibility,
    /// The `CellStream\Reader`, which this keeps alive.
    reader: Zval,
    /// The choice of this Sheet among those of the Reader.
    opening: u64,
    /// Whether `rows()` was called.
    iterated: bool,
}

impl Sheet {
    /// The Sheet `info`, at `index` among the Sheets of the Workbook, chosen
    /// on `reader` as its choice `opening`.
    pub fn new(info: &cellstream::SheetInfo, index: usize, reader: Zval, opening: u64) -> Self {
        Self {
            name: info.name().to_owned(),
            index,
            visibility: info.visibility().into(),
            reader,
            opening,
            iterated: false,
        }
    }
}

#[php_impl]
impl Sheet {
    /// The name of the Sheet.
    #[php(getter)]
    fn get_name(&self) -> String {
        self.name.clone()
    }

    /// The 0-based position among the Sheets of the Workbook.
    #[php(getter)]
    fn get_index(&self) -> i64 {
        exception::int(self.index)
    }

    /// Whether the Sheet shows in the tabs.
    #[php(getter)]
    fn get_visibility(&self) -> SheetVisibility {
        self.visibility
    }

    /// The rows keyed by their 1-based number, once (§7.2).
    #[php(defaults(skipEmptyRows = true))]
    fn rows(&mut self, skipEmptyRows: bool) -> PhpResult<Rows> {
        self.iterate(skipEmptyRows, values)
    }

    /// The rows as lists of `Cell`, keyed by their 1-based number, once:
    /// a row of Empty Cells with a Style is not empty (§7.2).
    #[php(defaults(skipEmptyRows = true))]
    fn cells(&mut self, skipEmptyRows: bool) -> PhpResult<Rows> {
        self.iterate(skipEmptyRows, cells)
    }

    /// The widths in characters from column A, `null` for the default.
    fn column_widths(&mut self) -> PhpResult<Vec<Option<f64>>> {
        self.reader()?.column_widths()
    }

    /// The merged ranges in A1 notation, after the last row.
    fn merged_ranges(&mut self) -> PhpResult<Vec<String>> {
        self.reader()?.merged_ranges()
    }
}

impl Sheet {
    /// The Reader, while this is its last chosen Sheet.
    fn reader(&mut self) -> PhpResult<&mut ZendClassObject<Reader>> {
        let reader = <&mut ZendClassObject<Reader>>::from_zval_mut(&mut self.reader)
            .ok_or("the Reader of the Sheet is gone")?;
        reader.check(self.opening)?;
        Ok(reader)
    }

    /// The rows, each made by `row`, once.
    fn iterate(&mut self, skip_empty: bool, row: RowOf) -> PhpResult<Rows> {
        if self.iterated {
            return Err(exception::usage(
                "the rows of a Sheet can be read only once",
            ));
        }
        self.iterated = true;
        Ok(Rows {
            reader: self.reader.shallow_clone(),
            opening: self.opening,
            row,
            skip_empty,
            started: false,
            moved: false,
            last: None,
            pending: None,
            current: None,
        })
    }
}

/// The `\Iterator` of `rows()`, which behaves as a generator (Q2).
#[php_class]
#[php(name = "CellStream\\Rows")]
#[php(flags = ClassFlags::Final)]
#[php(implements(ce = ce::iterator, stub = "\\Iterator"))]
pub struct Rows {
    /// The `CellStream\Reader`, which this keeps alive.
    reader: Zval,
    /// The choice of the Sheet among those of the Reader.
    opening: u64,
    row: RowOf,
    skip_empty: bool,
    started: bool,
    /// Whether `next()` went past the first row.
    moved: bool,
    /// The 0-based index of the row given last.
    last: Option<u32>,
    /// A row read past the empty rows still to give before it.
    pending: Option<(u32, Zval)>,
    /// The row given now with its 1-based number; `None` at the end.
    current: Option<(i64, Zval)>,
}

impl Rows {
    /// Reads the first row, once.
    fn start(&mut self) -> PhpResult<()> {
        if self.started {
            return Ok(());
        }
        self.started = true;
        self.advance()
    }

    /// Goes to the next row: a missing one before the row read, unless they
    /// are skipped, otherwise the row read.
    fn advance(&mut self) -> PhpResult<()> {
        let reader = <&mut ZendClassObject<Reader>>::from_zval_mut(&mut self.reader)
            .ok_or("the Reader of the iteration is gone")?;
        reader.check(self.opening)?;
        self.current = None;
        if self.pending.is_none() {
            self.pending = reader.next_row(self.skip_empty, self.row)?;
        }
        let Some(&(index, _)) = self.pending.as_ref() else {
            return Ok(());
        };
        let missing = self
            .last
            .map(|last| last + 1)
            .filter(|&missing| !self.skip_empty && missing < index);
        let (index, row) = match (missing, self.pending.take()) {
            (Some(missing), pending) => {
                self.pending = pending;
                (missing, Vec::<Zval>::new().into_zval(false)?)
            }
            (None, Some(row)) => row,
            (None, None) => return Ok(()),
        };
        self.last = Some(index);
        self.current = Some((i64::from(index) + 1, row));
        Ok(())
    }
}

#[php_impl]
impl Rows {
    fn current(&mut self) -> PhpResult<Option<Zval>> {
        self.start()?;
        Ok(self.current.as_ref().map(|(_, row)| row.shallow_clone()))
    }

    fn key(&mut self) -> PhpResult<Option<i64>> {
        self.start()?;
        Ok(self.current.as_ref().map(|&(number, _)| number))
    }

    fn next(&mut self) -> PhpResult<()> {
        self.start()?;
        self.moved = true;
        self.advance()
    }

    fn rewind(&mut self) -> PhpResult<()> {
        if self.moved {
            return Err(exception::usage("the iteration cannot go back"));
        }
        self.start()
    }

    fn valid(&mut self) -> PhpResult<bool> {
        self.start()?;
        Ok(self.current.is_some())
    }
}

/// A row of the Core as a PHP list from column A, empty for a row that
/// `skipEmptyRows` leaves out. Each `Cell` of the list goes in `styles` with
/// its position and its `StyleId`, for the Reader to give it its Style once
/// the row of the Core is gone.
pub type RowOf = fn(&RowRef<'_>, styles: &mut Vec<(usize, StyleId)>) -> PhpResult<Vec<Zval>>;

/// The Cells of `row` as `Cell`, `null` in a column without one (§7.2).
fn cells(row: &RowRef<'_>, styles: &mut Vec<(usize, StyleId)>) -> PhpResult<Vec<Zval>> {
    let mut cells = Vec::new();
    for (column, cell) in row.cells() {
        cells.resize_with(usize::from(column), Zval::null);
        styles.push((cells.len(), cell.style()));
        let formula = cell.formula().map(Cow::into_owned);
        let cell = Cell::read(value(&cell.value())?, formula, cell.has_formula());
        cells.push(cell.into_zval(false)?);
    }
    Ok(cells)
}

/// The Values of `row` as PHP values from column A, without the Empty ones
/// at the end (§7.2).
fn values(row: &RowRef<'_>, _: &mut Vec<(usize, StyleId)>) -> PhpResult<Vec<Zval>> {
    let mut values = Vec::new();
    for (column, cell) in row.cells() {
        values.resize_with(usize::from(column), Zval::null);
        values.push(value(&cell.value())?);
    }
    while values.last().is_some_and(Zval::is_null) {
        values.pop();
    }
    Ok(values)
}

#[expect(clippy::cast_precision_loss, reason = "2^53 is an exact f64")]
const MAX_SAFE: f64 = cellstream::csv::MAX_EXACT_INTEGER as f64;

/// A Value as PHP value (§7.1).
fn value(value: &Value<'_>) -> PhpResult<Zval> {
    Ok(match *value {
        Value::Empty => Zval::null(),
        Value::String(text) => text.into_zval(false)?,
        Value::Number(number) if number.fract() == 0.0 && number.abs() <= MAX_SAFE => {
            // Exact: a whole number within ±2^53.
            #[expect(clippy::cast_possible_truncation, reason = "checked above")]
            (number as i64).into_zval(false)?
        }
        Value::Number(number) => number.into_zval(false)?,
        Value::Bool(bool) => bool.into_zval(false)?,
        Value::Error(ref error) => ErrorValue::from(error).into_zval(false)?,
        Value::Date(date) => {
            let midnight = DateTime::new(date, 0, 0, 0, 0).ok_or("a Date has a midnight")?;
            values::wall_time(midnight)?.into_zval(false)?
        }
        Value::DateTime(date_time) => values::wall_time(date_time)?.into_zval(false)?,
        Value::Duration(duration) => values::interval(duration)?,
        // A panic is a PHP `\Error` (§7.3), until the Binding learns it.
        _ => unreachable!("the Core has a Value without a PHP mapping"),
    })
}
