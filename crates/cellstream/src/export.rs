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
use crate::memory::{Charge, MemoryBudget};
use crate::output::{PendingRename, SiblingFile};
use crate::sheet_name::sheet_name_key;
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
#[expect(clippy::struct_excessive_bools, reason = "independent options of §6")]
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    read: ReadOptions,
    strict: bool,
    values_only: bool,
    remove_password: bool,
    escape_formulas: bool,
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

    /// Prefixes `'` to a String that starts with `=`, `+`, `-`, `@`, tab or
    /// CR, so that a spreadsheet does not run it as a Formula, as
    /// [`CsvOptions::escape_formulas`]. It is the same for the names of the
    /// fields, and two that the `'` makes the same are numbered. Off by
    /// default; for [`tsv`] only.
    #[must_use]
    pub fn escape_formulas(mut self, escape_formulas: bool) -> Self {
        self.escape_formulas = escape_formulas;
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
/// - those of [`open_path`] and of the methods of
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
/// The file has no BOM, so a U+FEFF that starts its first field, without
/// quotes, would be read as one: it is a
/// [`Character`](crate::LossReason::Character) loss of the report.
///
/// The header, the Values and the file at `to` are those of [`json`], but a
/// boolean is `TRUE` or `FALSE`, and an empty Cell or an Error Value an empty
/// field. A text is written as it is, also one that starts with `=`, which a
/// spreadsheet reads as a Formula: for the texts of people you do not trust
/// there is [`escape_formulas`](ExportOptions::escape_formulas). The format
/// has no place for Formulas: each one below the header is a loss of the
/// report, without [`values_only`](ExportOptions::values_only), and its Cell has the Value.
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
    // The quoting of a csv, whose first field is protected from `ID` and
    // `sep=`.
    let text = csv::Text::new(
        &CsvOptions::default()
            .delimiter('\t')
            .escape_formulas(options.escape_formulas),
    );
    let escape_names = options.escape_formulas;
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    source.escape_names = escape_names;
    let mut table = source.one_table(sheet, header_row)?;
    let mut out = Output::create(to.as_ref())?;
    let mut first = true;
    if header_row.is_some() && !table.names.is_empty() {
        table.fit_first_name(&mut source.log, &text)?;
        for (column, name) in table.names.iter().enumerate() {
            // Not `tsv_field`: the name of a Number header gets no `'`.
            if column > 0 {
                out.text("\t")?;
            }
            text.field("", name, column == 0, &mut |piece| out.text(piece))?;
        }
        out.text("\r\n")?;
        first = false;
    }
    source.rows(table, |table, row, log| {
        table.lose_formulas(log, row)?;
        table.fields(row, |column, _, cell| {
            let mut value = table.value(log, cell, row.index(), column)?;
            if first && column == 0 && value.text().is_some_and(|it| loses_bom(&text, it)) {
                let message = format!("{BOM_LOSS}: the Value becomes null");
                let error = Error::new(ErrorKind::InvalidValue, message)
                    .with_location(table.location(row.index(), column));
                log.add(LossReason::Character, error)?;
                value = Value::Empty;
            }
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
    XML.fit_name(&mut source.log, &mut name, location)?;
    table.fit_names(&mut source.log, &XML)?;
    let mut out = Output::create(to.as_ref())?;
    out.text("<sheet name=\"")?;
    out.xml(&name, push_attribute)?;
    out.text("\">\n")?;
    source.rows(table, |table, row, log| {
        let number = u64::from(row.index()) + 1;
        out.text(&format!("<row number=\"{number}\">"))?;
        table.fields(row, |column, name, cell| {
            let value = table.fit_value(log, cell, row.index(), column, &XML)?;
            let mut formula = table.formula(log, cell, row.index(), column)?;
            if formula.as_deref().is_some_and(|text| !XML.holds(text)) {
                let message = "XML cannot hold a character of the Formula: the Value only is kept";
                let error = Error::new(ErrorKind::InvalidValue, message)
                    .with_location(table.location(row.index(), column));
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

/// The database that reads the file of [`sql`], as each one has its rules for
/// the quotes.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Database {
    /// MySQL, and also MariaDB.
    MySql,
    /// PostgreSQL.
    PostgreSql,
    /// SQLite, from the version 3.23 for `TRUE` and `FALSE`.
    Sqlite,
}

impl Database {
    /// The characters of a name of a table or of a column.
    fn name_chars(self) -> Charset {
        match self {
            Self::MySql => Charset {
                owner: "a name of MySQL",
                has: |c| c != '\0' && c <= '\u{FFFF}',
            },
            Self::PostgreSql => Charset {
                owner: "a name of PostgreSQL",
                has: |c| c != '\0',
            },
            Self::Sqlite => Charset {
                owner: "a name of SQLite",
                has: |c| c != '\0',
            },
        }
    }

    /// The characters of a text.
    fn text_chars(self) -> Charset {
        match self {
            Self::MySql => Charset {
                owner: "MySQL",
                has: |_| true,
            },
            Self::PostgreSql => Charset {
                owner: "PostgreSQL",
                has: |c| c != '\0',
            },
            Self::Sqlite => Charset {
                owner: "SQLite",
                has: |_| true,
            },
        }
    }

    /// What makes a session read the file as it is written, whatever its
    /// settings: in UTF-8, and with `\` that escapes in MySQL only. Otherwise
    /// a text could end its quotes.
    ///
    /// The client `mysql` finds the quotes by itself, in the charset it started
    /// with, and runs the commands outside them, as `\!`. In GBK, GB 18030 and
    /// Shift-JIS the last byte of `あ` takes the quote after it, in Big5 that
    /// of `み`: such a client reads the comment as text, sends a statement that
    /// is an error, and `\q` makes it leave, also with `--force`.
    fn session(self) -> &'static str {
        match self {
            Self::MySql => {
                "SET NAMES utf8mb4;\n\
                 SET sql_mode = REPLACE(@@sql_mode, 'NO_BACKSLASH_ESCAPES', '');\n\
                 SET @`あ` = NULL /*` needs --default-character-set=utf8mb4; \\q */;\n\
                 SET @`み` = NULL /*` needs --default-character-set=utf8mb4; \\q */;\n"
            }
            Self::PostgreSql => {
                "SET client_encoding = 'UTF8';\nSET standard_conforming_strings = on;\n"
            }
            Self::Sqlite => "",
        }
    }
}

/// Exports the worksheet `sheet` of the Workbook at `from` to a new SQL file at
/// `to`, in UTF-8: an `INSERT` for each row to the `table` of `database`, all
/// in one transaction. The table must be there: no `CREATE TABLE` is written.
///
/// ```sql
/// BEGIN;
/// INSERT INTO "orders" ("Customer", "Total") VALUES ('Ada', 12.5);
/// COMMIT;
/// ```
///
/// With a `header_row` the columns are the names of the fields, told apart
/// also when only their case differs (`Total`, `total_2`); with `None` they
/// are not named. The `table` is one name, also with a dot in it. For MySQL
/// and PostgreSQL the file first sets the session to read the texts as they
/// are written, whatever they have in them. The client `mysql` must read it as
/// UTF-8: one started in GBK, Big5 or Shift-JIS stops with an error before the
/// first row, and wants `--default-character-set=utf8mb4`.
///
/// The names are written whole, whatever their length or their last character,
/// and the database may not take them. MySQL and MariaDB refuse one of more
/// than 64 characters, or with a space at its end. PostgreSQL cuts one to 63
/// bytes with a notice, so two that begin with the same 63 bytes are an error,
/// and takes a space at the end. SQLite has neither limit.
///
/// The header, the Values and the file at `to` are those of [`json`], but a
/// boolean is `TRUE` or `FALSE`, and dates and Durations are texts. The format
/// has no place for Formulas: each one below the header is a loss of the
/// report, without [`values_only`](ExportOptions::values_only), and its Cell
/// has the Value.
///
/// A Value with a NUL is `NULL` in PostgreSQL, which cannot hold one. In the
/// name of a field a NUL, and in MySQL a character above U+FFFF, becomes
/// U+FFFD. Each of them is a loss of the report.
///
/// The shell of SQLite goes on after an error, and then keeps the other rows:
/// `sqlite3 -bail` stops at the first one, and keeps none.
///
/// # Errors
///
/// Those of [`json`], and [`ErrorKind::Usage`] for a `table` that is empty or
/// has a character a name cannot have.
///
/// # Examples
///
/// ```
/// use cellstream::export::{self, Database, ExportOptions};
///
/// let dir = std::env::temp_dir();
/// let from = dir.join("cellstream-doc-sql.csv");
/// let to = dir.join("cellstream-doc-sql.sql");
/// std::fs::write(&from, "Customer,City\r\nAda,L'Aquila\r\n")?;
///
/// let options = ExportOptions::default();
/// export::sql(&from, &to, 0.into(), Some(0), Database::Sqlite, "people", options)?;
/// assert_eq!(
///     std::fs::read_to_string(&to)?,
///     "BEGIN;\n\
///      INSERT INTO \"people\" (\"Customer\", \"City\") VALUES ('Ada', 'L''Aquila');\n\
///      COMMIT;\n"
/// );
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn sql(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    sheet: SheetSelector<'_>,
    header_row: Option<u32>,
    database: Database,
    table: &str,
    options: ExportOptions,
) -> Result<ConversionReport> {
    let into = table;
    if into.is_empty() || !database.name_chars().holds(into) {
        let message = format!("{into:?} cannot be the name of a table");
        return Err(Error::new(ErrorKind::Usage, message));
    }
    let mut source = Source::open(from.as_ref(), to.as_ref(), options)?;
    source.name_key = sheet_name_key;
    let mut table = source.one_table(sheet, header_row)?;
    table.fit_names(&mut source.log, &database.name_chars())?;
    let mut out = Output::create(to.as_ref())?;
    out.text(database.session())?;
    out.text("BEGIN;\n")?;
    source.rows(table, |table, row, log| {
        table.lose_formulas(log, row)?;
        out.text("INSERT INTO ")?;
        out.sql_name(database, into)?;
        if header_row.is_some() {
            for (column, name) in table.names.iter().enumerate() {
                out.text(if column == 0 { " (" } else { ", " })?;
                out.sql_name(database, name)?;
            }
            out.text(")")?;
        }
        table.fields(row, |column, _, cell| {
            let value = table.fit_value(log, cell, row.index(), column, &database.text_chars())?;
            out.text(if column == 0 { " VALUES (" } else { ", " })?;
            out.sql_value(database, &value)
        })?;
        out.text(");\n")
    })?;
    out.text("COMMIT;\n")?;
    source.log.count_unread(&mut source.reader)?;
    out.finish()?;
    Ok(source.log.report)
}

/// The characters that `owner`, such as a format, can hold.
struct Charset {
    owner: &'static str,
    has: fn(char) -> bool,
}

/// XML 1.0.
const XML: Charset = Charset {
    owner: "XML",
    has: is_xml_char,
};

impl Charset {
    fn holds(&self, text: &str) -> bool {
        text.chars().all(self.has)
    }

    /// Puts U+FFFD in `name` for each character that is not here; a `name`
    /// with one is a loss.
    fn fit_name(&self, log: &mut LossLog, name: &mut String, location: Location) -> Result<()> {
        if self.holds(name) {
            return Ok(());
        }
        *name = name.replace(|c| !(self.has)(c), "\u{FFFD}");
        let owner = self.owner;
        let message = format!("{owner} cannot hold a character of the name: it becomes U+FFFD");
        let error = Error::new(ErrorKind::InvalidValue, message).with_location(location);
        log.add(LossReason::Character, error)
    }
}

/// The Workbook an export reads, and what it loses.
struct Source {
    path: PathBuf,
    read: ReadOptions,
    values_only: bool,
    /// Two names of fields with the same key are the same name.
    name_key: fn(&str) -> String,
    /// The names from Strings get the `'` of
    /// [`escape_formulas`](ExportOptions::escape_formulas): for a TSV.
    escape_names: bool,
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
            name_key: str::to_owned,
            escape_names: false,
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
        // Before any loss, or a strict export fails on a chart instead.
        if sheets
            .iter()
            .all(|sheet| sheet.kind() != SheetKind::Worksheet)
        {
            return Err(no_worksheet());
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
        let mut header_charge = Charge::default();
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
                    let value = cell.value();
                    // Here, so that the names the `'` makes the same are
                    // numbered.
                    if self.escape_names && value.text().is_some_and(csv::looks_like_formula) {
                        text.push('\'');
                    }
                    csv_text(&value, &mut text)?;
                    charge.add(&mut self.log.budget, text.capacity())?;
                    header_charge.push(&mut header, (column, text), &mut self.log.budget)?;
                }
            }
        }
        let budget = &mut self.log.budget;
        let names = field_names(header, width, self.name_key, &mut charge, budget)?;
        header_charge.clear(budget);
        Ok(Table {
            index,
            sheet,
            header_row,
            values_only: self.values_only,
            name_key: self.name_key,
            names,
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

/// Why a TSV cannot start with U+FEFF.
const BOM_LOSS: &str = "a reader takes U+FEFF at the start of a file for a BOM";

/// Whether `text`, the first field of a TSV, would lose its first character.
/// Between quotes it keeps it.
fn loses_bom(tsv: &csv::Text, text: &str) -> bool {
    text.starts_with('\u{FEFF}') && !tsv.must_quote("", text)
}

/// A Sheet as the table of an export.
struct Table {
    index: usize,
    sheet: String,
    header_row: Option<u32>,
    values_only: bool,
    name_key: fn(&str) -> String,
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

    /// [`Table::value`] in a format that holds `chars` only: a text with
    /// another one is Empty, and a loss.
    fn fit_value<'r>(
        &self,
        log: &mut LossLog,
        cell: Option<CellRef<'r>>,
        row: u32,
        column: usize,
        chars: &Charset,
    ) -> Result<Value<'r>> {
        let value = self.value(log, cell, row, column)?;
        if value.text().is_none_or(|text| chars.holds(text)) {
            return Ok(value);
        }
        let owner = chars.owner;
        let message = format!("{owner} cannot hold a character of the Value: it becomes null");
        let error =
            Error::new(ErrorKind::InvalidValue, message).with_location(self.location(row, column));
        log.add(LossReason::Character, error)?;
        Ok(Value::Empty)
    }

    /// Makes the names of the fields fit in `chars`.
    fn fit_names(&mut self, log: &mut LossLog, chars: &Charset) -> Result<()> {
        // Without a header the names are letters, which every format holds.
        let Some(header) = self.header_row else {
            return Ok(());
        };
        let mut names = std::mem::take(&mut self.names);
        for (column, name) in names.iter_mut().enumerate() {
            let before = name.capacity();
            chars.fit_name(log, name, self.location(header, column))?;
            // What U+FFFD adds is counted once the name has grown, which
            // puts one name at most outside the budget.
            let more = name.capacity().saturating_sub(before);
            self.charge.add(&mut log.budget, more)?;
        }
        self.names = names;
        self.number_names(log)
    }

    /// Puts U+FFFD for a U+FEFF that would start a TSV with the header: a
    /// loss.
    fn fit_first_name(&mut self, log: &mut LossLog, tsv: &csv::Text) -> Result<()> {
        // A name from a letter has none.
        let Some(header) = self.header_row else {
            return Ok(());
        };
        let Some(name) = self.names.first_mut().filter(|name| loses_bom(tsv, name)) else {
            return Ok(());
        };
        name.replace_range(..'\u{FEFF}'.len_utf8(), "\u{FFFD}");
        let message = format!("{BOM_LOSS}: in the name it becomes U+FFFD");
        let error =
            Error::new(ErrorKind::InvalidValue, message).with_location(self.location(header, 0));
        log.add(LossReason::Character, error)?;
        self.number_names(log)
    }

    /// Numbers again the names that a change made the same.
    fn number_names(&mut self, log: &mut LossLog) -> Result<()> {
        let width = self.names.len();
        let names = std::mem::take(&mut self.names);
        let mut list = Charge::default();
        let mut header = Vec::new();
        list.reserve(&mut header, width, &mut log.budget)?;
        header.extend(names.into_iter().enumerate());
        let budget = &mut log.budget;
        self.names = field_names(header, width, self.name_key, &mut self.charge, budget)?;
        list.clear(budget);
        Ok(())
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
/// the first number that gives one no other column has. Two names with the same
/// `key` are the same.
///
/// `charge` holds the texts of `header` already, and then the names too.
fn field_names(
    header: Vec<(usize, String)>,
    width: usize,
    key: fn(&str) -> String,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<String>> {
    let mut header = header.into_iter().peekable();
    let mut list = Charge::default();
    let mut names: Vec<String> = Vec::new();
    list.reserve(&mut names, width, budget)?;
    for column in 0..width {
        let text = header.next_if(|(at, _)| *at == column);
        let text = text.map(|(_, text)| text).filter(|text| !text.is_empty());
        let name = if let Some(text) = text {
            text
        } else {
            let letters = column_name(u16::try_from(column).unwrap_or(u16::MAX));
            charge.add(budget, letters.capacity())?;
            letters
        };
        names.push(name);
    }
    // Of each name the last number given to it, 0 before its first column.
    let mut numbers: HashMap<String, u32> = HashMap::new();
    let mut map = Charge::default();
    for name in &names {
        insert_name(&mut numbers, key(name), 0, &mut map, budget)?;
    }
    for name in &mut names {
        let first = key(name);
        let mut number = numbers.get(&first).copied().unwrap_or_default();
        let mut unique = name.clone();
        while number > 0 && numbers.contains_key(&key(&unique)) {
            number += 1;
            unique = format!("{name}_{number}");
        }
        // `first` is in the map already.
        numbers.insert(first, number.max(1));
        let taken = key(&unique);
        if !numbers.contains_key(&taken) {
            insert_name(&mut numbers, taken, 1, &mut map, budget)?;
        }
        if unique != *name {
            unique.shrink_to_fit();
            // The old name is dropped: what the new one adds is counted.
            charge.add(budget, unique.capacity().saturating_sub(name.capacity()))?;
            *name = unique;
        }
    }
    map.clear(budget);
    charge.absorb(&mut list);
    Ok(names)
}

/// [`Charge::insert`] in the numbers of [`field_names`], with the bytes of
/// the key.
fn insert_name(
    numbers: &mut HashMap<String, u32>,
    key: String,
    number: u32,
    map: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    if !numbers.contains_key(&key) {
        map.add(budget, key.capacity())?;
    }
    map.insert(numbers, key, number, budget)
}

/// Appends to `out` the text of `value` in a csv, and the code of any Error
/// Value: the text of a field name.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for a Number that is not finite.
fn csv_text(value: &Value<'_>, out: &mut String) -> Result<()> {
    if let Value::Error(error) = value {
        out.push_str(error.code());
        return Ok(());
    }
    csv::value_text(value, '.', out)
}

/// Appends to `out` the text of `value` in an export: that of [`csv_text`],
/// with the `T` of ISO 8601 in a date with a time.
///
/// # Errors
///
/// Those of [`csv_text`].
fn value_text(value: &Value<'_>, out: &mut String) -> Result<()> {
    let start = out.len();
    csv_text(value, out)?;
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
            return csv.string_field(text, protect, &mut |piece| self.text(piece));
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

    /// Writes `name`, of a table or of a column, between the quotes of
    /// `database`.
    fn sql_name(&mut self, database: Database, name: &str) -> Result<()> {
        match database {
            Database::MySql => self.sql_quoted(name, '`', |_| None),
            Database::PostgreSql | Database::Sqlite => self.sql_quoted(name, '"', |_| None),
        }
    }

    /// Writes `value` as a literal of `database`.
    fn sql_value(&mut self, database: Database, value: &Value<'_>) -> Result<()> {
        if let Some(text) = value.text() {
            return self.sql_text(database, text);
        }
        let mut text = std::mem::take(&mut self.scratch);
        text.clear();
        match value {
            Value::Empty | Value::Error(_) => text.push_str("NULL"),
            Value::Bool(_) | Value::Number(_) => value_text(value, &mut text)?,
            _ => {
                text.push('\'');
                value_text(value, &mut text)?;
                text.push('\'');
            }
        }
        self.text(&text)?;
        self.scratch = text;
        Ok(())
    }

    /// Writes `text` as a literal of `database`.
    fn sql_text(&mut self, database: Database, text: &str) -> Result<()> {
        match database {
            // The client makes a LF of a CR LF, and refuses a NUL.
            Database::MySql => self.sql_quoted(text, '\'', |c| match c {
                '\\' => Some("\\\\"),
                '\0' => Some("\\0"),
                '\n' => Some("\\n"),
                '\r' => Some("\\r"),
                '\u{1A}' => Some("\\Z"),
                _ => None,
            }),
            // Its shell makes a LF of a CR LF too, a NUL ends the statement,
            // and there are no escapes: a `\` here is always followed by the
            // character that says what it is, so no text looks like another.
            Database::Sqlite if text.contains(['\r', '\0']) => {
                self.text("replace(replace(replace(")?;
                self.sql_quoted(text, '\'', |c| match c {
                    '\\' => Some("\\-"),
                    '\0' => Some("\\0"),
                    '\r' => Some("\\r"),
                    _ => None,
                })?;
                self.text(", '\\r', char(13)), '\\0', char(0)), '\\-', '\\')")
            }
            Database::PostgreSql | Database::Sqlite => self.sql_quoted(text, '\'', |_| None),
        }
    }

    /// Writes `text` between two `quote`, doubled where `text` has one, with
    /// what `escape` gives in place of a character.
    fn sql_quoted(
        &mut self,
        text: &str,
        quote: char,
        escape: fn(char) -> Option<&'static str>,
    ) -> Result<()> {
        let mut buffer = [0; 4];
        let quoted: &str = quote.encode_utf8(&mut buffer);
        self.text(quoted)?;
        let mut written = 0;
        for (at, c) in text.char_indices() {
            if c == quote {
                // Up to the quote, which is then written again.
                self.text(&text[written..=at])?;
                written = at;
            } else if let Some(escaped) = escape(c) {
                self.text(&text[written..at])?;
                self.text(escaped)?;
                written = at + c.len_utf8();
            }
        }
        self.text(&text[written..])?;
        self.text(quoted)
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
