//! `CellStream\Writer` and `CellStream\SheetWriter` (§7): Streaming Write
//! over the Core.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use std::collections::HashMap;
use std::fs::File;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;

use cellstream::{CellInput, CellRange, ErrorKind, StyleId, Value, WriteOptions};
use ext_php_rs::convert::{FromZval, FromZvalMut, IntoZval};
use ext_php_rs::error::php_error;
use ext_php_rs::exception::PhpException;
use ext_php_rs::flags::{ClassFlags, ErrorType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ArrayKey, ZendClassObject, ZendHashTable, ZendObject, Zval};
use ext_php_rs::zend::{ClassEntry, ce};

use crate::enums::{Format, StyleFidelity};
use crate::exception::Poison;
use crate::stream::{self, Stream, Target};
use crate::style::Style;
use crate::values::{self, Bytes, Cell, CsvOptions, DocumentProperties, ErrorValue, Object};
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
    /// The error of a `close()` that failed, or a panic, which poisons
    /// (§7.2, §7.3, §8.2).
    poison: Option<Poison>,
    /// The 0-based row the next `addRow` without `at:` writes, past `u32`
    /// after the last row of the API (§7.2).
    pub(crate) next_row: u64,
    /// How many Sheets `addSheet` started: the last is the open one.
    sheets: u32,
    /// The `StyleId` of each `Style` object seen, keyed by its address,
    /// which the kept object reserves (§7.2, Q9).
    styles: HashMap<usize, (Object<Style>, StyleId)>,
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
    #[php(defaults(styleFidelity = StyleFidelity::Approximate))]
    fn create(
        path: Bytes,
        format: Option<Format>,
        memoryBudget: Option<i64>,
        tempDir: Option<Bytes>,
        styleFidelity: StyleFidelity,
        properties: Option<&DocumentProperties>,
        csv: Option<&CsvOptions>,
    ) -> PhpResult<Self> {
        let mut options = WriteOptions::default()
            .memory_budget(ini::memory_budget(memoryBudget)?)
            .temp_dir(ini::temp_dir(tempDir)?)
            .style_fidelity(styleFidelity.into());
        if let Some(properties) = properties {
            options = options.properties(properties.write()?);
        }
        if let Some(csv) = csv {
            options = options.csv(csv.write_options()?);
        }
        let format = |path: &Path| match format {
            Some(format) => Ok(format.into()),
            None => format_of(path),
        };
        let sink = match stream::target(path.0)? {
            Target::Path(path) => {
                let path = stream::allowed_path(path).map_err(|e| exception::io(&e))?;
                let options = options.format(format(&path)?);
                Sink::File(
                    cellstream::create_path(&path, options).map_err(|e| exception::throw(&e))?,
                )
            }
            Target::Url(url) => {
                let format = format(Path::new(&*url.to_string_lossy()))?;
                let stream = Stream::open(&url, c"wb").map_err(|e| exception::io(&e))?;
                Sink::Stream(
                    cellstream::Writer::create(stream, format, options)
                        .map_err(|e| exception::throw(&e))?,
                )
            }
        };
        Ok(Self {
            sink: Some(sink),
            poison: None,
            next_row: 0,
            sheets: 0,
            styles: HashMap::new(),
        })
    }

    /// Starts the Sheet `$name` with the widths in characters of
    /// `$columnWidths`, keyed by 0-based column, closing the previous one
    /// (§5.4, §7.2).
    #[php(optional = columnWidths)]
    fn add_sheet(
        self_: &mut ZendClassObject<Self>,
        name: Bytes,
        columnWidths: Option<&ZendHashTable>,
    ) -> PhpResult<SheetWriter> {
        let sheet = guarded(self_, |writer| {
            // A closed or poisoned Writer comes before the arguments (§8.5).
            let sink = writer.sink()?;
            let mut widths = Vec::new();
            for (key, width) in columnWidths.into_iter().flatten() {
                let column = column(&key, "$columnWidths")?;
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "an int that loses precision is beyond 0..=255 either way, an InvalidValue"
                )]
                let width = width.double().or_else(|| width.long().map(|w| w as f64));
                let width = width.ok_or_else(|| {
                    type_error(&format!(
                        "the value of the key {column} of $columnWidths is not an int or a float"
                    ))
                })?;
                widths.push((column, width));
            }
            let Bytes(name) = name;
            let name = utf8(&name, "the name of a Sheet")?;
            each!(sink, sink => sink.start_sheet(name, &widths))
                .map_err(|e| exception::throw(&e))?;
            writer.next_row = 0;
            writer.sheets += 1;
            Ok(writer.sheets)
        })?;
        Ok(SheetWriter {
            sheet,
            writer: self_.into_zval(false)?,
        })
    }

    /// Completes the Workbook and renames it over `$path`.
    fn close(&mut self) -> PhpResult<()> {
        guarded(self, |writer| {
            let Some(sink) = writer.sink.take() else {
                return Ok(());
            };
            writer.styles.clear();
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
    /// Q17); after a fatal error only `Drop` runs, silently.
    #[php(name = "__destruct")]
    fn destruct(&mut self) {
        if self.sink.take().is_some() {
            php_error(
                &ErrorType::Warning,
                "the Writer was destroyed without close(): its file is discarded",
            );
        }
    }
}

/// `body` on `writer`, which a panic poisons: its Core Writer is dropped, as
/// by a Writer destroyed without `close()` (§7.3, §8.2).
pub(crate) fn guarded<T>(
    writer: &mut Writer,
    body: impl FnOnce(&mut Writer) -> PhpResult<T>,
) -> PhpResult<T> {
    let payload = match panic::catch_unwind(AssertUnwindSafe(|| body(writer))) {
        Ok(result) => return result,
        Err(payload) => payload,
    };
    let message = payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned());
    writer.sink = None;
    writer.styles.clear();
    let poison = Poison::Panic(message);
    let exception = poison.throw();
    writer.poison = Some(poison);
    Err(exception)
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

    /// The `StyleId` of `style`, registered the first time the Writer sees
    /// the object: an error, such as `Strict`'s, comes from there (§7.2, Q9).
    fn style_id(&mut self, style: &Object<Style>) -> PhpResult<StyleId> {
        let key = style
            .zval()
            .object()
            .map_or(0, |object| std::ptr::from_ref(object) as usize);
        if let Some(&(_, id)) = self.styles.get(&key) {
            return Ok(id);
        }
        let core = style.get()?.write()?;
        let id =
            each!(self.sink()?, sink => sink.add_style(core)).map_err(|e| exception::throw(&e))?;
        self.styles.insert(key, (style.clone(), id));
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
}

#[php_impl]
impl SheetWriter {
    /// Writes the row numbered `$at` from 1, or the row after the last one,
    /// keyed by 0-based column in any order (§7.2).
    #[php(optional = style)]
    fn add_row(
        &mut self,
        values: &ZendHashTable,
        style: Option<Object<Style>>,
        at: Option<i64>,
    ) -> PhpResult<()> {
        // A closed or poisoned Writer comes before the arguments (§8.5).
        guarded(self.open_writer()?, |writer| {
            add_row(writer, values, style, at)
        })
    }

    /// Merges the Cells of `$range` in A1 notation, such as `A1:C2`, before
    /// the first row of the range is written (§5.5, §7.2).
    fn merge_cells(&mut self, range: Bytes) -> PhpResult<()> {
        // A closed or poisoned Writer comes before the arguments (§8.5).
        guarded(self.open_writer()?, |writer| {
            let sink = writer.sink()?;
            let Bytes(range) = range;
            // Text that is not UTF-8 is not A1 notation either.
            let range = String::from_utf8_lossy(&range)
                .parse::<CellRange>()
                .map_err(|error| match error.kind() {
                    ErrorKind::Usage => PhpException::new(error.to_string(), 0, ce::value_error()),
                    _ => exception::throw(&error),
                })?;
            each!(sink, sink => sink.merge_cells(range)).map_err(|e| exception::throw(&e))
        })
    }
}

/// `addRow` on the Writer of an open Sheet.
fn add_row(
    writer: &mut Writer,
    values: &ZendHashTable,
    style: Option<Object<Style>>,
    at: Option<i64>,
) -> PhpResult<()> {
    let at = match at {
        Some(at) if at < 1 => {
            return Err(PhpException::new(
                format!("at: {at} is not a row number from 1"),
                0,
                ce::value_error(),
            ));
        }
        Some(at) => Some(u32::try_from(at - 1).map_err(|_| {
            exception::limit_exceeded(&format!(
                "at: {at} is past row 4,294,967,296, the last of the API"
            ))
        })?),
        None => None,
    };
    let mut cells = Vec::with_capacity(values.len());
    for (key, value) in values {
        let column = column(&key, "$values")?;
        let (input, style) = input_of(value)?;
        cells.push((column, input, style));
    }
    cells.sort_by_key(|&(column, _, _)| column);
    let row = match at {
        Some(row) => row,
        None => u32::try_from(writer.next_row).map_err(|_| {
            exception::limit_exceeded("the row after 4,294,967,296 is past the last of the API")
        })?,
    };
    let row_style = style.map(|style| writer.style_id(&style)).transpose()?;
    let cells = cells
        .into_iter()
        .map(|(column, input, style)| {
            Ok(match style {
                Some(style) => (column, input.with_style(writer.style_id(style)?)),
                None => (column, input),
            })
        })
        .collect::<PhpResult<Vec<_>>>()?;
    let sink = writer.sink()?;
    each!(sink, sink => sink.add_row(row, cells, row_style)).map_err(|e| exception::throw(&e))?;
    writer.next_row = u64::from(row) + 1;
    Ok(())
}

impl SheetWriter {
    /// The Writer, or the `InvalidUsage` of a Writer closed or poisoned, or
    /// of a Sheet that `addSheet` closed.
    fn open_writer(&mut self) -> PhpResult<&mut ZendClassObject<Writer>> {
        let writer = <&mut ZendClassObject<Writer>>::from_zval_mut(&mut self.writer)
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
fn column(key: &ArrayKey<'_>, array: &str) -> PhpResult<u16> {
    let &ArrayKey::Long(key) = key else {
        return Err(type_error(&format!(
            "the key \"{key}\" of {array} is not an int"
        )));
    };
    if key < 0 {
        return Err(PhpException::new(
            format!("the key {key} of {array} is negative"),
            0,
            ce::value_error(),
        ));
    }
    u16::try_from(key).map_err(|_| {
        exception::limit_exceeded(&format!(
            "the key {key} of {array} is past column 65,536, the last of the API"
        ))
    })
}

/// The Cell of the PHP `value`, a `Cell` or a value of §7.1, and its Style
/// still to register.
fn input_of(value: &Zval) -> PhpResult<(CellInput<'_>, Option<&Object<Style>>)> {
    let Some(cell) = <&Cell>::from_zval(value.dereference()) else {
        return Ok((CellInput::new(value_of(value)?), None));
    };
    let (value, formula, style) = cell.written();
    let input = CellInput::new(value_of(value)?);
    let input = match formula {
        Some(formula) => input.with_formula(formula),
        None => input,
    };
    Ok((input, style))
}

/// The Value of the PHP `value` (§7.1).
fn value_of(value: &Zval) -> PhpResult<Value<'_>> {
    let value = value.dereference();
    if value.is_null() {
        Ok(Value::Empty)
    } else if let Some(text) = value.zend_str() {
        utf8(text.as_bytes(), "a string").map(Value::String)
    } else if let Some(number) = value.long() {
        if number.unsigned_abs() > 1 << 53 {
            return Err(exception::invalid_value(&format!(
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
        Ok(Value::Error(error.into()))
    } else if let Some(date) = instance_of(value, "DateTimeInterface") {
        values::date_time_of(date).map(Value::DateTime)
    } else if let Some(interval) = instance_of(value, "DateInterval") {
        values::duration_of(interval).map(Value::Duration)
    } else {
        Err(type_error(
            "a value of $values has a type §7.1 does not map",
        ))
    }
}

/// The object of `value` if it is a `class`.
fn instance_of<'a>(value: &'a Zval, class: &str) -> Option<&'a ZendObject> {
    let class = ClassEntry::try_find(class)?;
    value.object().filter(|object| object.instance_of(class))
}

/// `bytes` as text, or the `InvalidValue` of `what` that is not UTF-8
/// (§7.1, user decision).
fn utf8<'a>(bytes: &'a [u8], what: &str) -> PhpResult<&'a str> {
    std::str::from_utf8(bytes)
        .map_err(|_| exception::invalid_value(&format!("{what} is not UTF-8")))
}

/// The File Format the extension of `path` names (§7.2).
fn format_of(path: &Path) -> PhpResult<cellstream::Format> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("csv") => Ok(cellstream::Format::Csv),
        Some("xls") => Ok(cellstream::Format::Xls),
        Some("xlsx") => Ok(cellstream::Format::Xlsx),
        Some("ods") => Ok(cellstream::Format::Ods),
        _ => Err(PhpException::new(
            "the extension of $path names no Format: declare it with $format".into(),
            0,
            ce::value_error(),
        )),
    }
}

fn type_error(message: &str) -> PhpException {
    PhpException::new(message.into(), 0, ce::type_error())
}
