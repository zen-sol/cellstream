//! Export of the data of a Workbook to a format that is no File Format, one
//! function for each (spec §6, #645).
//!
//! Only the Values go there, one row at a time in constant memory: Styles,
//! column widths and merged ranges are ignored. The Sheet is read twice, the
//! first time for its widest row, so that every row has the same fields.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};

use crate::convert::{LossLog, check_paths, find_worksheet, open_source, open_unprotected};
use crate::error::column_name;
use crate::memory::Charge;
use crate::output::{PendingRename, SiblingFile};
use crate::{
    CellRef, ConversionReport, Error, ErrorKind, Format, Location, LossReason, ReadOptions, Reader,
    Result, RowRef, SheetSelector, Value, csv, open_path,
};

/// Options of every export.
///
/// # Examples
///
/// ```
/// use cellstream::ReadOptions;
/// use cellstream::export::ExportOptions;
///
/// let options = ExportOptions::default()
///     .read(ReadOptions::default().password("secret"))
///     .remove_password(true)
///     .strict(true);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    read: ReadOptions,
    strict: bool,
    remove_password: bool,
}

impl ExportOptions {
    /// The options to read the source.
    #[must_use]
    pub fn read(mut self, options: ReadOptions) -> Self {
        self.read = options;
        self
    }

    /// Makes the first loss an error, instead of a line of the report, but
    /// for the [`unread_contents`](ConversionReport::unread_contents). Off by
    /// default.
    #[must_use]
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Exports a source with a password, whose content anyone can then read:
    /// without this it is an error. It changes nothing for a source without
    /// a password. Off by default.
    #[must_use]
    pub fn remove_password(mut self, remove_password: bool) -> Self {
        self.remove_password = remove_password;
        self
    }
}

/// Exports one Sheet of the Workbook at `from` to a new JSON file at `to`.
///
/// `header_row` is the 0-based row with the names of the fields: the rows
/// below it are exported, the ones above are not. With `None` there is no
/// header, and every row is exported. A column without a name has its letter
/// (`B`), and a name already used has a number (`Total_2`).
///
/// Every row has all the fields, `null` for an empty Cell; an empty row is
/// left out. The `row` is the number that Excel shows, from 1:
///
/// ```json
/// {"sheets": [{"name": "Orders", "rows": [
///   {"row": 2, "values": {"Customer": "Ada", "Total": 12.5}}
/// ]}]}
/// ```
///
/// Dates are in ISO 8601 (`2026-12-25T10:30:00`), Durations as `36:30:00`,
/// Numbers as in a csv. An Error Value is `null`, and a loss of the report.
/// As with [`create_path`](crate::create_path), `to` never holds a partial
/// file, and an existing one stays intact if anything fails.
///
/// # Errors
///
/// - [`ErrorKind::Usage`] if `from` and `to` are the same file, for a `sheet`
///   that is not there or is not a worksheet, or for a `from` with a password
///   without [`remove_password`](ExportOptions::remove_password);
/// - with [`strict`](ExportOptions::strict), the first loss;
/// - those of [`open_path`](crate::open_path) and of the methods of
///   [`Reader`], and [`ErrorKind::Io`] if `to` cannot be written.
///
/// # Examples
///
/// ```
/// use cellstream::export::{self, ExportOptions};
///
/// let dir = std::env::temp_dir();
/// let from = dir.join("cellstream-doc-export.csv");
/// let to = dir.join("cellstream-doc-export.json");
/// std::fs::write(&from, "Customer,City\r\nAda,Rome\r\n")?;
///
/// export::json(&from, &to, 0, Some(0), ExportOptions::default())?;
/// let json = std::fs::read_to_string(&to)?;
/// assert!(json.contains(r#"{"row": 2, "values": {"Customer": "Ada", "City": "Rome"}}"#));
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn json<'a>(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    sheet: impl Into<SheetSelector<'a>>,
    header_row: Option<u32>,
    options: ExportOptions,
) -> Result<ConversionReport> {
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    let index = find_worksheet(source.reader.sheets()?, sheet.into())?;
    let mut out = Output::create(to.as_ref())?;
    out.text("{\"sheets\": [")?;
    let table = source.table(index, header_row)?;
    out.text("{\"name\": ")?;
    out.json_string(&table.sheet)?;
    out.text(", \"rows\": [")?;
    let mut first = true;
    source.rows(&table, |row, log| {
        out.text(if first { "\n" } else { ",\n" })?;
        first = false;
        let number = u64::from(row.index()) + 1;
        out.text(&format!("  {{\"row\": {number}, \"values\": {{"))?;
        table.fields(row, |column, name, cell| {
            if column > 0 {
                out.text(", ")?;
            }
            out.json_string(name)?;
            out.text(": ")?;
            let value = cell.map_or(Value::Empty, |cell| cell.value());
            if let Value::Error(code) = &value {
                table.lose_error(log, code.code(), row.index(), column)?;
            }
            out.json_value(&value)
        })?;
        out.text("}}")
    })?;
    out.text("\n]}]}\n")?;
    source.log.count_unread(&mut source.reader)?;
    out.finish()?;
    Ok(source.log.report)
}

/// The Workbook an export reads, and what it loses.
struct Source {
    path: PathBuf,
    read: ReadOptions,
    reader: Reader<File>,
    log: LossLog,
}

impl Source {
    /// Opens `from` for an export to `to`, which has no password.
    ///
    /// # Errors
    ///
    /// Those of [`open_source`], and [`ErrorKind::Usage`] for the same file
    /// twice or for a password that `options` do not remove.
    fn open(from: &Path, to: &Path, options: ExportOptions) -> Result<Self> {
        check_paths(from, to)?;
        let log = LossLog::new(options.strict, options.read.common.memory_budget)?;
        let read = options.read;
        let reader = if options.remove_password {
            open_source(from, read.clone())?
        } else {
            open_unprotected(
                from,
                read.clone(),
                "the source has a password and an export has none: choose to remove the password",
            )?
        };
        Ok(Self {
            path: from.to_path_buf(),
            read,
            reader,
            log,
        })
    }

    /// Reads the Sheet at `index` to its end for its widest row and the names
    /// of its fields, those of `header_row` if there is one.
    fn table(&mut self, index: usize, header_row: Option<u32>) -> Result<Table> {
        let sheet = self.reader.sheets()?.get(index);
        let sheet = sheet.map_or_else(String::new, |sheet| sheet.name().to_owned());
        self.reader.select_sheet(index)?;
        let mut header = Vec::new();
        let mut charge = Charge::default();
        let mut width = 0;
        while let Some(row) = self.reader.next_row()? {
            if header_row.is_some_and(|header| row.index() < header) {
                continue;
            }
            let columns = filled(&row).last().map_or(0, |(column, _)| column + 1);
            width = width.max(columns);
            if header_row == Some(row.index()) {
                for (column, cell) in filled(&row) {
                    let mut text = String::new();
                    value_text(&cell.value(), &mut text)?;
                    // The text here and in the names, and the entry of a map.
                    let bytes = text.len().saturating_mul(2).saturating_add(NAME_ESTIMATE);
                    charge.add(&mut self.log.budget, bytes)?;
                    header.push((column, text));
                }
            }
        }
        charge.add(&mut self.log.budget, width.saturating_mul(NAME_ESTIMATE))?;
        Ok(Table {
            index,
            sheet,
            header_row,
            names: field_names(header, width),
        })
    }

    /// Gives to `write` the rows of `table` that are not empty, in order.
    fn rows(
        &mut self,
        table: &Table,
        mut write: impl FnMut(&RowRef<'_>, &mut LossLog) -> Result<()>,
    ) -> Result<()> {
        // A csv is read once: again from its start, it is opened again.
        if matches!(self.reader, Reader::Csv(_)) {
            self.reader = open_path(&self.path, self.read.clone().format(Format::Csv))?;
        }
        self.reader.select_sheet(table.index)?;
        while let Some(row) = self.reader.next_row()? {
            let above = table.header_row.is_some_and(|header| row.index() <= header);
            if !above && filled(&row).next().is_some() {
                write(&row, &mut self.log)?;
            }
        }
        Ok(())
    }
}

/// Bytes counted for the name of a field besides its text: the `String` here
/// and in the map that finds the double ones, with their allocations.
const NAME_ESTIMATE: usize = 128;

/// A Sheet as the table of an export.
struct Table {
    index: usize,
    sheet: String,
    header_row: Option<u32>,
    /// The names of the fields, one for each column from the first.
    names: Vec<String>,
}

impl Table {
    /// Gives to `write` each field of `row`: its column, its name and its
    /// Cell, if the row has one.
    fn fields<'r>(
        &self,
        row: &RowRef<'r>,
        mut write: impl FnMut(usize, &str, Option<CellRef<'r>>) -> Result<()>,
    ) -> Result<()> {
        let mut cells = row.cells().peekable();
        for (column, name) in self.names.iter().enumerate() {
            let cell = cells.next_if(|&(at, _)| usize::from(at) == column);
            write(column, name, cell.map(|(_, cell)| cell))?;
        }
        Ok(())
    }

    /// Reports the Error Value `code` of a Cell, which becomes `null`.
    fn lose_error(&self, log: &mut LossLog, code: &str, row: u32, column: usize) -> Result<()> {
        let at = Location::default()
            .with_sheet(&self.sheet)
            .with_row(row)
            .with_column(u16::try_from(column).unwrap_or(u16::MAX));
        let message = format!("an export has no Error Values: {code} becomes null");
        let error = Error::new(ErrorKind::InvalidValue, message).with_location(at);
        log.add(LossReason::ErrorValue, error)
    }
}

/// The Cells of `row` that are not empty, by their 0-based column; one with a
/// Style only is empty, one with a Formula is not.
fn filled<'r>(row: &RowRef<'r>) -> impl Iterator<Item = (usize, CellRef<'r>)> {
    row.cells()
        .filter(|(_, cell)| cell.has_formula() || !matches!(cell.value(), Value::Empty))
        .map(|(column, cell)| (usize::from(column), cell))
}

/// The names of `width` fields from the texts of `header`, in increasing
/// columns: a column without a text has its letter, and a name already used
/// the first number that gives one no other column has.
fn field_names(header: Vec<(usize, String)>, width: usize) -> Vec<String> {
    let mut header = header.into_iter().peekable();
    let mut names: Vec<String> = (0..width)
        .map(|column| {
            let text = header.next_if(|(at, _)| *at == column);
            text.map(|(_, text)| text)
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| column_name(u16::try_from(column).unwrap_or(u16::MAX)))
        })
        .collect();
    // Of each name the last number given to it, 0 before its first column.
    let mut numbers: HashMap<String, u32> = names.iter().map(|name| (name.clone(), 0)).collect();
    for name in &mut names {
        let mut number = numbers.get(name).copied().unwrap_or_default();
        let mut unique = name.clone();
        while number > 0 && numbers.contains_key(&unique) {
            number += 1;
            unique = format!("{name}_{number}");
        }
        numbers.insert(std::mem::replace(name, unique.clone()), number.max(1));
        numbers.entry(unique).or_insert(1);
    }
    names
}

/// Appends to `out` the text of `value` in an export: that of a csv, with the
/// `T` of ISO 8601 in a date with a time, and the code of an Error Value.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for a Number that is not finite.
fn value_text(value: &Value<'_>, out: &mut String) -> Result<()> {
    if let Value::Error(error) = value {
        out.push_str(error.code());
        return Ok(());
    }
    let start = out.len();
    csv::value_text(value, '.', out)?;
    if matches!(value, Value::DateTime(_)) {
        // After the 10 characters of the date.
        out.replace_range(start + 10..=start + 10, "T");
    }
    Ok(())
}

/// The file an export writes, which takes its place at `finish`.
struct Output {
    sink: BufWriter<File>,
    rename: PendingRename,
    /// The text of a Value other than a String, reused: a few bytes.
    scratch: String,
}

impl Output {
    fn create(path: &Path) -> Result<Self> {
        let (file, rename) = SiblingFile::create(path)?.split();
        Ok(Self {
            sink: BufWriter::new(file),
            rename,
            scratch: String::new(),
        })
    }

    fn text(&mut self, text: &str) -> Result<()> {
        self.sink
            .write_all(text.as_bytes())
            .map_err(|e| Error::io("cannot write the output", e))
    }

    /// Writes `text` as a string of JSON, RFC 8259 §7.
    fn json_string(&mut self, text: &str) -> Result<()> {
        self.text("\"")?;
        let mut rest = text;
        while let Some(at) = rest.find(|c: char| c < ' ' || c == '"' || c == '\\') {
            let (plain, special) = rest.split_at(at);
            self.text(plain)?;
            let mut chars = special.chars();
            match chars.next() {
                Some('"') => self.text("\\\"")?,
                Some('\\') => self.text("\\\\")?,
                Some('\n') => self.text("\\n")?,
                Some('\r') => self.text("\\r")?,
                Some('\t') => self.text("\\t")?,
                Some(control) => self.text(&format!("\\u{:04x}", u32::from(control)))?,
                None => {}
            }
            rest = chars.as_str();
        }
        self.text(rest)?;
        self.text("\"")
    }

    /// Writes `value` in JSON: an Error Value is `null`.
    fn json_value(&mut self, value: &Value<'_>) -> Result<()> {
        if let Some(text) = value.text() {
            return self.json_string(text);
        }
        let mut text = std::mem::take(&mut self.scratch);
        text.clear();
        match value {
            Value::Empty | Value::Error(_) => text.push_str("null"),
            Value::Bool(bool) => {
                let _ = write!(text, "{bool}");
            }
            // The text of a csv is a number of JSON too, RFC 8259 §6.
            Value::Number(_) => value_text(value, &mut text)?,
            _ => {
                text.push('"');
                value_text(value, &mut text)?;
                text.push('"');
            }
        }
        self.text(&text)?;
        self.scratch = text;
        Ok(())
    }

    /// Puts the file in its place.
    fn finish(self) -> Result<()> {
        let file = self
            .sink
            .into_inner()
            .map_err(|e| Error::io("cannot write the output", e.into_error()))?;
        self.rename.persist(&file)
    }
}
