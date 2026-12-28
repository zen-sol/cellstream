//! Editing of xlsx (spec §9.6, ADR 0006): the entries of the package that no
//! change touches are copied as the archive stores them.

use std::cell::Cell;
use std::fmt;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use super::decrypt::Package;
use super::encrypt::Sink;
use super::package::{CONTENT_TYPES, CONTENT_TYPES_NS};
use super::reader::Opened;
use super::rewrite::{self, Change, Changes, DateFormats, Written};
use super::stylesheet::{ThemeColors, read_stylesheet};
use super::{corrupt, error_code};
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::options::Password;
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::serial::{DateSystem, date_serial_and_format_in};
use crate::temp::TempDir;
use crate::value::{check_finite, check_normal};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::zip_source::{ZipSource, part_key};
use crate::{
    CellInput, EditOptions, Error, ErrorKind, Format, Location, Result, SaveOptions, SheetInfo,
    SheetKind, SheetSelector, SheetVisibility, Value, WriteOptions,
};

/// Estimated bytes of one changed Cell in the map of the changes and in that
/// of the cell formats it may add.
const CHANGE_ESTIMATE: usize = 2 * size_of::<((usize, u32, u32), Change)>();

/// Editing of an existing xlsx Workbook: what no change touches is saved as
/// it was.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{EditOptions, SaveOptions, WriteOptions};
///
/// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = Cursor::new(writer.finish()?);
///
/// let editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
/// assert_eq!(editor.sheets()[0].name(), "Data");
/// let saved = editor.save(Vec::new(), SaveOptions::default())?;
/// assert!(!saved.is_empty());
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Editor<R> {
    zip: ZipSource<Package<R>>,
    budget: MemoryBudget,
    sheets: Vec<SheetInfo>,
    /// The Workbook part.
    workbook: String,
    /// The part of each Sheet, `None` for a broken relationship.
    parts: Vec<Option<String>>,
    /// The part of the Styles, maybe missing.
    styles: Option<String>,
    system: DateSystem,
    /// The Sheet that the changes go to, `None` without a worksheet.
    current: Option<usize>,
    /// The new content of the changed Cells.
    changes: Changes,
    /// The bytes of `changes` in the budget.
    changes_charge: Charge,
    /// The path the Workbook was opened from, `None` for a source.
    opened: Option<OpenedPath>,
    /// The password that opened the Workbook, `None` for one in clear.
    password: Option<Password>,
    /// For the archive to encrypt.
    temp: TempDir,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

/// The path of an opened Workbook, fixed at the opening (spec §9.6).
struct OpenedPath {
    /// The path, made absolute.
    path: PathBuf,
    /// The file it led to: another one only for a symbolic link.
    file: PathBuf,
}

impl<R> fmt::Debug for Editor<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("xlsx::Editor")
            .field("sheets", &self.sheets)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Editor<R> {
    /// Opens the xlsx Workbook in `source` to change it.
    ///
    /// # Errors
    ///
    /// Those of [`xlsx::Reader::open`](crate::xlsx::Reader::open), and
    /// [`ErrorKind::EditRefused`] for a Workbook with a digital signature,
    /// which any change makes invalid; the signature of its macros alone is
    /// copied with them.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Reader::open"
    )]
    pub fn open(source: R, options: EditOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        let opened = Opened::open(source, &options.common, &mut budget)?;
        if opened.signed {
            return Err(Error::new(
                ErrorKind::EditRefused,
                "the xlsx has a digital signature, which any change makes invalid: \
                 save it without one before editing it",
            ));
        }
        let styles = opened.styles_part();
        let system = opened.book.date_system();
        let sheets = opened.book.sheets;
        // Spec §9.6: the first visible worksheet, or the first of all.
        let worksheet = |s: &SheetInfo| s.kind() == SheetKind::Worksheet;
        let current = sheets
            .iter()
            .position(|s| worksheet(s) && s.visibility() == SheetVisibility::Visible)
            .or_else(|| sheets.iter().position(worksheet));
        Ok(Self {
            zip: opened.zip,
            budget,
            sheets,
            workbook: opened.workbook,
            parts: opened.book.parts,
            styles,
            system,
            current,
            changes: Changes::new(),
            changes_charge: Charge::default(),
            opened: None,
            password: opened.password,
            temp: options.common.temp_dir(true),
            _not_sync: PhantomData,
        })
    }

    /// The Sheets of the Workbook in the order of the tabs, also hidden
    /// ones, each with its kind (spec §6, §9.0).
    pub fn sheets(&self) -> &[SheetInfo] {
        &self.sheets
    }

    /// Chooses the Sheet that the following changes go to, any number of
    /// times and in any order, and returns its index among
    /// [`sheets`](Self::sheets). Until then it is the first visible
    /// worksheet, or the first worksheet if all are hidden.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for no such Sheet, or one that is not a
    /// worksheet.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        let index = find_sheet(&self.sheets, sheet.into())?;
        if self.sheets.get(index).map(SheetInfo::kind) != Some(SheetKind::Worksheet) {
            return Err(Error::new(
                ErrorKind::Usage,
                "only the Cells of a worksheet can be changed",
            ));
        }
        self.current = Some(index);
        Ok(index)
    }

    /// Changes the Cell at `row` and `column`, 0-based, of the current Sheet,
    /// which keeps its Style. Changes come in any order, and on a Cell the
    /// last one counts. A date in a Cell whose Number Format does not show it
    /// takes the default one of its type.
    ///
    /// Only a Number, a Boolean, an Error Value or a date, without Formula,
    /// in a Cell that the file has and that holds no Formula, for now.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet, or a
    ///   [`StyleId`](crate::StyleId) of another object;
    /// - [`ErrorKind::LimitExceeded`] for a Cell past the grid;
    /// - [`ErrorKind::InvalidValue`] for a Value that xlsx cannot hold;
    /// - [`ErrorKind::UnsupportedFormat`] for what cannot be written yet;
    ///   for a Cell that the file does not have or holds a Formula,
    ///   [`save`](Self::save) gives it;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like Writer::add_row"
    )]
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()> {
        let Some(sheet) = self.current else {
            return Err(Error::new(
                ErrorKind::Usage,
                "the Workbook has no worksheet to change",
            ));
        };
        let name = self.sheets.get(sheet).map_or("", SheetInfo::name);
        let at = Location::default()
            .with_sheet(name)
            .with_row(row)
            .with_column(column);
        let change = self
            .change(row, column, &cell)
            .map_err(|error| error.with_location(at.clone()))?;
        let key = (sheet, row, u32::from(column));
        if !self.changes.contains_key(&key) {
            self.changes_charge
                .add(&mut self.budget, CHANGE_ESTIMATE)
                .map_err(|error| error.with_location(at))?;
        }
        self.changes.insert(key, change);
        Ok(())
    }

    /// What `cell` puts at `row` and `column`, checked at once (spec §9.6).
    fn change(&self, row: u32, column: u16, cell: &CellInput<'_>) -> Result<Change> {
        let limit = |why| Err(Error::new(ErrorKind::LimitExceeded, why));
        if row > MAX_ROW {
            return limit("row beyond the 1,048,576 rows of xlsx");
        }
        if column > MAX_COLUMN {
            return limit("column beyond the 16,384 columns of xlsx");
        }
        let unsupported = |what: &str| {
            Err(Error::new(
                ErrorKind::UnsupportedFormat,
                format!("writing {what} is not supported yet"),
            ))
        };
        if cell.formula.is_some() || cell.array_kind.is_some() || cell.array_range.is_some() {
            return unsupported("a Formula");
        }
        // No StyleId is one of an Editor yet.
        if cell.style.is_some() {
            return Err(Error::unknown_style());
        }
        let mut date_format = None;
        let value =
            if let Some((serial, format)) = date_serial_and_format_in(&cell.value, self.system)? {
                date_format = Some(format);
                Written::Number(serial)
            } else {
                match &cell.value {
                    Value::Number(number) => {
                        check_finite(*number)?;
                        check_normal(*number, "which Excel reads as 0")?;
                        Written::Number(*number)
                    }
                    Value::Bool(value) => Written::Bool(*value),
                    Value::Error(value) => Written::Error(error_code(value)?),
                    Value::String("") | Value::Empty => return unsupported("an Empty Cell"),
                    _ => return unsupported("a String"),
                }
            };
        Ok(Change { value, date_format })
    }

    /// Writes to `copy` the entries of the package in order, those that the
    /// changes touch written anew; the Styles come last, as the Sheets say
    /// which cell formats they add.
    fn write_entries<W: Write>(&mut self, copy: &mut ZipArchive<W>) -> Result<()> {
        let mut dates = DateFormats::default();
        let has_dates = self.changes.values().any(|c| c.date_format.is_some());
        let mut styles = None;
        if has_dates {
            let part = self.styles.as_deref();
            let sheet = read_stylesheet(
                &mut self.zip,
                part,
                &ThemeColors::default(),
                &mut self.budget,
            )?;
            if sheet.entries == 0 {
                return Err(Error::new(
                    ErrorKind::UnsupportedFormat,
                    "writing a date into a Workbook without cell formats is not supported yet",
                ));
            }
            dates.kinds = sheet.date_kinds;
            styles = self.styles.as_deref().map(part_key);
        }
        // The changed Sheets by the part each is in.
        let mut changed = Vec::new();
        let mut next = self.changes.keys().next().map(|key| key.0);
        while let Some(sheet) = next {
            let part = self.parts.get(sheet).and_then(Option::as_deref);
            let part = part.filter(|part| self.zip.has(part)).ok_or_else(|| {
                let name = self.sheets.get(sheet).map_or("", SheetInfo::name);
                Error::new(ErrorKind::Corrupt, "the part of the Sheet is missing")
                    .with_location(Location::default().with_sheet(name))
            })?;
            changed.push((part_key(part), sheet));
            next = self
                .changes
                .range((sheet + 1, 0, 0)..)
                .next()
                .map(|(key, _)| key.0);
        }
        let mut styles_entry = None;
        for index in 0..self.zip.names().count() {
            let name = self.zip.name(index).unwrap_or_default().to_owned();
            let key = part_key(&name);
            if styles.as_ref() == Some(&key) {
                styles_entry = Some((index, name));
            } else if let Some(&(_, sheet)) = changed.iter().find(|(part, _)| *part == key) {
                self.rewrite_sheet(copy, &name, sheet, &mut dates)?;
            } else {
                copy.add_raw_entry(self.zip.raw_entry(index)?, &mut self.budget)?;
            }
        }
        match styles_entry {
            Some((_, name)) if dates.any() => {
                let entry = self.zip.entry(&name)?;
                let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
                let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
                rewrite::styles(xml, copy, &name, &dates, &mut self.budget)
            }
            Some((index, _)) => copy.add_raw_entry(self.zip.raw_entry(index)?, &mut self.budget),
            None => Ok(()),
        }
    }

    /// Writes to `copy` the Worksheet part `name` of the Sheet `sheet` with
    /// its changes.
    fn rewrite_sheet<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        name: &str,
        sheet: usize,
        dates: &mut DateFormats,
    ) -> Result<()> {
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
        let xml = XmlReader::keeping_raw(BufReader::new(entry), name)?;
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        rewrite::sheet(
            xml,
            copy,
            name,
            (sheet, title),
            &mut self.changes,
            dates,
            &mut self.budget,
        )?;
        let left = self.changes.range((sheet, 0, 0)..(sheet + 1, 0, 0)).next();
        if let Some((&(_, row, column), _)) = left {
            return Err(Error::new(
                ErrorKind::UnsupportedFormat,
                format!(
                    "writing the Cell {}, which the file does not have, is not supported yet",
                    rewrite::reference(row, column)
                ),
            )
            .with_location(Location::default().with_sheet(title).with_row(row)));
        }
        Ok(())
    }

    /// Writes the Workbook to `sink`, which it returns. The Editor is closed
    /// even if saving fails, and `sink` can then hold a part of the file.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`], before anything is written, with both a
    ///   [`password`](SaveOptions::password) and
    ///   [`remove_password`](SaveOptions::remove_password), or an empty
    ///   password;
    /// - [`ErrorKind::LimitExceeded`] for a password that is too long, before
    ///   anything is written, and for an encrypted Workbook over 2 GiB;
    /// - [`ErrorKind::Corrupt`] for a part that ends past the file, or one
    ///   to change that cannot be read;
    /// - [`ErrorKind::UnsupportedFormat`] for a changed Cell that the file
    ///   does not have or that holds a Formula, and for a date in a Workbook
    ///   without cell formats;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the index of the new package
    ///   does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails, or
    ///   the temporary file of the archive to encrypt.
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        let sink = match options.password_after(self.password.take(), Format::Xlsx)? {
            Some(Password(password)) => Sink::encrypted(sink, self.temp.file()?, password),
            None => Sink::Clear(sink),
        };
        // Spec §6: the parts written anew have the default level.
        let level = WriteOptions::default().deflate_level()?;
        let mut copy = ZipArchive::with_level(BufWriter::new(sink), level);
        self.write_entries(&mut copy)?;
        copy.finish()?
            .into_inner()
            .map_err(|error| Error::io("cannot write the output", error.into_error()))?
            .finish()
    }

    /// Remembers that the Workbook was opened from `path`.
    pub(crate) fn opened_from(&mut self, path: &Path) -> Result<()> {
        let failed = |source| Error::io(format!("cannot resolve '{}'", path.display()), source);
        let path = std::path::absolute(path).map_err(failed)?;
        let file = if path.symlink_metadata().map_err(failed)?.is_symlink() {
            path.canonicalize().map_err(failed)?
        } else {
            path.clone()
        };
        self.opened = Some(OpenedPath { path, file });
        Ok(())
    }

    /// Writes the Workbook to the file at `path`, replacing the one that is
    /// there, also the one that is open: through a hidden file next to it,
    /// so that `path` stays as it was if anything fails (spec §10.4). The
    /// Editor is closed even if saving fails.
    ///
    /// On the path the Workbook was opened from
    /// ([`edit_path`](crate::edit_path)), a symbolic link is followed and the
    /// file it led to at the opening is replaced. On any other path a link is
    /// itself replaced, and the extension must not say something else than
    /// the file: `xlsx`, `xlsm`, `xltx` and `xltm` each want their own type
    /// of Workbook, and `xls`, `xlt`, `ods`, `ots` and `csv` are other File
    /// Formats. Any other extension, or none, is accepted.
    ///
    /// # Errors
    ///
    /// Those of [`save`](Self::save), [`ErrorKind::Usage`] if `path` has no
    /// file name or such an extension, before the destination is touched,
    /// [`ErrorKind::Corrupt`] if the type of the Workbook cannot be read, and
    /// [`ErrorKind::Io`] if the file cannot be created or replaced.
    pub fn save_path(mut self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()> {
        let path = path.as_ref();
        let absolute = std::path::absolute(path).ok();
        let destination = match self.opened.take() {
            Some(opened) if absolute.as_ref() == Some(&opened.path) => opened.file,
            _ => {
                self.check_extension(path)?;
                path.to_path_buf()
            }
        };
        let (file, pending) = SiblingFile::create(&destination)?.split();
        // `save` closes the source, which Windows may refuse to replace.
        let file = self.save(file, options)?;
        pending.persist(&file)
    }

    /// Checks that the extension of `path` does not say something else than
    /// the type written in the file (spec §9.6).
    fn check_extension(&mut self, path: &Path) -> Result<()> {
        let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
            return Ok(());
        };
        let wanted = match extension.to_ascii_lowercase().as_str() {
            "xlsx" => Some(concat!(
                "application/vnd.openxmlformats-officedocument.",
                "spreadsheetml.sheet.main+xml"
            )),
            "xlsm" => Some("application/vnd.ms-excel.sheet.macroEnabled.main+xml"),
            "xltx" => Some(concat!(
                "application/vnd.openxmlformats-officedocument.",
                "spreadsheetml.template.main+xml"
            )),
            "xltm" => Some("application/vnd.ms-excel.template.macroEnabled.main+xml"),
            "xls" | "xlt" | "ods" | "ots" | "csv" => None,
            _ => return Ok(()),
        };
        if let Some(wanted) = wanted
            && self
                .workbook_type()?
                .is_some_and(|found| found.eq_ignore_ascii_case(wanted))
        {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Usage,
            format!(
                "the extension of '{}' says another file than the xlsx Workbook being saved",
                path.display()
            ),
        ))
    }

    /// The media type of the Workbook part: its `Override`, or else the
    /// `Default` of its extension ([ECMA-376-2] §7.3.7); `None` if the
    /// package gives none.
    fn workbook_type(&mut self) -> Result<Option<String>> {
        let Some(entry) = self.zip.entry(CONTENT_TYPES)? else {
            return Ok(None);
        };
        let extension = self.workbook.rsplit_once('.').map_or("", |(_, e)| e);
        let mut xml = XmlReader::new(BufReader::new(entry), CONTENT_TYPES);
        let mut default = None;
        let found = loop {
            match xml.next(&mut self.budget)? {
                XmlEvent::Start(element) => {
                    let is_override = element.is(CONTENT_TYPES_NS, "Override");
                    let matches = if is_override {
                        element.attribute(None, "PartName")?.is_some_and(|name| {
                            name.strip_prefix('/')
                                .is_some_and(|name| name.eq_ignore_ascii_case(&self.workbook))
                        })
                    } else {
                        element.is(CONTENT_TYPES_NS, "Default")
                            && element
                                .attribute(None, "Extension")?
                                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
                    };
                    if matches {
                        let media = element.attribute(None, "ContentType")?.map(String::from);
                        if is_override {
                            break media;
                        }
                        default = default.or(media);
                    }
                }
                XmlEvent::Eof => break default,
                XmlEvent::End | XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        };
        xml.release(&mut self.budget);
        Ok(found)
    }
}
