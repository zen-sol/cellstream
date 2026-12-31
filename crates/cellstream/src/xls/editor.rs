//! Editing of xls (spec §9.6, ADR 0006): the streams and the storages of the
//! Compound File that no change touches are copied as they are.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::Path;

use super::MAX_SHEETS;
use super::Reader;
use super::append::{Appended, NewRows, Placed};
use super::cell::{error_code, number};
use super::container::STREAM_NAMES;
use super::decrypt::{ENCRYPTION_STREAM, Rc4Key, encrypted_entries};
use super::edit_cells::{Cells, SheetEdit, Written, survey};
use super::edit_formulas::{NewFormula, link_records, links_of};
use super::edit_names::NewNames;
use super::edit_properties::NewTitles;
use super::edit_removed::{Before, Cites, GoneSheets, Removal, cites_gone};
use super::edit_sheets::{AddedSheets, NewSheet, Opens};
use super::edit_strings::{NewStrings, StringsEdit, read_globals, scan};
use super::edit_styles::NewStyles;
use super::links::Links;
use super::record::short_xl_unicode_string;
use super::records::Records;
use super::records::broken;
use super::rewrite::{Changes, Edits, Moves};
use super::sheet::{GRID, MAX_COLUMN, MAX_ROW};
use super::styles::Styles;
use super::stylesheet::RunFonts;
use super::unread::VBA_STORAGE;
use super::{edit_properties, edit_widths};
use crate::cfb::{
    CompoundFile, Storage, Stream, StreamEntry, StreamReader, check_names, compare_names,
    write_container_with,
};
use crate::columns::{DigitWidth, check_default_width};
use crate::editor::OpenedPath;
use crate::error::Poison;
use crate::formula::rename_sheets;
use crate::options::ActiveSheet;
use crate::sheet_name::{Cited, Renames, check_sheet_name};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::rc::Rc;
use std::sync::Arc;

use crate::memory::{Charge, MemoryBudget};
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::serial::{DateSystem, date_serial_and_format_in};
use crate::style::StyleRegistry;
use crate::temp::{TempDir, TempFile};
use crate::value::check_string_units;
use crate::xlsx::append::BUFFER;
use crate::xlsx::edit_merges::{MergeChange, MergeEdit};
use crate::xlsx::edit_properties::PropertyEdit;
use crate::xlsx::edit_strings::Text;
use crate::xlsx::edit_styles::{EDIT_ESTIMATE, Patch, StyleEdit};
use crate::xlsx::edit_widths::{NewWidths, give_widths};
use crate::xlsx::{first_worksheet, without_sheet};
use crate::zip_archive::CHUNK;
use crate::{
    CellInput, CellRange, DocumentProperties, EditOptions, Error, ErrorKind, Font, Format,
    Location, ReadOptions, Result, SaveOptions, SheetInfo, SheetKind, SheetOptions, SheetSelector,
    SheetVisibility, Style, StyleId, Value,
};

/// The bytes of one changed Cell in the Memory Budget: its place and Value,
/// and what `save` keeps of it.
pub(super) const CHANGE_ESTIMATE: usize = 128;

/// The digital signature of a Workbook: the stream of [MS-OFFCRYPTO] 2.5.1.4
/// or the storage of 2.5.3.
const SIGNATURE_STREAM: &str = "_signatures";
const SIGNATURE_STORAGE: &str = "_xmlsignatures";

/// Editing of an existing xls Workbook: what no change touches is saved as
/// it was, also what cellstream does not read, such as macros.
///
/// A change of a Value or a Formula makes the calculation of the Workbook
/// automatic, also if it was manual, and the program that opens it
/// recalculates: until it saves the file again, the other Formulas keep the
/// Cached Results they had, which can be old, also for a
/// [`Reader`](crate::xls::Reader).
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
    /// The new Sheets in their order, the last ones of `reader.sheets`, and
    /// which one is active.
    new_sheets: Vec<NewSheet>,
    active: ActiveSheet,
    /// How many `BoundSheet8` records the file has, also of a kind that
    /// `sheets` leaves out, and the number of each Sheet: that of its record,
    /// where those of the new Sheets come after them.
    of_file: usize,
    numbers: Vec<usize>,
    /// The removed Sheets, and by number those of the file: the position of
    /// the BOF, and whether it is a worksheet.
    gone: GoneSheets,
    gone_of_file: BTreeMap<usize, (u64, bool)>,
    /// The Sheets renamed or removed, in order, and the new names of those of
    /// the file by their number.
    renames: Renames,
    new_names: BTreeMap<usize, String>,
    /// The bytes of the new Sheets and names in the Memory Budget.
    new_charge: Charge,
    /// The new content of the changed Cells of each Sheet, by its index.
    changes: BTreeMap<usize, Cells>,
    /// The rows added to each Sheet, by its index, and their buffers in the
    /// Memory Budget.
    added: BTreeMap<usize, NewRows>,
    added_charge: Charge,
    /// An error of a temporary file of the added rows, which are then lost.
    poisoned: Poison,
    /// The changes to the Styles, in their order, and the Styles that they
    /// give, `None` without one.
    style_edits: Vec<StyleEdit>,
    registry: Option<StyleRegistry>,
    /// The column widths given for each Sheet, by its index, and their bytes
    /// in the Memory Budget.
    widths: BTreeMap<usize, NewWidths>,
    widths_charge: Charge,
    /// The ranges given to merge and to unmerge for each Sheet, by its index,
    /// and their bytes in the Memory Budget.
    merges: BTreeMap<usize, (Vec<MergeChange>, Charge)>,
    /// What the calls about the Document Properties have asked for.
    properties: PropertyEdit,
    /// The Sheets that the new Formulas cite, once there is one.
    links: Option<Links>,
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
pub(super) const PIVOT_CACHES: &str = "_SX_DB_CUR";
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

fn visible(sheet: &SheetInfo) -> bool {
    sheet.visibility() == SheetVisibility::Visible
}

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
        Written::Formula(formula) => formula.bytes(),
        _ => 0,
    }
}

/// `error` with the name of the Sheet where it was found.
fn of_sheet(error: Error, name: &str) -> Error {
    let at = error.location().clone().with_sheet(name);
    error.with_location(at)
}

/// The index of `text` among the Shared Strings, for a Cell of XF `own` after
/// `patch`, in a file whose XF records have the Fonts of `of_file`.
fn string_index(
    new: &mut NewStrings,
    (of_file, run_fonts): (&[Style], &RunFonts),
    (text, (own, patch)): (&Text, (u16, Option<Patch>)),
    styles: &mut NewStyles,
    budget: &mut MemoryBudget,
) -> Result<u32> {
    let xf = styles.index(own, patch, None, budget)?;
    let (from, set) = styles.over(own, patch);
    let font = of_file.get(from).map(|style| &style.font);
    let mut cell = Font::of_cell(font, &run_fonts.cell);
    if let Some(set) = set {
        cell = set.font.over(&cell);
    }
    new.index(text, (xf, &cell), styles, budget)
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
        let current = first_worksheet(&reader.sheets);
        let (names, _) = reader.formulas.links();
        let of_file = names.len();
        let mut bounds = names.iter().enumerate();
        let numbers = reader.sheets.iter().map(|sheet| {
            let bound = bounds.find(|(_, name)| *name == sheet.name());
            bound.map(|(number, _)| number)
        });
        let numbers = numbers.collect::<Option<_>>();
        let numbers = numbers.ok_or_else(|| broken("a Sheet has no BoundSheet8"))?;
        Ok(Self {
            reader,
            current,
            new_sheets: Vec::new(),
            active: ActiveSheet::after(of_file),
            of_file,
            numbers,
            gone: GoneSheets::default(),
            gone_of_file: BTreeMap::new(),
            renames: Renames::default(),
            new_names: BTreeMap::new(),
            new_charge: Charge::default(),
            changes: BTreeMap::new(),
            added: BTreeMap::new(),
            added_charge: Charge::default(),
            poisoned: Poison::default(),
            style_edits: Vec::new(),
            registry: None,
            widths: BTreeMap::new(),
            widths_charge: Charge::default(),
            merges: BTreeMap::new(),
            properties: PropertyEdit::default(),
            links: None,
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

    /// Adds a Sheet named `name` after the others, with the `options` of
    /// [`Writer::start_sheet`](crate::xls::Writer::start_sheet), and returns
    /// its index. It becomes the current one, and [`sheets`](Self::sheets) has
    /// it at once: a new Formula can cite it. Its Cells come in any order with
    /// [`set_cell`](Self::set_cell), and its rows with
    /// [`append_row`](Self::append_row), from the first one.
    ///
    /// The Workbook opens on it only if `options` make it
    /// [`active`](SheetOptions::active), else where it opened before.
    ///
    /// The program that opens the file saved recalculates it, as after a
    /// change of a Value: `INDIRECT` or `SHEETS` can give another result.
    ///
    /// # Errors
    ///
    /// Those of [`Writer::start_sheet`](crate::xls::Writer::start_sheet) but
    /// [`ErrorKind::Io`], and then no Sheet is added:
    ///
    /// - [`ErrorKind::InvalidValue`] for a name that xls does not accept, or
    ///   that another Sheet has regardless of case, and for a width that is not
    ///   a number from 0 to 255;
    /// - [`ErrorKind::LimitExceeded`] for a name longer than 31 characters,
    ///   beyond 32,767 Sheets, for a column past the 256 or for frozen panes
    ///   that leave nothing to scroll;
    /// - [`ErrorKind::Usage`] for a column given twice, a second new Sheet that
    ///   is active, or one that is not visible;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Sheet does not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, SheetOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
    /// let options = SheetOptions::default().column_widths(&[(0, 30.0)]).active(true);
    /// assert_eq!(editor.add_sheet("Summary", options)?, 1);
    /// editor.append_row([(0, CellInput::new("Total"))])?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn add_sheet(&mut self, name: &str, options: SheetOptions<'_>) -> Result<usize> {
        self.poisoned.check()?;
        let reader = &mut *self.reader;
        let (names, _) = reader.formulas.links();
        let number = names.len();
        if number - self.gone.among(number) >= MAX_SHEETS {
            let why = "a Workbook holds at most 32,767 Sheets in xls";
            return Err(Error::new(ErrorKind::LimitExceeded, why));
        }
        check_sheet_name(name, names.iter().map(String::as_str))?;
        let digit = reader.digit;
        let default = digit.check_options(options, GRID)?;
        let mut active = self.active;
        active.add(options)?;
        // After the file, and after what a broken one says its Sheets are at.
        let position = if let Some(last) = self.new_sheets.last() {
            last.end()
        } else {
            let gone = self.gone_of_file.values().map(|(position, _)| position);
            let of_file = reader.positions.iter().chain(gone).max();
            let of_file = of_file.map_or(0, |&at| at + 1);
            reader.stream.records.stream_len()?.max(of_file)
        };
        let budget = &mut reader.budget;
        // Its name, here and for the Formulas, and what is kept of it.
        let bytes = size_of::<NewSheet>() + size_of::<SheetInfo>() + 2 * name.len();
        self.new_charge.add(budget, bytes)?;
        let place = (number, position);
        let new = NewSheet::new(name, options, (default, digit), place, budget)?;
        let formulas = Arc::get_mut(&mut reader.formulas)
            .ok_or_else(|| broken("the Formulas of the file are being read"))?;
        formulas.add_sheet(name.to_owned());
        let sheet = reader.sheets.len();
        reader
            .sheets
            .push(SheetInfo::new(name.to_owned(), options.visibility));
        reader.positions.push(position);
        self.numbers.push(number);
        self.new_sheets.push(new);
        self.active = active;
        self.current = Some(sheet);
        Ok(sheet)
    }

    /// Gives the Sheet `sheet`, of any kind and also a new one, the name
    /// `new_name`: [`sheets`](Self::sheets) has it at once, and new Formulas
    /// cite the Sheet by it. The name may be the one it has, and then nothing
    /// changes, or that in another case.
    ///
    /// Every Formula of the Workbook cites the Sheet by its new name, also
    /// those given before this call, and so do the sources of pivot tables,
    /// consolidations and query tables, the pivot charts, and the links to a
    /// place of the Workbook, which Excel leaves at the old name. The old name
    /// stays in texts, such as that of `INDIRECT("Data!A1")`, in macros, in
    /// other Workbooks and in the copy of its link that a shape keeps for Excel
    /// 2007 and later, which do not use it.
    ///
    /// The program that opens the file saved recalculates it, as after a
    /// change of a Value: `INDIRECT` or `CELL` can give another result.
    ///
    /// # Errors
    ///
    /// And then no name changes:
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet;
    /// - [`ErrorKind::InvalidValue`] for a name that xls does not accept, or
    ///   that another Sheet has regardless of case;
    /// - [`ErrorKind::LimitExceeded`] for a name longer than 31 characters;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the name does not fit.
    ///
    /// [`save`](Self::save) gives [`ErrorKind::EditRefused`] for a link or a
    /// source that seems to cite the Sheet and cannot be read, and
    /// [`ErrorKind::LimitExceeded`] for a Formula of an added row that the new
    /// name makes longer than 8,192 characters.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.start_sheet("Summary", &[])?;
    /// writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=Data!A1"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
    /// // The Formula becomes `='Data 2027'!A1`.
    /// editor.rename_sheet("Data", "Data 2027")?;
    /// assert_eq!(editor.sheets()[0].name(), "Data 2027");
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn rename_sheet<'a>(
        &mut self,
        sheet: impl Into<SheetSelector<'a>>,
        new_name: &str,
    ) -> Result<()> {
        self.poisoned.check()?;
        let reader = &mut *self.reader;
        let index = find_sheet(&reader.sheets, sheet.into())?;
        let old = reader.sheets.get(index).map_or("", SheetInfo::name);
        let old = old.to_owned();
        if old == new_name {
            return Ok(());
        }
        let (names, _) = reader.formulas.links();
        let bound = self.numbers.get(index).copied().unwrap_or(usize::MAX);
        let others = names.iter().enumerate().filter(|(at, _)| *at != bound);
        check_sheet_name(new_name, others.map(|(_, name)| name.as_str()))?;
        let new_bound = short_xl_unicode_string(new_name)?;
        let budget = &mut reader.budget;
        // Also its name here, for the Formulas and in its `BoundSheet8`.
        let bytes = Renames::estimate(&old, new_name) + 4 * new_name.len();
        self.new_charge.add(budget, bytes)?;
        if let Some(links) = &mut self.links {
            links.rename(&old, new_name, budget)?;
        }
        let formulas = Arc::get_mut(&mut reader.formulas)
            .ok_or_else(|| broken("the Formulas of the file are being read"))?;
        formulas.rename_sheet(bound, new_name.to_owned());
        let mut new_sheets = self.new_sheets.iter_mut();
        if let Some(sheet) = new_sheets.find(|sheet| sheet.number == bound) {
            sheet.rename(&new_bound);
        } else {
            self.new_names.insert(bound, new_name.to_owned());
        }
        if let Some(sheet) = reader.sheets.get_mut(index) {
            sheet.rename(new_name.to_owned());
        }
        self.renames.push(&old, new_name);
        Ok(())
    }

    /// Removes the Sheet `sheet`, of any kind and also a new one, with all that
    /// is in it: [`sheets`](Self::sheets) loses it at once, and those after it
    /// go down by one index. If it was the current one, the first visible
    /// worksheet is from now on, or the first worksheet if all are hidden. If
    /// the Workbook opened on it, it opens on the first visible Sheet.
    ///
    /// What cites the Sheet elsewhere is never left broken:
    /// [`save`](Self::save) refuses to remove a Sheet that a Formula of another
    /// one cites, or a data validation, a conditional format, a chart, a
    /// control, a consolidation or a pivot table. It looks at the Workbook with
    /// all its changes: a Formula that [`set_cell`](Self::set_cell) replaces,
    /// before or after this call, does not count. A defined name that cites
    /// only the Sheet goes with it, unless something uses it; a range of Sheets
    /// that starts or ends at it, as in `SUM(Data:End!A1)`, has those left.
    /// Links to it and texts, as in `INDIRECT("Data!A1")`, stay and lead
    /// nowhere.
    ///
    /// The program that opens the file saved recalculates it, as after a
    /// change of a Value.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, and for the last one that is
    ///   visible;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the change does not fit.
    ///
    /// [`save`](Self::save) gives [`ErrorKind::EditRefused`] also for a
    /// Workbook with VBA macros, whose project keeps a module for each Sheet,
    /// for a shared one, and for a Formula that cannot be read.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, ErrorKind, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.start_sheet("Summary", &[])?;
    /// writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=Data!A1"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xls::Editor::open(file.clone(), EditOptions::default())?;
    /// editor.remove_sheet("Data")?;
    /// assert_eq!(editor.sheets()[0].name(), "Summary");
    /// // Summary!A1 cites it.
    /// let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::EditRefused);
    ///
    /// let mut editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
    /// editor.remove_sheet("Data")?;
    /// editor.set_cell(0, 0, CellInput::new(1.0))?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn remove_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()> {
        self.poisoned.check()?;
        let reader = &mut *self.reader;
        let index = find_sheet(&reader.sheets, sheet.into())?;
        let mut others = reader.sheets.iter().enumerate();
        if !others.any(|(at, sheet)| at != index && visible(sheet)) {
            return Err(Error::new(
                ErrorKind::Usage,
                "the last visible Sheet of the Workbook cannot be removed",
            ));
        }
        let name = reader.sheets.get(index).map_or("", SheetInfo::name);
        let number = self.numbers.get(index).copied().unwrap_or_default();
        let no_name = GoneSheets::name(number);
        let budget = &mut reader.budget;
        let estimate = Renames::estimate(name, &no_name) + 4 * no_name.len();
        self.new_charge.add(budget, estimate)?;
        if let Some(links) = &mut self.links {
            links.rename(name, &no_name, budget)?;
        }
        let formulas = Arc::get_mut(&mut reader.formulas)
            .ok_or_else(|| broken("the Formulas of the file are being read"))?;
        formulas.rename_sheet(number, no_name);

        self.numbers.remove(index);
        let info = reader.sheets.remove(index);
        let position = reader.positions.remove(index);
        self.renames.remove(info.name(), number);
        self.gone.insert(number);
        if number < self.of_file {
            let worksheet = info.kind() == SheetKind::Worksheet;
            self.gone_of_file.insert(number, (position, worksheet));
            self.new_names.remove(&number);
        }
        self.new_sheets.retain(|sheet| sheet.number != number);
        self.active.remove(number);
        self.current = match self.current {
            Some(current) if current == index => first_worksheet(&reader.sheets),
            Some(current) if current > index => Some(current - 1),
            current => current,
        };

        // Its changes go, and those of the Sheets after it take their index.
        let cells = without_sheet(&mut self.changes, index).unwrap_or_default();
        let cells = cells.values().map(|value| CHANGE_ESTIMATE + bytes(value));
        budget.release(cells.sum());
        without_sheet(&mut self.added, index);
        without_sheet(&mut self.widths, index);
        if let Some((_, mut charge)) = without_sheet(&mut self.merges, index) {
            charge.clear(budget);
        }
        self.style_edits.retain_mut(|edit| {
            let stays = edit.sheet != index;
            edit.sheet -= usize::from(edit.sheet > index);
            stays
        });
        Ok(())
    }

    /// Changes the Cell at `row` and `column`, 0-based, of the current Sheet,
    /// which keeps its Style; one that is not there is made with the Style of
    /// its row, or else of its column. [`Value::Empty`] takes the Value and
    /// the Formula away, and makes no Cell. Changes come in any order, and on
    /// a Cell the last one counts.
    ///
    /// The Value given with a Formula is its Cached Result. Writing the first
    /// Cell of an array Formula or of a data table replaces it whole and empties
    /// its other Cells; when the first Cell of a shared Formula changes, each
    /// other one gets its own.
    ///
    /// A new array Formula takes [`CellInput::with_array_range`], or its Cell
    /// alone; xls has no dynamic one, which becomes classic. The other Cells of
    /// the range lose their Value and show their part of the result once the
    /// file is recalculated; those that are not there are made.
    ///
    /// A Style of [`CellInput::with_style`] counts as one of
    /// [`set_style`](Self::set_style) for this Cell. A date takes the default
    /// Number Format of its type if that of the Cell does not show it. The runs
    /// of a Rich Text take what they do not say from the Font of the Cell.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet, a
    ///   [`StyleId`] of another object, an array kind without a Formula or an
    ///   array range without a kind;
    /// - [`ErrorKind::LimitExceeded`] for a Cell or an array range past the
    ///   65,536 rows or the 256 columns, a text over 32,767 characters, or a
    ///   Formula or a Font of a run that xls cannot hold;
    /// - [`ErrorKind::InvalidValue`] for a Value or a Formula that xls cannot
    ///   hold, a Formula that does not parse or that cites a Sheet that the
    ///   Workbook does not have, or an array range that does not start at the
    ///   Cell;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    ///
    /// [`save`](Self::save) gives [`ErrorKind::EditRefused`] for a Cell that a
    /// merge covers, one of a pivot table, or one of an array Formula or a data
    /// table other than the first unless the first changes too, and for a new
    /// array Formula that shares a Cell with a merge, a table, a pivot table, a
    /// part of another array or another changed Cell,
    /// [`ErrorKind::MemoryBudgetExceeded`] for array ranges that do not fit,
    /// [`ErrorKind::LimitExceeded`] for more Strings, Fonts, Number Formats or
    /// cell formats than xls holds, and [`ErrorKind::Corrupt`] for a Cell that
    /// points past the Shared Strings Table or the cell formats, which would
    /// show a new String or a new Style, or, when a text may go, for a Sheet
    /// that cannot be read.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like Writer::add_row"
    )]
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()> {
        let name = self.current_name()?;
        let at = Location::default().with_sheet(name);
        let at = at.with_row(row).with_column(column);
        let new = change(row, column, &cell, self.date_system());
        let (row, mut value) = new.map_err(|error| error.with_location(at.clone()))?;
        let style = self.own_style(cell.style, &at)?;
        if let Some(text) = cell.formula {
            // Spec §5.2: xls has no dynamic array, which becomes a classic one.
            let array = cell.array_at(row.into(), column).map(|(_, range)| range);
            let new = self.formula(text, (value, array));
            value = Written::Formula(Box::new(
                new.map_err(|error| error.with_location(at.clone()))?,
            ));
        }
        let sheet = self.current.unwrap_or_default();
        let cells = self.changes.entry(sheet).or_default();
        let budget = &mut self.reader.budget;
        let new = usize::from(!cells.contains_key(&(row, column))) * CHANGE_ESTIMATE;
        let edit = style.map_or(0, |_| EDIT_ESTIMATE);
        budget
            .reserve(new + bytes(&value) + edit)
            .map_err(|error| error.with_location(at))?;
        if let Some(old) = cells.insert((row, column), value) {
            budget.release(bytes(&old));
        }
        let row = row.into();
        let range = CellRange::new(row, column, row, column).filter(|_| style.is_some());
        self.style_edits.extend(range.map(|range| StyleEdit {
            sheet,
            range,
            style,
        }));
        Ok(())
    }

    /// Adds a row of `cells` after the last row of the current Sheet with a
    /// Value or a Formula, counting the other changes, as
    /// [`xlsx::Editor::append_row`](crate::xlsx::Editor::append_row) does. A
    /// merge or a pivot table that starts no lower takes its rows too, and a
    /// row without Cells leaves an empty one. The rows that have only Styles
    /// are filled and keep them.
    ///
    /// The columns are strictly increasing. Each Cell follows the rules of
    /// [`set_cell`](Self::set_cell), and an array Formula is in its Cell alone.
    ///
    /// A table of the file does not grow to the rows added below it: it is
    /// copied as it is, and its Cells are Cells like the others.
    ///
    /// # Errors
    ///
    /// Those of [`set_cell`](Self::set_cell), [`ErrorKind::Usage`] for columns
    /// out of order or an array range, and [`ErrorKind::Io`] if the temporary
    /// file of the rows fails, after which only that error comes.
    /// [`save`](Self::save) gives [`ErrorKind::LimitExceeded`] for rows past
    /// the 65,536 of xls, and [`ErrorKind::EditRefused`] for a Cell that a
    /// merge covers or of a pivot table, and for an array Formula in a merge
    /// or a table.
    pub fn append_row<'a>(
        &mut self,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
    ) -> Result<()> {
        let at = Location::default().with_sheet(self.current_name()?);
        let mut charge = Charge::default();
        let row = self.new_row(cells, &at, &mut charge);
        charge.clear(&mut self.reader.budget);
        let row = row?;
        let rows = match self.added.entry(self.current.unwrap_or_default()) {
            Entry::Occupied(rows) => rows.into_mut(),
            // shortcut: one open file for each Sheet that gets rows, share one
            // if a Workbook with a thousand of them runs out of files.
            Entry::Vacant(place) => {
                let budget = &mut self.reader.budget;
                // With the buffer of its file.
                self.added_charge
                    .add(budget, BUFFER + size_of::<NewRows>())?;
                place.insert(NewRows::new(self.poisoned.record(self.temp.file())?))
            }
        };
        self.poisoned
            .record(rows.add(&row))
            .map_err(|error| error.with_location(at))
    }

    /// The `cells` of a row to add to the Sheet of `at`, counted in `charge`.
    fn new_row<'a>(
        &mut self,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        at: &Location,
        charge: &mut Charge,
    ) -> Result<Vec<Appended>> {
        let mut row: Vec<Appended> = Vec::new();
        for (column, cell) in cells {
            let at = at.clone().with_column(column);
            if row.last().is_some_and(|last| column <= last.column) {
                return Err(Error::columns_out_of_order().with_location(at));
            }
            if cell.array_range.is_some() {
                let why = "an added row takes an array Formula without a range, as only save \
                           knows the row: give it to set_cell";
                return Err(Error::new(ErrorKind::Usage, why).with_location(at));
            }
            let style = self.own_style(cell.style, &at)?;
            // The row is known, and checked, only in `save`.
            let new = change(0, column, &cell, self.date_system());
            let (_, value) = new.map_err(|error| error.with_location(at.clone()))?;
            let array = cell.array_at(0, column).map(|(_, range)| range);
            if let Some(text) = cell.formula {
                // Checked now; compiled again in `save`, when the row is known.
                let new = self.formula(text, (value.clone(), array));
                new.map_err(|error| error.with_location(at.clone()))?;
            }
            let new = Appended {
                column,
                style,
                formula: cell.formula.map(str::to_owned),
                known: self.renames.len(),
                array: array.is_some(),
                value,
            };
            let text = new.formula.as_ref().map_or(0, String::len);
            charge
                .add(
                    &mut self.reader.budget,
                    CHANGE_ESTIMATE + bytes(&new.value) + text,
                )
                .map_err(|error| error.with_location(at))?;
            row.push(new);
        }
        Ok(row)
    }

    /// The Date System of the Workbook.
    fn date_system(&self) -> DateSystem {
        if self.reader.date1904 {
            DateSystem::Base1904
        } else {
            DateSystem::Base1900
        }
    }

    /// `id` as the registry knows it.
    fn own_style(&self, id: Option<StyleId>, at: &Location) -> Result<Option<StyleId>> {
        match (&self.registry, id) {
            (Some(registry), id) => registry.own(id, at),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(Error::unknown_style().with_location(at.clone())),
        }
    }

    /// The new Formula of `text`, checked.
    fn formula(&mut self, text: &str, cached: (Written, Option<CellRange>)) -> Result<NewFormula> {
        let reader = &mut *self.reader;
        let (sheets, budget) = (&reader.sheets, &mut reader.budget);
        let links = self.links.get_or_insert_with(|| links_of(&reader.formulas));
        NewFormula::new(text, cached, sheets, links, budget)
    }

    /// Registers a Style for [`CellInput::with_style`]; equal ones have one
    /// [`StyleId`], which holds only for this Editor.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidValue`] for an attribute that no Workbook can
    ///   hold, such as a rotation past 90 degrees;
    /// - [`ErrorKind::LimitExceeded`] for a font name, a font size or a Number
    ///   Format past the limits of xls;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Style does not fit.
    pub fn add_style(&mut self, style: &Style) -> Result<StyleId> {
        let budget = &mut self.reader.budget;
        let registry = match &mut self.registry {
            Some(registry) => registry,
            none => none.insert(StyleRegistry::new(budget)?),
        };
        if let Some(id) = registry.find(style)? {
            return Ok(id);
        }
        // Its own limits, without the records of the file, which `save` knows.
        Styles::new().check(style)?;
        registry.add(style.clone(), budget)
    }

    /// Changes the Style of the Cells of `range` in the current Sheet, only in
    /// what `style` says, as
    /// [`xlsx::Editor::set_style`](crate::xlsx::Editor::set_style) does: the
    /// rest stays, also what cellstream does not read, such as a pattern or a
    /// gradient. The Cells that the file does not have are made, empty, with
    /// the Style of their row or column under this one.
    ///
    /// The palette of the file does not change: a colour that it does not have
    /// is written exact for Excel 2007 and later, and as the nearest one of the
    /// palette for older ones and for LibreOffice.
    ///
    /// # Errors
    ///
    /// Those of [`add_style`](Self::add_style), [`ErrorKind::Usage`] for a
    /// Workbook without a worksheet and [`ErrorKind::LimitExceeded`] for a
    /// range past the grid. [`save`](Self::save) gives the limits that count
    /// the records of the file.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{Color, EditOptions, SaveOptions, Style, WriteOptions};
    ///
    /// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
    /// let mut yellow = Style::default();
    /// yellow.fill = Some(Color::rgb(0xFF, 0xFF, 0));
    /// editor.set_style("A1:C1".parse()?, &yellow)?;
    /// editor.clear_style("B1".parse()?)?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn set_style(&mut self, range: CellRange, style: &Style) -> Result<()> {
        self.check_range(range)?;
        let style = self.add_style(style)?;
        self.edit_style(range, Some(style))
    }

    /// Takes the whole Style away from the Cells of `range` in the current
    /// Sheet, which take the default one of the Workbook, not that of their
    /// row or column. No Cell is made.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a Workbook without a worksheet,
    /// [`ErrorKind::LimitExceeded`] for a range past the grid and
    /// [`ErrorKind::MemoryBudgetExceeded`] if the change does not fit.
    pub fn clear_style(&mut self, range: CellRange) -> Result<()> {
        self.check_range(range)?;
        self.edit_style(range, None)
    }

    fn edit_style(&mut self, range: CellRange, style: Option<StyleId>) -> Result<()> {
        let reserved = self.reader.budget.reserve(EDIT_ESTIMATE);
        if let Err(error) = reserved {
            let at = Location::default().with_sheet(self.current_name()?);
            return Err(error.with_location(at));
        }
        self.style_edits.push(StyleEdit {
            sheet: self.current.unwrap_or_default(),
            range,
            style,
        });
        Ok(())
    }

    /// Checks that `range` is in the grid of the current Sheet.
    fn check_range(&self, range: CellRange) -> Result<()> {
        let name = self.current_name()?;
        if range.last_row() > MAX_ROW || range.last_column() > MAX_COLUMN {
            let why = "range beyond the 65,536 rows or the 256 columns of xls";
            let at = Location::default().with_sheet(name);
            return Err(Error::new(ErrorKind::LimitExceeded, why).with_location(at));
        }
        Ok(())
    }

    /// Changes the widths of the columns given, by 0-based index, in the
    /// current Sheet: in characters as
    /// [`Reader::column_widths`](crate::xls::Reader::column_widths) gives
    /// them, where 0 hides the column, another width shows it again and `None`
    /// takes it back to the default width of the Sheet. The other columns stay
    /// as they are, also their Styles and groups; of a column given in more
    /// than one call, the last width counts.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a column given twice in `widths`, or a
    ///   Workbook without a worksheet;
    /// - [`ErrorKind::InvalidValue`] for a width that is not a number from 0
    ///   to 255;
    /// - [`ErrorKind::LimitExceeded`] for a column past the 256 of xls;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the widths do not fit.
    ///
    /// With an error no column changes. [`save`](Self::save) gives
    /// [`ErrorKind::Corrupt`] for a Sheet whose columns it cannot tell: two
    /// records over the same column, or one cut short.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{EditOptions, ReadOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[(0, 20.0)])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
    /// editor.set_column_widths(&[(1, Some(30.0)), (2, Some(0.0))])?;
    /// let saved = Cursor::new(editor.save(Vec::new(), SaveOptions::default())?);
    ///
    /// let mut reader = cellstream::xls::Reader::open(saved, ReadOptions::default())?;
    /// reader.select_sheet(0)?;
    /// let widths = reader.column_widths()?;
    /// assert_eq!([0, 1, 2].map(|column| widths.get(column)), [Some(20.0), Some(30.0), Some(0.0)]);
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn set_column_widths(&mut self, widths: &[(u16, Option<f64>)]) -> Result<()> {
        let sheet = self.current_sheet()?;
        let (charge, budget) = (&mut self.widths_charge, &mut self.reader.budget);
        give_widths(&mut self.widths, sheet, (widths, GRID), charge, budget)
    }

    /// Changes the default column width of the current Sheet, in characters:
    /// that of the columns without a width of their own. `None`, as 8.43, is
    /// the standard one, and 0 hides those columns. The columns with a width
    /// that was not set by hand take it too, and the hidden ones stay hidden.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a width that is not a number from 0 to
    /// 255, and [`ErrorKind::Usage`] for a Workbook without a worksheet.
    pub fn set_default_column_width(&mut self, width: Option<f64>) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        check_default_width(width).map_err(|error| error.with_location(at))?;
        self.widths.entry(sheet).or_default().set_default(width);
        Ok(())
    }

    /// Merges `range` in the current Sheet, as
    /// [`xlsx::Editor::merge_cells`](crate::xlsx::Editor::merge_cells) does.
    /// No Cell that it covers can have a Value: empty them first, to lose
    /// them.
    ///
    /// This and [`unmerge_cells`](Self::unmerge_cells) count in the order of
    /// the calls. The Cached Results stay as they are.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::LimitExceeded`] for a range of one Cell or past the
    ///   65,536 rows or the 256 columns;
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the merges do not fit.
    ///
    /// [`save`](Self::save) gives [`ErrorKind::EditRefused`] for a covered
    /// Cell with a Value, and for a merge that shares a Cell with another one,
    /// a table, a pivot table, an array Formula or a data table, and
    /// [`ErrorKind::Corrupt`] for a Sheet with a merge past the columns.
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
    /// let mut editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
    /// editor.merge_cells("A1:B1".parse()?)?;
    /// editor.unmerge_cells("B1".parse()?)?;
    /// editor.merge_cells("A1:A2".parse()?)?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        let (_, at) = self.current_sheet()?;
        let change = MergeChange::merge(range, GRID).map_err(|error| error.with_location(at))?;
        self.change_merges(change)
    }

    /// Splits every merge of the current Sheet that shares a Cell with
    /// `range`, also one that is not all in it; without any, nothing changes.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a range past the grid,
    /// [`ErrorKind::Usage`] for a Workbook without a worksheet and
    /// [`ErrorKind::MemoryBudgetExceeded`] if the change does not fit.
    pub fn unmerge_cells(&mut self, range: CellRange) -> Result<()> {
        self.check_range(range)?;
        self.change_merges(MergeChange::unmerge(range))
    }

    fn change_merges(&mut self, change: MergeChange) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        let (given, held) = self.merges.entry(sheet).or_default();
        held.push(given, change, &mut self.reader.budget)
            .map_err(|error| error.with_location(at))
    }

    /// Changes the Document Properties of the Workbook that `properties` has,
    /// the custom ones one by one, by name regardless of case; an empty string
    /// is written empty. The others stay as they are, and `modified` changes
    /// only if given. Of a property given in more calls the last one counts.
    ///
    /// The Cached Results stay as they are.
    ///
    /// # Errors
    ///
    /// Those of creating a Writer with these
    /// [`properties`](crate::WriteOptions::properties), and then none changes:
    /// [`ErrorKind::LimitExceeded`], [`ErrorKind::InvalidValue`] and
    /// [`ErrorKind::MemoryBudgetExceeded`]. [`save`](Self::save) gives
    /// [`ErrorKind::Corrupt`] for a property stream to change that cannot be
    /// read, and [`ErrorKind::EditRefused`] for a new text that needs another
    /// code page when one that stays cannot be moved to it.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{DocumentProperties, EditOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
    /// let mut properties = DocumentProperties::default();
    /// properties.title = Some("Report".into());
    /// // Nobody's name and company go with the file.
    /// editor.clear_properties()?;
    /// editor.set_properties(properties)?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn set_properties(&mut self, properties: DocumentProperties) -> Result<()> {
        self.poisoned.check()?;
        properties.validate()?;
        self.properties
            .set(properties, &[], &mut self.reader.budget)
    }

    /// Takes away every Document Property of the Workbook, dates and custom
    /// ones included, also those given before;
    /// [`set_properties`](Self::set_properties) can then give new ones. What
    /// else their streams hold stays, such as the name of the application and
    /// the hyperlinks of the document.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn clear_properties(&mut self) -> Result<()> {
        self.poisoned.check()?;
        self.properties.clear(&mut self.reader.budget);
        Ok(())
    }

    /// Puts in `streams` the two property streams as the changes leave them,
    /// with the new Sheets and names among their titles.
    fn change_properties(&mut self, streams: &mut Parts, charge: &mut Charge) -> Result<()> {
        // Those of the file are its worksheets that are not new.
        let sheets = &self.reader.sheets;
        let (of_file, new) = sheets.split_at(sheets.len() - self.new_sheets.len());
        let worksheets = of_file.iter().filter(|s| s.kind() == SheetKind::Worksheet);
        let gone = self.gone_of_file.iter();
        let gone = gone.filter(|(_, (_, worksheet))| *worksheet);
        let titles = NewTitles {
            gone: gone.map(|(number, _)| *number).collect(),
            renames: &self.renames,
            worksheets: worksheets.map(SheetInfo::name).collect(),
            new: new.iter().map(SheetInfo::name).collect(),
        };
        let budget = &mut self.reader.budget;
        let file = self.reader.stream.compound_file_mut();
        for name in edit_properties::STREAMS {
            let at = streams
                .iter()
                .position(|(path, _)| compare_names(path, name).is_eq());
            let mut read = Charge::default();
            let old = match at.and_then(|at| streams.get(at)) {
                Some((_, Part::Entry(entry))) => Some(whole(file, *entry, &mut read, budget)),
                Some((_, Part::Bytes(bytes))) => Some(Ok(bytes.clone())),
                None => None,
            };
            let new = old.transpose().and_then(|old| {
                let old = old.as_deref();
                let edit = (&self.properties, &titles);
                edit_properties::changed(name, old, edit, charge, budget)
            });
            read.clear(budget);
            let Some(new) = new? else { continue };
            match at.and_then(|at| streams.get_mut(at)) {
                Some((_, part)) => *part = Part::Bytes(new),
                None => streams.push((name.to_owned(), Part::Bytes(new))),
            }
        }
        Ok(())
    }

    /// The index of the current Sheet, and the place of its errors.
    fn current_sheet(&self) -> Result<(usize, Location)> {
        let at = Location::default().with_sheet(self.current_name()?);
        Ok((self.current.unwrap_or_default(), at))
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
        self.poisoned.check()?;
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
        let removal = self.find_removed((&mut storages, &mut streams), &mut charge)?;
        self.change_properties(&mut streams, &mut charge)?;
        let changes = self.changed_sheets(removal, &mut charge)?;
        let stream = &mut self.reader.stream;
        let budget = &mut self.reader.budget;
        // In clear, the Workbook loses its FilePass; it moves too with changes.
        let encrypted = stream.is_encrypted();
        let moves = if encrypted || !changes.is_empty() {
            Some(Moves::plan(&mut stream.records, changes, budget)?)
        } else {
            None
        };
        let budget = &RefCell::new(budget);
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
                        let records = &mut file.borrow_mut().records;
                        moves.write(records, &mut budget.borrow_mut(), out)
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

    /// Finds what goes with the removed Sheets of the file, `None` without any,
    /// and takes their objects and pivot caches out of `storages` and
    /// `streams`.
    fn find_removed(
        &mut self,
        (storages, streams): (&mut Vec<Storage>, &mut Parts),
        charge: &mut Charge,
    ) -> Result<Option<Removal>> {
        if self.gone.is_empty() {
            return Ok(None);
        }
        let reader = &mut *self.reader;
        let names = reader.sheets.iter().map(|sheet| sheet.name().to_owned());
        self.renames.sheets = self.numbers.iter().copied().zip(names).collect();
        if self.gone_of_file.is_empty() {
            return Ok(None);
        }
        let is = |path: &str, name| compare_names(path, name).is_eq();
        let why = if storages.iter().any(|s| is(s.path(), VBA_STORAGE)) {
            Some("has macros, whose project keeps a module for each Sheet")
        } else if streams.iter().any(|(path, _)| is(path, REVISIONS)) {
            Some("is shared, and the history of its changes cites the Sheets")
        } else {
            None
        };
        if let Some(why) = why {
            let why = format!("no Sheet can be removed: the Workbook {why}");
            return Err(Error::new(ErrorKind::EditRefused, why));
        }
        // A broken file can have two Sheets in one place.
        let positions = self.gone_of_file.values().map(|(position, _)| *position);
        let positions = positions.filter(|at| !reader.positions.contains(at));
        let before = Before {
            context: &reader.formulas,
            gone: &self.gone,
            positions: positions.collect(),
            sheets: sheet_names(&reader.positions, &reader.sheets),
            first: first_visible(&reader.sheets, &self.numbers),
        };
        let (records, budget) = (&mut reader.stream.records, &mut reader.budget);
        let removal = Removal::read(records, before, &mut self.renames, charge, budget)?;
        streams.retain(|(path, _)| !removal.has_path(path));
        let caches = streams.iter().any(|(path, _)| is(top(path), PIVOT_CACHES));
        storages.retain(|storage| {
            let empty = removal.has_caches() && !caches && is(storage.path(), PIVOT_CACHES);
            !(empty || removal.has_path(storage.path()))
        });
        Ok(Some(removal))
    }

    /// Reads what the changes need: the Styles, each changed Sheet, and the
    /// Shared Strings Table if texts are added or may go; `removal` is what
    /// goes with the removed Sheets.
    #[expect(
        clippy::too_many_lines,
        reason = "one step after the other on each changed Sheet"
    )]
    fn changed_sheets(&mut self, removal: Option<Removal>, charge: &mut Charge) -> Result<Changes> {
        let reader = &mut *self.reader;
        let (records, budget) = (&mut reader.stream.records, &mut reader.budget);
        let mut changes = std::mem::take(&mut self.changes);
        let mut added = std::mem::take(&mut self.added);
        let new_sheets = std::mem::take(&mut self.new_sheets);
        let of_edits = self.style_edits.iter().map(|edit| edit.sheet);
        for sheet in of_edits
            .chain(reader.sheets.len() - new_sheets.len()..reader.sheets.len())
            .chain(added.keys().copied())
            .chain(self.widths.keys().copied())
            .chain(self.merges.keys().copied())
        {
            changes.entry(sheet).or_default();
        }
        let renames = std::mem::take(&mut self.renames);
        let new_names = std::mem::take(&mut self.new_names);
        let sheets = sheet_names(&reader.positions, &reader.sheets);
        if changes.is_empty() && removal.is_none() {
            let recalculate = !renames.is_empty();
            let names = (recalculate).then(|| {
                let names = (new_names, renames);
                NewNames::read(records, names, (sheets, None), charge, budget)
            });
            return Ok(Changes {
                recalculate,
                names: names.transpose()?,
                ..Changes::default()
            });
        }
        // Spec §9.6: a change of a Value or a Formula, not of a Style alone,
        // and every added row.
        // A new Sheet, a new name and a removed Sheet count too (E6).
        let recalculate = !added.is_empty()
            || !new_sheets.is_empty()
            || !renames.is_empty()
            || changes.values().any(|cells| !cells.is_empty());
        if !self.gone.is_empty() {
            let cites = Cites::new(&reader.formulas, self.links.as_ref(), &self.gone);
            check_cites(&changes, &reader.sheets, &cites)?;
        }
        let sheets = Rc::new(sheets);
        let mut styles = NewStyles::new(
            std::mem::take(&mut self.style_edits),
            self.registry.take(),
            std::mem::take(&mut reader.date_kinds),
            Rc::clone(&sheets),
        );
        let globals = read_globals(records, (&mut styles, &reader.normal_font), budget)?;
        let mut texts = changes.values().flat_map(BTreeMap::values);
        let adds = texts.any(|value| matches!(value, Written::Text(_)))
            || added.values().any(|rows| rows.texts);
        let links_at = globals.links;
        let labels = removal.as_ref().map_or(0, |removal| removal.labels);
        let (mut edits, mut replaced) = (Edits::new(), labels);
        for (sheet, cells) in changes {
            let position = reader.positions.get(sheet).copied();
            let name = reader.sheets.get(sheet).map_or("", SheetInfo::name);
            let place = (sheet, position.unwrap_or(u64::MAX), name);
            let cells = (cells, added.contains_key(&sheet));
            let merges = self.merges.remove(&sheet);
            let merges = merges.map(|(given, _)| MergeEdit::plan(given, name, budget));
            let merges = merges.transpose().map_err(|error| of_sheet(error, name))?;
            let widths = self.widths.remove(&sheet);
            let widths = widths.map(|given| (given, DigitWidth::of_font(&reader.normal_font)));
            let cells = (cells, merges, widths);
            let new = position.and_then(|at| new_sheets.iter().find(|new| new.position == at));
            let edit = match new {
                Some(new) => {
                    let records = &mut new.records()?;
                    plan_sheet(records, place, cells, &mut styles, charge, budget)
                }
                None => plan_sheet(records, place, cells, &mut styles, charge, budget),
            };
            let edit = edit.map_err(|error| of_sheet(error, name))?;
            replaced = replaced.saturating_add(edit.labels);
            edits.insert(position.unwrap_or_default(), edit);
        }
        // The table changes for new texts, and for those that may go. The new
        // Strings go after those of the table, whose entries are counted
        // before.
        let mut new = if adds || replaced > 0 {
            let count = scan(records, &globals, (None, None), charge, budget)?.count;
            Some(NewStrings::new(self.temp.file()?, count))
        } else {
            None
        };
        let fonts = (reader.styles.as_slice(), &reader.run_fonts);
        let mut label = |text: &Text, format, styles: &mut NewStyles, budget: &mut MemoryBudget| {
            let new = new
                .as_mut()
                .ok_or_else(|| broken("a text was not counted"))?;
            string_index(new, fonts, (text, format), styles, budget)
        };
        let (sheets_of, links_of_new) = (&reader.sheets, &mut self.links);
        let formulas = &reader.formulas;
        let mut formula = |(text, known): (&str, usize), cached, budget: &mut MemoryBudget| {
            let links = links_of_new.get_or_insert_with(|| links_of(formulas));
            let text = renamed(text, &renames, known)?;
            NewFormula::new(&text, cached, sheets_of, links, budget)
        };
        for (&position, edit) in &mut edits {
            edit.label(&mut styles, budget, &mut label)?;
            let sheet = reader.positions.iter().position(|&at| at == position);
            if let Some(sheet) = sheet
                && let Some(rows) = added.remove(&sheet)
            {
                let name = sheets_of.get(sheet).map_or("", SheetInfo::name);
                let rows = (rows, Placed::new(self.temp.file()?));
                edit.append(
                    records,
                    name,
                    rows,
                    &mut styles,
                    &mut formula,
                    &mut label,
                    charge,
                    budget,
                )
                .map_err(|error| of_sheet(error, name))?;
            }
            edit.place();
        }
        let strings = match new {
            Some(new) => {
                let of = (Some(new.dsst()), None);
                let table = scan(records, &globals, of, charge, budget)?;
                let sheets = Rc::clone(&sheets);
                Some(StringsEdit::new(
                    new, globals, table, replaced, sheets, budget,
                )?)
            }
            None => None,
        };
        // Now that every new Formula has its links.
        let links = link_records(self.links.as_ref(), &self.gone, &reader.formulas)?;
        let links = (!links.is_empty()).then_some((links_at, links));
        let names = (!renames.is_empty()).then(|| {
            let names = (new_names, renames);
            let sheets = ((*sheets).clone(), removal.as_ref());
            NewNames::read(records, names, sheets, charge, budget)
        });
        let first = first_visible(&reader.sheets, &self.numbers);
        let left = removal.as_ref().map(|removal| removal.opens_on);
        let left = left.filter(|&number| self.gone.has(number));
        let opens = self.active.chosen().or(left.map(|_| first));
        let opens = opens.map(|number| {
            let index = self.numbers.iter().position(|&at| at == number);
            let position = index.and_then(|index| reader.positions.get(index));
            let position = position.copied().unwrap_or_default();
            Opens { number, position }
        });
        Ok(Changes {
            edits,
            strings,
            styles: Some(RefCell::new(styles)),
            recalculate,
            links,
            sheets: AddedSheets {
                of_file: self.of_file,
                opens,
                new: new_sheets,
                first,
                selected: removal.as_ref().map_or(0, |removal| removal.selected),
                gone: std::mem::take(&mut self.gone),
            },
            names: names.transpose()?,
            removal,
        })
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
        self.poisoned.check()?;
        let Some(sheet) = self.current else {
            let why = "the Workbook has no worksheet to change";
            return Err(Error::new(ErrorKind::Usage, why));
        };
        Ok(self.reader.sheets.get(sheet).map_or("", SheetInfo::name))
    }
}

/// `text`, a Formula given after the first `known` of `renames`, with the
/// Sheets that it cites under their names of now. It was compiled then, so it
/// can be read.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for a Formula that cites a removed Sheet.
fn renamed<'a>(text: &'a str, renames: &Renames, known: usize) -> Result<Cow<'a, str>> {
    match rename_sheets(text.strip_prefix('=').unwrap_or(text), renames, known) {
        Ok(Cited::New(new)) => Ok(format!("={new}").into()),
        Ok(Cited::Gone) => Err(cites_gone("the Formula")),
        _ => Ok(text.into()),
    }
}

/// The names of `sheets` by their `positions` in the stream.
fn sheet_names(positions: &[u64], sheets: &[SheetInfo]) -> BTreeMap<u64, String> {
    let names = sheets.iter().map(|sheet| sheet.name().to_owned());
    positions.iter().copied().zip(names).collect()
}

/// The number, one of `numbers`, of the first visible one of `sheets`.
fn first_visible(sheets: &[SheetInfo], numbers: &[usize]) -> usize {
    let found = sheets.iter().zip(numbers).find(|(sheet, _)| visible(sheet));
    found.map_or(0, |(_, number)| *number)
}

/// Checks that no new Formula of `changes`, those of each of `sheets`, cites a
/// removed Sheet, as `cites` knows them.
fn check_cites(
    changes: &BTreeMap<usize, Cells>,
    sheets: &[SheetInfo],
    cites: &Cites,
) -> Result<()> {
    for (&sheet, cells) in changes {
        for (&(row, column), value) in cells {
            if let Written::Formula(formula) = value
                && formula.cites_gone(cites)
            {
                let name = sheets.get(sheet).map_or("", SheetInfo::name);
                let at = Location::default().with_sheet(name);
                let at = at.with_row(row.into()).with_column(column);
                return Err(cites_gone("the Formula").with_location(at));
            }
        }
    }
    Ok(())
}

/// The changed Cells of a Sheet and whether rows are added, its merges and
/// its column widths.
type SheetChanges = (
    (Cells, bool),
    Option<MergeEdit>,
    Option<(NewWidths, DigitWidth)>,
);

/// Finds what the changes of the Cells, `merges` and `widths` of the Sheet at
/// `place` take from its `records`: [`survey`], then the column widths.
fn plan_sheet<R: Read + Seek>(
    records: &mut Records<R>,
    place: (usize, u64, &str),
    (cells, merges, widths): SheetChanges,
    styles: &mut NewStyles,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<SheetEdit> {
    let mut edit = survey(records, place, cells, merges, styles, charge, budget)?;
    if let Some((given, digit)) = widths {
        let (_, position, name) = place;
        let at = Location::default().with_sheet(name);
        edit.widths = edit_widths::plan(records, position, given, digit, &at, charge, budget)?;
    }
    Ok(edit)
}

/// What `cell` puts at `row` and `column` of a Workbook with the Date System
/// `system`, checked at once (spec §9.6), and the row as BIFF8 holds it.
fn change(
    row: u32,
    column: u16,
    cell: &CellInput<'_>,
    system: DateSystem,
) -> Result<(u16, Written)> {
    let limit = |why| Error::new(ErrorKind::LimitExceeded, why);
    let row = u16::try_from(row)
        .ok()
        .filter(|&row| u32::from(row) <= MAX_ROW)
        .ok_or_else(|| limit("row beyond the 65,536 rows of xls"))?;
    if column > MAX_COLUMN {
        return Err(limit("column beyond the 256 columns of xls"));
    }
    cell.check_array(row.into(), column, GRID)?;
    if let Some((serial, format)) = date_serial_and_format_in(&cell.value, system)? {
        return Ok((row, Written::Date(serial, format)));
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
            unreachable!("a date is prepared above")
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
