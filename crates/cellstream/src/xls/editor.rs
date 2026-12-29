//! Editing of xls (spec §9.6, ADR 0006): the streams and the storages of the
//! Compound File that no change touches are copied as they are.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::Path;

use super::Reader;
use super::cell::{error_code, number};
use super::container::STREAM_NAMES;
use super::decrypt::{ENCRYPTION_STREAM, Rc4Key, encrypted_entries};
use super::edit_cells::{Cells, Written, survey};
use super::edit_strings::{NewStrings, StringsEdit, read_globals, scan};
use super::rewrite::{Edits, Moves};
use super::sheet::{MAX_COLUMN, MAX_ROW};
use super::styles::Styles;
use crate::cfb::{
    CompoundFile, Storage, Stream, StreamEntry, StreamReader, check_names, compare_names,
    write_container_with,
};
use crate::editor::OpenedPath;
use std::collections::BTreeMap;

use crate::memory::{Charge, MemoryBudget};
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::temp::{TempDir, TempFile};
use crate::value::check_string_units;
use crate::xlsx::edit_strings::Text;
use crate::zip_archive::CHUNK;
use crate::{
    CellInput, CellRange, EditOptions, Error, ErrorKind, Font, Format, Location, ReadOptions,
    Result, SaveOptions, SheetInfo, SheetKind, SheetSelector, SheetVisibility, Style, StyleId,
    Value,
};

/// The bytes of one changed Cell in the Memory Budget: its place and Value,
/// and what `save` keeps of it.
const CHANGE_ESTIMATE: usize = 128;

/// The digital signature of a Workbook: the stream of [MS-OFFCRYPTO] 2.5.1.4
/// or the storage of 2.5.3.
const SIGNATURE_STREAM: &str = "_signatures";
const SIGNATURE_STORAGE: &str = "_xmlsignatures";

/// Editing of an existing xls Workbook: what no change touches is saved as
/// it was, also what cellstream does not read, such as macros.
///
/// For now only the Numbers, Bools, Error Values, Strings and Rich Texts of
/// the Cells change, and Cells are emptied: every other change gives
/// [`ErrorKind::UnsupportedFormat`].
///
/// The text of a changed Cell that no other Cell uses is emptied in the
/// Shared Strings Table of the file, so that nothing of it is left.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{EditOptions, SaveOptions, WriteOptions};
///
/// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = Cursor::new(writer.finish()?);
///
/// let editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
/// assert_eq!(editor.sheets()[0].name(), "Data");
/// let saved = editor.save(Vec::new(), SaveOptions::default())?;
/// assert!(!saved.is_empty());
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Editor<R> {
    /// What the Reader knows of the file, and its Memory Budget; in a box, as
    /// it is much larger than the Editors of the other File Formats.
    reader: Box<Reader<R>>,
    /// The Sheet that the changes go to, `None` without a worksheet.
    current: Option<usize>,
    /// The new content of the changed Cells of each Sheet, by its index.
    changes: BTreeMap<usize, Cells>,
    /// For a Workbook to copy to a URL of the Binding.
    temp: TempDir,
    /// The path the Workbook was opened from, `None` for a source.
    opened: Option<OpenedPath>,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R> fmt::Debug for Editor<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("xls::Editor")
            .field("sheets", &self.reader.sheets)
            .finish_non_exhaustive()
    }
}

/// The streams and storages with records that any encryption of an xls
/// encrypts where they are, besides the Workbook ([MS-XLS] 2.2.10): the
/// pivot caches and the revisions.
const PIVOT_CACHES: &str = "_SX_DB_CUR";
const REVISIONS: &str = "Revision Log";

/// Where the bytes of a stream to save come from.
enum Part {
    /// A stream of the file.
    Entry(StreamEntry),
    /// What was inside the `encryption` stream, in clear.
    Bytes(Vec<u8>),
}

/// The streams to save, each with its path.
type Parts = Vec<(String, Part)>;

/// The first name of `path`.
fn top(path: &str) -> &str {
    path.split_once('/').map_or(path, |(top, _)| top)
}

/// The bytes of the stream of `entry`, which count in `charge`.
fn whole<R: Read + Seek>(
    file: &mut CompoundFile<R>,
    entry: StreamEntry,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<u8>> {
    let len = usize::try_from(entry.size).unwrap_or(usize::MAX);
    charge.add(budget, len)?;
    // Exactly what is accounted: `read_to_end` from empty doubles past it.
    let mut bytes = Vec::with_capacity(len);
    let read = StreamReader::new(file, entry).read_to_end(&mut bytes);
    read.map_err(|error| {
        Error::carried_by(&error).unwrap_or_else(|| Error::io("cannot read the source", error))
    })?;
    Ok(bytes)
}

/// Puts back in its place each stream and storage that RC4 `CryptoAPI` moved
/// into the `encryption` stream ([MS-OFFCRYPTO] 2.3.5.4), such as the
/// Document Properties and the embedded objects, over what stands in for them
/// in clear; the `encryption` stream goes.
fn unpack<R: Read + Seek>(
    file: &mut CompoundFile<R>,
    key: &Rc4Key,
    (storages, streams): (&mut Vec<Storage>, &mut Parts),
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let is = |path: &str, name: &str| compare_names(path, name).is_eq();
    let Some(at) = streams.iter().position(|(p, _)| is(p, ENCRYPTION_STREAM)) else {
        return Ok(());
    };
    let Part::Entry(entry) = streams.remove(at).1 else {
        return Ok(());
    };
    let bytes = whole(file, entry, charge, budget)?;
    let entries = encrypted_entries(&bytes, key)?;
    for encrypted in &entries {
        let name = encrypted.name.as_str();
        streams.retain(|(path, _)| !is(top(path), name));
        storages.retain(|storage| !is(top(storage.path()), name));
    }
    for encrypted in entries {
        let name = encrypted.name.as_str();
        // A `/` would put it inside a storage.
        if name.contains('/') {
            let why = format!("the '{ENCRYPTION_STREAM}' stream has the name {name:?}");
            return Err(Error::new(ErrorKind::Corrupt, why));
        }
        charge.add(budget, encrypted.len())?;
        let clear = encrypted.clear(&bytes, key)?;
        if encrypted.is_stream {
            streams.push((encrypted.name, Part::Bytes(clear)));
            continue;
        }
        let mut storage = CompoundFile::open(io::Cursor::new(clear), budget)?;
        let (inner, entries) = storage.tree(charge, budget)?;
        for (path, entry) in entries {
            let bytes = whole(&mut storage, entry, charge, budget)?;
            streams.push((format!("{name}/{path}"), Part::Bytes(bytes)));
        }
        storages.extend(inner.into_iter().map(|storage| storage.under(name)));
    }
    let paths: Vec<&str> = streams.iter().map(|(path, _)| path.as_str()).collect();
    check_names(&paths, storages)
}

/// Copies what `source` reads to `out`.
fn copy(source: impl Read, out: &mut dyn Write) -> Result<()> {
    let copied = io::copy(&mut BufReader::with_capacity(CHUNK, source), out);
    copied.map(drop).map_err(|error| {
        Error::carried_by(&error).unwrap_or_else(|| Error::io("cannot write the output", error))
    })
}

/// The bytes of the text of `value` in the Memory Budget.
fn bytes(value: &Written) -> usize {
    match value {
        Written::Text(text) => text.bytes(),
        _ => 0,
    }
}

/// What a change gives until its box of the Phase 12 is done (spec §9.6).
fn not_yet(what: &str) -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        format!("{what} is not supported yet"),
    )
}

impl<R: Read + Seek> Editor<R> {
    /// Opens the xls Workbook in `source` to change it.
    ///
    /// # Errors
    ///
    /// Those of [`xls::Reader::open`](crate::xls::Reader::open),
    /// and [`ErrorKind::EditRefused`] for a Workbook with a digital
    /// signature, which any change makes invalid.
    pub fn open(source: R, options: EditOptions) -> Result<Self> {
        let temp = options.common.temp_dir(true);
        let options = ReadOptions {
            common: options.common,
            ..ReadOptions::default()
        };
        let mut reader = Box::new(Reader::open(source, options)?);
        let budget = &mut reader.budget;
        let file = reader.stream.compound_file_mut();
        if file.find_stream(SIGNATURE_STREAM, budget)?.is_some()
            || file.has_storage(SIGNATURE_STORAGE, budget)?
        {
            return Err(Error::new(
                ErrorKind::EditRefused,
                "the xls has a digital signature, which any change makes invalid: \
                 save it without one before editing it",
            ));
        }
        // Spec §9.6: the first visible worksheet, or the first of all.
        let sheets = &reader.sheets;
        let worksheet = |s: &SheetInfo| s.kind() == SheetKind::Worksheet;
        let current = sheets
            .iter()
            .position(|s| worksheet(s) && s.visibility() == SheetVisibility::Visible)
            .or_else(|| sheets.iter().position(worksheet));
        Ok(Self {
            reader,
            current,
            changes: BTreeMap::new(),
            temp,
            opened: None,
            _not_sync: PhantomData,
        })
    }

    /// The Sheets of the Workbook in the order of the tabs, also hidden
    /// ones, each with its kind (spec §6, §9.0).
    pub fn sheets(&self) -> &[SheetInfo] {
        &self.reader.sheets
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
        let sheets = &self.reader.sheets;
        let index = find_sheet(sheets, sheet.into())?;
        if sheets.get(index).map(SheetInfo::kind) != Some(SheetKind::Worksheet) {
            return Err(Error::new(
                ErrorKind::Usage,
                "only the Cells of a worksheet can be changed",
            ));
        }
        self.current = Some(index);
        Ok(index)
    }

    /// Changes the Cell at `row` and `column`, 0-based, of the current Sheet,
    /// which keeps its Style; one that is not there is made with the Style of
    /// its row, or else of its column. [`Value::Empty`] takes the Value and
    /// the Formula away, and makes no Cell. Changes come in any order, and on
    /// a Cell the last one counts.
    ///
    /// For now the Value is a Number, a Bool, an Error Value, a String, a Rich
    /// Text or nothing. The runs of a Rich Text take what they do not say
    /// from the Font of the Cell.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet or an array
    ///   kind or range that does not go together with the Formula;
    /// - [`ErrorKind::UnsupportedFormat`] for a date, a Formula or a Style;
    /// - [`ErrorKind::LimitExceeded`] for a Cell past the 65,536 rows or the
    ///   256 columns, a text over 32,767 characters or a Font of a run that
    ///   xls cannot hold;
    /// - [`ErrorKind::InvalidValue`] for a Value that xls cannot hold;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    ///
    /// [`save`](Self::save) gives [`ErrorKind::UnsupportedFormat`] for a Cell
    /// of a shared or array Formula or of a data table,
    /// [`ErrorKind::LimitExceeded`] for more Strings or Fonts than xls holds,
    /// and [`ErrorKind::Corrupt`] for a Cell that points past the Shared
    /// Strings Table, which would show a new String, or, when a text may go,
    /// for a Sheet that cannot be read.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like Writer::add_row"
    )]
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()> {
        let name = self.current_name()?;
        let at = Location::default().with_sheet(name);
        let at = at.with_row(row).with_column(column);
        let (row, value) =
            change(row, column, &cell).map_err(|error| error.with_location(at.clone()))?;
        let cells = self
            .changes
            .entry(self.current.unwrap_or_default())
            .or_default();
        let budget = &mut self.reader.budget;
        let new = usize::from(!cells.contains_key(&(row, column))) * CHANGE_ESTIMATE;
        budget
            .reserve(new + bytes(&value))
            .map_err(|error| error.with_location(at))?;
        if let Some(old) = cells.insert((row, column), value) {
            budget.release(bytes(&old));
        }
        Ok(())
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn append_row<'a>(
        &mut self,
        _cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
    ) -> Result<()> {
        Err(not_yet("adding rows to an xls"))
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn add_style(&mut self, _style: &Style) -> Result<StyleId> {
        Err(not_yet("changing the Styles of an xls"))
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn set_style(&mut self, _range: CellRange, _style: &Style) -> Result<()> {
        Err(not_yet("changing the Styles of an xls"))
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn clear_style(&mut self, _range: CellRange) -> Result<()> {
        Err(not_yet("changing the Styles of an xls"))
    }

    /// Writes the Workbook to `sink`, which it returns. The Editor is closed
    /// even if saving fails, and `sink` can then hold a part of the file.
    ///
    /// Some files hold two copies of the Workbook, the second one, the
    /// `Book` stream, for Excel 5.0 and 95: that one goes, as it would keep
    /// the old Cells.
    ///
    /// An encrypted xls is saved in clear, and only with
    /// [`SaveOptions::remove_password`], as cellstream writes no encrypted
    /// xls; one with the password `VelvetSweatshop`, which Excel tries
    /// without asking, without it too, as it protects nothing.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a password, or for an encrypted xls without
    ///   `remove_password`, before anything is written;
    /// - [`ErrorKind::Corrupt`] for a stream or a storage of the Compound File
    ///   that cannot be read;
    /// - [`ErrorKind::LimitExceeded`] for a file over 2 GiB, the limit of an
    ///   xls;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the index of the Compound
    ///   File does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails.
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        let remove = options.remove_password;
        options.password_after(None, Format::Xls)?;
        let stream = &mut self.reader.stream;
        if stream.decrypted().is_protected() && !remove {
            return Err(Error::new(
                ErrorKind::Usage,
                "cellstream writes no encrypted xls: this one is saved only in \
                 clear, with remove_password",
            ));
        }
        let mut charge = Charge::default();
        let budget = &mut self.reader.budget;
        let (mut storages, entries) = stream.compound_file_mut().tree(&mut charge, budget)?;
        let mut streams: Parts = entries
            .into_iter()
            .map(|(path, entry)| (path, Part::Entry(entry)))
            .collect();
        // Spec §9.6 (12.0c, D25): the first of the names is the Workbook that
        // was opened.
        let [workbook, book] = STREAM_NAMES;
        let named = |name| move |(path, _): &(String, _)| compare_names(path, name).is_eq();
        let dual = streams.iter().any(named(workbook));
        if dual {
            streams.retain(|stream| !named(book)(stream));
        }
        let opened = if dual { workbook } else { book };
        if let Some(key) = stream.decrypted().crypto_api_key() {
            let tree = (&mut storages, &mut streams);
            unpack(stream.compound_file_mut(), &key, tree, &mut charge, budget)?;
        }
        let (edits, strings) = self.changed_sheets(&mut charge)?;
        let stream = &mut self.reader.stream;
        let budget = &mut self.reader.budget;
        // In clear, the Workbook loses its FilePass; it moves too with changes.
        let encrypted = stream.is_encrypted();
        let moves = if encrypted || !edits.is_empty() {
            Some(Moves::plan(&mut stream.records, (edits, strings), budget)?)
        } else {
            None
        };
        let cipher = stream.decrypted().same_cipher(());
        let moves = &moves;
        let cipher = &cipher;
        let file = RefCell::new(stream);
        let file = &file;
        let copies = streams
            .iter()
            .map(|(path, part)| {
                let entry = match part {
                    Part::Bytes(bytes) => {
                        return Stream::new(path, bytes.len() as u64, |out| copy(&**bytes, out));
                    }
                    Part::Entry(entry) => *entry,
                };
                if let Some(moves) = moves
                    && compare_names(path, opened).is_eq()
                {
                    return Stream::new(path, moves.len(), |out| {
                        moves.write(&mut file.borrow_mut().records, out)
                    });
                }
                let records = compare_names(top(path), PIVOT_CACHES).is_eq()
                    || compare_names(path, REVISIONS).is_eq();
                Stream::new(path, entry.size, move |out| {
                    let mut file = file.borrow_mut();
                    let source = StreamReader::new(file.compound_file_mut(), entry);
                    if records && encrypted {
                        copy(cipher.same_cipher(source), out)
                    } else {
                        copy(source, out)
                    }
                })
            })
            .collect();
        let mut out = BufWriter::new(sink);
        write_container_with(&mut out, copies, &storages)?;
        out.into_inner()
            .map_err(|error| Error::io("cannot write the output", error.into_error()))
    }

    /// Reads what the changes need: each changed Sheet, and the Shared
    /// Strings Table if texts are added or may go.
    fn changed_sheets(&mut self, charge: &mut Charge) -> Result<(Edits, Option<StringsEdit>)> {
        let reader = &mut *self.reader;
        let (records, budget) = (&mut reader.stream.records, &mut reader.budget);
        let mut texts = self.changes.values().flat_map(BTreeMap::values);
        let adds = texts.any(|value| matches!(value, Written::Text(_)));
        let (mut edits, mut replaced) = (Edits::new(), 0_u32);
        for (sheet, cells) in std::mem::take(&mut self.changes) {
            let position = reader.positions.get(sheet).copied();
            let name = reader.sheets.get(sheet).map_or("", SheetInfo::name);
            let start = position.unwrap_or(u64::MAX);
            let edit = survey(records, start, name, cells, charge, budget).map_err(|error| {
                let at = Location::default().with_sheet(name);
                if error.location().row().is_none() {
                    error.with_location(at)
                } else {
                    error
                }
            })?;
            replaced = replaced.saturating_add(edit.labels);
            edits.insert(position.unwrap_or_default(), edit);
        }
        // The table changes for new texts, and for those that may go.
        if !adds && replaced == 0 {
            return Ok((edits, None));
        }
        // The new Strings go after those of the table, whose entries are
        // counted before.
        let globals = read_globals(records, charge, budget)?;
        let count = scan(records, &globals, (None, None), charge, budget)?.count;
        let file = self.temp.file()?;
        let mut new = NewStrings::new(file, count, &globals, &reader.normal_font);
        let (styles, run_fonts) = (&reader.styles, &reader.run_fonts);
        for edit in edits.values_mut() {
            edit.label(|text, xf| {
                let font = styles.get(usize::from(xf)).map(|style| &style.font);
                let cell = Font::of_cell(font, &run_fonts.cell);
                new.index(text, (xf, &cell), &globals, budget)
            })?;
        }
        let of = (Some(new.dsst()), None);
        let table = scan(records, &globals, of, charge, budget)?;
        let titles = reader.sheets.iter().map(|s| s.name().to_owned());
        let sheets = reader.positions.iter().copied().zip(titles).collect();
        let strings = StringsEdit::new(new, globals, table, replaced, sheets, budget)?;
        Ok((edits, Some(strings)))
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
    /// itself replaced, and the extension must not be that of another File
    /// Format: `xlsx`, `xlsm`, `xltx`, `xltm`, `ods`, `ots` or `csv`. Any
    /// other extension, or none, is accepted.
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
            check_extension(path)?;
            path.to_path_buf()
        };
        let (file, pending) = SiblingFile::create(&destination)?.split();
        // `save` closes the source, which Windows may refuse to replace.
        let file = self.save(file, options)?;
        pending.persist(&file)
    }

    /// Saves to an encrypted temporary file, to copy from its start to `name`,
    /// a URL of the Binding, as [`xlsx::Editor`](crate::xlsx::Editor) does
    /// (spec §9.6).
    pub(crate) fn save_temporary(self, name: &Path, options: SaveOptions) -> Result<TempFile> {
        check_extension(name)?;
        let file = self.temp.file()?;
        let mut file = self.save(file, options)?;
        file.rewind()
            .map_err(|source| Error::io("cannot read a temporary file", source))?;
        Ok(file)
    }

    /// The name of the current Sheet, or the error of a Workbook without a
    /// worksheet.
    pub(crate) fn current_name(&self) -> Result<&str> {
        let Some(sheet) = self.current else {
            let why = "the Workbook has no worksheet to change";
            return Err(Error::new(ErrorKind::Usage, why));
        };
        Ok(self.reader.sheets.get(sheet).map_or("", SheetInfo::name))
    }
}

/// What `cell` puts at `row` and `column`, checked at once (spec §9.6), and
/// the row as BIFF8 holds it.
fn change(row: u32, column: u16, cell: &CellInput<'_>) -> Result<(u16, Written)> {
    let limit = |why| Error::new(ErrorKind::LimitExceeded, why);
    let row = u16::try_from(row)
        .ok()
        .filter(|&row| u32::from(row) <= MAX_ROW)
        .ok_or_else(|| limit("row beyond the 65,536 rows of xls"))?;
    if column > MAX_COLUMN {
        return Err(limit("column beyond the 256 columns of xls"));
    }
    if cell.formula.is_some() || cell.array_kind.is_some() || cell.array_range.is_some() {
        return Err(not_yet("writing a Formula to an xls"));
    }
    if cell.style.is_some() {
        return Err(not_yet("changing the Styles of an xls"));
    }
    let value = match &cell.value {
        Value::Number(value) => Written::Number(number(*value)?),
        Value::Bool(value) => Written::Bool(*value),
        Value::Error(value) => Written::Error(error_code(value)?),
        // Spec §5.1: a text without characters is an empty Cell.
        Value::Empty | Value::String("") => Written::Empty,
        Value::RichText(rich) if rich.text().is_empty() => Written::Empty,
        Value::String(text) => {
            check_string_units(text, "xls")?;
            Written::Text(Text::Plain((*text).to_owned()))
        }
        Value::RichText(rich) => {
            check_string_units(rich.text(), "xls")?;
            // The Fonts of the runs are checked at once.
            for font in rich.runs().iter().filter_map(|run| run.font.as_ref()) {
                Styles::check_font(font)?;
            }
            Written::Text(Text::Rich((*rich).clone()))
        }
        Value::Date(_) | Value::DateTime(_) | Value::Duration(_) => {
            return Err(not_yet("writing a date to an xls"));
        }
    };
    Ok((row, value))
}

/// Checks that the extension of `path` is not that of another File Format
/// (spec §9.6).
fn check_extension(path: &Path) -> Result<()> {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !matches!(
        extension.to_ascii_lowercase().as_str(),
        "xlsx" | "xlsm" | "xltx" | "xltm" | "ods" | "ots" | "csv"
    ) {
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::Usage,
        format!(
            "the extension of '{}' says another file than the xls Workbook being saved",
            path.display()
        ),
    ))
}
