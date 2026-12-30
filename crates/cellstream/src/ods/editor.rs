//! Editing of ods (spec §9.6, ADR 0006): the entries of the package that no
//! change touches are copied as the archive stores them. A save with or from
//! a password writes the others again, with their manifest.

use std::cell::Cell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Chain, Read, Seek, Write};
use std::marker::PhantomData;
use std::ops::Range;
use std::path::Path;

use super::append::{self, NewRows, Placed};
use super::columns::ColumnStyles;
use super::decrypt::{self, MANIFEST, Package};
use super::edit_merges::MergePlan;
use super::edit_names::{self, Content, Kind, Names};
use super::edit_properties;
use super::edit_removed::{GoneParts, Removal};
use super::edit_sheets::{self, NewSheet};
use super::edit_styles::NewStyles;
use super::edit_widths::ColumnEdit;
use super::meta::{LAYOUT, META};
use super::package::{Out, StartKey, add_encrypted, deflate_waiting};
use super::reader::Tables;
use super::rewrite::{self, CHANGE_ESTIMATE, Change, Changes, Edits};
use super::settings::{self, SETTINGS};
use super::sheet::{SheetReader, place};
use super::styles::{CellStyles, STYLES, StyleSheet};
use super::writer::{check_font_name, check_name, prepare};
use super::{CONTENT, MANIFEST_NS, MEDIA_TYPE, OFFICE_NS, corrupt};
use crate::columns::{DigitWidth, FrozenPanes, check_default_width};
use crate::editor::OpenedPath;
use crate::error::Poison;
use crate::grid::{GRID, MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::ods::approximate_style;
use crate::options::{ActiveSheet, Password};
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::serial::{DateKind, date_serial_and_format, duration_serial};
use crate::sheet_name::{Renames, same_caseless};
use crate::style::{StyleRegistry, validate_font};
use crate::temp::{TempDir, TempFile};
use crate::xlsx::edit_merges::{MergeChange, MergeEdit};
use crate::xlsx::edit_properties::PropertyEdit;
use crate::xlsx::edit_strings::{Added, Root, edit_root};
use crate::xlsx::edit_styles::{EDIT_ESTIMATE, StyleEdit};
use crate::xlsx::edit_widths::{NewWidths, give_widths};
use crate::xlsx::without_sheet;
use crate::xml::{check_xml_text, push_attribute};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::zip_source::{ZipEntry, ZipSource, entry_error, part_key};
use crate::{
    CellInput, CellRange, DocumentProperties, EditOptions, Error, ErrorKind, Font, Format,
    Location, Result, SaveOptions, SheetInfo, SheetOptions, SheetSelector, SheetVisibility, Style,
    StyleId, Value, WriteOptions,
};

/// The signature of the document (ODF 1.4 Part 2 §5).
const SIGNATURES: &str = "META-INF/documentsignatures.xml";

/// Editing of an existing ods Workbook: what no change touches is saved as
/// it was.
///
/// Its Cells take new Values, Formulas and Styles, Sheets and rows are added
/// at its end, Sheets are renamed and removed, the column widths, the merged
/// Cells and the Document Properties change, and it is saved also with another
/// password or without one.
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
    /// The Sheets added, the last ones of `tables`.
    new_sheets: Vec<NewSheet>,
    /// Which of them the Workbook opens on, if one.
    active: ActiveSheet,
    /// The renamed and the removed Sheets, also those added. The number of one
    /// is the place of its table, which stays when another goes.
    renames: Renames,
    /// The numbers of the removed Sheets.
    gone: BTreeSet<usize>,
    /// The new content of the changed Cells.
    changes: Changes,
    /// The bytes of `changes` in the budget.
    changes_charge: Charge,
    /// The Styles given, `None` until the first one.
    registry: Option<StyleRegistry>,
    /// What changes in the Styles of the Cells, in order.
    style_edits: Vec<StyleEdit>,
    /// The column widths given for each Sheet, by its index.
    widths: BTreeMap<usize, NewWidths>,
    /// The ranges given to merge or unmerge in each Sheet, by its index.
    merges: BTreeMap<usize, Vec<MergeChange>>,
    /// What changes in the Document Properties.
    properties: PropertyEdit,
    /// The rows added at the end of each Sheet, by its index.
    added: BTreeMap<usize, NewRows>,
    /// Where the added rows wait.
    temp: TempDir,
    /// Set by a failed temporary file, which loses rows.
    poisoned: Poison,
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
        let current = first_sheet(&tables.sheets);
        let active = ActiveSheet::after(tables.next_position());
        Ok(Self {
            zip,
            budget,
            tables,
            current,
            new_sheets: Vec::new(),
            active,
            renames: Renames::default(),
            gone: BTreeSet::new(),
            changes: Changes::new(),
            changes_charge: Charge::default(),
            registry: None,
            style_edits: Vec::new(),
            widths: BTreeMap::new(),
            merges: BTreeMap::new(),
            properties: PropertyEdit::default(),
            added: BTreeMap::new(),
            temp: options.common.temp_dir(true),
            poisoned: Poison::default(),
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

    /// Adds the Sheet `name` at the end, with the options of a Sheet of
    /// [`ods::Writer`](crate::ods::Writer), and returns its index among
    /// [`sheets`](Self::sheets). It is the current one at once, and takes
    /// every change of one of the file. With
    /// [`active`](SheetOptions::active) the Workbook opens on it, else where
    /// it did. The Formulas of the file lose their Cached Results, as with
    /// [`set_cell`](Self::set_cell).
    ///
    /// # Errors
    ///
    /// Those of [`Writer::start_sheet`](crate::ods::Writer::start_sheet) for
    /// the name, also one that a Sheet of the Workbook has, and for the
    /// options, and [`ErrorKind::MemoryBudgetExceeded`] if the Sheet does not
    /// fit; then none is added.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, SheetOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
    /// let options = SheetOptions::default().active(true);
    /// assert_eq!(editor.add_sheet("Summary", options)?, 1);
    /// editor.append_row([(0, CellInput::new("Total"))])?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn add_sheet(&mut self, name: &str, options: SheetOptions<'_>) -> Result<usize> {
        self.poisoned.check()?;
        check_xml_text("Sheet name", name)?;
        check_name(name, self.tables.sheets.iter().map(SheetInfo::name))?;
        // The digits of the file, which `save` knows, change no check.
        DigitWidth::default().check_options(options, GRID)?;
        let mut active = self.active;
        active.add(options)?;
        let widths = options.column_widths;
        let bytes = size_of::<NewSheet>() + name.len() + size_of_val(widths);
        self.changes_charge.add(&mut self.budget, bytes)?;
        let sheet = self.tables.sheets.len();
        // ods has no very hidden Sheet (spec §9.3).
        let hidden = options.visibility != SheetVisibility::Visible;
        self.tables
            .append(name.to_owned(), hidden, &mut self.budget)?;
        if !widths.is_empty() || options.default_column_width.is_some() {
            let given = self.widths.entry(sheet).or_default();
            let widths = widths.iter().map(|&(column, width)| (column, Some(width)));
            given.columns.extend(widths);
            if options.default_column_width.is_some() {
                given.set_default(options.default_column_width);
            }
        }
        self.new_sheets.push(NewSheet {
            name: name.to_owned(),
            hidden,
            orientation: options.page_orientation,
            panes: options.frozen_panes,
        });
        self.active = active;
        self.current = Some(sheet);
        Ok(sheet)
    }

    /// Gives the Sheet `sheet`, also a new one, the name `new_name`:
    /// [`sheets`](Self::sheets) has it at once, and new Formulas cite the
    /// Sheet by it. The name may be the one it has, and then nothing changes,
    /// or that in another case.
    ///
    /// The name changes wherever the Workbook cites the Sheet: in the Formulas
    /// of the Cells, also those given before this call, in defined names, data
    /// validations, conditional formats, charts, sparklines, database ranges,
    /// pivot tables, shapes and controls, in the frozen panes and in the links
    /// to a place of the Workbook, which `LibreOffice` leaves at the old name.
    /// It stays in texts, such as that of `INDIRECT("Data!A1")`, in macros and
    /// in other Workbooks.
    ///
    /// A call takes the Cached Results of every Formula of the Workbook away,
    /// as [`set_cell`](Self::set_cell): `INDIRECT` or `CELL` can give another
    /// one.
    ///
    /// # Errors
    ///
    /// And then no name changes:
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet;
    /// - [`ErrorKind::InvalidValue`] for an empty name, one with a character
    ///   that XML 1.0 cannot hold, or one that another Sheet has regardless of
    ///   case;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the name does not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.start_sheet("Summary", &[])?;
    /// writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=Data!A1"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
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
        let sheets = &self.tables.sheets;
        let index = find_sheet(sheets, sheet.into())?;
        let old = sheets.get(index).map_or("", SheetInfo::name);
        if old == new_name {
            return Ok(());
        }
        check_xml_text("Sheet name", new_name)?;
        let others = sheets.iter().enumerate();
        let others = others.filter(|(at, _)| *at != index);
        check_name(new_name, others.map(|(_, sheet)| sheet.name()))?;
        let bytes = Renames::estimate(old, new_name);
        self.changes_charge.add(&mut self.budget, bytes)?;
        self.renames.push(old, new_name);
        let of_file = sheets.len() - self.new_sheets.len();
        let new = index.checked_sub(of_file);
        if let Some(new) = new.and_then(|new| self.new_sheets.get_mut(new)) {
            new_name.clone_into(&mut new.name);
        }
        if let Some(sheet) = self.tables.sheets.get_mut(index) {
            sheet.rename(new_name.to_owned());
        }
        Ok(())
    }

    /// Removes the Sheet `sheet`, also a new one, with all that is in it:
    /// [`sheets`](Self::sheets) loses it at once, and those after it go down by
    /// one index. If it was the current one, the first visible Sheet is from
    /// now on. If the Workbook opened on it, it opens on the first visible one.
    ///
    /// What cites the Sheet elsewhere is never left broken:
    /// [`save`](Self::save) refuses to remove a Sheet that a Formula of another
    /// one cites, or a data validation, a conditional format, a sparkline, a
    /// chart, a control or a pivot table, and any Sheet of a Workbook with
    /// tracked changes. It looks at the Workbook with all its changes: a
    /// Formula that [`set_cell`](Self::set_cell) replaces, before or after this
    /// call, does not count. A defined name or a database range that cites only
    /// the Sheet goes with it, unless something uses it; a range of Sheets that
    /// starts or ends at it, as in `SUM(Data:End!A1)`, has those left. Links to
    /// it, texts, as in `INDIRECT("Data!A1")`, and macros stay and lead
    /// nowhere.
    ///
    /// A call takes the Cached Results of every Formula of the Workbook away,
    /// as [`set_cell`](Self::set_cell).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, and for the last one that is
    ///   visible;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the change does not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, ErrorKind, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.start_sheet("Summary", &[])?;
    /// writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=Data!A1"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file.clone(), EditOptions::default())?;
    /// editor.remove_sheet("Data")?;
    /// assert_eq!(editor.sheets()[0].name(), "Summary");
    /// // Summary!A1 cites it.
    /// let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::EditRefused);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
    /// editor.remove_sheet("Data")?;
    /// editor.set_cell(0, 0, CellInput::new(1.0))?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn remove_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()> {
        self.poisoned.check()?;
        let sheets = &self.tables.sheets;
        let index = find_sheet(sheets, sheet.into())?;
        let visible = |sheet: &SheetInfo| sheet.visibility() == SheetVisibility::Visible;
        let mut others = sheets.iter().enumerate();
        if !others.any(|(at, sheet)| at != index && visible(sheet)) {
            return Err(Error::new(
                ErrorKind::Usage,
                "the last visible Sheet of the Workbook cannot be removed",
            ));
        }
        let name = sheets.get(index).map_or("", SheetInfo::name);
        let bytes = Renames::estimate(name, "");
        self.changes_charge.add(&mut self.budget, bytes)?;

        let of_file = sheets.len() - self.new_sheets.len();
        if let Some(new) = index.checked_sub(of_file) {
            self.new_sheets.remove(new);
        }
        let (info, number) = self.tables.remove(index);
        self.renames.remove(info.name(), number);
        self.gone.insert(number);
        self.active.remove(number);
        self.current = match self.current {
            Some(current) if current == index => first_sheet(&self.tables.sheets),
            Some(current) if current > index => Some(current - 1),
            current => current,
        };

        // Its changes go, and those of the Sheets after it take their index.
        without_sheet(&mut self.added, index);
        without_sheet(&mut self.widths, index);
        without_sheet(&mut self.merges, index);
        self.style_edits.retain_mut(|edit| {
            let stays = edit.sheet != index;
            edit.sheet -= usize::from(edit.sheet > index);
            stays
        });
        for ((sheet, row, column), change) in self.changes.split_off(&(index, 0, 0)) {
            if sheet == index {
                let bytes = CHANGE_ESTIMATE + change.bytes();
                self.changes_charge.give_back(&mut self.budget, bytes);
            } else {
                self.changes.insert((sheet - 1, row, column), change);
            }
        }
        Ok(())
    }

    /// Changes the Value of the Cell at `row` and `column`, 0-based, of the
    /// current Sheet, which keeps its Style, its comment, its validation and
    /// the shapes anchored to it; a link goes, as in ods it is of the text. A
    /// Cell that the file does not have is made, and takes the Style of its
    /// row if the row has one, else that of its column. Changes come in any
    /// order, and on a Cell the last one counts. [`Value::Empty`] takes the
    /// Value away and leaves the Style.
    ///
    /// A date in a Cell whose Number Format does not show it takes the default
    /// one of its type. The runs of a Rich Text take what they do not say from
    /// the Font of the Cell.
    ///
    /// A Style of the `cell`, one of [`add_style`](Self::add_style), changes
    /// only what it says, as [`set_style`](Self::set_style) of that Cell. Its
    /// Number Format always wins: under one of another type a date is written
    /// as its serial, a Number, as [`ods::Writer`](crate::ods::Writer) does.
    ///
    /// The Value of a `cell` with a Formula is its Cached Result. With any
    /// call, the Formulas that the file has lose theirs, in every Sheet, so
    /// that a program computes them again when it opens the file; a Reader
    /// finds a Formula without one until the file is saved again.
    ///
    /// The first Cell of an array Formula replaces it whole and empties its
    /// other Cells.
    ///
    /// A Formula with an [`ArrayKind`](crate::ArrayKind) is a new array
    /// Formula over its range, or over its Cell alone without one: the other
    /// Cells of the range are emptied and keep their Style, and a whole array
    /// among them goes. ods has no dynamic array, which becomes a
    /// [`Classic`](crate::ArrayKind::Classic) one.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Workbook without a Sheet, a [`StyleId`] of
    ///   another object, an array kind without a Formula or an array range
    ///   without a kind;
    /// - [`ErrorKind::LimitExceeded`] for a Cell or an array range past the
    ///   grid;
    /// - [`ErrorKind::InvalidValue`] for a Value or a Formula that ods cannot
    ///   hold, also in the Font of a run, for a Formula that cites a Sheet
    ///   that the Workbook does not have, and for an array range that starts
    ///   at another Cell;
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
        let (sheet, at) = self.current_sheet()?;
        let at = at.with_row(row).with_column(column);
        let mut change = change(row, column, &cell, &self.tables.sheets)
            .map_err(|error| error.with_location(at.clone()))?;
        change.renames = self.renames.len();
        let style = self.own_style(cell.style, &at)?;
        let range = CellRange::new(row, column, row, column).filter(|_| style.is_some());
        let key = (sheet, row, column);
        let (old, estimate) = match self.changes.get(&key) {
            Some(change) => (change.bytes(), 0),
            None => (0, CHANGE_ESTIMATE),
        };
        let estimate = estimate + range.map_or(0, |_| EDIT_ESTIMATE);
        self.changes_charge
            .add(&mut self.budget, estimate + change.bytes())
            .map_err(|error| error.with_location(at))?;
        self.changes_charge.give_back(&mut self.budget, old);
        self.changes.insert(key, change);
        self.style_edits.extend(range.map(|range| StyleEdit {
            sheet,
            range,
            style,
        }));
        Ok(())
    }

    /// Adds a row at the end of the current Sheet, with `cells` by strictly
    /// increasing 0-based column; without Cells it leaves a blank row. The
    /// rows of each Sheet go one after the other, also if other Sheets are
    /// chosen between them, and wait in a temporary file: there can be more
    /// of them than the memory holds.
    ///
    /// They start after the last row with a Value or a Formula, once every
    /// other change is made, in whatever order the calls come: only
    /// [`save`](Self::save) knows the row. A merged range, an array Formula
    /// or a pivot table that starts no lower than that row takes its rows to
    /// the end. A row that has only Styles is filled, and its Cells keep
    /// them; the rows past those take nothing from the row above.
    ///
    /// The database ranges with a name, the tables of Excel, that the rows
    /// are right below grow over them, down to the last one with a Cell in
    /// their columns, unless they have a totals row.
    ///
    /// The Cells are as those of [`set_cell`](Self::set_cell), and the Style
    /// of one goes over what [`set_style`](Self::set_style) gives it. An array
    /// Formula is alone in its Cell: a range needs the row.
    ///
    /// # Errors
    ///
    /// Those of [`set_cell`](Self::set_cell), and then no Cell of the row is
    /// added; the location has the column and no row. Besides,
    /// [`ErrorKind::Usage`] for columns that do not increase or an array range,
    /// [`ErrorKind::LimitExceeded`] for more rows than the grid has, and
    /// [`ErrorKind::Io`] if the temporary file fails: the Editor cannot be
    /// used any more.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Log", &[])?;
    /// writer.add_row(0, [(0, CellInput::new("Date")), (1, CellInput::new("Total"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
    /// editor.append_row([(0, CellInput::new("Monday")), (1, CellInput::new(12.5))])?;
    /// let saved = editor.save(Vec::new(), SaveOptions::default())?;
    /// assert!(!saved.is_empty());
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn append_row<'a>(
        &mut self,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
    ) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        let mut charge = Charge::default();
        let row = self.new_row(cells, &at, &mut charge);
        charge.clear(&mut self.budget);
        let row = row?;
        let rows = match self.added.entry(sheet) {
            Entry::Occupied(rows) => rows.into_mut(),
            // shortcut: one open file for each Sheet that gets rows, share one
            // if a Workbook with a thousand of them runs out of files.
            Entry::Vacant(place) => {
                self.changes_charge
                    .add(&mut self.budget, NewRows::ESTIMATE)?;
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
    ) -> Result<Vec<(u16, Change)>> {
        let mut row: Vec<(u16, Change)> = Vec::new();
        for (column, cell) in cells {
            let at = at.clone().with_column(column);
            if row.last().is_some_and(|(last, _)| column <= *last) {
                return Err(Error::columns_out_of_order().with_location(at));
            }
            if cell.array_range.is_some() {
                let why = "an added row takes an array Formula without a range, as only save \
                           knows the row: give it to set_cell";
                return Err(Error::new(ErrorKind::Usage, why).with_location(at));
            }
            let style = self.own_style(cell.style, &at)?;
            // The row is known, and checked, only in `save`.
            let new = change(0, column, &cell, &self.tables.sheets);
            let new = new.map_err(|error| error.with_location(at.clone()))?;
            charge
                .add(&mut self.budget, CHANGE_ESTIMATE + new.bytes())
                .map_err(|error| error.with_location(at))?;
            let renames = self.renames.len();
            let new = Change {
                renames,
                style,
                ..new
            };
            row.push((column, new));
        }
        Ok(row)
    }

    /// `id` as the registry knows it.
    fn own_style(&self, id: Option<StyleId>, at: &Location) -> Result<Option<StyleId>> {
        match (&self.registry, id) {
            (Some(registry), id) => registry.own(id, at),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(Error::unknown_style().with_location(at.clone())),
        }
    }

    /// The index of the current Sheet, and its place in an error.
    fn current_sheet(&self) -> Result<(usize, Location)> {
        self.poisoned.check()?;
        let Some(sheet) = self.current else {
            let why = "the Workbook has no Sheet to change";
            return Err(Error::new(ErrorKind::Usage, why));
        };
        let name = self.tables.sheets.get(sheet).map_or("", SheetInfo::name);
        Ok((sheet, Location::default().with_sheet(name)))
    }

    /// Registers a Style for [`CellInput::with_style`]; equal ones have one
    /// [`StyleId`], which holds only for this Editor.
    ///
    /// The attributes that ods cannot hold are approximated, as
    /// [`ods::Writer`](crate::ods::Writer) does by default.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidValue`] for an attribute that no Workbook can
    ///   hold, such as a rotation past 90 degrees, for an empty font name, for
    ///   a malformed Number Format, and for a character that XML 1.0 cannot
    ///   hold in either;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Style does not fit.
    pub fn add_style(&mut self, style: &Style) -> Result<StyleId> {
        let registry = match &mut self.registry {
            Some(registry) => registry,
            none => none.insert(StyleRegistry::new(&mut self.budget)?),
        };
        if let Some(id) = registry.find(style)? {
            return Ok(id);
        }
        check_font(&style.font)?;
        if let Some(format) = &style.number_format {
            check_xml_text("Number Format", format)?;
            approximate_style(format, "N")?;
        }
        registry.add(style.clone(), &mut self.budget)
    }

    /// Changes the Style of the Cells of `range` in the current Sheet, only in
    /// what `style` says: the rest stays, also what cellstream does not read,
    /// as the conditional formatting and the attributes for Asian and complex
    /// text. A Cell with a named style takes a new one, its child.
    ///
    /// The Cells that the file does not have are made, empty, with the Style
    /// of their row or column under this one; equal rows are written once with
    /// their count, so that `A1:A1048576` writes a few. The range takes no
    /// more memory than one Cell.
    ///
    /// The changes to a Style add up in the order they are given, one property
    /// at a time; the order against [`set_cell`](Self::set_cell) does not
    /// count. `Some(false)`, [`Underline::None`](crate::Underline::None),
    /// [`Script::Baseline`](crate::Script::Baseline) and
    /// [`HAlign::General`](crate::HAlign::General) take away what the Cell
    /// has; a fill and a border go only with
    /// [`clear_style`](Self::clear_style), and a side of the borders is
    /// replaced whole, line and colour. A rotation takes the place of a
    /// vertical text, and the other way round.
    ///
    /// The runs of a Rich Text that the Cell already has keep their own Fonts,
    /// and a date that the Cell already has stays one, also under a Number
    /// Format of another type.
    ///
    /// # Errors
    ///
    /// Those of [`add_style`](Self::add_style), [`ErrorKind::Usage`] for a
    /// Workbook without a Sheet and [`ErrorKind::LimitExceeded`] for a range
    /// past the grid.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{Color, EditOptions, SaveOptions, Style, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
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
    /// [`ErrorKind::Usage`] for a Workbook without a Sheet,
    /// [`ErrorKind::LimitExceeded`] for a range past the grid and
    /// [`ErrorKind::MemoryBudgetExceeded`] if the change does not fit.
    pub fn clear_style(&mut self, range: CellRange) -> Result<()> {
        self.check_range(range)?;
        self.edit_style(range, None)
    }

    /// Changes the widths of the columns given, by 0-based index, in the
    /// current Sheet: in characters of the Normal font of the Workbook, as
    /// [`Reader::column_widths`](crate::ods::Reader::column_widths) gives
    /// them, where 0 hides the column, another width shows it again and `None`
    /// takes it back to the default width of the Sheet. Of a column given in
    /// more calls the last one counts. The other columns stay as they are, and
    /// so do cell styles and groups.
    ///
    /// In ods the default width is that of the last columns of the grid: a
    /// width of its own past the middle of the grid leaves the Sheet without a
    /// default one, as with the Writer.
    ///
    /// The Cached Results stay as they are.
    ///
    /// # Errors
    ///
    /// Of the first wrong column, and then none changes:
    ///
    /// - [`ErrorKind::LimitExceeded`] for a column past the grid;
    /// - [`ErrorKind::InvalidValue`] for a width that is not a number from 0 to
    ///   255;
    /// - [`ErrorKind::Usage`] for a column given twice in a call, and for a
    ///   Workbook without a Sheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the widths do not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{EditOptions, ReadOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[(0, 20.0), (1, 5.0)])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
    /// editor.set_column_widths(&[(1, Some(30.0)), (2, Some(0.0))])?;
    /// let saved = Cursor::new(editor.save(Vec::new(), SaveOptions::default())?);
    ///
    /// let mut reader = cellstream::ods::Reader::open(saved, ReadOptions::default())?;
    /// reader.select_sheet(0)?;
    /// let widths = reader.column_widths()?;
    /// assert_eq!([0, 1, 2].map(|column| widths.get(column)), [Some(20.0), Some(30.0), Some(0.0)]);
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn set_column_widths(&mut self, widths: &[(u16, Option<f64>)]) -> Result<()> {
        let sheet = self.current_sheet()?;
        let (charge, budget) = (&mut self.changes_charge, &mut self.budget);
        let widths = (widths, crate::grid::GRID);
        give_widths(&mut self.widths, sheet, widths, charge, budget)
    }

    /// Changes the default column width of the current Sheet, in characters:
    /// that of the columns without a width of their own, which are those
    /// without one and those as wide as the default one that the Sheet had.
    /// `None`, as 8.43, is the standard one, and 0 hides them.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a width that is not a number from 0 to
    /// 255, and [`ErrorKind::Usage`] for a Workbook without a Sheet.
    pub fn set_default_column_width(&mut self, width: Option<f64>) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        check_default_width(width).map_err(|error| error.with_location(at))?;
        self.widths.entry(sheet).or_default().set_default(width);
        Ok(())
    }

    /// Merges the Cells of `range` in the current Sheet, which then shows only
    /// the first one; the Styles, the comments and the shapes stay as they are.
    ///
    /// No Value is lost or hidden: [`save`](Self::save) refuses a merge over a
    /// Value or a Formula in another Cell than the first. To lose it, empty
    /// the Cell with [`set_cell`](Self::set_cell), before or after this call.
    /// It also refuses a merge that shares a Cell with another one, an array
    /// Formula, a database range with a name or a pivot table.
    ///
    /// This and [`unmerge_cells`](Self::unmerge_cells) count in the order of
    /// the calls. The Cached Results stay as they are.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::LimitExceeded`] for a range of one Cell or past the grid;
    /// - [`ErrorKind::Usage`] for a Workbook without a Sheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the merges do not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, Value, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.add_row(0, [(0, CellInput::new("Total")), (1, CellInput::new("old"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
    /// editor.merge_cells("A1:B1".parse()?)?;
    /// editor.set_cell(0, 1, CellInput::new(Value::Empty))?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        let (_, at) = self.current_sheet()?;
        let change = MergeChange::merge(range, crate::grid::GRID)
            .map_err(|error| error.with_location(at))?;
        self.change_merges(change)
    }

    /// Splits every merge of the current Sheet that shares a Cell with
    /// `range`, as Excel does, also one that is not all in it; without any,
    /// nothing changes. The Cells it covered can then take a Value, also one
    /// given before this call, and the Styles stay as they are.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::LimitExceeded`] for a range past the grid;
    /// - [`ErrorKind::Usage`] for a Workbook without a Sheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    pub fn unmerge_cells(&mut self, range: CellRange) -> Result<()> {
        self.check_range(range)?;
        self.change_merges(MergeChange::unmerge(range))
    }

    /// Changes the Document Properties of the Workbook that `properties` has,
    /// the custom ones one by one, by name, regardless of case; the others
    /// stay as they are, and the modification date does not change by itself.
    /// An empty string is written empty.
    ///
    /// ods has no element for the category, the manager, the company and the
    /// status, which are custom properties with a name of their own (spec
    /// §5.6): of one of them and of a custom one with that name the last
    /// given counts.
    ///
    /// # Errors
    ///
    /// Those of the [`properties`](crate::WriteOptions::properties) of an
    /// [`ods::Writer`](crate::ods::Writer), and then none changes:
    /// [`ErrorKind::LimitExceeded`] and [`ErrorKind::InvalidValue`] for a
    /// value that ods cannot hold, and
    /// [`ErrorKind::MemoryBudgetExceeded`] if they do not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{DocumentProperties, EditOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::ods::Editor::open(file, EditOptions::default())?;
    /// let mut properties = DocumentProperties::default();
    /// properties.title = Some("Report".into());
    /// // Those of the file go, then these are the only ones.
    /// editor.clear_properties()?;
    /// editor.set_properties(properties)?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn set_properties(&mut self, properties: DocumentProperties) -> Result<()> {
        self.poisoned.check()?;
        properties.validate()?;
        LAYOUT.check(&properties)?;
        self.properties
            .set(properties, LAYOUT.named, &mut self.budget)
    }

    /// Takes away every Document Property of the Workbook, dates and custom
    /// ones included, also those given before;
    /// [`set_properties`](Self::set_properties) can then give new ones. The
    /// rest of the metadata stays, such as the name of the program that saved
    /// the file, and the name of who printed it (`meta:printed-by`) with the
    /// date of that (`meta:print-date`).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] after a failed temporary file.
    pub fn clear_properties(&mut self) -> Result<()> {
        self.poisoned.check()?;
        self.properties.clear(&mut self.budget);
        Ok(())
    }

    fn change_merges(&mut self, change: MergeChange) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        let given = self.merges.entry(sheet).or_default();
        self.changes_charge
            .push(given, change, &mut self.budget)
            .map_err(|error| error.with_location(at))
    }

    fn edit_style(&mut self, range: CellRange, style: Option<StyleId>) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        self.changes_charge
            .add(&mut self.budget, EDIT_ESTIMATE)
            .map_err(|error| error.with_location(at))?;
        self.style_edits.push(StyleEdit {
            sheet,
            range,
            style,
        });
        Ok(())
    }

    /// Checks that `range` is in the grid of the current Sheet.
    fn check_range(&self, range: CellRange) -> Result<()> {
        let (_, at) = self.current_sheet()?;
        if range.last_row() > MAX_ROW || range.last_column() > MAX_COLUMN {
            let why = "range beyond the 1,048,576 rows or the 16,384 columns of ods";
            return Err(Error::new(ErrorKind::LimitExceeded, why).with_location(at));
        }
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
    /// - [`ErrorKind::EditRefused`], with the Sheet and the Cell, for a change
    ///   of a Cell that a merge covers, of an array Formula past its first
    ///   Cell, or of a pivot table; for a new array Formula that shares a Cell
    ///   with a merge, a database range with a name, a pivot table or a part
    ///   of another array, and for a change of another Cell of its range; for
    ///   a new merge that hides a Value or shares a Cell with one of these;
    ///   for a Formula or an address that cites a renamed or removed Sheet and
    ///   that cellstream cannot read, or a Formula that is longer than 8,191
    ///   characters with the new name; for what cites a removed Sheet, or uses
    ///   a name that goes with it, and for a Sheet removed from a Workbook with
    ///   tracked changes;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a part to encrypt, which
    ///   waits compressed in memory, a row, held while it is written, or the
    ///   index of the package does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails.
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        self.poisoned.check()?;
        let opened = self.password.take();
        let password = options.password_after(opened.clone(), Format::Ods)?;
        if let Some(Password(password)) = &opened {
            decrypt::decrypt_rest(&mut self.zip, password, &mut self.budget)?;
        }
        let key = password.map(|Password(password)| StartKey::of(&password));
        // The renamed and removed Sheets and the new ones come first: the rest
        // then meets them as those of the file.
        let (renames, gone_parts, mut new_parts) = self.write_sheets()?;
        let is_renamed = !renames.is_empty();
        let new_sheets = self.tables.sheets.len() - self.new_sheets.len()..self.tables.sheets.len();
        let changes = std::mem::take(&mut self.changes);
        let style_edits = std::mem::take(&mut self.style_edits);
        let mut registry = self.registry.take();
        let added = std::mem::take(&mut self.added);
        let in_cells = added.values().any(|rows| rows.styled)
            || !style_edits.is_empty()
            || changes.values().any(Change::needs_styles);
        let (mut styles, widths) = self.new_styles(in_cells)?;
        let merges = self.plan_merges(&changes)?;
        let restyled = style_edits.iter().map(|edit| edit.sheet);
        let given = changes.keys().map(|&(sheet, ..)| sheet);
        let others = added.keys().chain(widths.keys()).chain(merges.keys());
        let others = others.copied().chain(new_sheets.clone());
        let sheets = self.changed_tables(given.chain(restyled).chain(others));
        let mut placed = Placed {
            renames,
            ..self.place_rows(added, &sheets, (&changes, &merges))?
        };
        let mut pending = (is_renamed || !sheets.is_empty()).then_some(Edits {
            changes: &changes,
            restyled: &style_edits,
            registry: &mut registry,
            sheets,
            styles: styles.as_mut(),
            placed: &mut placed,
            widths: &widths,
            merges: &merges,
            other_sheets: is_renamed || !new_sheets.is_empty(),
        });
        // The new styles come before the rows, which say what they are.
        if let Some(edits) = pending.as_mut().filter(|edits| edits.styles.is_some()) {
            let mut drop = |_: &[u8], _: &mut MemoryBudget| Ok(());
            let edits = Some(PartEdit::Content(edits));
            give_part(&mut self.zip, CONTENT, edits, &mut drop, &mut self.budget)?;
        }
        let properties = std::mem::take(&mut self.properties);
        let meta = properties.clear || edit_properties::adds(&properties);
        // A `meta.xml` that the package does not have goes at its end.
        if edit_properties::adds(&properties) && !self.zip.has(META) {
            new_parts.push(META);
        }
        let new_manifest = opened.is_some()
            || key.is_some()
            || !(new_parts.is_empty() && gone_parts.is_empty()) && self.zip.has(MANIFEST);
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
            if new_manifest && part_key(&name) == part_key(MANIFEST) {
                manifest = Some(name);
                continue;
            }
            if gone_parts.has(&name) {
                continue;
            }
            let decrypted = self.zip.is_decrypted(&name);
            let mut content = pending.take_if(|_| part_key(&name) == part_key(CONTENT));
            let edits = match content.as_mut() {
                Some(content) => Some(PartEdit::Content(content)),
                None if meta && part_key(&name) == part_key(META) => {
                    Some(PartEdit::Meta(&properties))
                }
                None => None,
            };
            // ODF 1.4 Part 2 §3.4: the mimetype, the manifest and a folder
            // stay in clear, and a signature of macros is encrypted too.
            let seal = key
                .as_ref()
                .filter(|_| name != "mimetype" && !name.ends_with('/'));
            if seal.is_none() && !decrypted && edits.is_none() && !self.zip.is_replaced(&name) {
                copy.add_raw_entry(self.zip.raw_entry(at)?, &mut self.budget)?;
                continue;
            }
            let data = self.add_part(&mut copy, seal, &name, edits)?;
            self.list_written(name, data, &mut written, &mut charge)?;
        }
        for &name in &new_parts {
            let edits = (name == META).then_some(PartEdit::Meta(&properties));
            let data = self.add_part(&mut copy, key.as_ref(), name, edits)?;
            self.list_written(name.to_owned(), data, &mut written, &mut charge)?;
        }
        if new_manifest {
            let parts = (&written, &new_parts[..], &gone_parts);
            self.write_manifest(&mut copy, manifest.as_deref(), parts, &mut charge)?;
        }
        charge.clear(&mut self.budget);
        copy.finish()?
            .into_inner()
            .map_err(|error| Error::io("cannot write the output", error.into_error()))
    }

    /// Keeps what the manifest says of the part `name`, counted in `charge`.
    fn list_written(
        &mut self,
        name: String,
        data: Option<(u64, String)>,
        written: &mut FileEntries,
        charge: &mut Charge,
    ) -> Result<()> {
        let bytes = 2 * name.len() + data.as_ref().map_or(0, |(_, data)| data.len());
        charge.add(&mut self.budget, bytes)?;
        written.insert(part_key(&name), (name, data));
        Ok(())
    }

    /// Gives the renamed Sheets their new names in the parts of the file and in
    /// the changed Cells, and takes the removed ones away; returns them for the
    /// rows added, with the parts that go.
    fn write_renames(&mut self) -> Result<(Renames, GoneParts)> {
        let mut renames = std::mem::take(&mut self.renames);
        if renames.is_empty() {
            return Ok((renames, GoneParts::default()));
        }
        let tables = &self.tables;
        let names = tables.sheets.iter().map(|sheet| sheet.name().to_owned());
        renames.sheets = tables.positions.iter().copied().zip(names).collect();
        let parts = self.rename_in_parts(&mut renames)?;
        self.rename_in_changes(&renames)?;
        for position in &mut self.tables.positions {
            *position -= self.gone.range(..*position).count();
        }
        Ok((renames, parts))
    }

    /// Makes the parts say what the Sheets are now. Returns the renames, for
    /// the rows added, the parts that go, and those that the package does not
    /// have.
    fn write_sheets(&mut self) -> Result<(Renames, GoneParts, Vec<&'static str>)> {
        let positions = &self.tables.positions;
        let mut chosen = self.active.chosen();
        chosen = chosen.and_then(|at| positions.iter().position(|&position| position == at));
        let first = self.gone.first().zip(positions.first());
        let first_goes = first.is_some_and(|(gone, first)| gone < first);
        let (renames, gone_parts) = self.write_renames()?;
        if chosen.is_none() && first_goes {
            chosen = self.visible_if_hidden()?;
        }
        let new_parts = self.add_new_sheets(chosen, !renames.is_empty())?;
        Ok((renames, gone_parts, new_parts))
    }

    /// The index of the first visible Sheet, if the Workbook without its first
    /// one opens on a hidden one: `settings.xml` need not say which it is.
    fn visible_if_hidden(&mut self) -> Result<Option<usize>> {
        let sheets = &self.tables.sheets;
        let opens = settings::active_sheet(&mut self.zip, sheets, &mut self.budget)?;
        let is_visible = |sheet: &SheetInfo| sheet.visibility() == SheetVisibility::Visible;
        Ok(if sheets.get(opens).is_some_and(is_visible) {
            None
        } else {
            sheets.iter().position(is_visible)
        })
    }

    /// Gives the renamed Sheets their new names in every part that cites them,
    /// and takes away what goes with the removed ones: from now on `zip` gives
    /// those parts so. Returns the parts that go.
    fn rename_in_parts(&mut self, renames: &mut Renames) -> Result<GoneParts> {
        let (zip, budget) = (&mut self.zip, &mut self.budget);
        let mut content_charge = Charge::default();
        let xml = XmlReader::new(entry_of(zip, CONTENT)?, CONTENT);
        let content = Content::read(xml, renames, &mut content_charge, budget)?;
        let xml = XmlReader::new(entry_of(zip, CONTENT)?, CONTENT);
        // What goes is held until the Editor closes.
        let (gone, charge) = (&self.gone, &mut self.changes_charge);
        let (mut removal, gone_names) =
            Removal::read(xml, &content, renames, gone, charge, budget)?;
        if !removal.parts.is_empty() && zip.has(STYLES) {
            let xml = XmlReader::new(entry_of(zip, STYLES)?, STYLES);
            removal.parts.read_kept(xml, charge, budget)?;
        }
        renames.gone_names = gone_names;
        let cells = &self.changes;
        let is_changed = |sheet, mut rows: Range<u64>, columns: Range<u64>| {
            rows.all(|row| {
                let mut columns = columns.clone();
                columns.all(|column| rewrite::is_changed(cells, sheet, row, column))
            })
        };
        let names = Names {
            renames,
            sheets: &self.tables.sheets,
            positions: &self.tables.positions,
            content: &content,
            removal: &removal,
            changed: &is_changed,
        };
        let mut parts = vec![
            (CONTENT.to_owned(), Kind::Content),
            (STYLES.to_owned(), Kind::Styles),
            (SETTINGS.to_owned(), Kind::Settings),
        ];
        for folder in &content.objects {
            let content = format!("{folder}/{CONTENT}");
            if zip.has(&content)
                && !removal.parts.has(&content)
                && edit_names::is_chart(XmlReader::new(entry_of(zip, &content)?, &content), budget)?
            {
                parts.push((content, Kind::Chart));
                parts.push((format!("{folder}/{STYLES}"), Kind::Styles));
            }
        }
        let failed = |error| Error::io("cannot write a temporary file", error);
        let mut out = None::<BufWriter<TempFile>>;
        let (mut changed, mut start) = (Vec::new(), 0);
        for (name, kind) in parts {
            if !zip.has(&name) {
                continue;
            }
            // Most charts cite no renamed Sheet: they are only read.
            let xml = XmlReader::keeping_raw(entry_of(zip, &name)?, &name)?;
            if !edit_names::rename(xml, (&name, kind), &names, None, budget)? {
                continue;
            }
            let out = match &mut out {
                Some(out) => out,
                none => none.insert(BufWriter::new(self.temp.file()?)),
            };
            let xml = XmlReader::keeping_raw(entry_of(zip, &name)?, &name)?;
            edit_names::rename(xml, (&name, kind), &names, Some(out), budget)?;
            let end = out.stream_position().map_err(failed)?;
            changed.push((name, end - start));
            start = end;
        }
        if let Some(out) = out {
            let file = out
                .into_inner()
                .map_err(|error| failed(error.into_error()))?;
            zip.replace_all(file, &changed);
        }
        content_charge.clear(budget);
        Ok(removal.parts)
    }

    /// Makes the Formulas of the changed Cells cite the renamed Sheets by
    /// their new names.
    fn rename_in_changes(&mut self, renames: &Renames) -> Result<()> {
        for (&(sheet, row, column), change) in &mut self.changes {
            let before = change.bytes();
            let grown = change.rename(renames, sheet).and_then(|()| {
                let grown = change.bytes().saturating_sub(before);
                self.changes_charge.add(&mut self.budget, grown)
            });
            grown.map_err(|error| {
                let name = self.tables.sheets.get(sheet).map_or("", SheetInfo::name);
                error.with_location(place(name, row.into(), Some(column.into())))
            })?;
        }
        Ok(())
    }

    /// Puts the new Sheets in the parts that hold something of them, and
    /// returns those that the package does not have. The Workbook opens on the
    /// one at `chosen`, if there is one; `settled` as in
    /// [`add_new_views`](Self::add_new_views).
    fn add_new_sheets(
        &mut self,
        chosen: Option<usize>,
        settled: bool,
    ) -> Result<Vec<&'static str>> {
        let mut new_parts = Vec::new();
        if self.new_sheets.is_empty() {
            if chosen.is_some() {
                self.add_new_views(&[], (chosen, settled), &mut new_parts)?;
            }
            return Ok(new_parts);
        }
        let sheets = std::mem::take(&mut self.new_sheets);
        let mut masters = Vec::new();
        if sheets.iter().any(|sheet| sheet.orientation.is_some()) {
            let empty = empty_root("document-styles");
            masters = self.splice_part(STYLES, &empty, &mut new_parts, |xml, out, budget| {
                edit_sheets::styles(xml, out, &sheets, budget)
            })?;
        }
        self.splice_part(CONTENT, "", &mut new_parts, |xml, out, budget| {
            edit_sheets::content(xml, out, &sheets, &masters, budget)
        })?;
        self.add_new_views(&sheets, (chosen, settled), &mut new_parts)?;
        self.new_sheets = sheets;
        Ok(new_parts)
    }

    /// Puts in `settings.xml` what the options of the new `sheets` ask of the
    /// view, and takes away what it says of others with their names, unless the
    /// renames have `settled` that. The Workbook opens on the Sheet at
    /// `chosen`, if there is one.
    fn add_new_views(
        &mut self,
        sheets: &[NewSheet],
        (chosen, settled): (Option<usize>, bool),
        new_parts: &mut Vec<&'static str>,
    ) -> Result<()> {
        let (zip, budget) = (&mut self.zip, &mut self.budget);
        let old = self.tables.sheets.len() - sheets.len();
        let active = match chosen {
            Some(chosen) => Some(chosen),
            None if settled => None,
            // A name left over in the settings does not move the view to a
            // new Sheet: the Workbook opened on the first.
            None => (old > 0 && settings::active_sheet(zip, &self.tables.sheets, budget)? >= old)
                .then_some(0),
        };
        let mut needed = chosen.is_some() || active.is_some();
        for sheet in sheets {
            needed = needed
                || sheet.panes != FrozenPanes::default()
                || settings::frozen_panes(zip, &sheet.name, budget)? != FrozenPanes::default();
        }
        if !needed {
            return Ok(());
        }
        // Without the part the Workbook opened on the first Sheet.
        let active = active.or((!zip.has(SETTINGS)).then_some(0));
        let active = active.and_then(|at| self.tables.sheets.get(at));
        let active = active.map(|sheet| sheet.name().to_owned());
        let empty = empty_root("document-settings");
        self.splice_part(SETTINGS, &empty, new_parts, |xml, out, budget| {
            edit_sheets::settings(xml, out, sheets, active.as_deref(), budget)
        })
    }

    /// Makes of the part `name`, or of `empty` if the package does not have
    /// it, what `splice` writes; the other passes then read that.
    fn splice_part<T>(
        &mut self,
        name: &'static str,
        empty: &str,
        new_parts: &mut Vec<&'static str>,
        splice: impl FnOnce(
            XmlReader<Chain<io::Cursor<Vec<u8>>, &mut dyn BufRead>, true>,
            &mut BufWriter<TempFile>,
            &mut MemoryBudget,
        ) -> Result<T>,
    ) -> Result<T> {
        let failed = |error| Error::io("cannot write a temporary file", error);
        let mut out = BufWriter::new(self.temp.file()?);
        let spliced = if self.zip.has(name) {
            let entry = self.zip.entry(name)?;
            let entry = entry.ok_or_else(|| corrupt(Location::in_part(name), "missing"))?;
            let mut entry = BufReader::new(entry);
            let xml = XmlReader::keeping_raw(&mut entry as &mut dyn BufRead, name)?;
            splice(xml, &mut out, &mut self.budget)?
        } else {
            new_parts.push(name);
            let mut empty = empty.as_bytes();
            let xml = XmlReader::keeping_raw(&mut empty as &mut dyn BufRead, name)?;
            splice(xml, &mut out, &mut self.budget)?
        };
        let mut file = out
            .into_inner()
            .map_err(|error| failed(error.into_error()))?;
        let size = file.stream_position().map_err(failed)?;
        self.zip.replace(name, file, size);
        Ok(spliced)
    }

    /// The index and the name of each of the Sheets `changed` by the place of
    /// its table.
    fn changed_tables(
        &self,
        changed: impl Iterator<Item = usize>,
    ) -> BTreeMap<usize, (usize, String)> {
        let mut sheets = BTreeMap::new();
        let tables = &self.tables;
        for sheet in changed {
            if let Some((place, info)) = tables.positions.get(sheet).zip(tables.sheets.get(sheet)) {
                sheets
                    .entry(*place)
                    .or_insert_with(|| (sheet, info.name().to_owned()));
            }
        }
        sheets
    }

    /// What the given ranges make of the merges of each Sheet where they change
    /// any, which a pass over `content.xml` for each reads first.
    fn plan_merges(&mut self, changes: &Changes) -> Result<BTreeMap<usize, MergePlan>> {
        let mut plans = BTreeMap::new();
        for (sheet, given) in std::mem::take(&mut self.merges) {
            let tables = &self.tables;
            let Some((&place, info)) = tables.positions.get(sheet).zip(tables.sheets.get(sheet))
            else {
                continue;
            };
            let name = info.name();
            let budget = &mut self.budget;
            let edit = MergeEdit::plan(given, name, budget)?;
            // The merges do not depend on the styles.
            let (styles, columns) = (CellStyles::default(), ColumnStyles::default());
            let mut read =
                SheetReader::open(&mut self.zip, (place, name), &styles, &columns, budget)?;
            // Held until the Editor closes.
            let charge = &mut self.changes_charge;
            let plan = MergePlan::read(edit, &mut read, (sheet, name), changes, charge, budget)?;
            read.release(budget);
            plans.extend(plan.map(|plan| (sheet, plan)));
        }
        Ok(plans)
    }

    /// Puts the `added` rows after the last row of their Sheets (spec §9.6),
    /// with the changed Cells and merges.
    fn place_rows(
        &mut self,
        added: BTreeMap<usize, NewRows>,
        sheets: &BTreeMap<usize, (usize, String)>,
        changes: (&Changes, &BTreeMap<usize, MergePlan>),
    ) -> Result<Placed> {
        if added.is_empty() {
            return Ok(Placed::default());
        }
        let xml = XmlReader::new(entry_of(&mut self.zip, CONTENT)?, CONTENT);
        // Held until the Editor closes.
        append::place_rows(
            xml,
            added,
            sheets,
            changes,
            &mut self.changes_charge,
            &mut self.budget,
        )
    }

    /// The styles of the file for the new ones, if `in_cells` or widths
    /// change, and what the given widths make of the columns.
    fn new_styles(
        &mut self,
        in_cells: bool,
    ) -> Result<(Option<NewStyles>, BTreeMap<usize, ColumnEdit>)> {
        let given = std::mem::take(&mut self.widths);
        if !in_cells && given.is_empty() {
            return Ok((None, BTreeMap::new()));
        }
        let (read, columns) = self.styles()?;
        let widths = self.column_edits(&given, &read, &columns)?;
        let styles = NewStyles::read(&mut self.zip, read, &mut self.budget)?;
        Ok((Some(styles), widths))
    }

    /// The Styles of the file, by the name of each, and its column styles.
    fn styles(&mut self) -> Result<(CellStyles, ColumnStyles)> {
        let (zip, budget) = (&mut self.zip, &mut self.budget);
        let mut sheet = StyleSheet::read(zip, budget)?;
        Tables::read(zip, &mut sheet, budget)?.release(budget);
        let columns = sheet.take_columns();
        Ok((sheet.finish(budget)?, columns.finish(budget)?))
    }

    /// What the widths `given` make of the columns of each Sheet, which a pass
    /// over `content.xml` for each reads first.
    fn column_edits(
        &mut self,
        given: &BTreeMap<usize, NewWidths>,
        styles: &CellStyles,
        columns: &ColumnStyles,
    ) -> Result<BTreeMap<usize, ColumnEdit>> {
        let mut edits = BTreeMap::new();
        for (&sheet, widths) in given {
            let tables = &self.tables;
            let Some((&place, info)) = tables.positions.get(sheet).zip(tables.sheets.get(sheet))
            else {
                continue;
            };
            let at = (place, info.name());
            let mut read = SheetReader::open(&mut self.zip, at, styles, columns, &mut self.budget)?;
            let (old, default) = read.width_pixels();
            let edit = ColumnEdit::new(widths, old, default, styles.digit());
            let bytes = size_of_val(old);
            read.release(&mut self.budget);
            // Held until the Editor closes.
            self.changes_charge.add(&mut self.budget, bytes)?;
            edits.insert(sheet, edit);
        }
        Ok(edits)
    }

    /// Adds the part `name` to `copy` with the `edits` made, encrypted if
    /// there is a `key`, and returns what the manifest then says of it.
    fn add_part<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        key: Option<&StartKey>,
        name: &str,
        edits: Option<PartEdit<'_, '_>>,
    ) -> Result<Option<(u64, String)>> {
        if let Some(key) = key {
            return self.encrypt(copy, key, name, edits).map(Some);
        }
        copy.start_entry(name)?;
        let mut write = |bytes: &[u8], _: &mut MemoryBudget| copy.write(bytes);
        give_part(&mut self.zip, name, edits, &mut write, &mut self.budget)?;
        Ok(None)
    }

    /// Adds the part `name` to `copy` encrypted with `key`, with the `edits`
    /// made, and returns what the manifest says of it.
    fn encrypt<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        key: &StartKey,
        name: &str,
        edits: Option<PartEdit<'_, '_>>,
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
    /// one, with the file entries of `changed` and without those of `gone`.
    fn write_manifest<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        name: Option<&str>,
        (changed, new_parts, gone): (&FileEntries, &[&str], &GoneParts),
        charge: &mut Charge,
    ) -> Result<()> {
        let empty = format!(
            "{}<manifest:manifest xmlns:manifest=\"{MANIFEST_NS}\" manifest:version=\"1.4\">\
             <manifest:file-entry manifest:full-path=\"/\" \
             manifest:media-type=\"{MEDIA_TYPE}\"/></manifest:manifest>",
            super::writer::DECLARATION,
        );
        // Those that the manifest misses go at its end; the new ones also in
        // clear.
        let new: BTreeSet<Vec<u8>> = new_parts.iter().map(|name| part_key(name)).collect();
        let listed = match name {
            Some(name) => self.listed(name, charge)?,
            None => BTreeSet::new(),
        };
        let added: Vec<String> = changed
            .iter()
            .filter(|(key, (_, data))| {
                (data.is_some() || new.contains(*key)) && !listed.contains(*key)
            })
            .map(|(key, (path, data))| {
                let mut escaped = String::new();
                push_attribute(&mut escaped, path);
                let media_type = if new.contains(key) { "text/xml" } else { "" };
                let attributes = format!(
                    "xmlns:manifest=\"{MANIFEST_NS}\" manifest:full-path=\"{escaped}\" \
                     manifest:media-type=\"{media_type}\""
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
            if gone.has(&path) {
                return Ok(Some(String::new()));
            }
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

    /// Saves to an encrypted temporary file, to copy from its start to `name`,
    /// a URL of the Binding, as [`xlsx::Editor`](crate::xlsx::Editor) does
    /// (spec §9.6).
    pub(crate) fn save_temporary(self, name: &Path, options: SaveOptions) -> Result<TempFile> {
        self.check_extension(name)?;
        let file = self.temp.file()?;
        let mut file = self.save(file, options)?;
        file.rewind()
            .map_err(|source| Error::io("cannot read a temporary file", source))?;
        Ok(file)
    }

    /// The name of the current Sheet.
    pub(crate) fn current_name(&self) -> Result<&str> {
        let (sheet, _) = self.current_sheet()?;
        Ok(self.tables.sheets.get(sheet).map_or("", SheetInfo::name))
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

/// The index of the Sheet that is the current one until another is chosen (spec
/// §9.6): the first visible one, or the first of all.
fn first_sheet(sheets: &[SheetInfo]) -> Option<usize> {
    let visible = |sheet: &SheetInfo| sheet.visibility() == SheetVisibility::Visible;
    let first = sheets.iter().position(visible);
    first.or((!sheets.is_empty()).then_some(0))
}

/// What `cell` puts at `row` and `column` of a Workbook with `sheets`, checked
/// at once (spec §9.6).
fn change(row: u32, column: u16, cell: &CellInput<'_>, sheets: &[SheetInfo]) -> Result<Change> {
    let limit = |why| Err(Error::new(ErrorKind::LimitExceeded, why));
    if row > MAX_ROW {
        return limit("row beyond the 1,048,576 rows of ods");
    }
    if column > MAX_COLUMN {
        return limit("column beyond the 16,384 columns of ods");
    }
    cell.check_array(row, column, GRID)?;
    let (mut value, mut date, mut rich) = (cell.value.clone(), None, None);
    match value {
        // A Rich Text without text is an empty Cell (spec §5.1); the Cached
        // Result of a Formula is its plain text.
        Value::RichText(text) if !text.text().is_empty() => {
            for font in text.runs().iter().filter_map(|run| run.font.as_ref()) {
                check_font(font)?;
            }
            rich = cell.formula.is_none().then(|| text.clone());
        }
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
    // A date before 1900 has no serial and stays one, as in the Writer.
    let serial = date_serial_and_format(&cell.value).ok().flatten();
    let ready = |value| {
        let mut input = CellInput::new(value);
        input.formula = cell.formula;
        (input.array_kind, input.array_range) = (cell.array_kind, cell.array_range);
        prepare(&input, (row, column), false)
    };
    let content = ready(value)?;
    // Spec §9.6: the Workbook has the Sheets that a new Formula cites.
    let has = |name: &str| sheets.iter().any(|sheet| same_caseless(sheet.name(), name));
    if let Some(missing) = content.cited().iter().find(|cited| !has(&cited.name)) {
        return Err(missing.missing());
    }
    Ok(Change {
        cell: content,
        date,
        serial: serial
            .map(|(serial, _)| ready(Value::Number(serial)))
            .transpose()?,
        rich,
        renames: 0,
        style: None,
    })
}

/// The content of the part `name` of `zip`.
fn entry_of<R: Read + Seek>(zip: &mut ZipSource<R>, name: &str) -> Result<BufReader<ZipEntry<R>>> {
    let entry = zip.entry(name)?;
    let entry = entry.ok_or_else(|| corrupt(Location::in_part(name), "missing"))?;
    Ok(BufReader::new(entry))
}

/// Checks what ods refuses in `font`, of a Style or of a run.
fn check_font(font: &Font) -> Result<()> {
    validate_font(font)?;
    font.name.as_deref().map_or(Ok(()), check_font_name)
}

/// The part with the root `name` and nothing in it.
fn empty_root(name: &str) -> String {
    format!(
        "{}<office:{name} xmlns:office=\"{OFFICE_NS}\" office:version=\"1.4\"/>",
        super::writer::DECLARATION
    )
}

/// What changes in a part that is written anew.
enum PartEdit<'e, 'a> {
    Content(&'e mut Edits<'a>),
    Meta(&'e PropertyEdit),
}

/// Gives the content of the part `name` of `zip` in clear to `write`, in
/// pieces, with the `edits` made if there are any.
fn give_part<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    name: &str,
    edits: Option<PartEdit<'_, '_>>,
    write: &mut Out<'_>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    if let Some(PartEdit::Meta(edit)) = &edits
        && !zip.has(name)
    {
        let empty = edit_properties::empty();
        let xml = XmlReader::keeping_raw(empty.as_bytes(), name)?;
        return edit_properties::meta(xml, name, write, edit, budget);
    }
    let entry = zip.entry(name)?;
    let entry = entry.ok_or_else(|| corrupt(Location::in_part(name), "missing"))?;
    let mut entry = BufReader::new(entry);
    if let Some(edits) = edits {
        let xml = XmlReader::keeping_raw(entry, name)?;
        return match edits {
            PartEdit::Content(edits) => rewrite::content(xml, write, edits, budget),
            PartEdit::Meta(edit) => edit_properties::meta(xml, name, write, edit, budget),
        };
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
