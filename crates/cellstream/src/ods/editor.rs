//! Editing of ods (spec §9.6, ADR 0006): the entries of the package that no
//! change touches are copied as the archive stores them. A save with or from
//! a password writes the others again, with their manifest.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::Path;

use super::decrypt::{self, MANIFEST, Package};
use super::package::{Out, StartKey, add_encrypted, deflate_waiting};
use super::reader::Tables;
use super::rewrite::{self, CHANGE_ESTIMATE, Change, Changes};
use super::styles::{CellStyles, StyleSheet};
use super::writer::prepare;
use super::{CONTENT, MANIFEST_NS, MEDIA_TYPE, corrupt};
use crate::editor::OpenedPath;
use crate::grid::{GRID, MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::options::Password;
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::serial::{DateKind, duration_serial};
use crate::xlsx::edit_strings::{Added, Root, edit_root};
use crate::xml::push_attribute;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::zip_source::{ZipSource, entry_error, part_key};
use crate::{
    CellInput, EditOptions, Error, ErrorKind, Format, Location, Result, SaveOptions, SheetInfo,
    SheetSelector, SheetVisibility, Value, WriteOptions,
};

/// The signature of the document (ODF 1.4 Part 2 §5).
const SIGNATURES: &str = "META-INF/documentsignatures.xml";

/// Editing of an existing ods Workbook: what no change touches is saved as
/// it was.
///
/// Its Cells take new Values, not yet Formulas and Styles; it is saved also
/// with another password or without one.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{EditOptions, SaveOptions, WriteOptions};
///
/// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = Cursor::new(writer.finish()?);
///
/// let editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
/// assert_eq!(editor.sheets()[0].name(), "Data");
/// let saved = editor.save(Vec::new(), SaveOptions::default().password("secret"))?;
/// assert!(!saved.is_empty());
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Editor<R> {
    zip: ZipSource<Package<R>>,
    budget: MemoryBudget,
    tables: Tables,
    /// The Sheet that the changes go to, `None` without one.
    current: Option<usize>,
    /// The new content of the changed Cells.
    changes: Changes,
    /// The bytes of `changes` in the budget.
    changes_charge: Charge,
    /// The mimetype is that of a spreadsheet template.
    template: bool,
    /// The path the Workbook was opened from, `None` for a source.
    opened: Option<OpenedPath>,
    /// The password that opened the Workbook, `None` for one in clear.
    password: Option<Password>,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R> fmt::Debug for Editor<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ods::Editor")
            .field("sheets", &self.tables.sheets)
            .finish_non_exhaustive()
    }
}

/// What a file entry of the manifest written anew takes: the name of its
/// entry, and its size and `encryption-data` if it is encrypted.
type FileEntries = BTreeMap<Vec<u8>, (String, Option<(u64, String)>)>;

impl<R: Read + Seek> Editor<R> {
    /// Opens the ods Workbook in `source` to change it.
    ///
    /// # Errors
    ///
    /// Those of [`ods::Reader::open`](crate::ods::Reader::open), and
    /// [`ErrorKind::EditRefused`] for a Workbook with a digital signature,
    /// which any change makes invalid; the signature of its macros alone is
    /// copied with them.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like ods::Reader::open"
    )]
    pub fn open(source: R, options: EditOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        Format::Ods.check_declared(options.common.format)?;
        let (mut zip, encrypted) = decrypt::open(source, &options.common, &mut budget)?;
        if zip.has(SIGNATURES) {
            return Err(Error::new(
                ErrorKind::EditRefused,
                "the ods has a digital signature, which any change makes invalid: \
                 save it without one before editing it",
            ));
        }
        if !zip.has(CONTENT) {
            return Err(corrupt(Location::in_part(CONTENT), "the part is missing"));
        }
        let mut sheet = StyleSheet::read(&mut zip, &mut budget)?;
        let tables = Tables::read(&mut zip, &mut sheet, &mut budget);
        sheet.release(&mut budget);
        let tables = tables?;
        // `decrypt::open` took one of the mimetypes of a spreadsheet.
        let mut mimetype = Vec::new();
        if let Some(entry) = zip.entry("mimetype")? {
            entry
                .take(MEDIA_TYPE.len() as u64 + 1)
                .read_to_end(&mut mimetype)
                .map_err(|error| entry_error("mimetype", &error))?;
        }
        // Spec §9.6: the first visible Sheet, or the first of all.
        let visible = |sheet: &SheetInfo| sheet.visibility() == SheetVisibility::Visible;
        let current = tables.sheets.iter().position(visible);
        let current = current.or((!tables.sheets.is_empty()).then_some(0));
        Ok(Self {
            zip,
            budget,
            tables,
            current,
            changes: Changes::new(),
            changes_charge: Charge::default(),
            template: mimetype != MEDIA_TYPE.as_bytes(),
            opened: None,
            password: options
                .common
                .password()
                .filter(|_| encrypted)
                .map(|password| Password(password.to_owned())),
            _not_sync: PhantomData,
        })
    }

    /// The Sheets of the Workbook in the order of the tabs, also hidden ones
    /// (spec §6, §9.3).
    pub fn sheets(&self) -> &[SheetInfo] {
        &self.tables.sheets
    }

    /// Chooses the Sheet that the following changes go to, any number of
    /// times and in any order, and returns its index among
    /// [`sheets`](Self::sheets). Until then it is the first visible one, or
    /// the first if all are hidden.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for no such Sheet.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        let index = find_sheet(&self.tables.sheets, sheet.into())?;
        self.current = Some(index);
        Ok(index)
    }

    /// Changes the Value of the Cell at `row` and `column`, 0-based, of the
    /// current Sheet, which keeps its Style, its comment, its validation and
    /// the shapes anchored to it; a link goes, as in ods it is of the text. A
    /// Cell that the file does not have is made, and takes the Style of its
    /// row if the row has one, else that of its column. Changes come in any
    /// order, and on a Cell the last one counts. [`Value::Empty`] takes the
    /// Value away and leaves the Style.
    ///
    /// Formulas, Styles and Rich Texts cannot be given yet, and
    /// [`save`](Self::save) refuses for now a date in a Cell whose Number
    /// Format does not show it, and a change of a Cell that a merge covers or
    /// that has an array Formula. The Cached Results of the other Formulas
    /// stay as they were.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Workbook without a Sheet, a
    ///   [`StyleId`](crate::StyleId), which this Editor does not give yet, an
    ///   array kind without a Formula or an array range without a kind;
    /// - [`ErrorKind::LimitExceeded`] for a Cell past the grid;
    /// - [`ErrorKind::InvalidValue`] for a Value that ods cannot hold;
    /// - [`ErrorKind::UnsupportedFormat`] for a Formula or a Rich Text;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, ReadOptions, SaveOptions, Value, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.add_row(0, [(0, CellInput::new("Total")), (1, CellInput::new(10.0))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
    /// editor.set_cell(0, 1, CellInput::new(12.5))?;
    /// let saved = Cursor::new(editor.save(Vec::new(), SaveOptions::default())?);
    ///
    /// let mut reader = cellstream::ods::Reader::open(saved, ReadOptions::default())?;
    /// reader.select_sheet(0)?;
    /// let row = reader.next_row()?.map(|row| row.to_row());
    /// let total = row.as_ref().and_then(|row| row.get(1));
    /// assert_eq!(total.map(|cell| cell.value()), Some(Value::Number(12.5)));
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like Writer::add_row"
    )]
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()> {
        let Some(sheet) = self.current else {
            let why = "the Workbook has no Sheet to change";
            return Err(Error::new(ErrorKind::Usage, why));
        };
        let name = self.tables.sheets.get(sheet).map_or("", SheetInfo::name);
        let at = Location::default().with_sheet(name);
        let at = |error: Error| error.with_location(at.with_row(row).with_column(column));
        let change = match change(row, column, &cell) {
            Ok(change) => change,
            Err(error) => return Err(at(error)),
        };
        let key = (sheet, row, column);
        let (old, estimate) = match self.changes.get(&key) {
            Some(change) => (change.cell.bytes(), 0),
            None => (0, CHANGE_ESTIMATE),
        };
        let bytes = estimate + change.cell.bytes();
        self.changes_charge
            .add(&mut self.budget, bytes)
            .map_err(at)?;
        self.changes_charge.give_back(&mut self.budget, old);
        self.changes.insert(key, change);
        Ok(())
    }

    /// Writes the Workbook to `sink`, which it returns. The Editor is closed
    /// even if saving fails, and `sink` can then hold a part of the file.
    ///
    /// An encrypted Workbook keeps the password that opened it, unless
    /// `options` give another one or remove it. Its parts are encrypted one
    /// by one with AES-256, as [`ods::Writer`](crate::ods::Writer) does,
    /// however they were encrypted before.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for both a password and `remove_password`, or
    ///   an empty password, before anything is written;
    /// - [`ErrorKind::LimitExceeded`] for a password over 255 UTF-16 units;
    /// - [`ErrorKind::Encrypted`] for a part that the password does not open
    ///   or that is encrypted in a way that cellstream does not know;
    /// - [`ErrorKind::Corrupt`] for a part that ends past the file, or one to
    ///   write again that cannot be read;
    /// - [`ErrorKind::UnsupportedFormat`] for a change that a Cell does not
    ///   take yet, as [`set_cell`](Self::set_cell) says;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a part to encrypt, which
    ///   waits compressed in memory, a row with a changed Cell or the index
    ///   of the package does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails.
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        let opened = self.password.take();
        let password = options.password_after(opened.clone(), Format::Ods)?;
        if let Some(Password(password)) = &opened {
            decrypt::decrypt_rest(&mut self.zip, password, &mut self.budget)?;
        }
        let key = password.map(|Password(password)| StartKey::of(&password));
        let mut changes = std::mem::take(&mut self.changes);
        let mut styles = CellStyles::default();
        if changes.values().any(|change| change.date.is_some()) {
            styles = self.styles()?;
        }
        let mut sheets = BTreeMap::new();
        for &(sheet, ..) in changes.keys() {
            let tables = &self.tables;
            if let Some((place, info)) = tables.positions.get(sheet).zip(tables.sheets.get(sheet)) {
                sheets
                    .entry(*place)
                    .or_insert_with(|| (sheet, info.name().to_owned()));
            }
        }
        // Spec §6: the parts written anew have the default level.
        let level = WriteOptions::default().deflate_level()?;
        let mut copy = ZipArchive::with_level(BufWriter::new(sink), level);
        let mut written = FileEntries::new();
        let mut charge = Charge::default();
        let mut manifest = None;
        let mut index = 0;
        while let Some(name) = self.zip.name(index).map(str::to_owned) {
            let at = index;
            index += 1;
            if (opened.is_some() || key.is_some()) && part_key(&name) == part_key(MANIFEST) {
                manifest = Some(name);
                continue;
            }
            let decrypted = self.zip.is_decrypted(&name);
            let mut edits = None;
            if !sheets.is_empty() && part_key(&name) == part_key(CONTENT) {
                edits = Some(Edits {
                    changes: &mut changes,
                    sheets: std::mem::take(&mut sheets),
                    styles: std::mem::take(&mut styles),
                });
            }
            // ODF 1.4 Part 2 §3.4: the mimetype, the manifest and a folder
            // stay in clear, and a signature of macros is encrypted too.
            let encrypt = name != "mimetype" && !name.ends_with('/');
            let data = match &key {
                Some(key) if encrypt => Some(self.encrypt(&mut copy, key, &name, edits)?),
                _ if decrypted || edits.is_some() => {
                    copy.start_entry(&name)?;
                    let mut write = |bytes: &[u8], _: &mut MemoryBudget| copy.write(bytes);
                    let (zip, budget) = (&mut self.zip, &mut self.budget);
                    give_part(zip, &name, edits, &mut write, budget)?;
                    None
                }
                _ => {
                    copy.add_raw_entry(self.zip.raw_entry(at)?, &mut self.budget)?;
                    continue;
                }
            };
            let bytes = 2 * name.len() + data.as_ref().map_or(0, |(_, data)| data.len());
            charge.add(&mut self.budget, bytes)?;
            written.insert(part_key(&name), (name, data));
        }
        if opened.is_some() || key.is_some() {
            self.write_manifest(&mut copy, manifest.as_deref(), &written, &mut charge)?;
        }
        charge.clear(&mut self.budget);
        copy.finish()?
            .into_inner()
            .map_err(|error| Error::io("cannot write the output", error.into_error()))
    }

    /// The Styles of the file, by the name of each.
    fn styles(&mut self) -> Result<CellStyles> {
        let (zip, budget) = (&mut self.zip, &mut self.budget);
        let mut sheet = StyleSheet::read(zip, budget)?;
        Tables::read(zip, &mut sheet, budget)?.release(budget);
        sheet.finish(budget)
    }

    /// Adds the part `name` to `copy` encrypted with `key`, with the `edits`
    /// made, and returns what the manifest says of it.
    fn encrypt<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        key: &StartKey,
        name: &str,
        edits: Option<Edits<'_>>,
    ) -> Result<(u64, String)> {
        let level = WriteOptions::default().deflate_level()?;
        let mut charge = Charge::default();
        let (zip, budget) = (&mut self.zip, &mut self.budget);
        let (bytes, len) = deflate_waiting(name, level, &mut charge, budget, |write, budget| {
            give_part(zip, name, edits, write, budget)
        })?;
        let added = add_encrypted(copy, key, name, &bytes[..], bytes.len() as u64, "");
        charge.clear(&mut self.budget);
        Ok((len, added?))
    }

    /// Writes the manifest, that of the entry `name` of the source if it has
    /// one, with the file entries of `changed`.
    fn write_manifest<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        name: Option<&str>,
        changed: &FileEntries,
        charge: &mut Charge,
    ) -> Result<()> {
        let empty = format!(
            "{}<manifest:manifest xmlns:manifest=\"{MANIFEST_NS}\" manifest:version=\"1.4\">\
             <manifest:file-entry manifest:full-path=\"/\" \
             manifest:media-type=\"{MEDIA_TYPE}\"/></manifest:manifest>",
            super::writer::DECLARATION,
        );
        // Those that the manifest misses go at its end.
        let listed = match name {
            Some(name) => self.listed(name, charge)?,
            None => BTreeSet::new(),
        };
        let added: Vec<String> = changed
            .iter()
            .filter(|(key, (_, data))| data.is_some() && !listed.contains(*key))
            .map(|(_, (path, data))| {
                let mut escaped = String::new();
                push_attribute(&mut escaped, path);
                let attributes = format!(
                    "xmlns:manifest=\"{MANIFEST_NS}\" manifest:full-path=\"{escaped}\" \
                     manifest:media-type=\"\""
                );
                file_entry(&attributes, data.as_ref())
            })
            .collect();
        let added: Vec<&str> = added.iter().map(String::as_str).collect();
        let root = Root {
            is: (MANIFEST_NS, "manifest"),
            drop: &[],
            set: &[],
            add: Added::Elements(&added),
        };
        let replace = |child: &Element<'_>| {
            if !child.is(MANIFEST_NS, "file-entry") {
                return Ok(None);
            }
            let Some(path) = child.attribute(Some(MANIFEST_NS), "full-path")? else {
                return Ok(None);
            };
            let Some((_, data)) = changed.get(&part_key(&path)) else {
                return Ok(None);
            };
            let mut attributes = String::new();
            for (key, value) in child.raw_attributes()? {
                if key.rsplit(':').next() != Some("size") {
                    attributes.extend([&key, "=\"", &value, "\" "]);
                }
            }
            if !child.prefix_is("manifest:full-path", MANIFEST_NS) {
                attributes.extend(["xmlns:manifest=\"", MANIFEST_NS, "\""]);
            }
            Ok(Some(file_entry(attributes.trim_end(), data.as_ref())))
        };
        if let Some(name) = name {
            let entry = self.zip.entry(name)?;
            let entry = entry.ok_or_else(|| corrupt(Location::in_part(name), "missing"))?;
            let xml = XmlReader::keeping_raw(BufReader::new(entry), name)?;
            edit_root(xml, copy, name, &root, &mut self.budget, replace)
        } else {
            let xml = XmlReader::keeping_raw(empty.as_bytes(), MANIFEST)?;
            edit_root(xml, copy, MANIFEST, &root, &mut self.budget, replace)
        }
    }

    /// The keys of the paths that the manifest `name` lists, counted in
    /// `charge`.
    fn listed(&mut self, name: &str, charge: &mut Charge) -> Result<BTreeSet<Vec<u8>>> {
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(Location::in_part(name), "missing"))?;
        let mut xml = XmlReader::new(BufReader::new(entry), name);
        let mut listed = BTreeSet::new();
        loop {
            match xml.next(&mut self.budget)? {
                XmlEvent::Start(element) if element.is(MANIFEST_NS, "file-entry") => {
                    if let Some(path) = element.attribute(Some(MANIFEST_NS), "full-path")? {
                        charge.add(&mut self.budget, path.len())?;
                        listed.insert(part_key(&path));
                    }
                }
                XmlEvent::Eof => break,
                XmlEvent::Start(_) | XmlEvent::End | XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
        xml.release(&mut self.budget);
        Ok(listed)
    }

    /// Remembers that the Workbook was opened from `path`.
    pub(crate) fn opened_from(&mut self, path: &Path) -> Result<()> {
        self.opened = Some(OpenedPath::of(path)?);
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
    /// the file: `ods` wants a spreadsheet, `ots` a template, and `xlsx`,
    /// `xlsm`, `xltx`, `xltm`, `xls`, `xlt` and `csv` are other File Formats.
    /// Any other extension, or none, is accepted.
    ///
    /// # Errors
    ///
    /// Those of [`save`](Self::save), [`ErrorKind::Usage`] if `path` has no
    /// file name or such an extension, before the destination is touched, and
    /// [`ErrorKind::Io`] if the file cannot be created or replaced.
    pub fn save_path(mut self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()> {
        let path = path.as_ref();
        let opened = self.opened.take().and_then(|opened| opened.file_for(path));
        let destination = if let Some(file) = opened {
            file
        } else {
            self.check_extension(path)?;
            path.to_path_buf()
        };
        let (file, pending) = SiblingFile::create(&destination)?.split();
        // `save` closes the source, which Windows may refuse to replace.
        let file = self.save(file, options)?;
        pending.persist(&file)
    }

    /// Checks that the extension of `path` does not say something else than
    /// the mimetype of the file (spec §9.6).
    fn check_extension(&self, path: &Path) -> Result<()> {
        let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
            return Ok(());
        };
        let fits = match extension.to_ascii_lowercase().as_str() {
            "ods" => !self.template,
            "ots" => self.template,
            "xlsx" | "xlsm" | "xltx" | "xltm" | "xls" | "xlt" | "csv" => false,
            _ => true,
        };
        if fits {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Usage,
            format!(
                "the extension of '{}' says another file than the ods Workbook being saved",
                path.display()
            ),
        ))
    }
}

/// What `cell` puts at `row` and `column`, checked at once (spec §9.6).
fn change(row: u32, column: u16, cell: &CellInput<'_>) -> Result<Change> {
    let limit = |why| Err(Error::new(ErrorKind::LimitExceeded, why));
    if row > MAX_ROW {
        return limit("row beyond the 1,048,576 rows of ods");
    }
    if column > MAX_COLUMN {
        return limit("column beyond the 16,384 columns of ods");
    }
    cell.check_array(row, column, GRID)?;
    if cell.style.is_some() {
        return Err(Error::unknown_style());
    }
    let not_yet = |what| {
        let why = format!("setting {what} in an ods is not supported yet");
        Err(Error::new(ErrorKind::UnsupportedFormat, why))
    };
    if cell.formula.is_some() {
        return not_yet("a Formula");
    }
    let (mut value, mut date) = (cell.value.clone(), None);
    match value {
        // A Rich Text without text is an empty Cell (spec §5.1).
        Value::RichText(rich) if !rich.text().is_empty() => return not_yet("a Rich Text"),
        Value::Date(_) => date = Some(DateKind::Date),
        Value::DateTime(_) => date = Some(DateKind::DateTime),
        Value::Duration(duration) => {
            date = Some(DateKind::Duration);
            // Spec §9.3 (#433), as the Writer.
            if duration.as_micros() < 0 {
                value = Value::Number(duration_serial(duration));
            }
        }
        _ => {}
    }
    let cell = prepare(&CellInput::new(value), (row, column), false)?;
    Ok(Change { cell, date })
}

/// The changes of the Cells, as the save writes them.
struct Edits<'a> {
    changes: &'a mut Changes,
    /// The index and the name of each changed Sheet by the place of its table.
    sheets: BTreeMap<usize, (usize, String)>,
    /// The Styles of the file, if a change is a date.
    styles: CellStyles,
}

/// Gives the content of the part `name` of `zip` in clear to `write`, in
/// pieces, with the `edits` made if there are any.
fn give_part<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    name: &str,
    edits: Option<Edits<'_>>,
    write: &mut Out<'_>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let entry = zip.entry(name)?;
    let entry = entry.ok_or_else(|| corrupt(Location::in_part(name), "missing"))?;
    let mut entry = BufReader::new(entry);
    if let Some(edits) = edits {
        let xml = XmlReader::keeping_raw(entry, name)?;
        let (sheets, changes) = (edits.sheets, edits.changes);
        return rewrite::content(xml, write, sheets, changes, &edits.styles, budget);
    }
    loop {
        let chunk = entry
            .fill_buf()
            .map_err(|error| entry_error(name, &error))?;
        if chunk.is_empty() {
            return Ok(());
        }
        write(chunk, budget)?;
        let read = chunk.len();
        entry.consume(read);
    }
}

/// A file entry of the manifest with `attributes`, and with the size and the
/// `encryption-data` of an encrypted one; the names of the elements are
/// without prefix.
fn file_entry(attributes: &str, data: Option<&(u64, String)>) -> String {
    match data {
        Some((size, data)) => {
            format!("<file-entry {attributes} manifest:size=\"{size}\">{data}</file-entry>")
        }
        None => format!("<file-entry {attributes}></file-entry>"),
    }
}
