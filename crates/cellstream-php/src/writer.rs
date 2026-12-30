//! `CellStream\Writer` and `CellStream\SheetWriter` (§7): Streaming Write
//! over the Core.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use std::fs::File;
use std::path::Path;

use cellstream::{CellInput, CellRange, ErrorKind, SheetOptions, StyleId, Value, WriteOptions};
use ext_php_rs::convert::{FromZval, FromZvalMut, IntoZval};
use ext_php_rs::error::php_error;
use ext_php_rs::flags::{ClassFlags, ErrorType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ArrayKey, ZendClassObject, ZendHashTable, Zval};

use crate::coerce::Coerced;
use crate::dates;
use crate::enums::{Format, PageOrientation, SheetVisibility, StyleFidelity};
use crate::exception::{OrThrow, Poison, Poisonable, Refused, guarded, type_error, value_error};
use crate::rich_text::RichText;
use crate::stream::{self, Stream, Target};
use crate::style::Style;
use crate::values::{self, Bytes, Cell, CsvOptions, DocumentProperties, ErrorValue, Object, utf8};
use crate::{exception, ini};

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<Writer>().class::<SheetWriter>()
}

/// A Workbook open for Streaming Write.
#[php_class]
#[php(name = "CellStream\\Writer")]
#[php(flags = ClassFlags::Final)]
pub struct Writer {
    /// `None` after `close()`.
    sink: Option<Sink>,
    /// The id of the process that created the Writer (§7.2).
    process: u32,
    /// The error of a `close()` that failed, or a panic, which poisons
    /// (§7.2, §7.3, §8.2).
    poison: Option<Poison>,
    /// The 0-based row the next `addRow` without `at:` writes, past `u32`
    /// after the last row of the API (§7.2).
    pub(crate) next_row: u64,
    /// How many Sheets `addSheet` started: the last is the open one.
    sheets: u32,
    /// The name of the open one, for the errors of the Binding (§8.3).
    sheet_name: String,
    style: LastStyle,
}

/// The Writer of the Core to a file, through the sibling file of §10.4, or to
/// a stream of PHP.
enum Sink {
    File(cellstream::Writer<File>),
    Stream(cellstream::Writer<Stream>),
}

/// `$body` with `$writer` bound to the Writer of the Core in `$sink`.
macro_rules! each {
    ($sink:expr, $writer:ident => $body:expr) => {
        match $sink {
            Sink::File($writer) => $body,
            Sink::Stream($writer) => $body,
        }
    };
}

#[php_impl]
impl Writer {
    /// Creates the Workbook at `$path`, in the File Format of its extension
    /// or of `$format`: a filesystem path for the Core, any other URL through
    /// the streams of PHP (§7.2).
    #[php(optional = format)]
    #[php(defaults(styleFidelity = StyleFidelity::Approximate, compression = 5))]
    #[php(sensitive(password))]
    #[expect(clippy::too_many_arguments, reason = "the create() of §7")]
    fn create(
        path: Coerced<Bytes>,
        format: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        styleFidelity: StyleFidelity,
        properties: Option<&DocumentProperties>,
        csv: Option<&CsvOptions>,
        compression: Coerced<i64>,
        normalFont: Coerced<Option<Bytes>>,
        normalFontSize: Coerced<Option<f64>>,
        password: Coerced<Option<Bytes>>,
    ) -> PhpResult<Self> {
        let Coerced(Bytes(path)) = path;
        let mut options = write_options(
            ini::memory_budget(memoryBudget.0)?,
            &ini::temp_dir(tempDir.0)?,
            styleFidelity,
            properties,
            csv,
            compression.0,
        )?;
        options = values::with_password(options, password.0, "$password", |options, password| {
            options.password(password)
        })?;
        let format = |path: &Path| match format {
            Some(format) => Ok(format.into()),
            None => format_of(path, "$path", "$format"),
        };
        // The options that depend on the File Format.
        let for_format = |options: WriteOptions, format| {
            check_password(&options, format)?;
            with_normal_font(options, format, normalFont.0, normalFontSize.0)
        };
        let sink = match stream::target(path, "$path")? {
            Target::Path(path) => {
                let path = stream::allowed_path(path).or_throw()?;
                let format = format(&path)?;
                let options = for_format(options, format)?.format(format);
                Sink::File(cellstream::create_path(&path, options).or_throw()?)
            }
            Target::Url(url) => {
                let format = format(Path::new(&*url.to_string_lossy()))?;
                let options = for_format(options, format)?;
                let stream = Stream::open(&url, c"wb").or_throw()?;
                Sink::Stream(cellstream::Writer::create(stream, format, options).or_throw()?)
            }
        };
        Ok(Self {
            sink: Some(sink),
            process: std::process::id(),
            poison: None,
            next_row: 0,
            sheets: 0,
            sheet_name: String::new(),
            style: LastStyle::default(),
        })
    }

    /// Starts the Sheet `$name` with the widths in characters of
    /// `$columnWidths`, keyed by 0-based column, and `$defaultColumnWidth`
    /// for the others, shown or hidden as `$visibility` and open first if
    /// `$active`, with `$frozenRows` and `$frozenColumns` that do not scroll,
    /// printed as `$pageOrientation`, closing the previous one (§5.4, §7.2,
    /// §9.0).
    #[php(optional = columnWidths)]
    #[php(defaults(
        visibility = SheetVisibility::Visible,
        active = Coerced(false),
        frozenRows = 0,
        frozenColumns = 0
    ))]
    #[expect(clippy::too_many_arguments, reason = "the addSheet() of §7")]
    fn add_sheet(
        self_: &mut ZendClassObject<Self>,
        name: Coerced<Bytes>,
        columnWidths: Option<&ZendHashTable>,
        defaultColumnWidth: Coerced<Option<f64>>,
        visibility: SheetVisibility,
        active: Coerced<bool>,
        frozenRows: Coerced<i64>,
        frozenColumns: Coerced<i64>,
        pageOrientation: Option<PageOrientation>,
    ) -> PhpResult<SheetWriter> {
        let sheet = guarded(&mut **self_, |writer| {
            // A closed or poisoned Writer comes before the arguments (§8.5).
            let sink = writer.sink()?;
            let widths = sheet_widths(columnWidths)?;
            let Coerced(Bytes(name)) = name;
            let name = utf8(&name, "the name of a Sheet")?;
            let options = sheet_options(
                &widths,
                defaultColumnWidth.0,
                visibility,
                active.0,
                (frozenRows.0, frozenColumns.0),
                pageOrientation,
            )?;
            each!(sink, sink => sink.start_sheet(name, options)).or_throw()?;
            writer.next_row = 0;
            writer.sheets += 1;
            name.clone_into(&mut writer.sheet_name);
            Ok(writer.sheets)
        })?;
        Ok(SheetWriter {
            sheet,
            writer: self_.into_zval(false)?,
            cells: Vec::new(),
        })
    }

    /// Completes the Workbook and renames it over `$path`.
    fn close(&mut self) -> PhpResult<()> {
        guarded(self, |writer| {
            let Some(sink) = writer.sink.take() else {
                return Ok(());
            };
            writer.style = LastStyle::default();
            // A failure has already dropped the Core Writer: buffers,
            // temporary files and the sibling file are gone (§10.4).
            let failure = match sink {
                Sink::File(sink) => sink.finish().err().map(Poison::Core),
                Sink::Stream(sink) => match sink.finish() {
                    Ok(stream) => stream.close().err().map(Poison::Io),
                    Err(error) => Some(Poison::Core(error)),
                },
            };
            let Some(failure) = failure else {
                return Ok(());
            };
            let exception = failure.throw();
            writer.poison = Some(failure);
            Err(exception)
        })
    }

    /// Discards the file of a Writer not closed, with `E_WARNING` (§7.2,
    /// Q17); after a fatal error only `Drop` runs, silently. The child of a
    /// `fork` is silent too: the file stays with its parent (#845).
    #[php(name = "__destruct")]
    fn destruct(&mut self) {
        if self.sink.take().is_some() && self.process == std::process::id() {
            php_error(
                &ErrorType::Warning,
                "the Writer was destroyed without close(): its file is discarded",
            );
        }
    }
}

impl Poisonable for Writer {
    fn poison(&mut self, poison: Poison) {
        self.sink = None;
        self.style = LastStyle::default();
        self.poison = Some(poison);
    }
}

/// The last `Style` object that a Writer or an Editor saw and its `StyleId`:
/// only one, so that the cache does not grow with the rows (§7.2, Q9).
#[derive(Default)]
pub struct LastStyle(Option<(Object<Style>, StyleId)>);

impl LastStyle {
    /// The `StyleId` of `style` if it is the last object.
    pub fn id(&self, style: &Object<Style>) -> Option<StyleId> {
        let address = |object: &Object<Style>| object.zval().object().map(std::ptr::from_ref);
        self.0
            .as_ref()
            .filter(|(last, _)| address(last) == address(style))
            .map(|&(_, id)| id)
    }

    /// Makes `style`, registered as `id`, the last object.
    pub fn keep(&mut self, style: &Object<Style>, id: StyleId) {
        self.0 = Some((style.clone(), id));
    }
}

impl Writer {
    /// The Core Writer, or the `InvalidUsage` of a Writer closed or poisoned
    /// by its `close()` or a panic (Q8, §8.2).
    fn sink(&mut self) -> PhpResult<&mut Sink> {
        if let Some(error) = &self.poison {
            return Err(exception::poisoned(error));
        }
        self.sink
            .as_mut()
            .ok_or_else(|| exception::usage("the Writer is closed"))
    }

    /// The `StyleId` of `style`, registered each time the Writer sees an
    /// object other than the last one, which `add_style` deduplicates: an
    /// error, such as `Strict`'s, comes from there (§7.2, Q9).
    fn style_id(&mut self, style: &Object<Style>) -> Result<StyleId, Refused> {
        if let Some(id) = self.style.id(style) {
            return Ok(id);
        }
        let core = style.get()?.write()?;
        let id = each!(self.sink()?, sink => sink.add_style(core)).or_throw()?;
        self.style.keep(style, id);
        Ok(id)
    }
}

/// The Sheet a Writer is writing.
#[php_class]
#[php(name = "CellStream\\SheetWriter")]
#[php(flags = ClassFlags::Final)]
pub struct SheetWriter {
    /// The `CellStream\Writer`, which this keeps alive.
    writer: Zval,
    /// Its `Writer::sheets` when `addSheet` started it.
    sheet: u32,
    /// The Cells of `addRow`, empty between calls: its capacity stays, so a
    /// wide row does not allocate a MiB each time (#757 24.1a).
    cells: Vec<RowCell<'static>>,
}

/// A Cell of a row: its column, its input and the Style to resolve.
pub type RowCell<'a> = (u16, CellInput<'a>, Option<&'a Object<Style>>);

#[php_impl]
impl SheetWriter {
    /// Writes the row numbered `$at` from 1, or the row after the last one,
    /// keyed by 0-based column in any order (§7.2).
    #[php(optional = style)]
    fn add_row(
        &mut self,
        values: &ZendHashTable,
        style: Option<Object<Style>>,
        at: Coerced<Option<i64>>,
    ) -> PhpResult<()> {
        let mut cells = recycled(std::mem::take(&mut self.cells));
        // A closed or poisoned Writer comes before the arguments (§8.5).
        let result = guarded(self.open_writer()?, |writer| {
            add_row(writer, &mut cells, values, style, at.0)
        });
        self.cells = recycled(cells);
        result
    }

    /// Merges the Cells of `$range` in A1 notation, such as `A1:C2`, before
    /// the first row of the range is written (§5.5, §7.2).
    fn merge_cells(&mut self, range: Coerced<Bytes>) -> PhpResult<()> {
        // A closed or poisoned Writer comes before the arguments (§8.5).
        guarded(self.open_writer()?, |writer| {
            let sink = writer.sink()?;
            let Coerced(range) = range;
            let range = a1_range(&range)?;
            each!(sink, sink => sink.merge_cells(range)).or_throw()
        })
    }
}

/// The 0-based index of the row `number` from 1, the argument `name`.
///
/// # Errors
///
/// `\ValueError` for a number below 1, `LimitExceeded` for one past the last
/// row of the API.
pub fn row_index(name: &str, number: i64) -> PhpResult<u32> {
    if number < 1 {
        return Err(value_error(format!(
            "{name}: {number} is not a row number from 1"
        )));
    }
    u32::try_from(number - 1).map_err(|_| {
        exception::limit_exceeded(&format!(
            "{name}: {number} is past row 4,294,967,296, the last of the API"
        ))
    })
}

/// The empty `buffer` with its allocation, for elements of another lifetime,
/// as `recycled` of the Core.
fn recycled<T, U>(buffer: Vec<T>) -> Vec<U> {
    // In-place collection keeps the allocation of `buffer`.
    buffer.into_iter().filter_map(|_| None).collect()
}

/// `addRow` on the Writer of an open Sheet, with `cells` empty.
fn add_row<'a>(
    writer: &mut Writer,
    cells: &mut Vec<RowCell<'a>>,
    values: &'a ZendHashTable,
    style: Option<Object<Style>>,
    at: Option<i64>,
) -> PhpResult<()> {
    // Before the values, whose errors name it (§8.3).
    let at = at.map(|at| row_index("at", at)).transpose()?;
    let row = match at {
        Some(row) => row,
        None => u32::try_from(writer.next_row).map_err(|_| {
            exception::limit_exceeded("the row after 4,294,967,296 is past the last of the API")
        })?,
    };
    row_cells(cells, values, |e, column| {
        e.at(&writer.sheet_name, Some(row), Some(column))
    })?;
    let row_style = style
        .map(|style| writer.style_id(&style))
        .transpose()
        .map_err(|e| e.at(&writer.sheet_name, Some(row), None))?;
    // In column order, as the Styles were always added (§7.2, Q9).
    for (column, input, style) in cells.iter_mut() {
        if let Some(style) = style {
            let id = writer
                .style_id(style)
                .map_err(|e| e.at(&writer.sheet_name, Some(row), Some(*column)))?;
            input.style = Some(id);
        }
    }
    let sink = writer.sink()?;
    let cells = cells.drain(..).map(|(column, input, _)| (column, input));
    each!(sink, sink => sink.add_row(row, cells, row_style)).or_throw()?;
    writer.next_row = u64::from(row) + 1;
    Ok(())
}

/// Fills the empty `cells` with the array `values` of a row, in column order;
/// `at` places the error of a value.
pub fn row_cells<'a>(
    cells: &mut Vec<RowCell<'a>>,
    values: &'a ZendHashTable,
    at: impl Fn(Refused, u16) -> PhpException,
) -> PhpResult<()> {
    cells.reserve(values.len());
    for (key, value) in values {
        let column = column(&key, "$values")?;
        let (input, style) = input_of(value).map_err(|e| at(e, column))?;
        cells.push((column, input, style));
    }
    // The keys of an array are unique: no scratch buffer of a stable sort.
    cells.sort_unstable_by_key(|&(column, _, _)| column);
    Ok(())
}

impl SheetWriter {
    /// The Writer, or the `InvalidUsage` of a Writer closed or poisoned, or
    /// of a Sheet that `addSheet` closed.
    fn open_writer(&mut self) -> PhpResult<&mut Writer> {
        let writer: &mut Writer = <&mut ZendClassObject<Writer>>::from_zval_mut(&mut self.writer)
            .ok_or("the Writer of the Sheet is gone")?;
        writer.sink()?;
        if writer.sheets != self.sheet {
            return Err(exception::usage(
                "the Sheet is closed: addSheet started another",
            ));
        }
        Ok(writer)
    }
}

/// The 0-based column of `key`, a key of the array `array` (§7.2, Q6).
pub fn column(key: &ArrayKey<'_>, array: &str) -> PhpResult<u16> {
    let &ArrayKey::Long(key) = key else {
        return Err(type_error(format!(
            "the key \"{key}\" of {array} is not an int"
        )));
    };
    if key < 0 {
        return Err(value_error(format!("the key {key} of {array} is negative")));
    }
    u16::try_from(key).map_err(|_| {
        exception::limit_exceeded(&format!(
            "the key {key} of {array} is past column 65,536, the last of the API"
        ))
    })
}

/// The width in characters that `value` of `$columnWidths` says, `None` if it
/// is not a number.
pub fn width(value: &Zval) -> Option<f64> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "an int that loses precision is beyond 0..=255 either way, an InvalidValue"
    )]
    value.double().or_else(|| value.long().map(|w| w as f64))
}

/// The widths of the `$columnWidths` of `addSheet()`.
///
/// # Errors
///
/// Those of [`column`], and `\TypeError` for a width that is not a number.
pub fn sheet_widths(widths: Option<&ZendHashTable>) -> PhpResult<Vec<(u16, f64)>> {
    let widths = widths.into_iter().flatten();
    let widths = widths.map(|(key, value)| {
        let column = column(&key, "$columnWidths")?;
        let width = width(value).ok_or_else(|| {
            type_error(format!(
                "the value of the key {column} of $columnWidths is not an int or a float"
            ))
        })?;
        Ok((column, width))
    });
    widths.collect()
}

/// The options of the Core for the arguments of `addSheet()` after the name.
///
/// # Errors
///
/// Those of [`frozen`] for `$frozenRows` and `$frozenColumns`, here `frozen_panes`.
pub fn sheet_options(
    widths: &[(u16, f64)],
    default_width: Option<f64>,
    visibility: SheetVisibility,
    active: bool,
    frozen_panes: (i64, i64),
    orientation: Option<PageOrientation>,
) -> PhpResult<SheetOptions<'_>> {
    let mut options = SheetOptions::from(widths)
        .visibility(visibility.into())
        .active(active)
        .frozen_panes(
            frozen(frozen_panes.0, u32::MAX, "$frozenRows")?,
            frozen(frozen_panes.1, u16::MAX, "$frozenColumns")?,
        );
    if let Some(width) = default_width {
        options = options.default_column_width(width);
    }
    if let Some(orientation) = orientation {
        options = options.page_orientation(orientation.into());
    }
    Ok(options)
}

/// The Cell of the PHP `value`, a `Cell` or a value of §7.1, and its Style
/// still to register.
pub fn input_of(value: &Zval) -> Result<(CellInput<'_>, Option<&Object<Style>>), Refused> {
    let Some(cell) = <&Cell>::from_zval(value.dereference()) else {
        return Ok((CellInput::new(value_of(value)?), None));
    };
    let (value, formula, style) = cell.written();
    let mut input = CellInput::new(value_of(value)?);
    if let Some(formula) = formula {
        input.formula = Some(utf8(&formula.0, "Cell::$formula")?);
    }
    let (kind, range) = cell.written_array();
    input.array_kind = kind.map(Into::into);
    input.array_range = range.map(a1_range).transpose()?;
    Ok((input, style))
}

/// The range `text` in A1 notation, such as `A1:C2` (§7.2).
pub fn a1_range(text: &Bytes) -> PhpResult<CellRange> {
    // Text that is not UTF-8 is not A1 notation either.
    String::from_utf8_lossy(&text.0)
        .parse()
        .map_err(|error: cellstream::Error| match error.kind() {
            ErrorKind::Usage => value_error(error.to_string()),
            _ => exception::throw(&error),
        })
}

/// The Value of the PHP `value` (§7.1).
pub(crate) fn value_of(value: &Zval) -> Result<Value<'_>, Refused> {
    let value = value.dereference();
    if value.is_null() {
        Ok(Value::Empty)
    } else if let Some(text) = value.zend_str() {
        utf8(text.as_bytes(), "a string").map(Value::String)
    } else if let Some(number) = value.long() {
        if number.unsigned_abs() > cellstream::csv::MAX_EXACT_INTEGER {
            return Err(exception::invalid_value(format!(
                "the int {number} is beyond ±2^53"
            )));
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "exact within ±2^53, checked above"
        )]
        let number = number as f64;
        Ok(Value::Number(number))
    } else if let Some(number) = value.double() {
        Ok(Value::Number(number))
    } else if let Some(flag) = value.bool() {
        Ok(Value::Bool(flag))
    } else if let Some(error) = <&ErrorValue>::from_zval(value) {
        error.write().map(Value::Error)
    } else if let Some(rich_text) = <&RichText>::from_zval(value) {
        rich_text.write().map(Value::RichText)
    } else if let Some(date) = values::instance_of(value, "DateTimeInterface") {
        dates::date_time_of(date).map(Value::DateTime)
    } else if let Some(interval) = values::instance_of(value, "DateInterval") {
        dates::duration_of(interval).map(Value::Duration)
    } else {
        Err(type_error("a value to write has a type §7.1 does not map").into())
    }
}

/// The `count` rows or columns of the `argument` of `addSheet` for the Core,
/// where `max`, the most that its type holds, is past every grid.
///
/// # Errors
///
/// `\ValueError` for a negative count.
fn frozen<T: TryFrom<i64>>(count: i64, max: T, argument: &str) -> PhpResult<T> {
    if count < 0 {
        return Err(value_error(format!("{argument} is negative")));
    }
    Ok(T::try_from(count).unwrap_or(max))
}

/// The `$compression` of `create` for the Core, checked here in every File
/// Format: csv and xls ignore it in the Core (§6, §7.2).
fn level(compression: i64) -> PhpResult<u8> {
    u8::try_from(compression)
        .ok()
        .filter(|level| (1..=9).contains(level))
        .ok_or_else(|| {
            value_error(format!(
                "$compression must be from 1 to 9, {compression} given"
            ))
        })
}

/// The options of the Core for the arguments of `create`, which `convert`
/// takes too, but for the File Format and the Normal font.
///
/// # Errors
///
/// `\ValueError` for an invalid option of `csv` or `compression`; those of
/// `DocumentProperties::write`.
pub fn write_options(
    memory_budget: usize,
    temp_dir: &Path,
    style_fidelity: StyleFidelity,
    properties: Option<&DocumentProperties>,
    csv: Option<&CsvOptions>,
    compression: i64,
) -> PhpResult<WriteOptions> {
    let mut options = WriteOptions::default()
        .memory_budget(memory_budget)
        .temp_dir(temp_dir)
        .style_fidelity(style_fidelity.into())
        .compression(level(compression)?);
    if let Some(properties) = properties {
        options = options.properties(properties.write()?);
    }
    if let Some(csv) = csv {
        options = options.csv(csv.write_options()?);
    }
    Ok(options)
}

/// Checks that `format` can be written with the password of `options`, if
/// there is one.
///
/// # Errors
///
/// An invalid option or two in conflict are a `\ValueError` (§7.2), a
/// password that is too long a `LimitExceeded`.
pub fn check_password(options: &WriteOptions, format: cellstream::Format) -> PhpResult<()> {
    options
        .check_password(format)
        .map_err(|error| match error.kind() {
            ErrorKind::Usage => value_error(error.to_string()),
            _ => exception::throw(&error),
        })
}

/// `options` with the Normal font of the arguments `$normalFont` and
/// `$normalFontSize`, which the csv ignores, even one that is not UTF-8
/// (§5.4).
///
/// # Errors
///
/// `InvalidValue` for a name that is not UTF-8.
pub fn with_normal_font(
    options: WriteOptions,
    format: cellstream::Format,
    name: Option<Bytes>,
    size: Option<f64>,
) -> PhpResult<WriteOptions> {
    if format == cellstream::Format::Csv {
        return Ok(options);
    }
    let name = match name {
        Some(Bytes(name)) => Some(utf8(&name, "$normalFont")?.to_owned()),
        None => None,
    };
    Ok(options.normal_font_parts(name, size))
}

/// The File Format the extension of `path` names (§7.2), given as the argument
/// `argument`.
///
/// # Errors
///
/// `\ValueError` if it names none, to declare with the argument `format`.
pub fn format_of(path: &Path, argument: &str, format: &str) -> PhpResult<cellstream::Format> {
    cellstream::Format::from_path(path).ok_or_else(|| {
        value_error(format!(
            "the extension of {argument} names no Format: declare it with {format}"
        ))
    })
}
