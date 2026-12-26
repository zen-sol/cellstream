//! `CellStream\Sheet` (§7): a Sheet chosen on a Reader, and its rows.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]
#![expect(
    clippy::unused_self,
    reason = "ext-php-rs calls a setter on the object, and these only throw"
)]

use cellstream::{DateTime, RowRef, StyleId, Value};
use ext_php_rs::convert::{FromZvalMut, IntoZval};
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendClassObject, Zval};
use ext_php_rs::zend::ce;

use crate::coerce::Coerced;
use crate::dates;
use crate::enums::{PageOrientation, SheetKind, SheetVisibility};
use crate::exception;
use crate::reader::Reader;
use crate::values::{Cell, ErrorValue, Readonly};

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
    kind: SheetKind,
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
            kind: info.kind().into(),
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
    fn get_name(&self) -> Readonly<String> {
        self.name.clone().into()
    }

    #[php(setter)]
    fn set_name(&mut self, _: Readonly<String>) {
        exception::readonly::<Self>("name");
    }

    /// The 0-based position among the Sheets of the Workbook.
    #[php(getter)]
    fn get_index(&self) -> Readonly<i64> {
        exception::int(self.index).into()
    }

    #[php(setter)]
    fn set_index(&mut self, _: Readonly<i64>) {
        exception::readonly::<Self>("index");
    }

    /// Whether the Sheet shows in the tabs.
    #[php(getter)]
    fn get_visibility(&self) -> Readonly<SheetVisibility> {
        self.visibility.into()
    }

    #[php(setter)]
    fn set_visibility(&mut self, _: Readonly<SheetVisibility>) {
        exception::readonly::<Self>("visibility");
    }

    /// What the Sheet is: only a Worksheet has rows (§6).
    #[php(getter)]
    fn get_kind(&self) -> Readonly<SheetKind> {
        self.kind.into()
    }

    #[php(setter)]
    fn set_kind(&mut self, _: Readonly<SheetKind>) {
        exception::readonly::<Self>("kind");
    }

    /// The rows keyed by their 1-based number, once (§7.2).
    #[php(defaults(skipEmptyRows = true))]
    fn rows(&mut self, skipEmptyRows: Coerced<bool>) -> PhpResult<Rows> {
        self.iterate(skipEmptyRows.0, values)
    }

    /// The rows as lists of `Cell`, keyed by their 1-based number, once:
    /// a row of Empty Cells with a Style is not empty (§7.2).
    #[php(defaults(skipEmptyRows = true))]
    fn cells(&mut self, skipEmptyRows: Coerced<bool>) -> PhpResult<Rows> {
        self.iterate(skipEmptyRows.0, cells)
    }

    /// The widths in characters from column A, `null` for the default.
    fn column_widths(&mut self) -> PhpResult<Vec<Option<f64>>> {
        self.reader()?.column_widths()
    }

    /// The width in characters of the columns without an explicit one,
    /// `null` for the 8.43 of Excel.
    fn default_column_width(&mut self) -> PhpResult<Option<f64>> {
        self.reader()?.default_column_width()
    }

    /// The merged ranges in A1 notation, after the last row.
    fn merged_ranges(&mut self) -> PhpResult<Vec<String>> {
        self.reader()?.merged_ranges()
    }

    /// How many rows do not scroll, after the last row.
    fn frozen_rows(&mut self) -> PhpResult<u32> {
        Ok(self.reader()?.frozen_panes()?.0)
    }

    /// How many columns do not scroll, after the last row.
    fn frozen_columns(&mut self) -> PhpResult<u16> {
        Ok(self.reader()?.frozen_panes()?.1)
    }

    /// How the pages are printed, after the last row, `null` if the file does
    /// not say it.
    fn page_orientation(&mut self) -> PhpResult<Option<PageOrientation>> {
        self.reader()?.page_orientation()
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
            last: None,
            pending: None,
            generation: Generation::default(),
        })
    }
}

/// Where a `\Iterator` that behaves as a generator (Q2) is: it makes each
/// item when it gets there, and cannot go back.
#[derive(Default)]
pub struct Generation {
    started: bool,
    /// Whether `next()` went past the first item.
    moved: bool,
    /// The item given now with its key; `None` before the start and at the end.
    current: Option<(i64, Zval)>,
}

/// The methods of `\Iterator` for `Rows` and `Sheets`, over the next item
/// that `generate` makes.
pub trait Generator {
    fn generation(&mut self) -> &mut Generation;

    /// The next item with its key; `None` at the end.
    fn generate(&mut self) -> PhpResult<Option<(i64, Zval)>>;

    /// Makes the first item, once.
    fn start(&mut self) -> PhpResult<()> {
        if self.generation().started {
            return Ok(());
        }
        self.generation().started = true;
        self.advance()
    }

    fn advance(&mut self) -> PhpResult<()> {
        self.generation().current = None;
        let item = self.generate()?;
        self.generation().current = item;
        Ok(())
    }

    fn current(&mut self) -> PhpResult<Option<Zval>> {
        self.start()?;
        let current = self.generation().current.as_ref();
        Ok(current.map(|(_, item)| item.shallow_clone()))
    }

    fn key(&mut self) -> PhpResult<Option<i64>> {
        self.start()?;
        Ok(self.generation().current.as_ref().map(|&(key, _)| key))
    }

    fn next(&mut self) -> PhpResult<()> {
        self.start()?;
        self.generation().moved = true;
        self.advance()
    }

    fn rewind(&mut self) -> PhpResult<()> {
        if self.generation().moved {
            return Err(exception::usage("the iteration cannot go back"));
        }
        self.start()
    }

    fn valid(&mut self) -> PhpResult<bool> {
        self.start()?;
        Ok(self.generation().current.is_some())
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
    /// The 0-based index of the row given last.
    last: Option<u32>,
    /// A row read past the empty rows still to give before it.
    pending: Option<(u32, Zval)>,
    generation: Generation,
}

impl Generator for Rows {
    fn generation(&mut self) -> &mut Generation {
        &mut self.generation
    }

    /// The next row keyed by its 1-based number: a missing one before the
    /// row read, unless they are skipped, otherwise the row read.
    fn generate(&mut self) -> PhpResult<Option<(i64, Zval)>> {
        let reader = <&mut ZendClassObject<Reader>>::from_zval_mut(&mut self.reader)
            .ok_or("the Reader of the iteration is gone")?;
        reader.check(self.opening)?;
        if self.pending.is_none() {
            self.pending = reader.next_row(self.skip_empty, self.row)?;
        }
        let Some(&(index, _)) = self.pending.as_ref() else {
            return Ok(None);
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
            (None, None) => return Ok(None),
        };
        self.last = Some(index);
        Ok(Some((i64::from(index) + 1, row)))
    }
}

#[php_impl]
impl Rows {
    fn current(&mut self) -> PhpResult<Option<Zval>> {
        Generator::current(self)
    }

    fn key(&mut self) -> PhpResult<Option<i64>> {
        Generator::key(self)
    }

    fn next(&mut self) -> PhpResult<()> {
        Generator::next(self)
    }

    fn rewind(&mut self) -> PhpResult<()> {
        Generator::rewind(self)
    }

    fn valid(&mut self) -> PhpResult<bool> {
        Generator::valid(self)
    }
}

/// A row of the Core as a PHP list from column A, empty for a row that
/// `skipEmptyRows` leaves out, with the position and the `StyleId` of each
/// `Cell` of the list, for the Reader to give it its Style once the row of
/// the Core is gone.
pub type RowOf = fn(&RowRef<'_>) -> PhpResult<(Vec<Zval>, Styles)>;

/// The position and the `StyleId` of each `Cell` of a row.
pub type Styles = Vec<(usize, StyleId)>;

/// The Cells of `row` as `Cell`, `null` in a column without one (§7.2).
fn cells(row: &RowRef<'_>) -> PhpResult<(Vec<Zval>, Styles)> {
    let mut cells = Vec::new();
    let mut styles = Vec::new();
    for (column, cell) in row.cells() {
        cells.resize_with(usize::from(column), Zval::null);
        styles.push((cells.len(), cell.style()));
        let cell = Cell::read(value(&cell.value())?, &cell)?;
        cells.push(cell.into_zval(false)?);
    }
    Ok((cells, styles))
}

/// The Values of `row` as PHP values from column A, without the Empty ones
/// at the end (§7.2), and no Styles.
fn values(row: &RowRef<'_>) -> PhpResult<(Vec<Zval>, Styles)> {
    let mut values = Vec::new();
    for (column, cell) in row.cells() {
        values.resize_with(usize::from(column), Zval::null);
        values.push(value(&cell.value())?);
    }
    while values.last().is_some_and(Zval::is_null) {
        values.pop();
    }
    Ok((values, Vec::new()))
}

#[expect(clippy::cast_precision_loss, reason = "2^53 is an exact f64")]
const MAX_SAFE: f64 = cellstream::csv::MAX_EXACT_INTEGER as f64;

/// A Value as PHP value (§7.1).
pub(crate) fn value(value: &Value<'_>) -> PhpResult<Zval> {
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
            dates::wall_time(midnight)?.into_zval(false)?
        }
        Value::DateTime(date_time) => dates::wall_time(date_time)?.into_zval(false)?,
        Value::Duration(duration) => dates::interval(duration)?,
        // A panic is a PHP `\Error` (§7.3), until the Binding learns it.
        _ => unreachable!("the Core has a Value without a PHP mapping"),
    })
}
