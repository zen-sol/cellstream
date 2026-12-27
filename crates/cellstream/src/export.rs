//! Export of the data of a Workbook to a format that is no File Format, one
//! function for each (spec §6, #645).
//!
//! Only the Values go there, and the Formulas where the format has a place for
//! them, one row at a time in constant memory: Styles, column widths and
//! merged ranges are ignored. Each Sheet is read twice, the first time for its
//! widest row, so that every row has the same fields.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};

use crate::CsvOptions;
use crate::convert::{
    LossLog, check_paths, find_worksheet, no_worksheet, open_source, open_unprotected,
};
use crate::error::column_name;
use crate::memory::Charge;
use crate::output::{PendingRename, SiblingFile};
use crate::xml::{is_xml_char, push_attribute, push_text};
use crate::{
    CellRef, ConversionReport, Error, ErrorKind, Format, Location, LossReason, ReadOptions, Reader,
    Result, RowRef, SheetKind, SheetSelector, Value, csv, open_path,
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
    values_only: bool,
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

    /// Exports the Cached Results without the Formulas, which are then not a
    /// loss. Off by default: the Formulas are then written by the formats
    /// that have a place for them, as [`json`], and each one is a loss of the
    /// others, as [`tsv`].
    #[must_use]
    pub fn values_only(mut self, values_only: bool) -> Self {
        self.values_only = values_only;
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

/// Exports the Workbook at `from` to a new JSON file at `to`: the worksheet
/// `sheet`, or with `None` all of them, the hidden ones too; the Sheets of
/// another kind, such as a chart, are then left out, a loss of the report.
///
/// `header_row`, the same for every Sheet, is the 0-based row with the names
/// of the fields: the rows below it are exported, the ones above are not. With
/// `None` there is no header, and every row is exported. A column without a
/// name has its letter (`B`), and a name already used has a number
/// (`Total_2`).
///
/// Every row has all the fields, `null` for an empty Cell; an empty row is
/// left out. The `row` is the number that Excel shows, from 1, and `formulas`
/// is only in the rows that have one, without
/// [`values_only`](ExportOptions::values_only):
///
/// ```json
/// {"sheets": [{"name": "Orders", "rows": [
///   {"row": 2, "values": {"Customer": "Ada", "Total": 12.5}, "formulas": {"Total": "=B2*C2"}}
/// ]}]}
/// ```
///
/// A Formula that cannot be read is a loss, and its Cell keeps the Value. An
/// array Formula has its text only, and one in the header only gives the name:
/// neither is a loss.
/// Dates are in ISO 8601 (`2026-12-25T10:30:00`), Durations as `36:30:00`,
/// Numbers as in a csv. An Error Value is `null`, and a loss of the report.
/// As with [`create_path`](crate::create_path), `to` never holds a partial
/// file, and an existing one stays intact if anything fails.
///
/// # Errors
///
/// - [`ErrorKind::Usage`] if `from` and `to` are the same file, for a `sheet`
///   that is not there or is not a worksheet, for a Workbook without
///   worksheets, or for a `from` with a password without
///   [`remove_password`](ExportOptions::remove_password);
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
/// export::json(&from, &to, None, Some(0), ExportOptions::default())?;
/// let json = std::fs::read_to_string(&to)?;
/// assert!(json.contains(r#"{"row": 2, "values": {"Customer": "Ada", "City": "Rome"}}"#));
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn json(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    sheet: Option<SheetSelector<'_>>,
    header_row: Option<u32>,
    options: ExportOptions,
) -> Result<ConversionReport> {
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    let sheets = source.worksheets(sheet)?;
    let mut out = Output::create(to.as_ref())?;
    out.text("{\"sheets\": [")?;
    for (at, index) in sheets.into_iter().enumerate() {
        let table = source.table(index, header_row)?;
        out.text(if at == 0 { "" } else { ", " })?;
        out.text("{\"name\": ")?;
        out.json_string(&table.sheet)?;
        out.text(", \"rows\": [")?;
        let mut first = true;
        source.rows(table, |table, row, log| {
            out.text(if first { "\n" } else { ",\n" })?;
            first = false;
            let number = u64::from(row.index()) + 1;
            out.text(&format!("  {{\"row\": {number}, \"values\": "))?;
            out.json_object(table, row, log)?;
            let mut formulas = false;
            table.fields(row, |column, name, cell| {
                let Some(formula) = table.formula(log, cell, row.index(), column)? else {
                    return Ok(());
                };
                let before = if formulas { ", " } else { ", \"formulas\": {" };
                formulas = true;
                out.text(before)?;
                out.json_string(name)?;
                out.text(": ")?;
                out.json_string(&formula)
            })?;
            out.text(if formulas { "}}" } else { "}" })
        })?;
        out.text("\n]}")?;
    }
    out.text("]}\n")?;
    source.log.count_unread(&mut source.reader)?;
    out.finish()?;
    Ok(source.log.report)
}

/// Exports the worksheet `sheet` of the Workbook at `from` to a new JSON Lines
/// file at `to`: one object for each row, on its own line.
///
/// ```json
/// {"Customer": "Ada", "Total": 12.5}
/// ```
///
/// The header, the names of the fields, the Values and the file at `to` are
/// those of [`json`]. The format has no place for Formulas: each one below the
/// header is a loss of the report, without
/// [`values_only`](ExportOptions::values_only), and its Cell has the Value.
///
/// # Errors
///
/// Those of [`json`].
///
/// # Examples
///
/// ```
/// use cellstream::export::{self, ExportOptions};
///
/// let dir = std::env::temp_dir();
/// let from = dir.join("cellstream-doc-lines.csv");
/// let to = dir.join("cellstream-doc-lines.jsonl");
/// std::fs::write(&from, "Customer,City\r\nAda,Rome\r\n")?;
///
/// export::json_lines(&from, &to, 0.into(), Some(0), ExportOptions::default())?;
/// let lines = std::fs::read_to_string(&to)?;
/// assert_eq!(lines, "{\"Customer\": \"Ada\", \"City\": \"Rome\"}\n");
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn json_lines(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    sheet: SheetSelector<'_>,
    header_row: Option<u32>,
    options: ExportOptions,
) -> Result<ConversionReport> {
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    let table = source.one_table(sheet, header_row)?;
    let mut out = Output::create(to.as_ref())?;
    source.rows(table, |table, row, log| {
        table.lose_formulas(log, row)?;
        out.json_object(table, row, log)?;
        out.text("\n")
    })?;
    source.log.count_unread(&mut source.reader)?;
    out.finish()?;
    Ok(source.log.report)
}

/// Exports the worksheet `sheet` of the Workbook at `from` to a new TSV file
/// at `to`, in UTF-8: a line for each row, with its fields separated by tabs.
///
/// With a `header_row` the first line has the names of the fields; with `None`
/// there are the rows only. A field is between quotes as in a csv: with a tab,
/// a line end or a quote in it, or a space at one end. A line ends with CR LF.
///
/// The header, the Values and the file at `to` are those of [`json`], but a
/// boolean is `TRUE` or `FALSE`, and an empty Cell or an Error Value an empty
/// field. A text is written as it is, also one that starts with `=`, which a
/// spreadsheet reads as a Formula. The format has no place for Formulas: each
/// one below the header is a loss of the report, without
/// [`values_only`](ExportOptions::values_only), and its Cell has the Value.
///
/// # Errors
///
/// Those of [`json`].
///
/// # Examples
///
/// ```
/// use cellstream::export::{self, ExportOptions};
///
/// let dir = std::env::temp_dir();
/// let from = dir.join("cellstream-doc-tsv.csv");
/// let to = dir.join("cellstream-doc-tsv.tsv");
/// std::fs::write(&from, "Customer,City\r\nAda,Rome\r\n")?;
///
/// export::tsv(&from, &to, 0.into(), Some(0), ExportOptions::default())?;
/// assert_eq!(std::fs::read_to_string(&to)?, "Customer\tCity\r\nAda\tRome\r\n");
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn tsv(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    sheet: SheetSelector<'_>,
    header_row: Option<u32>,
    options: ExportOptions,
) -> Result<ConversionReport> {
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    let table = source.one_table(sheet, header_row)?;
    let mut out = Output::create(to.as_ref())?;
    // The quoting of a csv, whose first field is protected from `ID` and
    // `sep=`.
    let text = csv::Text::new(&CsvOptions::default().delimiter('\t'));
    let mut first = true;
    if header_row.is_some() && !table.names.is_empty() {
        for (column, name) in table.names.iter().enumerate() {
            out.tsv_field(&text, column, &Value::String(name), first)?;
        }
        out.text("\r\n")?;
        first = false;
    }
    source.rows(table, |table, row, log| {
        table.lose_formulas(log, row)?;
        table.fields(row, |column, _, cell| {
            let value = table.value(log, cell, row.index(), column)?;
            out.tsv_field(&text, column, &value, first)
        })?;
        first = false;
        out.text("\r\n")
    })?;
    source.log.count_unread(&mut source.reader)?;
    out.finish()?;
    Ok(source.log.report)
}

/// Exports the Workbook at `from` to a new Markdown file at `to`, in UTF-8: for
/// each worksheet its name as a title and then a table of GitHub Flavored
/// Markdown. `sheet` chooses them as in [`json`].
///
/// ```text
/// ## Orders
///
/// | Customer | Total |
/// | --- | --- |
/// | Ada | 12.5 |
/// ```
///
/// The first line of a table has the names of the fields, and with `None` as
/// `header_row` the letters of the columns. A Sheet without rows has that line
/// only, and one without columns the title only.
///
/// The header, the Values and the file at `to` are those of [`json`], but a
/// boolean is `TRUE` or `FALSE`, and an empty Cell or an Error Value an empty
/// field. So that a text is seen as it is in the Cell, a line end is `<br>`,
/// and ``\ ` * _ [ ] < & ~ |`` have `\` before them, and in a title also `#`;
/// a `_` between two letters or digits is left alone. The format has no place
/// for Formulas: each one below the header is a loss of the report, without
/// [`values_only`](ExportOptions::values_only), and its Cell has the Value.
///
/// # Errors
///
/// Those of [`json`].
///
/// # Examples
///
/// ```
/// use cellstream::export::{self, ExportOptions};
///
/// let dir = std::env::temp_dir();
/// let from = dir.join("cellstream-doc-markdown.csv");
/// let to = dir.join("cellstream-doc-markdown.md");
/// std::fs::write(&from, "Customer,City\r\nAda,Rome\r\n")?;
///
/// export::markdown(&from, &to, None, Some(0), ExportOptions::default())?;
/// let markdown = std::fs::read_to_string(&to)?;
/// assert!(markdown.ends_with("| Customer | City |\n| --- | --- |\n| Ada | Rome |\n"));
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn markdown(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    sheet: Option<SheetSelector<'_>>,
    header_row: Option<u32>,
    options: ExportOptions,
) -> Result<ConversionReport> {
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    let sheets = source.worksheets(sheet)?;
    let mut out = Output::create(to.as_ref())?;
    for (at, index) in sheets.into_iter().enumerate() {
        let table = source.table(index, header_row)?;
        out.text(if at == 0 { "## " } else { "\n## " })?;
        out.markdown(&table.sheet, true)?;
        out.text("\n")?;
        if !table.names.is_empty() {
            out.text("\n|")?;
            for name in &table.names {
                out.text(" ")?;
                out.markdown(name, false)?;
                out.text(" |")?;
            }
            out.text("\n|")?;
            for _ in &table.names {
                out.text(" --- |")?;
            }
            out.text("\n")?;
        }
        source.rows(table, |table, row, log| {
            table.lose_formulas(log, row)?;
            out.text("|")?;
            table.fields(row, |column, _, cell| {
                let value = table.value(log, cell, row.index(), column)?;
                out.text(" ")?;
                out.markdown_value(&value)?;
                out.text(" |")
            })?;
            out.text("\n")
        })?;
    }
    source.log.count_unread(&mut source.reader)?;
    out.finish()?;
    Ok(source.log.report)
}

/// Exports the worksheet `sheet` of the Workbook at `from` to a new XML file at
/// `to`, in UTF-8: an element for each row, on its own line, with a `value` for
/// each field.
///
/// ```xml
/// <sheet name="Orders">
/// <row number="2"><value name="Customer" type="string">Ada</value><value name="Total" type="number" formula="=B2*C2">12.5</value><value name="Note" type="null"/></row>
/// </sheet>
/// ```
///
/// The `type` is `string`, `number`, `null`, `boolean` (`true` or `false`),
/// `date`, `datetime` or `duration`. The header, the names of the fields, the
/// Values, the Formulas and the file at `to` are those of [`json`].
///
/// XML 1.0 cannot hold some characters, as most control characters: in the
/// name of the Sheet or of a field each one becomes U+FFFD, a Value with one
/// is `null`, and a Formula with one is not written. Each of them is a loss of
/// the report.
///
/// # Errors
///
/// Those of [`json`].
///
/// # Examples
///
/// ```
/// use cellstream::export::{self, ExportOptions};
///
/// let dir = std::env::temp_dir();
/// let from = dir.join("cellstream-doc-xml.csv");
/// let to = dir.join("cellstream-doc-xml.xml");
/// std::fs::write(&from, "Customer\r\nAda\r\n")?;
///
/// export::xml(&from, &to, 0.into(), Some(0), ExportOptions::default())?;
/// let xml = std::fs::read_to_string(&to)?;
/// assert!(xml.contains(r#"<value name="Customer" type="string">Ada</value>"#));
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn xml(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    sheet: SheetSelector<'_>,
    header_row: Option<u32>,
    options: ExportOptions,
) -> Result<ConversionReport> {
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    let mut table = source.one_table(sheet, header_row)?;
    let mut name = table.sheet.clone();
    let location = Location::default().with_sheet(&table.sheet);
    xml_name(&mut source.log, &mut name, location)?;
    // Without a header the names are letters, which XML holds.
    if let Some(header) = header_row {
        let mut names = std::mem::take(&mut table.names);
        for (column, name) in names.iter_mut().enumerate() {
            xml_name(&mut source.log, name, table.location(header, column))?;
        }
        // Two names can now be the same.
        let width = names.len();
        table.names = field_names(names.into_iter().enumerate().collect(), width);
    }
    let mut out = Output::create(to.as_ref())?;
    out.text("<sheet name=\"")?;
    out.xml(&name, push_attribute)?;
    out.text("\">\n")?;
    source.rows(table, |table, row, log| {
        let number = u64::from(row.index()) + 1;
        out.text(&format!("<row number=\"{number}\">"))?;
        table.fields(row, |column, name, cell| {
            let at = || table.location(row.index(), column);
            let mut value = table.value(log, cell, row.index(), column)?;
            if value.text().is_some_and(|text| !is_xml_text(text)) {
                let message = "XML cannot hold a character of the Value: it becomes null";
                let error = Error::new(ErrorKind::InvalidValue, message).with_location(at());
                log.add(LossReason::Character, error)?;
                value = Value::Empty;
            }
            let mut formula = table.formula(log, cell, row.index(), column)?;
            if formula.as_deref().is_some_and(|text| !is_xml_text(text)) {
                let message = "XML cannot hold a character of the Formula: the Value only is kept";
                let error = Error::new(ErrorKind::InvalidValue, message).with_location(at());
                log.add(LossReason::Formula, error)?;
                formula = None;
            }
            out.xml_value(name, &value, formula.as_deref())
        })?;
        out.text("</row>\n")
    })?;
    out.text("</sheet>\n")?;
    source.log.count_unread(&mut source.reader)?;
    out.finish()?;
    Ok(source.log.report)
}

/// `true` if XML 1.0 can hold all of `text`.
fn is_xml_text(text: &str) -> bool {
    text.chars().all(is_xml_char)
}

/// Puts U+FFFD in `name` for each character XML cannot hold; a `name` with
/// one is a loss.
fn xml_name(log: &mut LossLog, name: &mut String, location: Location) -> Result<()> {
    if is_xml_text(name) {
        return Ok(());
    }
    *name = name.replace(|c| !is_xml_char(c), "\u{FFFD}");
    let message = "XML cannot hold a character of the name: it becomes U+FFFD";
    let error = Error::new(ErrorKind::InvalidValue, message).with_location(location);
    log.add(LossReason::Character, error)
}

/// The Workbook an export reads, and what it loses.
struct Source {
    path: PathBuf,
    read: ReadOptions,
    values_only: bool,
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
            values_only: options.values_only,
            reader,
            log,
        })
    }

    /// The indexes of the worksheets to export: the `chosen` one, or all of
    /// them, and then each other Sheet is a loss.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a `chosen` that is not there or is not a
    /// worksheet, or for a Workbook without worksheets.
    fn worksheets(&mut self, chosen: Option<SheetSelector<'_>>) -> Result<Vec<usize>> {
        let sheets = self.reader.sheets()?;
        if let Some(selector) = chosen {
            return Ok(vec![find_worksheet(sheets, selector)?]);
        }
        let mut worksheets = Vec::new();
        for (index, sheet) in sheets.iter().enumerate() {
            if sheet.kind() == SheetKind::Worksheet {
                worksheets.push(index);
            } else {
                let message = format!("a {:?} has no Cells to export", sheet.kind());
                self.log.lose_sheet(sheet, message)?;
            }
        }
        if worksheets.is_empty() {
            return Err(no_worksheet());
        }
        Ok(worksheets)
    }

    /// The table of the worksheet `chosen`, for an export of one Sheet.
    ///
    /// # Errors
    ///
    /// Those of [`Source::worksheets`] and [`Source::table`].
    fn one_table(&mut self, chosen: SheetSelector<'_>, header_row: Option<u32>) -> Result<Table> {
        let sheets = self.reader.sheets()?;
        let index = find_worksheet(sheets, chosen)?;
        self.table(index, header_row)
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
            values_only: self.values_only,
            names: field_names(header, width),
            charge,
        })
    }

    /// Gives to `write` the rows of `table` that are not empty, in order, then
    /// gives back what its names hold of the Memory Budget.
    fn rows(
        &mut self,
        mut table: Table,
        mut write: impl FnMut(&Table, &RowRef<'_>, &mut LossLog) -> Result<()>,
    ) -> Result<()> {
        // A csv is read once: again from its start, it is opened again.
        if matches!(self.reader, Reader::Csv(_)) {
            self.reader = open_path(&self.path, self.read.clone().format(Format::Csv))?;
        }
        self.reader.select_sheet(table.index)?;
        while let Some(row) = self.reader.next_row()? {
            let above = table.header_row.is_some_and(|header| row.index() <= header);
            if !above && filled(&row).next().is_some() {
                write(&table, &row, &mut self.log)?;
            }
        }
        table.charge.clear(&mut self.log.budget);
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
    values_only: bool,
    /// The names of the fields, one for each column from the first.
    names: Vec<String>,
    /// What the names hold of the Memory Budget.
    charge: Charge,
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

    /// The Formula of `cell`, if the export writes it; one that cannot be read
    /// is a loss.
    fn formula<'r>(
        &self,
        log: &mut LossLog,
        cell: Option<CellRef<'r>>,
        row: u32,
        column: usize,
    ) -> Result<Option<Cow<'r, str>>> {
        let Some(cell) = cell.filter(|cell| !self.values_only && cell.has_formula()) else {
            return Ok(None);
        };
        let formula = cell.formula();
        if formula.is_none() {
            let error = Error::new(ErrorKind::InvalidValue, "the Formula cannot be read")
                .with_location(self.location(row, column));
            log.add(LossReason::Formula, error)?;
        }
        Ok(formula)
    }

    /// The Value of `cell` in an export: an Error Value is Empty, and a loss.
    fn value<'r>(
        &self,
        log: &mut LossLog,
        cell: Option<CellRef<'r>>,
        row: u32,
        column: usize,
    ) -> Result<Value<'r>> {
        let value = cell.map_or(Value::Empty, |cell| cell.value());
        let Value::Error(error) = &value else {
            return Ok(value);
        };
        let code = error.code();
        let message = format!("an export has no Error Values: {code} becomes null");
        let error =
            Error::new(ErrorKind::InvalidValue, message).with_location(self.location(row, column));
        log.add(LossReason::ErrorValue, error)?;
        Ok(Value::Empty)
    }

    /// Reports each Formula of `row`, for a format that keeps the Values only;
    /// none with `values_only`.
    fn lose_formulas(&self, log: &mut LossLog, row: &RowRef<'_>) -> Result<()> {
        if self.values_only {
            return Ok(());
        }
        for (column, _) in filled(row).filter(|(_, cell)| cell.has_formula()) {
            let message = "the format has no Formulas: the Value only is kept";
            let error = Error::new(ErrorKind::InvalidValue, message)
                .with_location(self.location(row.index(), column));
            log.add(LossReason::Formula, error)?;
        }
        Ok(())
    }

    fn location(&self, row: u32, column: usize) -> Location {
        Location::default()
            .with_sheet(&self.sheet)
            .with_row(row)
            .with_column(u16::try_from(column).unwrap_or(u16::MAX))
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

    /// Writes the field `column` of a line of TSV, with its tab before; `first`
    /// in the first line of the file.
    fn tsv_field(
        &mut self,
        csv: &csv::Text,
        column: usize,
        value: &Value<'_>,
        first: bool,
    ) -> Result<()> {
        if column > 0 {
            self.text("\t")?;
        }
        let protect = first && column == 0;
        if let Some(text) = value.text() {
            return csv.field("", text, protect, &mut |piece| self.text(piece));
        }
        let mut text = std::mem::take(&mut self.scratch);
        text.clear();
        value_text(value, &mut text)?;
        csv.field("", &text, protect, &mut |piece| self.text(piece))?;
        self.scratch = text;
        Ok(())
    }

    /// Writes `row` as an object of JSON with the fields of `table`.
    fn json_object(&mut self, table: &Table, row: &RowRef<'_>, log: &mut LossLog) -> Result<()> {
        self.text("{")?;
        table.fields(row, |column, name, cell| {
            if column > 0 {
                self.text(", ")?;
            }
            self.json_string(name)?;
            self.text(": ")?;
            let value = table.value(log, cell, row.index(), column)?;
            self.json_value(&value)
        })?;
        self.text("}")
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

    /// Writes `value` in a table of Markdown.
    fn markdown_value(&mut self, value: &Value<'_>) -> Result<()> {
        if let Some(text) = value.text() {
            return self.markdown(text, false);
        }
        // Numbers, dates and booleans have nothing to escape.
        let mut text = std::mem::take(&mut self.scratch);
        text.clear();
        value_text(value, &mut text)?;
        self.text(&text)?;
        self.scratch = text;
        Ok(())
    }

    /// Writes `text` on one line of Markdown, to be seen as it is: `\` before
    /// what would be read as markup, `CommonMark` §2.4, and `<br>` for a line
    /// end. In a `title` a `#` at the end would be left out, §4.2.
    fn markdown(&mut self, text: &str, title: bool) -> Result<()> {
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let mut written = 0;
        for (at, c) in text.char_indices() {
            // What goes before `c`, and whether it takes its place.
            let (before, replaces) = match c {
                '\\' | '`' | '*' | '[' | ']' | '<' | '&' | '~' | '|' => ("\\", false),
                '#' if title => ("\\", false),
                // Inside a word a `_` is no emphasis, §6.2, and a `\` there
                // would be seen in a link of GFM.
                '_' if !(word(text[..at].chars().next_back())
                    && word(text[at + 1..].chars().next())) =>
                {
                    ("\\", false)
                }
                '\r' if text[at + 1..].starts_with('\n') => ("", true),
                '\r' | '\n' => ("<br>", true),
                _ => continue,
            };
            self.text(&text[written..at])?;
            self.text(before)?;
            written = at + usize::from(replaces);
        }
        self.text(&text[written..])
    }

    /// Writes the `value` element of the field `name`.
    fn xml_value(&mut self, name: &str, value: &Value<'_>, formula: Option<&str>) -> Result<()> {
        let kind = match value {
            Value::Empty | Value::Error(_) => "null",
            Value::String(_) | Value::RichText(_) => "string",
            Value::Number(_) => "number",
            Value::Bool(_) => "boolean",
            Value::Date(_) => "date",
            Value::DateTime(_) => "datetime",
            Value::Duration(_) => "duration",
        };
        self.text("<value name=\"")?;
        self.xml(name, push_attribute)?;
        self.text("\" type=\"")?;
        self.text(kind)?;
        if let Some(formula) = formula {
            self.text("\" formula=\"")?;
            self.xml(formula, push_attribute)?;
        }
        if kind == "null" {
            return self.text("\"/>");
        }
        self.text("\">")?;
        if let Some(text) = value.text() {
            self.xml(text, push_text)?;
        } else if let Value::Bool(bool) = value {
            self.text(if *bool { "true" } else { "false" })?;
        } else {
            let mut text = std::mem::take(&mut self.scratch);
            text.clear();
            value_text(value, &mut text)?;
            self.text(&text)?;
            self.scratch = text;
        }
        self.text("</value>")
    }

    /// Writes `text` with `escape`, one of those of `xml.rs`, a piece at a
    /// time: no copy of a long text.
    fn xml(&mut self, text: &str, escape: fn(&mut String, &str)) -> Result<()> {
        let mut rest = text;
        while let Some(at) = rest.find(['&', '<', '>', '"', '\t', '\n', '\r']) {
            let (plain, special) = rest.split_at(at);
            self.text(plain)?;
            let (special, after) = special.split_at(1);
            let mut escaped = std::mem::take(&mut self.scratch);
            escaped.clear();
            escape(&mut escaped, special);
            self.text(&escaped)?;
            self.scratch = escaped;
            rest = after;
        }
        self.text(rest)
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
