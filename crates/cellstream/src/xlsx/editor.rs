//! Editing of xlsx (spec §9.6, ADR 0006): the entries of the package that no
//! change touches are copied as the archive stores them.

use std::cell::Cell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Cursor, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::Path;

use super::append::{self, End, NewRows, PlacedRows};
use super::calc::{self, WorkbookEdit};
use super::cell_metadata::{DynamicBlocks, dynamic_cm};
use super::core::{APP, CORE};
use super::decrypt::Package;
use super::edit_applied::sqref;
use super::edit_blocks::{Block, Blocks, Head, Past, check_heads};
use super::edit_drawings::{self, Shapes, Sizes};
use super::edit_merges::{MergeChange, MergeEdit, NEW_MERGE};
use super::edit_metadata;
use super::edit_moves::{self, BLANK_ESTIMATE, LINK_ESTIMATE, Moved};
use super::edit_names;
use super::edit_properties::{PropertyEdit, PropertyPart, custom_ids};
use super::edit_removed::{self, GoneSheet, GoneSheets, Removal};
use super::edit_strings::{self, Added, RichFonts, Root, Strings, Text, edit_root};
use super::edit_styles::{CellFormats, EDIT_ESTIMATE, StyleEdit, empty_part};
use super::edit_tables::{self, COLUMN_ESTIMATE, MovingTable, NAME_ESTIMATE, Planned};
use super::edit_titles::{self, TitledSheets, Titles};
use super::edit_widths::{NewWidths, WIDTH_ESTIMATE, WidthEdit, give_widths};
use super::encrypt::Sink;
use super::package::{
    self, CONTENT_TYPES, CONTENT_TYPES_NS, DECLARATION, DRAWING_REL, MAIN_NS, METADATA_REL,
    PACKAGE_RELATIONSHIPS, PACKAGE_RELATIONSHIPS_NS, RELATIONSHIPS_NS, SHARED_STRINGS_REL,
    STYLES_REL, WORKSHEET_REL,
};
use super::pivot::{self, PIVOT_ESTIMATE, Pivot};
use super::reader::{Opened, Relationships, relationships_part};
use super::rewrite::{self, CHANGE_ESTIMATE, Change, Changes, NEW_ARRAY, Needs, Writing, Written};
use super::sst::rich_si;
use super::strict::{
    STRICT_MAIN_NS, STRICT_METADATA_REL, STRICT_RELATIONSHIPS_NS, STRICT_SHARED_STRINGS_REL,
    STRICT_STYLES_REL, STRICT_WORKSHEET_REL, property_uri,
};
use super::styles::Styles;
use super::stylesheet::{ThemeColors, read_stylesheet, read_theme};
use super::tables::{self, Table};
use super::unread::each_relationship;
use super::{corrupt, error_code};
use crate::columns::{DigitWidth, check_default_width};
use crate::editor::OpenedPath;
use crate::error::Poison;
use crate::formula::{Given, Holder};
use crate::grid::{GRID, MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::moves::{Line, MOVE_ESTIMATE, Move};
use crate::options::{ActiveSheet, Password};
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::serial::{DateSystem, date_serial_and_format_in};
use crate::sheet_name::{GoneNames, Renames, check_sheet_name, same_caseless};
use crate::style::StyleRegistry;
use crate::temp::{TempDir, TempFile};
use crate::value::{check_finite, check_normal, check_string_units};
use crate::xml::{check_xml_text, push_attribute};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::zip_source::{ZipSource, entry_error, part_key};
use crate::{
    ArrayKind, CellInput, CellRange, DocumentProperties, EditOptions, Error, ErrorKind, Font,
    Format, Location, Result, SaveOptions, SheetInfo, SheetKind, SheetOptions, SheetSelector,
    SheetVisibility, Style, StyleId, Value, WriteOptions,
};

/// The content types of the parts that the Workbook part may take.
macro_rules! spreadsheet_type {
    ($end:literal) => {
        concat!(
            "application/vnd.openxmlformats-officedocument.spreadsheetml.",
            $end
        )
    };
}
const WORKSHEET_TYPE: &str = spreadsheet_type!("worksheet+xml");
const SHARED_STRINGS_TYPE: &str = spreadsheet_type!("sharedStrings+xml");
const STYLES_TYPE: &str = spreadsheet_type!("styles+xml");
const METADATA_TYPE: &str = spreadsheet_type!("sheetMetadata+xml");

/// Estimated bytes of a new Sheet besides its name: its empty part, its name
/// in the package and its place in the lists.
const NEW_SHEET_ESTIMATE: usize = 1024;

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
    /// The empty Worksheet part of each new Sheet, by its index, which its
    /// changes are written over as if the file had it.
    new_sheets: BTreeMap<usize, String>,
    /// The new names of the Sheets, which `sheets` has already, and the
    /// removed ones, which it has no more.
    renames: Renames,
    /// The number of each Sheet, as [`GoneSheets`] counts them.
    numbers: Vec<usize>,
    gone: GoneSheets,
    /// The new Sheet that the Workbook opens on, if any, by its number.
    active: ActiveSheet,
    /// How many `<sheet>` the Workbook part has.
    tabs: usize,
    /// The part of the Styles, maybe missing.
    styles: Option<String>,
    /// The part of the Theme, maybe missing.
    theme: Option<String>,
    /// The part of the Shared Strings Table, maybe missing.
    strings: Option<String>,
    /// The part of the calculation chain, maybe missing.
    chain: Option<String>,
    /// The Metadata part, maybe missing.
    metadata: Option<String>,
    /// The ids of the relationships that a new Shared Strings Table, new
    /// Styles and new Metadata take.
    free_ids: [String; 3],
    /// The Workbook is Strict.
    strict: bool,
    system: DateSystem,
    /// The Sheet that the changes go to, `None` without a worksheet.
    current: Option<usize>,
    /// The new content of the changed Cells.
    changes: Changes,
    /// The rows added at the end of each Sheet, by its index.
    added: BTreeMap<usize, NewRows>,
    /// An error of their temporary file, which loses them.
    poisoned: Poison,
    /// The bytes of `changes` in the budget.
    changes_charge: Charge,
    /// The Styles given, none until the first.
    registry: Option<StyleRegistry>,
    /// The ranges that take one of them or lose theirs, in order.
    style_edits: Vec<StyleEdit>,
    /// The column widths given for each Sheet, by its index.
    widths: BTreeMap<usize, NewWidths>,
    /// The ranges given to merge or unmerge in each Sheet, by its index, and
    /// their bytes in the budget, held until the Editor closes.
    merges: BTreeMap<usize, (Vec<MergeChange>, Charge)>,
    /// The rows and columns inserted and deleted in each Sheet, by its index:
    /// all the changes above have the places after them.
    moved: BTreeMap<usize, Moved>,
    /// The tables of those Sheets, in the same way.
    tables: BTreeMap<usize, Vec<MovingTable>>,
    /// What those leave no trace of in the changes above, in the same way.
    past: BTreeMap<usize, Past>,
    /// The part of each [`PropertyPart`], maybe missing, with the id of the
    /// relationship that it takes if the package has none for it.
    property_parts: [(String, Option<String>); 3],
    /// What happens to the Document Properties.
    properties: PropertyEdit,
    /// The path the Workbook was opened from, `None` for a source.
    opened: Option<OpenedPath>,
    /// The password that opened the Workbook, `None` for one in clear.
    password: Option<Password>,
    /// For the archive to encrypt.
    temp: TempDir,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

/// What a save takes from the file before writing its entries.
struct Plan {
    writing: Writing,
    /// The key of the Styles part, when a change may add to it.
    styles: Option<Vec<u8>>,
    /// The key of the Shared Strings Table, when a change may reach it.
    table_key: Option<Vec<u8>>,
    /// The name of the table that the file does not have and takes.
    new_table: Option<String>,
    /// The name of the Styles part that the file does not have and takes.
    new_styles: Option<String>,
    /// The Metadata part that takes a block of a dynamic array.
    metadata: Option<BlockPart>,
    /// The changed Sheets by the part each is in.
    changed: Vec<(Vec<u8>, usize)>,
    /// The other worksheets whose Cached Results may go.
    unchanged: Vec<(Vec<u8>, usize)>,
}

/// The Metadata part that takes a block of a dynamic array.
struct BlockPart {
    name: String,
    /// The file does not have it.
    new: bool,
    /// It has the metadata type of the dynamic arrays.
    has_type: bool,
}

/// A part that the file does not have, or does not relate, and takes.
struct NewPart<'a> {
    name: &'a str,
    content_type: &'static str,
    /// The id and the type of its relationship, none if its source has it
    /// already.
    relationship: Option<(&'a str, &'static str)>,
}

/// The Shared Strings Table, the Styles and the Metadata part that the
/// Workbook takes, of those `names` given; `unrelated` says which of them the
/// Workbook part has no relationship for, and takes one with its `ids`.
fn new_workbook_parts<'a>(
    names: [&'a Option<String>; 3],
    unrelated: [bool; 3],
    ids: &'a [String; 3],
    strict: bool,
) -> Vec<NewPart<'a>> {
    let types = [SHARED_STRINGS_TYPE, STYLES_TYPE, METADATA_TYPE];
    let relationships = [
        (STRICT_SHARED_STRINGS_REL, SHARED_STRINGS_REL),
        (STRICT_STYLES_REL, STYLES_REL),
        (STRICT_METADATA_REL, METADATA_REL),
    ];
    names
        .into_iter()
        .zip(types)
        .zip(unrelated)
        .zip(ids.iter().zip(relationships))
        .filter_map(
            |(((name, content_type), unrelated), (id, (strict_kind, kind)))| {
                let kind = if strict { strict_kind } else { kind };
                Some(NewPart {
                    name: name.as_deref()?,
                    content_type,
                    relationship: unrelated.then_some((id.as_str(), kind)),
                })
            },
        )
        .collect()
}

/// Those of `writes` that the package relates, or declares, from now on.
fn new_documents(writes: &[PropertyWrite], strict: bool) -> Vec<NewPart<'_>> {
    writes
        .iter()
        .filter(|write| write.new || write.id.is_some())
        .map(|write| {
            let package = write.part.package();
            let kind = property_uri(package.relationship, strict);
            NewPart {
                name: &write.name,
                content_type: package.content_type,
                relationship: write.id.as_deref().map(|id| (id, kind)),
            }
        })
        .collect()
}

fn write_failed(error: io::Error) -> Error {
    Error::io("cannot write a temporary file", error)
}

/// Whether the part `name` has the extension of an XML: the others are
/// pictures, macros and the like.
fn is_xml(name: &str) -> bool {
    let extension = Path::new(name).extension().and_then(|e| e.to_str());
    extension.is_some_and(|extension| {
        let xml = ["xml", "rels", "vml"];
        xml.iter().any(|xml| extension.eq_ignore_ascii_case(xml))
    })
}

/// Whether the part `name` has the shapes of old notes and controls, which are
/// not always well formed.
fn is_vml(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".vml")
}

/// The first visible worksheet of `sheets`, or the first of all (spec §9.6).
pub(crate) fn first_worksheet(sheets: &[SheetInfo]) -> Option<usize> {
    let worksheet = |s: &SheetInfo| s.kind() == SheetKind::Worksheet;
    let visible = |s: &SheetInfo| worksheet(s) && s.visibility() == SheetVisibility::Visible;
    let first = sheets.iter().position(visible);
    first.or_else(|| sheets.iter().position(worksheet))
}

/// `map`, by the index of a Sheet, without that of the Sheet `gone`: those of
/// the ones after it go down by one.
pub(crate) fn without_sheet<V>(map: &mut BTreeMap<usize, V>, gone: usize) -> Option<V> {
    let mut after = map.split_off(&gone);
    let removed = after.remove(&gone);
    map.extend(after.into_iter().map(|(sheet, value)| (sheet - 1, value)));
    removed
}

/// A new Sheet as the Workbook part names it.
struct SheetLink {
    /// Its index.
    sheet: usize,
    part: String,
    /// The id of its relationship.
    id: String,
}

/// The XML of the Sheet `sheet`, whose part is `name`: that of the file, or
/// the empty part of a `new` one.
fn sheet_xml<'a, R: Read + Seek + 'a>(
    zip: &mut ZipSource<R>,
    new: &BTreeMap<usize, String>,
    sheet: usize,
    name: &str,
) -> Result<BufReader<Box<dyn Read + 'a>>> {
    let xml: Box<dyn Read + 'a> = if let Some(xml) = new.get(&sheet) {
        Box::new(Cursor::new(xml.clone()))
    } else {
        let entry = zip.entry(name)?;
        Box::new(entry.ok_or_else(|| corrupt(name, "the part is missing"))?)
    };
    Ok(BufReader::new(xml))
}

/// The Drawing part of a Sheet whose rows or columns moved.
struct Drawing {
    /// The Worksheet part.
    sheet: String,
    part: String,
    at: Location,
    shapes: Shapes,
    /// The sizes of the rows and of the columns before, if a shape needs them.
    old: Option<[Sizes; 2]>,
    /// Those of `old`.
    charges: [Charge; 2],
}

/// [`edit_drawings::sizes`] of the Worksheet part `name`, as `zip` gives it
/// now.
fn sizes_of<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    name: &str,
    digit: DigitWidth,
    charges: &mut [Charge; 2],
    budget: &mut MemoryBudget,
) -> Result<[Sizes; 2]> {
    let entry = zip.entry(name)?;
    let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
    let xml = XmlReader::new(BufReader::new(entry), name);
    edit_drawings::sizes(xml, name, digit, charges, budget)
}

/// A part with Document Properties to write.
struct PropertyWrite {
    part: PropertyPart,
    name: String,
    /// The file does not have it.
    new: bool,
    /// The id of the relationship that it takes.
    id: Option<String>,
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
        let (theme, strings) = (opened.theme_part(), opened.strings_part());
        let free_ids = opened.free_relationship_ids();
        let (chain, metadata) = (opened.chain_part(), opened.metadata_part());
        let strict = opened.book.strict;
        let ids = opened.property_ids;
        let mut names = opened.property_parts.into_iter();
        let property_parts = ids.map(|id| (names.next().unwrap_or_default(), id));
        let system = opened.book.date_system();
        let tabs = opened.book.tabs;
        let sheets = opened.book.sheets;
        let current = first_worksheet(&sheets);
        Ok(Self {
            zip: opened.zip,
            budget,
            sheets,
            workbook: opened.workbook,
            parts: opened.book.parts,
            new_sheets: BTreeMap::new(),
            renames: Renames::default(),
            numbers: opened.book.places,
            gone: GoneSheets::default(),
            active: ActiveSheet::after(tabs),
            tabs,
            styles,
            theme,
            strings,
            chain,
            metadata,
            free_ids,
            strict,
            system,
            current,
            changes: Changes::new(),
            added: BTreeMap::new(),
            poisoned: Poison::default(),
            changes_charge: Charge::default(),
            registry: None,
            style_edits: Vec::new(),
            widths: BTreeMap::new(),
            merges: BTreeMap::new(),
            moved: BTreeMap::new(),
            tables: BTreeMap::new(),
            past: BTreeMap::new(),
            property_parts,
            properties: PropertyEdit::default(),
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

    /// Adds a Sheet named `name` after the others, with the `options` of
    /// [`Writer::start_sheet`](crate::xlsx::Writer::start_sheet), and returns
    /// its index. It becomes the current one, and [`sheets`](Self::sheets) has
    /// it at once: a new Formula can cite it. Its Cells come in any order with
    /// [`set_cell`](Self::set_cell), and its rows with
    /// [`append_row`](Self::append_row), from the first one.
    ///
    /// The Workbook opens on it only if `options` make it
    /// [`active`](SheetOptions::active), else where it opened before.
    ///
    /// A call takes the Cached Results of every Formula of the Workbook away,
    /// as [`set_cell`](Self::set_cell): `INDIRECT` or `SHEETS` can give
    /// another one.
    ///
    /// # Errors
    ///
    /// Those of [`Writer::start_sheet`](crate::xlsx::Writer::start_sheet) but
    /// [`ErrorKind::Io`], and then no Sheet is added:
    ///
    /// - [`ErrorKind::InvalidValue`] for a name that xlsx does not accept, or
    ///   that another Sheet has regardless of case, and for a width that is not
    ///   a number from 0 to 255;
    /// - [`ErrorKind::LimitExceeded`] for a name longer than 31 characters, a
    ///   column past the grid or frozen panes that leave nothing to scroll;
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
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
    /// let options = SheetOptions::default().column_widths(&[(0, 30.0)]).active(true);
    /// assert_eq!(editor.add_sheet("Summary", options)?, 1);
    /// editor.append_row([(0, CellInput::new("Total"))])?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn add_sheet(&mut self, name: &str, options: SheetOptions<'_>) -> Result<usize> {
        self.poisoned.check()?;
        check_xml_text("Sheet name", name)?;
        check_sheet_name(name, self.sheets.iter().map(SheetInfo::name))?;
        // The digits of the file, which `save` knows, change no check.
        let digit = DigitWidth::default();
        digit.check_options(options, GRID)?;
        let mut active = self.active;
        active.add(options)?;
        let widths = options.column_widths;
        let bytes = NEW_SHEET_ESTIMATE + 2 * name.len() + widths.len() * WIDTH_ESTIMATE;
        self.changes_charge.add(&mut self.budget, bytes)?;

        // The widths are planned in `save`, as those of a Sheet of the file.
        let default = digit.default_pixels();
        let mut xml = package::sheet_head(options.frozen_panes, &[], default, digit, true);
        if self.strict {
            xml = xml.replacen(MAIN_NS, STRICT_MAIN_NS, 1);
        }
        xml.push_str(package::SHEET_DATA_END);
        xml.push_str(package::page_setup(options.page_orientation));
        xml.push_str(package::SHEET_END);
        let sheet = self.sheets.len();
        if !widths.is_empty() || options.default_column_width.is_some() {
            let given = self.widths.entry(sheet).or_default();
            let widths = widths.iter().map(|&(column, width)| (column, Some(width)));
            given.columns.extend(widths);
            if options.default_column_width.is_some() {
                given.set_default(options.default_column_width);
            }
        }
        self.parts.push(Some(self.new_sheet_part()));
        self.numbers.push(self.active.next());
        self.new_sheets.insert(sheet, xml);
        self.sheets
            .push(SheetInfo::new(name.to_owned(), options.visibility));
        self.active = active;
        self.current = Some(sheet);
        Ok(sheet)
    }

    /// Gives the Sheet `sheet`, of any kind and also a new one, the name
    /// `new_name`: [`sheets`](Self::sheets) has it at once, and new Formulas
    /// cite the Sheet by it. The name may be the one it has, and then nothing
    /// changes, or that in another case.
    ///
    /// The name changes wherever the Workbook cites the Sheet: in the Formulas
    /// of the Cells, also those given before this call, in defined names, data
    /// validations, conditional formats, charts, sparklines, pivot tables,
    /// shapes and controls, and in the links to a place of the Workbook, which
    /// Excel leaves at the old name. It stays in texts, such as that of
    /// `INDIRECT("Data!A1")`, in macros and in other Workbooks, as in Excel.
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
    /// - [`ErrorKind::InvalidValue`] for a name that xlsx does not accept, or
    ///   that another Sheet has regardless of case;
    /// - [`ErrorKind::LimitExceeded`] for a name longer than 31 characters;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the name does not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.start_sheet("Summary", &[])?;
    /// writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=Data!A1"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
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
        let index = find_sheet(&self.sheets, sheet.into())?;
        let old = self.sheets.get(index).map_or("", SheetInfo::name);
        if old == new_name {
            return Ok(());
        }
        check_xml_text("Sheet name", new_name)?;
        let others = self.sheets.iter().enumerate();
        let others = others.filter(|(at, _)| *at != index);
        check_sheet_name(new_name, others.map(|(_, sheet)| sheet.name()))?;
        let bytes = Renames::estimate(old, new_name);
        self.changes_charge.add(&mut self.budget, bytes)?;
        self.renames.push(old, new_name);
        if let Some(sheet) = self.sheets.get_mut(index) {
            sheet.rename(new_name.to_owned());
        }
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
    /// one cites, or a data validation, a conditional format, a sparkline, a
    /// chart, a control or a pivot table, or that has slicers. It looks at the
    /// Workbook with all its changes: a Formula that
    /// [`set_cell`](Self::set_cell) replaces, before or after this call, does
    /// not count. A defined name that cites only the Sheet goes with it, unless
    /// something uses it; a range of Sheets that starts or ends at it, as in
    /// `SUM(Data:End!A1)`, has those left. Links to it and texts, as in
    /// `INDIRECT("Data!A1")`, stay and lead nowhere.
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
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.start_sheet("Summary", &[])?;
    /// writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=Data!A1"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file.clone(), EditOptions::default())?;
    /// editor.remove_sheet("Data")?;
    /// assert_eq!(editor.sheets()[0].name(), "Summary");
    /// // Summary!A1 cites it.
    /// let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::EditRefused);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
    /// editor.remove_sheet("Data")?;
    /// editor.set_cell(0, 0, CellInput::new(1.0))?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn remove_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()> {
        self.poisoned.check()?;
        let index = find_sheet(&self.sheets, sheet.into())?;
        let visible = |sheet: &SheetInfo| sheet.visibility() == SheetVisibility::Visible;
        let mut others = self.sheets.iter().enumerate();
        if !others.any(|(at, sheet)| at != index && visible(sheet)) {
            return Err(Error::new(
                ErrorKind::Usage,
                "the last visible Sheet of the Workbook cannot be removed",
            ));
        }
        let name = self.sheets.get(index).map_or("", SheetInfo::name);
        let part = self.parts.get(index).cloned().flatten();
        let bytes = Renames::estimate(name, "") + part.as_ref().map_or(0, String::len);
        self.changes_charge.add(&mut self.budget, bytes)?;

        let number = self.numbers.remove(index);
        let info = self.sheets.remove(index);
        self.parts.remove(index);
        self.renames.remove(info.name(), number);
        self.gone.numbers.insert(number);
        if number < self.tabs {
            let kind = info.kind();
            self.gone.of_file.insert(number, GoneSheet { part, kind });
        }
        self.active.remove(number);
        self.current = match self.current {
            Some(current) if current == index => first_worksheet(&self.sheets),
            Some(current) if current > index => Some(current - 1),
            current => current,
        };

        // Its changes go, and those of the Sheets after it take their index.
        without_sheet(&mut self.new_sheets, index);
        without_sheet(&mut self.added, index);
        without_sheet(&mut self.widths, index);
        without_sheet(&mut self.moved, index);
        without_sheet(&mut self.tables, index);
        if let Some(past) = without_sheet(&mut self.past, index) {
            past.release(&mut self.budget);
        }
        if let Some((_, mut charge)) = without_sheet(&mut self.merges, index) {
            charge.clear(&mut self.budget);
        }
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

    /// The name of a Worksheet part that neither the file nor a new Sheet
    /// has, nor its Relationships part.
    fn new_sheet_part(&self) -> String {
        let folder = self.folder();
        let taken = |name: &String| {
            let is_it = |part: &Option<String>| {
                part.as_ref()
                    .is_some_and(|part| part.eq_ignore_ascii_case(name))
            };
            self.zip.has(name)
                || self.zip.has(&relationships_part(name))
                || self.parts.iter().any(is_it)
        };
        let mut n = self.parts.len();
        loop {
            n += 1;
            let name = format!("{folder}worksheets/sheet{n}.xml");
            if !taken(&name) {
                return name;
            }
        }
    }

    /// Changes the Cell at `row` and `column`, 0-based, of the current Sheet,
    /// which keeps its Style. A Cell that the file does not have is made, with
    /// the Style of its row if the row has one, else that of its column.
    /// Changes come in any order, and on a Cell the last one counts. A date in
    /// a Cell whose Number Format does not show it takes the default one of
    /// its type. [`Value::Empty`] takes the Value away and leaves the Style.
    ///
    /// A String or a Rich Text goes to the Shared Strings Table, after those
    /// that the file has; the text that no other Cell uses any more is emptied
    /// there, so that it is not left in the file. The runs of a Rich Text take
    /// what they do not say from the Font of the Cell.
    ///
    /// A Style of the `cell`, one of [`add_style`](Self::add_style), changes
    /// only what it says, as [`set_style`](Self::set_style) of that Cell.
    ///
    /// A Cell takes a Formula in Canonical Formula Syntax, with the Value as
    /// its Cached Result, and loses the one it had; a Value without a Formula
    /// takes that away. The other Cells of a shared Formula keep theirs. A
    /// change of the first Cell of an array Formula or of a data table
    /// replaces it whole and empties its other Cells.
    ///
    /// A Formula with an [`ArrayKind`](crate::ArrayKind) is a new array
    /// Formula over its range, or over its Cell alone without one: the other
    /// Cells of the range are emptied and keep their Style, and a whole array
    /// among them goes.
    ///
    /// A call takes the Cached Results of every Formula of the Workbook away,
    /// which may be old, except those given with a new Formula: the saved
    /// Workbook computes again when it opens, and its calculation becomes
    /// automatic even if it was manual. Until a program saves it again, who
    /// does not compute, the Reader of cellstream too, finds a Formula
    /// without its Cached Result. A change of Styles alone keeps them.
    ///
    /// [`save`](Self::save) refuses a change of another Cell of such a range,
    /// of a Cell that a merge covers and of a Cell of a pivot table, also to
    /// empty it, and a new array Formula that shares a Cell with a merge, a
    /// table, a pivot table or a part of another array.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet, a
    ///   [`StyleId`] of another object, an array kind without a Formula or an
    ///   array range without a kind;
    /// - [`ErrorKind::LimitExceeded`] for a Cell or an array range past the
    ///   grid, a String over 32,767 characters and a Font of a run past the
    ///   limits of xlsx;
    /// - [`ErrorKind::InvalidValue`] for a Value that xlsx cannot hold, for a
    ///   Formula outside the grammar or that cites a Sheet the Workbook does
    ///   not have, and for an array range that starts at another Cell;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like Writer::add_row"
    )]
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        let at = at.with_row(row).with_column(column);
        let mut change = self
            .change(row, column, &cell)
            .map_err(|error| error.with_location(at.clone()))?;
        let style = self.own_style(cell.style, &at)?;
        let range = CellRange::new(row, column, row, column).filter(|_| style.is_some());
        let key = (sheet, row, u32::from(column));
        let (old, estimate) = match self.changes.get(&key) {
            Some(old) => {
                change.since = old.since;
                (old.bytes(), 0)
            }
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
    /// [`save`](Self::save) knows the row. A merged range, an array Formula, a
    /// data table or a pivot table that starts no lower than that row takes
    /// its rows to the end. A row that has only Styles is filled, and its
    /// Cells keep them; the rows past those take nothing from the row above.
    ///
    /// The Cells are as those of [`set_cell`](Self::set_cell), and the Style
    /// of one goes over what [`set_style`](Self::set_style) gives it. An array
    /// Formula is alone in its Cell, from which Excel spills a
    /// [`Dynamic`](crate::ArrayKind::Dynamic) one: a range needs the row.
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
    /// use cellstream::{CellInput, EditOptions, ReadOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Log", &[])?;
    /// writer.add_row(0, [(0, CellInput::new("Date")), (1, CellInput::new("Total"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
    /// editor.append_row([(0, CellInput::new("Monday")), (1, CellInput::new(12.5))])?;
    /// let saved = Cursor::new(editor.save(Vec::new(), SaveOptions::default())?);
    ///
    /// let mut reader = cellstream::xlsx::Reader::open(saved, ReadOptions::default())?;
    /// reader.select_sheet(0)?;
    /// reader.next_row()?;
    /// assert_eq!(reader.next_row()?.map(|row| row.index()), Some(1));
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
            let new = self.change(0, column, &cell);
            let new = new.map_err(|error| error.with_location(at.clone()))?;
            charge
                .add(&mut self.budget, CHANGE_ESTIMATE + new.bytes())
                .map_err(|error| error.with_location(at))?;
            row.push((column, Change { style, ..new }));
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
        let (sheet, name) = self.current_name()?;
        Ok((sheet, Location::default().with_sheet(name)))
    }

    /// The index and the name of the current Sheet.
    pub(crate) fn current_name(&self) -> Result<(usize, &str)> {
        self.poisoned.check()?;
        let Some(sheet) = self.current else {
            return Err(Error::new(
                ErrorKind::Usage,
                "the Workbook has no worksheet to change",
            ));
        };
        let name = self.sheets.get(sheet).map_or("", SheetInfo::name);
        Ok((sheet, name))
    }

    /// Registers a Style for [`CellInput::with_style`]; equal ones have one
    /// [`StyleId`], which holds only for this Editor.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::InvalidValue`] for an attribute that no Workbook can
    ///   hold, such as a rotation past 90 degrees;
    /// - [`ErrorKind::LimitExceeded`] for a font name, a font size or a Number
    ///   Format past the limits of xlsx;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Style does not fit.
    pub fn add_style(&mut self, style: &Style) -> Result<StyleId> {
        let registry = match &mut self.registry {
            Some(registry) => registry,
            none => none.insert(StyleRegistry::new(&mut self.budget)?),
        };
        if let Some(id) = registry.find(style)? {
            return Ok(id);
        }
        // Its own limits, without the entries of the file, which `save` knows.
        Styles::new().plan(style)?;
        registry.add(style.clone(), &mut self.budget)
    }

    /// Changes the Style of the Cells of `range` in the current Sheet, only in
    /// what `style` says: the rest stays, also what cellstream does not read.
    ///
    /// The Cells that the file does not have are made, empty, with the Style
    /// of their row or column under this one, as in Excel: `A1:A1048576` writes
    /// a million Cells. The range takes no more memory than one Cell.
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
    /// The runs of a Rich Text that the Cell already has keep their own Fonts.
    ///
    /// # Errors
    ///
    /// Those of [`add_style`](Self::add_style), [`ErrorKind::Usage`] for a
    /// Workbook without a worksheet and [`ErrorKind::LimitExceeded`] for a
    /// range past the grid. [`save`](Self::save) gives the limits that count
    /// the entries of the file.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{Color, EditOptions, SaveOptions, Style, WriteOptions};
    ///
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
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

    /// Changes the widths of the columns given, by 0-based index, in the
    /// current Sheet: in characters of the Normal font of the Workbook, as
    /// [`Reader::column_widths`](crate::xlsx::Reader::column_widths) gives
    /// them, where 0 hides the column, another width shows it again and `None`
    /// takes it back to the default width of the Sheet. Of a column given in
    /// more calls the last one counts. The other columns stay as they are, and
    /// Styles and outlines too.
    ///
    /// Excel rounds a width to whole pixels, and a column that is as wide as
    /// the default has no width of its own. Until a program saves the Workbook
    /// again, a column taken back that has a Style reads as wide as the default
    /// width, not as one without a width: Excel would hide it.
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
    ///   Workbook without a worksheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the widths do not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{EditOptions, ReadOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[(0, 20.0), (1, 5.0)])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
    /// editor.set_column_widths(&[(1, Some(30.0)), (2, Some(0.0))])?;
    /// let saved = Cursor::new(editor.save(Vec::new(), SaveOptions::default())?);
    ///
    /// let mut reader = cellstream::xlsx::Reader::open(saved, ReadOptions::default())?;
    /// reader.select_sheet(0)?;
    /// let widths = reader.column_widths()?;
    /// assert_eq!([0, 1, 2].map(|column| widths.get(column)), [Some(20.0), Some(30.0), Some(0.0)]);
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn set_column_widths(&mut self, widths: &[(u16, Option<f64>)]) -> Result<()> {
        let sheet = self.current_sheet()?;
        let (charge, budget) = (&mut self.changes_charge, &mut self.budget);
        give_widths(&mut self.widths, sheet, (widths, GRID), charge, budget)
    }

    /// Changes the default column width of the current Sheet, in characters:
    /// that of the columns without a width of their own. `None`, as 8.43, is
    /// the standard one, and 0 hides those columns.
    ///
    /// As in Excel, it is also that of a column that has a width in the file
    /// but not one set by hand (no `customWidth`), such as one with only a
    /// Style; a hidden column stays hidden.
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

    /// Merges the Cells of `range` in the current Sheet, which then shows only
    /// the first one; the Styles stay as they are.
    ///
    /// No Value is lost or hidden: [`save`](Self::save) refuses a merge over a
    /// Value or a Formula in another Cell than the first. To lose it, empty
    /// the Cell with [`set_cell`](Self::set_cell), before or after this call.
    /// It also refuses a merge that shares a Cell with another one, an array
    /// Formula, a data table, a table or a pivot table.
    ///
    /// This and [`unmerge_cells`](Self::unmerge_cells) count in the order of
    /// the calls. The Cached Results stay as they are.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::LimitExceeded`] for a range of one Cell or past the grid;
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the merges do not fit.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, SaveOptions, Value, WriteOptions};
    ///
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.add_row(0, [(0, CellInput::new("Total")), (1, CellInput::new("old"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
    /// editor.merge_cells("A1:B1".parse()?)?;
    /// editor.set_cell(0, 1, CellInput::new(Value::Empty))?;
    /// editor.save(Vec::new(), SaveOptions::default())?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        let (_, at) = self.current_sheet()?;
        let change = MergeChange::merge(range, GRID).map_err(|error| error.with_location(at))?;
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
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the changes do not fit.
    pub fn unmerge_cells(&mut self, range: CellRange) -> Result<()> {
        self.check_range(range)?;
        self.change_merges(MergeChange::unmerge(range))?;
        let (sheet, at) = self.current_sheet()?;
        let past = self.past.entry(sheet).or_default();
        past.split(range, self.renames.moves.len(), &mut self.budget)
            .map_err(|error| error.with_location(at))
    }

    /// Inserts `count` empty rows before the row `row`, 0-based, of the current
    /// Sheet: that one and those below go down. As in Excel, they look like the
    /// row above them, with its Style, its height and the Styles of its Cells;
    /// before the first row there is nothing to look like.
    ///
    /// Every change counts after the ones before it. What was given to this
    /// Editor for a Cell goes with it: its Value, its Style, a merge, a width.
    /// The rows of [`append_row`](Self::append_row) stay at the end, whenever
    /// they are given. A `count` of 0 does nothing.
    ///
    /// A call takes the Cached Results of every Formula of the Workbook away,
    /// as [`set_cell`](Self::set_cell).
    ///
    /// The Formulas and the defined names of the whole Workbook follow the
    /// Cells that move, also those given before this call: a Formula given
    /// after it cites the new places. A text, as in `INDIRECT("A5")`, stays.
    ///
    /// A merge widens and shrinks with its Cells, and one left with a single
    /// Cell is no more. An array Formula and a data table move whole; the Cells
    /// where a dynamic array spills move like the others. A pivot table moves
    /// whole too, and its source widens and shrinks with its Cells; it shows
    /// the old data until it is refreshed.
    ///
    /// A table widens with the rows inserted between its header and its last
    /// row, but its calculated columns are not filled. Without all its rows of
    /// data it keeps the first one, emptied, so that those below go up by one
    /// less, as in Excel; deleted whole, it goes. A column inserted between its
    /// first and its last one is of the table too: it takes the first free
    /// name of `Column1`, `Column2` and so on, also in the header. A deleted
    /// one goes with its filter, but the rows that it hid stay hidden.
    ///
    /// A chart, a picture or a shape moves and sizes with its Cells, or only
    /// moves, or stays, as its anchor says, and a chart follows its data. One
    /// that sizes with its Cells goes, without an error, with the last of them.
    ///
    /// For now [`save`](Self::save) refuses it in a Workbook with something
    /// else that has the place of a Cell, such as comments, controls and the
    /// points of a chart with a format or a label of their own.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::LimitExceeded`] for a row past the grid;
    /// - [`ErrorKind::Usage`] for a Workbook without a worksheet;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the change does not fit.
    ///
    /// [`save`](Self::save) gives [`ErrorKind::EditRefused`] if a Cell with
    /// something, also only a Style, a merge or a shape would go past the end of
    /// the grid, and, with its place, if a Formula, a defined name or a chart
    /// would cite only Cells that are deleted or go past it; if rows or columns are inserted or
    /// deleted inside an array Formula of
    /// [`ArrayKind::Classic`](crate::ArrayKind::Classic) or a data table, which
    /// can only be deleted whole; if they are inserted or deleted inside a
    /// pivot table, its filters included, or if it or all of its source is
    /// deleted; if the header of a table is deleted without the rest, if a
    /// deleted table, or a deleted column of one, is cited by its name, if rows
    /// or columns are inserted or deleted inside a table where another one has
    /// them too, or columns inside a table that a query fills; and if the first
    /// Cell of a merge, with its Value, is deleted without the
    /// others: empty it before to lose it. A part of a table that cannot be read
    /// is [`ErrorKind::Corrupt`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{CellInput, EditOptions, ReadOptions, SaveOptions, Value, WriteOptions};
    ///
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// writer.add_row(0, [(0, CellInput::new("Name"))], None)?;
    /// writer.add_row(1, [(0, CellInput::new("Bob"))], None)?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
    /// editor.insert_rows(1, 1)?;
    /// // The row of Bob is now the third.
    /// editor.set_cell(1, 0, CellInput::new("Alice"))?;
    /// let saved = Cursor::new(editor.save(Vec::new(), SaveOptions::default())?);
    ///
    /// let mut reader = cellstream::xlsx::Reader::open(saved, ReadOptions::default())?;
    /// reader.select_sheet(0)?;
    /// for name in ["Name", "Alice", "Bob"] {
    ///     let row = reader.next_row()?.expect("a row for each name");
    ///     assert_eq!(row.get(0).map(|cell| cell.value()), Some(Value::String(name)));
    /// }
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn insert_rows(&mut self, row: u32, count: u32) -> Result<()> {
        self.move_cells(Line::Row, true, (row, count))
    }

    /// Deletes `count` rows from the row `row` on, 0-based, of the current
    /// Sheet, with all that is in them: those below go up. The rest is as in
    /// [`insert_rows`](Self::insert_rows), which says when a row of a table
    /// stays.
    ///
    /// # Errors
    ///
    /// Those of [`insert_rows`](Self::insert_rows), and
    /// [`ErrorKind::LimitExceeded`] also if the last of them is past the grid.
    pub fn delete_rows(&mut self, row: u32, count: u32) -> Result<()> {
        self.move_cells(Line::Row, false, (row, count))
    }

    /// Inserts `count` empty columns before the column `column`, 0-based, of
    /// the current Sheet: that one and those after it go to the right. As in
    /// Excel, they look like the column to their left, with its width, its
    /// Style and the Styles of its Cells. The rest is as in
    /// [`insert_rows`](Self::insert_rows), and the rows of
    /// [`append_row`](Self::append_row) given before this call move too.
    ///
    /// # Errors
    ///
    /// Those of [`insert_rows`](Self::insert_rows).
    pub fn insert_columns(&mut self, column: u16, count: u16) -> Result<()> {
        self.move_cells(Line::Column, true, (column.into(), count.into()))
    }

    /// Deletes `count` columns from the column `column` on, 0-based, of the
    /// current Sheet, with all that is in them: those after them go to the
    /// left. The rest is as in [`insert_columns`](Self::insert_columns).
    ///
    /// # Errors
    ///
    /// Those of [`delete_rows`](Self::delete_rows).
    pub fn delete_columns(&mut self, column: u16, count: u16) -> Result<()> {
        self.move_cells(Line::Column, false, (column.into(), count.into()))
    }

    /// Inserts or deletes the rows or the columns `lines`, the first and how
    /// many, in the current Sheet, and moves all that was given for it.
    fn move_cells(&mut self, line: Line, inserts: bool, lines: (u32, u32)) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        let place = match (line, u16::try_from(lines.0)) {
            (Line::Row, _) => at.clone().with_row(lines.0),
            (Line::Column, Ok(column)) => at.clone().with_column(column),
            (Line::Column, Err(_)) => at.clone(),
        };
        let change = Move::new(line, inserts, lines, GRID);
        let Some(change) = change.map_err(|error| error.with_location(place))? else {
            return Ok(());
        };
        let at = move |error: Error| error.with_location(at.clone());
        let (planned, refused) = match self.plan_tables(sheet, change) {
            Ok(planned) => (planned, None),
            Err(error) if matches!(error.kind(), ErrorKind::EditRefused | ErrorKind::Corrupt) => {
                (Planned::from(change), Some(error))
            }
            Err(error) => return Err(at(error)),
        };
        // Counted before anything changes, as below.
        let blank = planned.blank;
        let columns = blank.map_or(0..0, |row| {
            u32::from(row.first_column())..u32::from(row.last_column()) + 1
        });
        let bytes = BLANK_ESTIMATE + columns.len() * CHANGE_ESTIMATE;
        if blank.is_some() {
            self.changes_charge
                .add(&mut self.budget, bytes)
                .map_err(&at)?;
        }
        let since = self.renames.moves.len();
        if let Some(change) = planned.change {
            self.move_lines(sheet, change, refused).map_err(&at)?;
        }
        if let Some(row) = blank {
            for column in columns {
                let key = (sheet, row.first_row(), column);
                let old = self.changes.remove(&key);
                let mut new = old.as_ref().and_then(Change::look);
                let new = new.get_or_insert_with(Change::empty).clone();
                let since = old.as_ref().map_or(since, |old| old.since);
                self.changes.insert(key, Change { since, ..new });
                if let Some(old) = old {
                    let bytes = CHANGE_ESTIMATE + old.bytes();
                    self.changes_charge.give_back(&mut self.budget, bytes);
                }
            }
            let moved = self.moved.entry(sheet).or_insert_with(Moved::new);
            let row = moved.old_range(row);
            moved.blanked.extend(row);
        }
        for ((row, column), name) in planned.headers {
            let key = (sheet, row, column);
            // With the look of the header on its left.
            let old = self.changes.remove(&key);
            let look = old.as_ref().and_then(Change::look);
            let moves = self.renames.moves.len();
            let new = Change {
                value: Written::Text(Text::Plain(name)),
                renames: self.renames.len(),
                moves,
                since: moves,
                ..look.unwrap_or_else(Change::empty)
            };
            self.changes.insert(key, new);
            if let Some(old) = old {
                let bytes = CHANGE_ESTIMATE + old.bytes();
                self.changes_charge.give_back(&mut self.budget, bytes);
            }
        }
        Ok(())
    }

    /// What the tables of the Sheet `sheet`, read at its first change, make of
    /// `change`, which they follow.
    ///
    /// # Errors
    ///
    /// Those of [`edit_tables::plan`], whose change they follow too, and of
    /// [`tables::read`].
    fn plan_tables(&mut self, sheet: usize, change: Move) -> Result<Planned> {
        if !self.tables.contains_key(&sheet) {
            let mut found = Vec::new();
            if !self.new_sheets.contains_key(&sheet) {
                let name = self.sheet_part(sheet)?;
                // Held until the Editor closes.
                let (held, budget) = (&mut self.changes_charge, &mut self.budget);
                tables::read(&mut self.zip, &name, sheet, &mut found, held, budget)?;
                held.add(budget, MovingTable::estimate(&found))?;
            }
            let found = found.into_iter().map(MovingTable::from).collect();
            self.tables.insert(sheet, found);
        }
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        let tables = self.tables.entry(sheet).or_default();
        // The new columns, and their Cells in the header.
        let new = tables.iter().map(|table| table.takes(change));
        let bytes = new
            .sum::<usize>()
            .saturating_mul(COLUMN_ESTIMATE + CHANGE_ESTIMATE + NAME_ESTIMATE);
        self.changes_charge.add(&mut self.budget, bytes)?;
        let mut planned = edit_tables::plan(tables, change, title);
        let change = planned.as_ref().map_or(Some(change), |plan| plan.change);
        if let Some(change) = change {
            for table in tables {
                let headers = table.follow(change);
                if let Ok(planned) = &mut planned {
                    planned.headers.extend(headers);
                }
            }
        }
        planned
    }

    /// Makes `change` in the Sheet `sheet`, which cannot take it if it is
    /// `refused`.
    fn move_lines(&mut self, sheet: usize, change: Move, mut refused: Option<Error>) -> Result<()> {
        let (line, inserts) = (change.line, change.inserts);
        // Counted before anything changes, and held until the Editor closes.
        let (pushed, values, styles) = self.pushed_off(sheet, change);
        let (divided, covered) = self.divided_arrays(sheet, change);
        refused = refused.or(pushed).or(divided);
        let blanks = values.len() + styles.len() + covered.len();
        let mut bytes = MOVE_ESTIMATE + blanks * BLANK_ESTIMATE;
        if let Some((given, _)) = self.merges.get(&sheet).filter(|_| !inserts) {
            // Each may lose its first Cell.
            bytes += given.len() * 2 * size_of::<Head>();
        }
        if !inserts {
            let changes = self.changes.range((sheet, 0, 0)..(sheet + 1, 0, 0));
            let gone = changes.filter(|(at, _)| change.cell((at.1, at.2)).is_none());
            let past = self.past.entry(sheet).or_default();
            past.reserve(gone.count(), &mut self.budget)?;
        }
        if inserts {
            let looks = self.changes.range((sheet, 0, 0)..(sheet + 1, 0, 0));
            let looks = looks.filter(|&(&(_, row, column), content)| {
                let at = if line == Line::Row { row } else { column };
                at + 1 == change.at && content.look().is_some()
            });
            let count = usize::try_from(change.count).unwrap_or(usize::MAX);
            let looks = looks.count().saturating_mul(count);
            bytes = bytes.saturating_add(looks.saturating_mul(CHANGE_ESTIMATE));
        }
        if line == Line::Column {
            let widths = self.widths.get(&sheet);
            let widths = widths.map_or(0, |widths| widths.inserted(change).count());
            let rows = self.added.get(&sheet).map_or(0, NewRows::move_estimate);
            bytes = bytes.saturating_add(widths * WIDTH_ESTIMATE + rows);
        }
        self.changes_charge.add(&mut self.budget, bytes)?;

        let known = self.renames.moves.len();
        let number = self.numbers.get(sheet).copied().unwrap_or(usize::MAX);
        let mut heads = Vec::new();
        if let Some((given, _)) = self.merges.get_mut(&sheet) {
            let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
            let loses = |range: CellRange| {
                let first = (range.first_row(), u32::from(range.first_column()));
                if let Some(change) = self.changes.get(&(sheet, first.0, first.1)) {
                    return change.has_value();
                }
                // Only the file knows, in `save`.
                let old = self.renames.moves.old_cell(first, (known, number));
                heads.extend(old.map(|old| (old, range)));
                false
            };
            refused = refused.or(MergeChange::move_all(given, change, title, loses));
        }
        self.renames.moves.push(number, change);
        if line == Line::Column {
            if let Some(rows) = self.added.get_mut(&sheet) {
                rows.move_columns(change);
            }
            if let Some(widths) = self.widths.get_mut(&sheet) {
                widths.move_columns(change);
            }
        }
        let moved = self.moved.entry(sheet).or_insert_with(Moved::new);
        moved.apply(change, values, styles);
        moved.covered.extend(covered);
        moved.heads.extend(heads);
        moved.refused = moved.refused.take().or(refused);
        self.style_edits.retain_mut(|edit| {
            if edit.sheet != sheet {
                return true;
            }
            // The new ones take the Style before them, also one given here.
            let range = change.range(edit.range, true);
            edit.range = range.unwrap_or(edit.range);
            range.is_some()
        });
        self.move_changes(sheet, change, known);
        Ok(())
    }

    /// The error of the first array Formula given for the Sheet `sheet` that
    /// `change` cannot move, and the Cells of the file under those that it
    /// deletes, which stay empty.
    fn divided_arrays(&self, sheet: usize, change: Move) -> (Option<Error>, Vec<CellRange>) {
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        let same = Moved::new();
        let moved = self.moved.get(&sheet).unwrap_or(&same);
        let (mut refused, mut covered) = (None, Vec::new());
        let changes = self.changes.range((sheet, 0, 0)..(sheet + 1, 0, 0));
        for (&(_, row, column), content) in changes {
            let Some((kind, range)) = content.array else {
                continue;
            };
            let block = match kind {
                ArrayKind::Dynamic => Block::Dynamic,
                ArrayKind::Classic => Block::Classic,
            };
            if change.falls(change.lines(range).1) {
                let at = rewrite::first_cell(range, title);
                refused.get_or_insert_with(|| change.full().with_location(at));
            } else if block.is_divided(range, change) {
                refused.get_or_insert_with(|| block.divided(range, title));
            } else if change.cell((row, column)).is_none() && change.range(range, false).is_some() {
                covered.extend(moved.old_range(range));
            }
        }
        (refused, covered)
    }

    /// What `change` pushes off the end of the grid among all that was given
    /// for the Sheet `sheet`: the error of the first Cell with something, then
    /// the Cells of the file emptied before, and those that lost their Style.
    fn pushed_off(
        &self,
        sheet: usize,
        change: Move,
    ) -> (Option<Error>, Vec<CellRange>, Vec<CellRange>) {
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        let full = |range| {
            change
                .full()
                .with_location(rewrite::first_cell(range, title))
        };
        let same = Moved::new();
        let moved = self.moved.get(&sheet).unwrap_or(&same);
        let (mut refused, mut values, mut styles) = (None, Vec::new(), Vec::new());
        let changes = self.changes.range((sheet, 0, 0)..(sheet + 1, 0, 0));
        let changes = changes.filter_map(|(&(_, row, column), change)| {
            let column = u16::try_from(column).ok()?;
            Some((CellRange::new(row, column, row, column)?, change.creates()))
        });
        for (cell, creates) in changes.filter(|(cell, _)| change.cuts(*cell)) {
            if creates {
                refused.get_or_insert_with(|| full(cell));
            } else {
                values.extend(moved.falling(change, cell));
            }
        }
        let edits = self.style_edits.iter().filter(|edit| edit.sheet == sheet);
        for edit in edits.filter(|edit| change.cuts(edit.range)) {
            if edit.style.is_some() {
                refused.get_or_insert_with(|| full(edit.range));
            } else {
                styles.extend(moved.falling(change, edit.range));
            }
        }
        (refused, values, styles)
    }

    /// Moves the changed Cells of the Sheet `sheet`, as `change` says, after
    /// `known` others; the new ones after a date take its Number Format. The
    /// Styles are apart.
    // shortcut: all of the Sheet at each call; keep them in the places of the
    // file if thousands of calls among many changed Cells show up.
    fn move_changes(&mut self, sheet: usize, change: Move, known: usize) {
        let mut cells = self.changes.split_off(&(sheet, 0, 0));
        let mut others = cells.split_off(&(sheet + 1, 0, 0));
        for ((_, row, column), mut content) in cells {
            content.array = content.array.map(|(kind, range)| {
                let range = change.range(range, false).unwrap_or(range);
                (kind, range)
            });
            let (at, other) = match change.line {
                Line::Row => (row, column),
                Line::Column => (column, row),
            };
            let key = |at| match change.line {
                Line::Row => (sheet, at, other),
                Line::Column => (sheet, other, at),
            };
            if change.inserts && at + 1 == change.at {
                let new = change.at..change.at + change.count;
                let new = new.filter_map(|at| Some((key(at), content.look()?)));
                self.changes.extend(new);
            }
            if let Some(at) = change.place(at) {
                self.changes.insert(key(at), content);
            } else {
                let bytes = CHANGE_ESTIMATE + content.bytes();
                self.changes_charge.give_back(&mut self.budget, bytes);
                if !change.inserts {
                    let past = self.past.entry(sheet).or_default();
                    past.delete((known, row, column), content.since, content.has_value());
                }
            }
        }
        self.changes.append(&mut others);
    }

    /// Writes anew the parts of the Sheets whose rows or columns moved: from
    /// now on `zip` gives them so, and all the other changes, which have the
    /// new places, find their Cells. Gives the Strings of the Cells that went,
    /// and adds to `removal`, whose parts do not count, their links and the new
    /// places of the pivot tables.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Cell pushed off the end of the grid,
    /// and for a Workbook with something else that has to move.
    fn move_in_parts(&mut self, removal: &mut Removal) -> Result<Strings> {
        let mut strings = Strings::default();
        if self.moved.is_empty() {
            return Ok(strings);
        }
        if let Some(error) = self.moved.values_mut().find_map(|m| m.refused.take()) {
            return Err(error);
        }
        let part = self.styles.as_deref();
        let theme = ThemeColors::default();
        let styles = read_stylesheet(&mut self.zip, part, &theme, &mut self.budget)?;
        let digit = DigitWidth::of_font(&styles.run_fonts.normal);
        self.move_tables(removal)?;
        let drawings = self.read_drawings(removal, digit)?;
        self.check_moves(removal)?;
        self.move_pivots(removal)?;
        let metadata = self.metadata.as_deref();
        let dynamic = DynamicBlocks::read(metadata, &mut self.zip, &mut self.budget)?;
        let mut out = BufWriter::new(self.temp.file()?);
        let (mut parts, mut start) = (Vec::new(), 0);
        let no_past = Past::default();
        for (&sheet, moved) in &self.moved {
            // A new Sheet has no Cell but those of the changes.
            if self.new_sheets.contains_key(&sheet) || moved.is_same() {
                continue;
            }
            let name = self.sheet_part(sheet)?;
            let entry = self.zip.entry(&name)?;
            let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
            let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
            let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
            let changes = &self.changes;
            let mut blocks = Blocks {
                sheet: title,
                number: self.numbers.get(sheet).copied().unwrap_or(usize::MAX),
                moves: &self.renames.moves,
                past: self.past.get(&sheet).unwrap_or(&no_past),
                changed: &|row, column| Some(changes.get(&(sheet, row, column))?.since),
                heads: moved.heads.clone(),
            };
            let (strings, budget) = (&mut strings, &mut self.budget);
            let to = (moved, &mut blocks, &dynamic);
            let links = edit_moves::sheet(xml, &mut out, &name, to, digit, strings, budget)?;
            if !blocks.heads.is_empty()
                && let Some(entry) = self.zip.entry(&name)?
            {
                let xml = XmlReader::new(BufReader::new(entry), &name);
                check_heads(xml, blocks.heads, (&name, title), budget)?;
            }
            if !links.is_empty() {
                // Held until the Editor closes.
                let bytes = links.iter().map(|id| id.len() + LINK_ESTIMATE);
                self.changes_charge
                    .add(budget, name.len() + bytes.sum::<usize>())?;
                let key = part_key(&relationships_part(&name));
                removal.links.entry(key).or_default().extend(links);
            }
            let end = out.stream_position().map_err(write_failed)?;
            parts.push((name, end - start));
            start = end;
        }
        let file = out
            .into_inner()
            .map_err(|error| write_failed(error.into_error()))?;
        self.zip.replace_all(file, &parts);
        self.move_drawings(drawings, digit)?;
        Ok(strings)
    }

    /// Reads the shapes over the Sheets whose rows or columns moved, while the
    /// parts of the Sheets are those of the file, and adds to `removal` what
    /// goes with those that were over deleted Cells. The sizes of the columns
    /// are in digits of `digit`.
    ///
    /// # Errors
    ///
    /// Those of [`Shapes::read`], with the Sheet and the part.
    fn read_drawings(&mut self, removal: &mut Removal, digit: DigitWidth) -> Result<Vec<Drawing>> {
        let mut drawings = Vec::new();
        for &sheet in self.moved.keys() {
            if self.new_sheets.contains_key(&sheet) {
                continue;
            }
            let name = self.sheet_part(sheet)?;
            let number = self.numbers.get(sheet).copied().unwrap_or(usize::MAX);
            let budget = &mut self.budget;
            let mut part = None;
            each_relationship(&mut self.zip, &name, budget, |kind, target, _| {
                if kind == DRAWING_REL && part.is_none() {
                    part = target.map(str::to_owned);
                }
                Ok(())
            })?;
            let Some(part) = part.filter(|part| self.zip.has(part)) else {
                continue;
            };
            let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
            let at = Location::default().with_sheet(title).with_part(&*part);
            let moves = &self.renames.moves;
            let each_move = || moves.of(number).map(|(_, change)| change);
            let entry = self.zip.entry(&part)?;
            let entry = entry.ok_or_else(|| corrupt(&part, "the part is missing"))?;
            let xml = XmlReader::new(BufReader::new(entry), &part);
            let shapes = Shapes::read(xml, each_move, budget);
            let shapes = shapes.map_err(|error| error.with_location(at.clone()))?;
            let mut package = edit_removed::Package {
                zip: &mut self.zip,
                workbook: &self.workbook,
                kept: &self.parts,
            };
            // Held until the Editor closes.
            let gone = (&*part, shapes.gone_ids());
            removal.take_shown(&mut package, gone, &mut self.changes_charge, budget)?;
            let mut charges = Default::default();
            let old = if shapes.are_sized() {
                Some(sizes_of(&mut self.zip, &name, digit, &mut charges, budget)?)
            } else {
                None
            };
            drawings.push(Drawing {
                sheet: name,
                part,
                at,
                shapes,
                old,
                charges,
            });
        }
        Ok(drawings)
    }

    /// Writes anew the `drawings` whose shapes moved, once the parts of their
    /// Sheets have the new rows and columns.
    ///
    /// # Errors
    ///
    /// Those of [`Shapes::resize`] and [`Shapes::write`], with the Sheet and
    /// the part.
    fn move_drawings(&mut self, drawings: Vec<Drawing>, digit: DigitWidth) -> Result<()> {
        if drawings.is_empty() {
            return Ok(());
        }
        let mut out = BufWriter::new(self.temp.file()?);
        let (mut parts, mut start) = (Vec::new(), 0);
        for mut drawing in drawings {
            let budget = &mut self.budget;
            if let Some(old) = &drawing.old {
                let mut charges = Default::default();
                let new = sizes_of(&mut self.zip, &drawing.sheet, digit, &mut charges, budget)?;
                let resized = drawing.shapes.resize(old, &new);
                resized.map_err(|error| error.with_location(drawing.at.clone()))?;
                for charge in &mut charges {
                    charge.clear(budget);
                }
            }
            if drawing.shapes.change() {
                let part = &drawing.part;
                let entry = self.zip.entry(part)?;
                let entry = entry.ok_or_else(|| corrupt(part, "the part is missing"))?;
                let xml = XmlReader::keeping_raw(BufReader::new(entry), part)?;
                drawing.shapes.write(xml, &mut out, budget)?;
                let end = out.stream_position().map_err(write_failed)?;
                parts.push((drawing.part, end - start));
                start = end;
            }
            for charge in &mut drawing.charges {
                charge.clear(budget);
            }
            drawing.shapes.release(budget);
        }
        let file = out
            .into_inner()
            .map_err(|error| write_failed(error.into_error()))?;
        self.zip.replace_all(file, &parts);
        Ok(())
    }

    /// Writes anew the parts of the tables of every Sheet, as their Formulas
    /// can cite any Cell, and adds them to `removal`, with the relationships of
    /// those that are deleted.
    ///
    /// # Errors
    ///
    /// Those of [`edit_tables::write`], with the part.
    fn move_tables(&mut self, removal: &mut Removal) -> Result<()> {
        let mut out = None::<BufWriter<TempFile>>;
        let (mut parts, mut start) = (Vec::new(), 0);
        for sheet in 0..self.sheets.len() {
            let name = self.parts.get(sheet).and_then(Option::as_ref);
            let Some(name) = name.filter(|name| self.zip.has(name)).cloned() else {
                continue;
            };
            let budget = &mut self.budget;
            let mut held = Charge::default();
            let tables = if let Some(tables) = self.tables.remove(&sheet) {
                tables
            } else {
                let mut found = Vec::new();
                tables::read(&mut self.zip, &name, sheet, &mut found, &mut held, budget)?;
                held.add(budget, MovingTable::estimate(&found))?;
                found.into_iter().map(MovingTable::from).collect()
            };
            let deleted = tables.iter().filter(|table| table.area.is_none());
            let deleted: Vec<_> = deleted.map(|table| part_key(&table.table.part)).collect();
            if !deleted.is_empty() {
                let rels = relationships_part(&name);
                let found = Relationships::read(&mut self.zip, &rels, &name, budget)?;
                let ids = found.ids().filter(|(_, target)| {
                    target.is_some_and(|target| deleted.contains(&part_key(target)))
                });
                let ids: HashSet<_> = ids.map(|(id, _)| id.to_owned()).collect();
                found.release(budget);
                // Held until the Editor closes.
                let bytes = ids.iter().map(|id| 2 * (id.len() + LINK_ESTIMATE));
                self.changes_charge.add(budget, bytes.sum())?;
                if let Some(moved) = self.moved.get_mut(&sheet) {
                    moved.tables.clone_from(&ids);
                }
                let links = removal.links.entry(part_key(&rels)).or_default();
                links.extend(ids);
            }
            let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
            let given = Given {
                renames: &self.renames,
                names: 0,
                moves: 0,
                sheet: self.numbers.get(sheet).copied(),
                holder: Holder::Formula,
            };
            for table in tables.iter().filter(|table| table.area.is_some()) {
                let part = &table.table.part;
                let mut write = |out: &mut dyn Write| {
                    let entry = self.zip.entry(part)?;
                    let entry = entry.ok_or_else(|| corrupt(part, "the part is missing"))?;
                    let xml = XmlReader::keeping_raw(BufReader::new(entry), part)?;
                    let at = Location::default().with_sheet(title).with_part(&**part);
                    let written = edit_tables::write(xml, table, &given, out, budget);
                    written.map_err(|error| error.with_location(at))
                };
                // Most stay as they are.
                if write(&mut io::sink())? {
                    let out = match &mut out {
                        Some(out) => out,
                        none => none.insert(BufWriter::new(self.temp.file()?)),
                    };
                    write(out)?;
                    let end = out.stream_position().map_err(write_failed)?;
                    parts.push((part.clone(), end - start));
                    start = end;
                }
                self.changes_charge
                    .add(budget, part.len() + LINK_ESTIMATE)?;
                removal.tables.insert(part_key(part));
            }
            held.clear(budget);
        }
        if let Some(out) = out {
            let file = out
                .into_inner()
                .map_err(|error| write_failed(error.into_error()))?;
            self.zip.replace_all(file, &parts);
        }
        Ok(())
    }

    /// Adds to `removal` the new places of the pivot tables of the Sheets whose
    /// rows or columns moved.
    ///
    /// # Errors
    ///
    /// Those of [`Pivot::follow`] and [`pivot::pivot_parts`].
    fn move_pivots(&mut self, removal: &mut Removal) -> Result<()> {
        for &sheet in self.moved.keys() {
            if self.new_sheets.contains_key(&sheet) {
                continue;
            }
            let name = self.sheet_part(sheet)?;
            let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
            let number = self.numbers.get(sheet).copied().unwrap_or(usize::MAX);
            let mut charge = Charge::default();
            let budget = &mut self.budget;
            for (part, pivot) in pivot::pivot_parts(&mut self.zip, &name, &mut charge, budget)? {
                let mut changes = self.renames.moves.of(number);
                let new = changes.try_fold(pivot, |pivot, (_, change)| pivot.follow(change, title));
                let new = new?.body;
                if new != pivot.body {
                    let new = sqref(&[new]);
                    // Held until the Editor closes.
                    self.changes_charge
                        .add(budget, part.len() + new.len() + PIVOT_ESTIMATE)?;
                    removal.pivots.insert(part_key(&part), new);
                }
            }
            charge.clear(budget);
        }
        Ok(())
    }

    /// Refuses a Workbook with something that cites the place of a Cell and
    /// that cellstream does not move yet, but in the parts of `removal`.
    fn check_moves(&mut self, removal: &Removal) -> Result<()> {
        let moved = self.moved.keys();
        let moved = moved.filter_map(|&sheet| self.parts.get(sheet)?.as_deref());
        let moved: Vec<_> = moved.map(|p| part_key(&relationships_part(p))).collect();
        for index in 0..self.zip.names().count() {
            let name = self.zip.name(index).unwrap_or_default().to_owned();
            let key = part_key(&name);
            let sheet = |part: &Option<String>| part.as_ref().is_some_and(|p| part_key(p) == key);
            let sheet = self.parts.iter().position(sheet);
            if !(is_xml(&name) || sheet.is_some() || key == part_key(&self.workbook))
                || removal.has(&key)
                || removal.tables.contains(&key)
            {
                continue;
            }
            let mut xml = XmlReader::new(self.part_xml(&name)?, &name);
            let of_moved = moved.contains(&key);
            let found = edit_names::first_citation(&mut xml, of_moved, &mut self.budget);
            xml.release(&mut self.budget);
            let found = match found {
                Err(error) if error.kind() == ErrorKind::Corrupt && is_vml(&name) => {
                    let mut bytes = self.part_xml(&name)?;
                    let controls = edit_names::has_controls(&mut bytes);
                    let controls = controls.map_err(|error| entry_error(&name, &error))?;
                    controls.then(|| "control".to_owned())
                }
                found => found?,
            };
            let Some(what) = found else {
                continue;
            };
            let title = sheet.and_then(|sheet| self.sheets.get(sheet));
            let error = edit_moves::not_yet(&what);
            return Err(match title.map(SheetInfo::name) {
                Some(title) => {
                    error.with_location(Location::default().with_sheet(title).with_part(&*name))
                }
                None => error.at_part(name),
            });
        }
        Ok(())
    }

    fn change_merges(&mut self, change: MergeChange) -> Result<()> {
        let (sheet, at) = self.current_sheet()?;
        let (given, held) = self.merges.entry(sheet).or_default();
        held.push(given, change, &mut self.budget)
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
    /// [`ErrorKind::MemoryBudgetExceeded`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{DocumentProperties, EditOptions, SaveOptions, WriteOptions};
    ///
    /// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
    /// writer.start_sheet("Data", &[])?;
    /// let file = Cursor::new(writer.finish()?);
    ///
    /// let mut editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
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
        CORE.check(&properties)?;
        APP.check(&properties)?;
        self.properties.set(properties, &[], &mut self.budget)
    }

    /// Takes away every Document Property of the Workbook, dates and custom
    /// ones included, also those given before;
    /// [`set_properties`](Self::set_properties) can then give new ones. What
    /// else their parts hold, such as the name of the application, stays.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Editor.
    pub fn clear_properties(&mut self) -> Result<()> {
        self.poisoned.check()?;
        self.properties.clear(&mut self.budget);
        Ok(())
    }

    /// The list of the Sheets in the Extended File Properties part, which the
    /// save writes anew if the file has it and the Sheets change, as in
    /// `renames`.
    fn titles(&mut self, renames: &Renames) -> Result<Option<Titles>> {
        let [_, (name, _), _] = &self.property_parts;
        let same = renames.is_empty() && renames.gone_names.is_empty();
        if self.new_sheets.is_empty() && same || !self.zip.has(name) {
            return Ok(None);
        }
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
        let xml = XmlReader::keeping_raw(BufReader::new(entry), name)?;
        let worksheet = |kind| kind == SheetKind::Worksheet;
        let (mut old, mut new) = (HashMap::new(), Vec::new());
        for (at, sheet) in self.sheets.iter().enumerate() {
            if self.new_sheets.contains_key(&at) {
                new.push(sheet.name());
            } else {
                old.insert(sheet.name(), worksheet(sheet.kind()));
            }
        }
        let gone = self.gone.of_file.iter();
        let gone = gone.filter(|(_, sheet)| worksheet(sheet.kind));
        let sheets = TitledSheets {
            old,
            gone: gone.map(|(number, _)| *number).collect(),
            new,
            renames,
        };
        edit_titles::with_sheets(xml, &sheets, &mut self.changes_charge, &mut self.budget)
    }

    /// The parts of the Document Properties that the save writes anew, that of
    /// the `titles` too if they change.
    fn property_writes(&self, titles: Option<&Titles>) -> Vec<PropertyWrite> {
        PropertyPart::ALL
            .into_iter()
            .zip(&self.property_parts)
            .filter_map(|(part, (name, id))| {
                let new = !self.zip.has(name);
                let adds = self.properties.adds(part);
                let written = if new {
                    adds
                } else {
                    self.properties.changes(part) || part == PropertyPart::App && titles.is_some()
                };
                written.then(|| PropertyWrite {
                    part,
                    name: name.clone(),
                    new,
                    id: id.clone().filter(|_| adds),
                })
            })
            .collect()
    }

    /// Writes to `copy` the part of the Document Properties `write`, with
    /// `titles` in the one that has them.
    fn write_properties<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        write: &PropertyWrite,
        titles: Option<&Titles>,
    ) -> Result<()> {
        let &PropertyWrite {
            part,
            ref name,
            new,
            ..
        } = write;
        let mut charge = Charge::default();
        let mut ids = HashMap::new();
        if part == PropertyPart::Custom && !new {
            let entry = self.zip.entry(name)?;
            let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
            let xml = XmlReader::new(BufReader::new(entry), name);
            ids = custom_ids(xml, name, &mut charge, &mut self.budget)?;
        }
        let file = (self.strict, &ids, titles);
        if new {
            let empty = part.empty(self.strict);
            let xml = XmlReader::keeping_raw(empty.as_bytes(), name)?;
            self.properties
                .write(part, xml, copy, name, file, &mut self.budget)?;
        } else {
            let entry = self.zip.entry(name)?;
            let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
            let xml = XmlReader::keeping_raw(BufReader::new(entry), name)?;
            self.properties
                .write(part, xml, copy, name, file, &mut self.budget)?;
        }
        charge.clear(&mut self.budget);
        Ok(())
    }

    /// Checks that `range` is in the grid of the current Sheet.
    fn check_range(&self, range: CellRange) -> Result<()> {
        let (_, at) = self.current_sheet()?;
        if range.last_row() > MAX_ROW || range.last_column() > MAX_COLUMN {
            let why = "range beyond the 1,048,576 rows or the 16,384 columns of xlsx";
            return Err(Error::new(ErrorKind::LimitExceeded, why).with_location(at));
        }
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
        cell.check_array(row, column, GRID)?;
        let formula = cell.formula.map(|text| self.formula(text)).transpose()?;
        let (formula, parameters) = match formula {
            Some((text, parameters)) => (Some(text), parameters),
            None => (None, false),
        };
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
                    Value::String("") | Value::Empty => Written::Empty,
                    Value::String(text) => {
                        check_string_units(text, "xlsx")?;
                        Written::Text(Text::Plain((*text).to_owned()))
                    }
                    // A Rich Text without text is an empty Cell (spec §5.1).
                    Value::RichText(rich) if rich.text().is_empty() => Written::Empty,
                    Value::RichText(rich) => {
                        check_string_units(rich.text(), "xlsx")?;
                        // The Fonts of the runs are checked at once.
                        rich_si(rich, &Font::default(), &Styles::new())?;
                        Written::Text(Text::Rich((*rich).clone()))
                    }
                    Value::Date(_) | Value::DateTime(_) | Value::Duration(_) => {
                        unreachable!("a date is prepared above")
                    }
                }
            };
        // Spec §9.1: a Cached Result is in the Cell, never in the Shared
        // Strings Table, and an empty String stays one (§5.2).
        let value = match value {
            _ if formula.is_none() => value,
            _ if cell.value.text() == Some("") => Written::Str(String::new()),
            Written::Text(Text::Plain(text)) => Written::Str(text),
            Written::Text(Text::Rich(rich)) => Written::Str(rich.text().to_owned()),
            value => value,
        };
        Ok(Change {
            style: None,
            formula,
            renames: self.renames.len(),
            moves: self.renames.moves.len(),
            since: self.renames.moves.len(),
            parameters,
            array: cell.array_at(row, column),
            value,
            date_format,
        })
    }

    /// The text of `<f>` of `text`, whose Sheets the Workbook must have, and
    /// whether it has a `LET` or a `LAMBDA`.
    fn formula(&self, text: &str) -> Result<(String, bool)> {
        let formula = crate::formula::xlsx_text(text)?;
        let has = |name: &str| {
            self.sheets
                .iter()
                .any(|sheet| same_caseless(sheet.name(), name))
        };
        match formula.sheets.iter().find(|cited| !has(&cited.name)) {
            Some(missing) => Err(missing.missing()),
            None => Ok((formula.text, formula.has_parameters)),
        }
    }

    /// Writes to `copy` the entries of the package in order, those that the
    /// changes touch written anew; the Styles come last, as the Sheets say
    /// which cell formats they add.
    #[expect(clippy::too_many_lines, reason = "one branch per kind of part")]
    fn write_entries<W: Write>(&mut self, copy: &mut ZipArchive<W>) -> Result<()> {
        let mut removal = Removal::default();
        let follows = !self.renames.is_empty() || !self.moved.is_empty();
        if follows {
            let deleted = self.tables.values().flatten();
            let deleted = deleted.filter(|table| table.area.is_none());
            let deleted: Vec<_> = deleted.map(|table| &*table.table.part).collect();
            let names = self.sheets.iter().map(|sheet| sheet.name().to_owned());
            self.renames.sheets = self.numbers.iter().copied().zip(names).collect();
            let mut package = edit_removed::Package {
                zip: &mut self.zip,
                workbook: &self.workbook,
                kept: &self.parts,
            };
            // Held until the Editor closes.
            let (charge, budget) = (&mut self.changes_charge, &mut self.budget);
            let gone = (&self.gone, &*deleted);
            removal = Removal::read(&mut package, gone, &mut self.renames, charge, budget)?;
            for (&sheet, tables) in &self.tables {
                let number = self.numbers.get(sheet).copied().unwrap_or(usize::MAX);
                for table in tables.iter().filter(|table| table.area.is_some()) {
                    let of = (&*table.table.name, number);
                    for column in table.gone_columns() {
                        charge.add(budget, GoneNames::estimate(&column.name))?;
                        self.renames.gone_names.push_column(of, &column.name);
                        removal.columns.insert((table.table.id, column.id));
                    }
                }
            }
        }
        let dropped = self.move_in_parts(&mut removal)?;
        if follows {
            self.rename_in_parts(&removal)?;
            self.rename_in_changes()?;
        }
        let Plan {
            mut writing,
            styles,
            table_key,
            new_table,
            new_styles,
            metadata,
            mut changed,
            unchanged,
        } = self.plan()?;
        writing.deselect |= removal.active;
        writing.strings.drop_those_of(dropped);
        self.drop_strings(&mut writing)?;
        // Spec §9.6: a chain with a Cell that has no Formula any more makes
        // Excel refuse the file.
        let gone = self.chain.clone().filter(|_| writing.recalculate);
        let gone_key = gone.as_deref().map(part_key);
        let workbook_key = part_key(&self.workbook);
        let rels_key = part_key(&relationships_part(&self.workbook));
        let free_ids = self.free_ids.clone();
        let unrelated = [&self.strings, &self.styles, &self.metadata].map(Option::is_none);
        let (new_metadata, metadata): (Option<_>, Option<_>) = match metadata {
            Some(part) if part.new => (Some(part), None),
            part => (None, part.map(|part| (part_key(&part.name), part))),
        };
        let new_block = new_metadata.as_ref().map(|part| part.name.clone());
        let names = [&new_table, &new_styles, &new_block];
        let mut new_parts = new_workbook_parts(names, unrelated, &free_ids, self.strict);
        let sheets = self.new_sheet_links()?;
        let kind = if self.strict {
            STRICT_WORKSHEET_REL
        } else {
            WORKSHEET_REL
        };
        new_parts.extend(sheets.iter().map(|link| NewPart {
            name: &link.part,
            content_type: WORKSHEET_TYPE,
            relationship: Some((&link.id, kind)),
        }));
        let linked = new_parts.iter().any(|part| part.relationship.is_some());
        let titles = self.titles(&writing.renames)?;
        let titles = titles.as_ref();
        let properties = self.property_writes(titles);
        let documents = new_documents(&properties, self.strict);
        let related = documents.iter().any(|part| part.relationship.is_some());
        let workbook_parts = new_parts.len();
        new_parts.extend(documents);
        // Written after the Sheets, which say what they take and whether there
        // is a Formula.
        let (mut styles_entry, mut table_entry, mut workbook_entry) = (None, None, None);
        // The tables that may grow, also written after them.
        let growing: Vec<_> = writing
            .tables
            .iter()
            .enumerate()
            .filter(|(_, table)| table.growth.is_some())
            .map(|(at, table)| (part_key(&table.part), at))
            .collect();
        let mut grown_entries = Vec::new();
        for index in 0..self.zip.names().count() {
            let name = self.zip.name(index).unwrap_or_default().to_owned();
            let key = part_key(&name);
            let other = unchanged.iter().find(|(part, _)| *part == key);
            let property = properties
                .iter()
                .find(|write| !write.new && part_key(&write.name) == key);
            if gone_key.as_ref() == Some(&key) || removal.has(&key) {
            } else if let Some(write) = property {
                self.write_properties(copy, write, titles)?;
            } else if related && key == part_key(PACKAGE_RELATIONSHIPS) {
                let (_, documents) = new_parts.split_at(workbook_parts);
                self.edit_relationships(copy, &name, documents, None)?;
            } else if let Some(&(_, at)) = growing.iter().find(|(part, _)| *part == key) {
                grown_entries.push((index, name, at));
            } else if styles.as_ref() == Some(&key) {
                styles_entry = Some((index, name));
            } else if table_key.as_ref() == Some(&key) {
                table_entry = Some((index, name));
            } else if writing.recalculate && key == workbook_key {
                workbook_entry = Some((index, name));
            } else if let Some((_, part)) = metadata.as_ref().filter(|(part, _)| *part == key) {
                self.write_metadata(copy, &name, part)?;
            } else if let Some(&(_, sheet)) = changed.iter().find(|(part, _)| *part == key) {
                self.rewrite_sheet(copy, &name, sheet, &mut writing)?;
            } else if let Some(&(_, sheet)) = other
                && self.has_any(&name, true, writing.deselect)?
            {
                self.rewrite_sheet(copy, &name, sheet, &mut writing)?;
                // Read whole already.
                changed.push((key, sheet));
            } else if writing.deselect
                && other.is_none()
                && self.is_sheet(&key)
                && self.has_any(&name, false, true)?
            {
                let entry = self.zip.entry(&name)?;
                let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
                let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
                rewrite::deselect(xml, copy, &name, &mut self.budget)?;
            } else if (!new_parts.is_empty() || gone.is_some() || removal.has_parts())
                && key == part_key(CONTENT_TYPES)
            {
                self.edit_content_types(copy, &name, &new_parts, (gone.as_deref(), &removal))?;
            } else if (linked || gone.is_some() || !removal.relationships.is_empty())
                && key == rels_key
            {
                let (workbook, _) = new_parts.split_at(workbook_parts);
                let gone = (gone.is_some(), &removal);
                self.edit_relationships(copy, &name, workbook, Some(gone))?;
            } else {
                self.copy_entry(copy, index)?;
            }
        }
        for link in &sheets {
            self.rewrite_sheet(copy, &link.part, link.sheet, &mut writing)?;
        }
        if let Some(entry) = workbook_entry {
            self.write_workbook(copy, entry, &writing, (&sheets, &removal))?;
        }
        self.write_tables(copy, grown_entries, &writing.tables)?;
        for write in properties.iter().filter(|write| write.new) {
            self.write_properties(copy, write, titles)?;
        }
        if let Some(part) = &new_metadata {
            self.write_metadata(copy, &part.name, part)?;
        }
        if writing.strings.needs_scan() || writing.formats.any() {
            self.scan_sheets(&changed, &mut writing)?;
        }
        writing.formats.check()?;
        let table = (table_entry, new_table.as_deref());
        let styles = (styles_entry, new_styles.as_deref());
        self.write_shared(copy, &mut writing, table, styles)
    }

    /// Writes to `copy` the entry at `index` as it is: as the archive stores
    /// it, unless the new names of the Sheets changed it.
    fn copy_entry<W: Write>(&mut self, copy: &mut ZipArchive<W>, index: usize) -> Result<()> {
        let name = self.zip.name(index).unwrap_or_default().to_owned();
        if !self.zip.is_replaced(&name) {
            return copy.add_raw_entry(self.zip.raw_entry(index)?, &mut self.budget);
        }
        let mut entry = self.part_xml(&name)?;
        copy.start_entry(&name)?;
        loop {
            let chunk = entry
                .fill_buf()
                .map_err(|error| entry_error(&name, &error))?;
            if chunk.is_empty() {
                return Ok(());
            }
            copy.write(chunk)?;
            let read = chunk.len();
            entry.consume(read);
        }
    }

    /// The bytes of the part `name` of the file.
    fn part_xml(&mut self, name: &str) -> Result<BufReader<impl Read + use<R>>> {
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
        Ok(BufReader::new(entry))
    }

    /// Marks the texts of the removed Sheets, which go from the table with
    /// them if no other one uses them (spec §9.6).
    fn drop_strings(&mut self, writing: &mut Writing) -> Result<()> {
        for sheet in self.gone.of_file.values() {
            let Some(part) = sheet.part.as_deref() else {
                continue;
            };
            // Another Sheet may be in the same part, and then it is read too.
            if let Some(entry) = self.zip.entry(part)? {
                let xml = XmlReader::new(BufReader::new(entry), part);
                let strings = &mut writing.strings;
                edit_strings::mark_used(xml, "", strings, None, &mut self.budget)?;
            }
        }
        Ok(())
    }

    /// Gives the renamed Sheets their new names, and the Cells that moved their
    /// new places, in every part that cites them, but those of `removal`, and
    /// refuses what cites a removed Sheet or deleted Cells: from now on `zip`
    /// gives those parts so.
    fn rename_in_parts(&mut self, removal: &Removal) -> Result<()> {
        let mut out = None::<BufWriter<TempFile>>;
        let (mut parts, mut start) = (Vec::new(), 0);
        for index in 0..self.zip.names().count() {
            let name = self.zip.name(index).unwrap_or_default().to_owned();
            let key = part_key(&name);
            let sheet = |part: &Option<String>| part.as_ref().is_some_and(|p| part_key(p) == key);
            let sheet = self.parts.iter().position(sheet);
            let known = is_xml(&name) || sheet.is_some() || key == part_key(&self.workbook);
            if !known || removal.has(&key) || removal.tables.contains(&key) {
                continue;
            }
            // Most parts cite no renamed Sheet: they are only read.
            if !self.rename_in_part(&name, sheet, removal, None)? {
                continue;
            }
            let out = match &mut out {
                Some(out) => out,
                none => none.insert(BufWriter::new(self.temp.file()?)),
            };
            self.rename_in_part(&name, sheet, removal, Some(out))?;
            let end = out.stream_position().map_err(write_failed)?;
            parts.push((name, end - start));
            start = end;
        }
        if let Some(out) = out {
            let file = out
                .into_inner()
                .map_err(|error| write_failed(error.into_error()))?;
            self.zip.replace_all(file, &parts);
        }
        Ok(())
    }

    /// [`edit_names::rename`] for the part `name`, which is of the Sheet
    /// `sheet` if it is of one.
    fn rename_in_part(
        &mut self,
        name: &str,
        sheet: Option<usize>,
        removal: &Removal,
        out: Option<&mut dyn Write>,
    ) -> Result<bool> {
        let xml = XmlReader::keeping_raw(self.part_xml(name)?, name)?;
        let changes = &self.changes;
        // Asked for each Formula of the part.
        let of_sheet = sheet.map(|sheet| changes.range((sheet, 0, 0)..(sheet + 1, 0, 0)));
        let arrays = of_sheet.into_iter().flatten();
        let arrays: Vec<_> = arrays.filter_map(|(_, change)| change.array).collect();
        let is_changed = |row, column| {
            let Some(sheet) = sheet else {
                return false;
            };
            // Itself, or with a new array over it.
            changes.contains_key(&(sheet, row, column))
                || arrays.iter().any(|(_, range)| {
                    (range.first_row()..=range.last_row()).contains(&row)
                        && (range.first_column().into()..=range.last_column().into())
                            .contains(&column)
                })
        };
        let title =
            |sheet: usize| Some((self.sheets.get(sheet)?.name(), *self.numbers.get(sheet)?));
        let source = edit_names::Source {
            name,
            sheet: sheet.and_then(title),
            renames: &self.renames,
            gone: removal,
            changed: &is_changed,
            old: &|row, column| {
                let moved = sheet.and_then(|sheet| self.moved.get(&sheet));
                moved.map_or((row, column), |moved| moved.old_cell(row, column))
            },
        };
        match edit_names::rename(xml, &source, out, &mut self.budget) {
            // Excel reads the HTML of old notes, such as a `<br>` alone, where
            // only a control cites a Sheet.
            Err(error) if error.kind() == ErrorKind::Corrupt && is_vml(name) => {
                let mut bytes = self.part_xml(name)?;
                if edit_names::has_controls(&mut bytes)
                    .map_err(|error| entry_error(name, &error))?
                {
                    let why = "the controls of a Sheet, which may cite a renamed or removed one, \
                               cannot be read";
                    return Err(Error::new(ErrorKind::EditRefused, why).at_part(name));
                }
                Ok(false)
            }
            renamed => renamed,
        }
    }

    /// Makes the Formulas of the changed Cells cite the renamed Sheets by
    /// their new names, and the Cells where they moved after.
    fn rename_in_changes(&mut self) -> Result<()> {
        for (&(sheet, row, column), change) in &mut self.changes {
            let before = change.bytes();
            let grown = change.rename(&self.renames, sheet).and_then(|()| {
                let grown = change.bytes().saturating_sub(before);
                self.changes_charge.add(&mut self.budget, grown)
            });
            grown.map_err(|error| {
                let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
                error.with_location(rewrite::location(title, row, column))
            })?;
        }
        Ok(())
    }

    /// Writes to `copy` the Metadata part `part`, the entry `name`, with the
    /// block of the new dynamic arrays.
    fn write_metadata<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        name: &str,
        part: &BlockPart,
    ) -> Result<()> {
        if part.new {
            let namespace = if self.strict { STRICT_MAIN_NS } else { MAIN_NS };
            let empty = format!("{DECLARATION}<metadata xmlns=\"{namespace}\"/>");
            let xml = XmlReader::keeping_raw(empty.as_bytes(), name)?;
            return edit_metadata::add_dynamic(xml, copy, name, false, &mut self.budget);
        }
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
        let xml = XmlReader::keeping_raw(BufReader::new(entry), name)?;
        edit_metadata::add_dynamic(xml, copy, name, part.has_type, &mut self.budget)
    }

    /// The `cm` of the new dynamic arrays, if there are `any`, and the
    /// Metadata part if it has to take their block.
    fn dynamic_block(&mut self, any: bool) -> Result<(u32, Option<BlockPart>)> {
        if !any {
            return Ok((0, None));
        }
        if let Some(name) = self.metadata.clone().filter(|part| self.zip.has(part)) {
            let (cm, found) = dynamic_cm(&name, &mut self.zip, &mut self.budget)?;
            if found {
                return Ok((cm, None));
            }
            let has_type = edit_metadata::has_type(&name, &mut self.zip, &mut self.budget)?;
            let part = BlockPart {
                name,
                new: false,
                has_type,
            };
            return Ok((cm, Some(part)));
        }
        let name = self.metadata.clone();
        let part = BlockPart {
            name: name.unwrap_or_else(|| self.new_part("metadata")),
            new: true,
            has_type: false,
        };
        Ok((1, Some(part)))
    }

    /// Writes to `copy` the Shared Strings Table and the Styles, each the
    /// entry of the file or the new part of that name, with what the Sheets
    /// have added.
    fn write_shared<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        writing: &mut Writing,
        (table_entry, new_table): (Option<(usize, String)>, Option<&str>),
        (styles_entry, new_styles): (Option<(usize, String)>, Option<&str>),
    ) -> Result<()> {
        if let Some((index, name)) = table_entry {
            if writing.strings.changes_table() {
                let entry = self.zip.entry(&name)?;
                let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
                let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
                writing.strings.write(xml, copy, &name, &mut self.budget)?;
            } else {
                self.copy_entry(copy, index)?;
            }
        }
        if let Some(name) = new_table {
            let namespace = if self.strict { STRICT_MAIN_NS } else { MAIN_NS };
            let empty = format!("{DECLARATION}<sst xmlns=\"{namespace}\"/>");
            let xml = XmlReader::keeping_raw(empty.as_bytes(), name)?;
            writing.strings.write(xml, copy, name, &mut self.budget)?;
        }
        if let Some(name) = new_styles {
            let empty = empty_part(self.strict);
            let xml = XmlReader::keeping_raw(empty.as_bytes(), name)?;
            writing.formats.write(xml, copy, name, &mut self.budget)?;
        }
        match styles_entry {
            Some((_, name)) if writing.formats.any() => {
                let entry = self.zip.entry(&name)?;
                let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
                let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
                writing.formats.write(xml, copy, &name, &mut self.budget)
            }
            Some((index, _)) => self.copy_entry(copy, index),
            None => Ok(()),
        }
    }

    /// Writes to `copy` the parts of the `tables` that may grow, each the
    /// entry of `entries` with its index and its place among them.
    fn write_tables<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        entries: Vec<(usize, String, usize)>,
        tables: &[Table],
    ) -> Result<()> {
        for (index, name, at) in entries {
            if let Some(table) = tables.get(at).filter(|table| table.grown()) {
                let entry = self.zip.entry(&name)?;
                let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
                let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
                table.write(xml, copy, &name, &mut self.budget)?;
            } else {
                self.copy_entry(copy, index)?;
            }
        }
        Ok(())
    }

    /// The new Sheets with their parts and the ids of their relationships.
    fn new_sheet_links(&mut self) -> Result<Vec<SheetLink>> {
        if self.new_sheets.is_empty() {
            return Ok(Vec::new());
        }
        let part = relationships_part(&self.workbook);
        let found = Relationships::read(&mut self.zip, &part, &self.workbook, &mut self.budget)?;
        // The first ones are `free_ids`.
        let ids = found.free_ids().skip(self.free_ids.len());
        let links = self.new_sheets.keys().zip(ids).map(|(&sheet, id)| {
            let part = self.parts.get(sheet).cloned().flatten();
            let part = part.unwrap_or_default();
            SheetLink { sheet, part, id }
        });
        let links = links.collect();
        found.release(&mut self.budget);
        Ok(links)
    }

    /// Writes to `copy` the Workbook part, the entry `name` at `index`, of a
    /// Workbook whose Cached Results go: it takes the new Sheets of `links`,
    /// loses the removed ones with what goes with them, and computes again when
    /// it opens, unless it has no Formula. Without any of them it stays as it
    /// is.
    fn write_workbook<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        (index, name): (usize, String),
        writing: &Writing,
        (links, removal): (&[SheetLink], &Removal),
    ) -> Result<()> {
        let sheets = links.iter().filter_map(|link| {
            let number = *self.numbers.get(link.sheet)?;
            Some((number, self.sheets.get(link.sheet)?, link.id.as_str()))
        });
        let visible = |sheet: &SheetInfo| sheet.visibility() == SheetVisibility::Visible;
        let first_visible = self.sheets.iter().position(visible);
        let first_visible = first_visible.and_then(|at| self.numbers.get(at));
        let edit = WorkbookEdit {
            calculate: writing.formulas,
            features: writing.calc_features,
            sheets: sheets.collect(),
            gone: &self.gone,
            removal,
            first_visible: first_visible.copied().unwrap_or(0),
            relationships: if self.strict {
                STRICT_RELATIONSHIPS_NS
            } else {
                RELATIONSHIPS_NS
            },
            active: self.active.chosen(),
            tabs: self.tabs,
        };
        if edit.is_empty() {
            return self.copy_entry(copy, index);
        }
        let entry = self.zip.entry(&name)?;
        let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
        let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
        calc::workbook(xml, copy, &name, &edit, &mut self.budget)
    }

    /// Whether the part of the key `key` is of a Sheet, of any kind.
    fn is_sheet(&self, key: &[u8]) -> bool {
        let mut parts = self.parts.iter().flatten();
        parts.any(|part| part_key(part) == key)
    }

    /// The worksheets besides the `changed` ones, by the part each is in.
    fn other_worksheets(&self, changed: &[(Vec<u8>, usize)]) -> Vec<(Vec<u8>, usize)> {
        let sheets = self.sheets.iter().zip(&self.parts).enumerate();
        sheets
            .filter(|(_, (info, _))| info.kind() == SheetKind::Worksheet)
            .filter_map(|(sheet, (_, part))| Some((part_key(part.as_deref()?), sheet)))
            .filter(|(key, _)| !changed.iter().any(|(other, _)| other == key))
            .collect()
    }

    /// Reads what the changes take from the file before its entries are
    /// written.
    fn plan(&mut self) -> Result<Plan> {
        let mut needs = Needs::default();
        self.changes.values().for_each(|change| needs.add(change));
        self.added.values().for_each(|rows| needs.join(rows.needs));
        let mut writing = Writing {
            registry: self.registry.take(),
            styles: std::mem::take(&mut self.style_edits),
            recalculate: !self.changes.is_empty()
                || !self.added.is_empty()
                || !self.new_sheets.is_empty()
                || !self.renames.is_empty()
                || !self.moved.is_empty(),
            renames: std::mem::take(&mut self.renames),
            deselect: self.active.chosen().is_some(),
            formulas: needs.formulas,
            calc_features: needs.parameters,
            ..Writing::default()
        };
        let adds_formats = needs.formats || writing.styles.iter().any(|edit| edit.style.is_some());
        let has_rich = needs.rich;
        let (mut styles, mut new_styles) = (None, None);
        let mut digit = DigitWidth::default();
        if adds_formats || has_rich || !self.widths.is_empty() {
            let theme = if has_rich {
                read_theme(&mut self.zip, self.theme.as_deref(), &mut self.budget)?
            } else {
                ThemeColors::default()
            };
            let part = self.styles.as_deref();
            let mut sheet = read_stylesheet(&mut self.zip, part, &theme, &mut self.budget)?;
            digit = DigitWidth::of_font(&sheet.run_fonts.normal);
            if adds_formats {
                let kinds = std::mem::take(&mut sheet.date_kinds);
                let part = part.filter(|part| self.zip.has(part)).map(str::to_owned);
                writing.formats = if let Some(name) = part {
                    styles = Some(part_key(&name));
                    let entry = self.zip.entry(&name)?;
                    let entry = entry.ok_or_else(|| corrupt(&name, "the part is missing"))?;
                    let xml = XmlReader::keeping_raw(BufReader::new(entry), &name)?;
                    CellFormats::adding(xml, &name, self.strict, kinds, &mut self.budget)?
                } else {
                    let name = self.styles.clone();
                    let name = name.unwrap_or_else(|| self.new_part("styles"));
                    let empty = empty_part(self.strict);
                    let xml = XmlReader::keeping_raw(empty.as_bytes(), &name)?;
                    let formats =
                        CellFormats::adding(xml, &name, self.strict, kinds, &mut self.budget)?;
                    new_styles = Some(name);
                    formats
                };
            }
            if has_rich {
                writing.fonts = Some(RichFonts::new(sheet)?);
            }
        }
        // The table that the file has, and the name of the one it takes.
        let table = self.strings.clone().filter(|part| self.zip.has(part));
        let mut new_table = None;
        if needs.texts {
            let existing = if let Some(part) = &table {
                let entry = self.zip.entry(part)?;
                let entry = entry.ok_or_else(|| corrupt(part, "the part is missing"))?;
                let xml = XmlReader::new(BufReader::new(entry), part);
                edit_strings::count_entries(xml, part, &mut self.budget)?
            } else {
                let name = self.strings.clone();
                new_table = Some(name.unwrap_or_else(|| self.new_part("sharedStrings")));
                0
            };
            writing.strings = Strings::adding(existing, self.temp.file()?);
        }
        let (dynamic, metadata) = self.dynamic_block(needs.dynamic)?;
        writing.dynamic = dynamic;
        // Without changes nothing can happen to it, and it keeps its place.
        let table_key = table.as_deref().filter(|_| writing.recalculate);
        let table_key = table_key.map(part_key);
        // The changed Sheets by the part each is in.
        let mut changed = Vec::new();
        let mut sheets: BTreeSet<usize> = writing.styles.iter().map(|edit| edit.sheet).collect();
        sheets.extend(self.changes.keys().map(|key| key.0));
        sheets.extend(self.added.keys());
        sheets.extend(self.widths.keys());
        sheets.extend(self.merges.keys());
        sheets.extend(self.new_sheets.keys());
        for sheet in sheets {
            let part = self.sheet_part(sheet)?;
            self.plan_sheet(&part, sheet, digit, &mut writing)?;
            changed.push((part_key(&part), sheet));
        }
        let unchanged = if writing.recalculate {
            self.other_worksheets(&changed)
        } else {
            Vec::new()
        };
        Ok(Plan {
            writing,
            styles,
            table_key,
            new_table,
            new_styles,
            metadata,
            changed,
            unchanged,
        })
    }

    /// Moves to `writing` what changes in the Sheet `sheet`, whose part is
    /// `name`, but its Cells and Styles, in digits of `digit`.
    fn plan_sheet(
        &mut self,
        name: &str,
        sheet: usize,
        digit: DigitWidth,
        writing: &mut Writing,
    ) -> Result<()> {
        if let Some(given) = self.widths.remove(&sheet) {
            let edit = self.plan_widths(given, name, sheet, digit)?;
            writing.widths.insert(sheet, edit);
        }
        if let Some((given, _)) = self.merges.remove(&sheet) {
            let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
            let edit = MergeEdit::plan(given, title, &mut self.budget)?;
            writing.merges.insert(sheet, edit);
        }
        let merges = writing.merges.get(&sheet);
        let new_merges = merges.map_or(&[][..], MergeEdit::new_ranges);
        self.check_tables(name, sheet, new_merges, &mut writing.tables)?;
        if let Some(rows) = self.added.remove(&sheet) {
            let placed = self.place(rows, name, sheet, merges, &mut writing.tables)?;
            writing.added.insert(sheet, placed);
        }
        Ok(())
    }

    /// The part of the Sheet `sheet`, to change.
    fn sheet_part(&self, sheet: usize) -> Result<String> {
        let part = self.parts.get(sheet).and_then(Option::as_ref);
        let part = part.filter(|part| self.new_sheets.contains_key(&sheet) || self.zip.has(part));
        part.cloned().ok_or_else(|| {
            let name = self.sheets.get(sheet).map_or("", SheetInfo::name);
            Error::new(ErrorKind::Corrupt, "the part of the Sheet is missing")
                .with_location(Location::default().with_sheet(name))
        })
    }

    /// What the widths `given` do to the Sheet `sheet`, whose part is `name`,
    /// in digits of `digit`.
    fn plan_widths(
        &mut self,
        given: NewWidths,
        name: &str,
        sheet: usize,
        digit: DigitWidth,
    ) -> Result<WidthEdit> {
        let xml = sheet_xml(&mut self.zip, &self.new_sheets, sheet, name)?;
        let xml = XmlReader::new(xml, name);
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        let at = Location::default().with_sheet(title).with_part(name);
        // Held until the Editor closes.
        let charge = &mut self.changes_charge;
        WidthEdit::plan(xml, given, digit, &at, charge, &mut self.budget)
    }

    /// Adds to `tables` those of the Sheet `sheet`, whose part is `name`, if
    /// Values or Formulas of it change or it takes new `merges`, and refuses
    /// those that they cannot take.
    fn check_tables(
        &mut self,
        name: &str,
        sheet: usize,
        merges: &[CellRange],
        tables: &mut Vec<Table>,
    ) -> Result<()> {
        let cells = (sheet, 0, 0)..(sheet + 1, 0, 0);
        let changed = self.changes.range(cells.clone()).next().is_some() || !merges.is_empty();
        if !changed && !self.added.contains_key(&sheet) {
            return Ok(());
        }
        // Held until the Editor closes.
        let (zip, budget) = (&mut self.zip, &mut self.budget);
        tables::read(zip, name, sheet, tables, &mut self.changes_charge, budget)?;
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        for (&(_, row, column), change) in self.changes.range(cells) {
            Table::check(tables, (sheet, title), (row, column), change)?;
        }
        for &range in merges {
            Table::check_over(tables, (sheet, title), range, NEW_MERGE)?;
        }
        Ok(())
    }

    /// Puts `rows` after the last row of the Sheet `sheet`, whose part is
    /// `name` and whose merges change as in `edit` (spec §9.6), and says which
    /// of its `tables` they may grow.
    fn place(
        &mut self,
        rows: NewRows,
        name: &str,
        sheet: usize,
        edit: Option<&MergeEdit>,
        tables: &mut [Table],
    ) -> Result<PlacedRows> {
        // Held, with the merges, until the Editor closes.
        let mut charge = Charge::default();
        let pivots = pivot::pivots(&mut self.zip, name, &mut charge, &mut self.budget)?;
        self.changes_charge.absorb(&mut charge);
        let xml = sheet_xml(&mut self.zip, &self.new_sheets, sheet, name)?;
        let xml = XmlReader::new(xml, name);
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        let End { first, merges } = append::end(
            xml,
            name,
            (sheet, title),
            &self.changes,
            (edit, &pivots),
            &mut self.changes_charge,
            &mut self.budget,
        )?;
        let others: Vec<_> = merges
            .iter()
            .chain(edit.map_or(&[][..], MergeEdit::new_ranges))
            .copied()
            .chain(pivots.iter().map(|pivot| pivot.body))
            .collect();
        Table::start_growth(tables, sheet, first, &others);
        rows.placed(first, merges, pivots)
            .map_err(|error| error.with_location(Location::default().with_sheet(title)))
    }

    /// Whether the part `name` of a Sheet has a Formula, if they count, or its
    /// tab is selected, if that has to change.
    fn has_any(&mut self, name: &str, formulas: bool, selected: bool) -> Result<bool> {
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
        let xml = XmlReader::new(BufReader::new(entry), name);
        rewrite::has_any(xml, formulas, selected, &mut self.budget)
    }

    /// Marks the entries of the table, and the cell formats past the end of
    /// theirs, that the Sheets without changes use.
    fn scan_sheets(&mut self, changed: &[(Vec<u8>, usize)], writing: &mut Writing) -> Result<()> {
        let mut read: Vec<Vec<u8>> = changed.iter().map(|(key, _)| key.clone()).collect();
        for (sheet, part) in self.parts.iter().enumerate() {
            let Some(part) = part.as_deref() else {
                continue;
            };
            let key = part_key(part);
            if read.contains(&key) {
                continue;
            }
            read.push(key);
            let Some(entry) = self.zip.entry(part)? else {
                continue;
            };
            let xml = XmlReader::new(BufReader::new(entry), part);
            let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
            let (strings, formats) = (&mut writing.strings, Some(&mut writing.formats));
            edit_strings::mark_used(xml, title, strings, formats, &mut self.budget)?;
        }
        Ok(())
    }

    /// The folder of the Workbook part, with its `/`.
    fn folder(&self) -> &str {
        let end = self.workbook.rfind('/').map_or(0, |at| at + 1);
        self.workbook.get(..end).unwrap_or_default()
    }

    /// The name of a part next to the Workbook part that no entry has, `base`
    /// with a number if it is taken.
    fn new_part(&self, base: &str) -> String {
        let folder = self.folder();
        let mut name = format!("{folder}{base}.xml");
        let mut n = 0_usize;
        while self.zip.has(&name) {
            n += 1;
            name = format!("{folder}{base}{n}.xml");
        }
        name
    }

    /// Writes to `copy` the content types part `name` with those of `new`
    /// and without those of the part `gone` and of `removal`.
    fn edit_content_types<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        name: &str,
        new: &[NewPart<'_>],
        (gone, removal): (Option<&str>, &Removal),
    ) -> Result<()> {
        let elements: Vec<String> = new
            .iter()
            .map(
                |NewPart {
                     name, content_type, ..
                 }| {
                    let mut part = String::from("/");
                    push_attribute(&mut part, name);
                    format!("<Override PartName=\"{part}\" ContentType=\"{content_type}\"/>")
                },
            )
            .collect();
        let elements: Vec<&str> = elements.iter().map(String::as_str).collect();
        let root = Root {
            is: (CONTENT_TYPES_NS, "Types"),
            drop: &[],
            set: &[],
            add: Added::Elements(&elements),
        };
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
        let xml = XmlReader::keeping_raw(BufReader::new(entry), name)?;
        // One left for a part that is not there goes.
        edit_root(xml, copy, name, &root, &mut self.budget, |child| {
            let left = child.is(CONTENT_TYPES_NS, "Override")
                && child.attribute(None, "PartName")?.is_some_and(|found| {
                    found.strip_prefix('/').is_some_and(|found| {
                        new.iter()
                            .map(|part| part.name)
                            .chain(gone)
                            .any(|part| found.eq_ignore_ascii_case(part))
                    }) || removal.has(&part_key(&found))
                });
            Ok(left.then(String::new))
        })
    }

    /// Writes to `copy` the relationships part `name` of the Workbook with
    /// those of `new`, and without that of the calculation chain if it goes,
    /// as `gone` says, and those that go with the removed Sheets.
    fn edit_relationships<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        name: &str,
        new: &[NewPart<'_>],
        gone: Option<(bool, &Removal)>,
    ) -> Result<()> {
        let elements: Vec<String> = new
            .iter()
            .filter_map(|part| {
                let (id, kind) = part.relationship?;
                let mut target = String::from("/");
                push_attribute(&mut target, part.name);
                Some(format!(
                    "<Relationship Id=\"{id}\" Type=\"{kind}\" Target=\"{target}\"/>"
                ))
            })
            .collect();
        let elements: Vec<&str> = elements.iter().map(String::as_str).collect();
        let root = Root {
            is: (PACKAGE_RELATIONSHIPS_NS, "Relationships"),
            drop: &[],
            set: &[],
            add: Added::Elements(&elements),
        };
        let entry = self.zip.entry(name)?;
        let entry = entry.ok_or_else(|| corrupt(name, "the part is missing"))?;
        let xml = XmlReader::keeping_raw(BufReader::new(entry), name)?;
        edit_root(xml, copy, name, &root, &mut self.budget, |child| {
            let Some((unchain, removal)) = gone else {
                return Ok(None);
            };
            // Transitional or Strict.
            let chain = unchain
                && child
                    .attribute(None, "Type")?
                    .is_some_and(|kind| kind.ends_with("/relationships/calcChain"));
            let id = child.attribute(None, "Id")?;
            let goes = id.is_some_and(|id| removal.relationships.contains(&*id));
            Ok((chain || goes).then(String::new))
        })
    }

    /// Writes to `copy` the Worksheet part `name` of the Sheet `sheet` with
    /// its changes.
    fn rewrite_sheet<W: Write>(
        &mut self,
        copy: &mut ZipArchive<W>,
        name: &str,
        sheet: usize,
        writing: &mut Writing,
    ) -> Result<()> {
        let merges = writing.merges.get(&sheet);
        self.check_pivots(name, sheet, merges.map_or(&[], MergeEdit::new_ranges))?;
        let xml = sheet_xml(&mut self.zip, &self.new_sheets, sheet, name)?;
        let xml = XmlReader::keeping_raw(xml, name)?;
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        rewrite::sheet(
            xml,
            copy,
            name,
            (sheet, title),
            &mut self.changes,
            writing,
            &mut self.budget,
        )
    }

    /// Refuses a changed Cell of a pivot table of the Sheet `sheet`, whose
    /// part is `name`, and one of its new `merges` over such a table: the next
    /// refresh would write over it.
    fn check_pivots(&mut self, name: &str, sheet: usize, merges: &[CellRange]) -> Result<()> {
        let cells = (sheet, 0, 0)..(sheet + 1, 0, 0);
        if self.changes.range(cells.clone()).next().is_none() && merges.is_empty() {
            return Ok(());
        }
        let mut charge = Charge::default();
        let pivots = pivot::pivots(&mut self.zip, name, &mut charge, &mut self.budget)?;
        let title = self.sheets.get(sheet).map_or("", SheetInfo::name);
        for (&(_, row, column), change) in self.changes.range(cells) {
            Pivot::check(&pivots, title, row, column)?;
            if let Some((_, range)) = change.array {
                Pivot::check_over(&pivots, title, range, NEW_ARRAY)?;
            }
        }
        for &range in merges {
            Pivot::check_over(&pivots, title, range, NEW_MERGE)?;
        }
        charge.clear(&mut self.budget);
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
    ///   anything is written, for an encrypted Workbook over 2 GiB, and for a
    ///   Style that takes the file past the 65,430 cell formats or the 206
    ///   custom Number Formats of xlsx;
    /// - [`ErrorKind::Corrupt`] for a part that ends past the file, one to
    ///   change that cannot be read, or a Cell that would take a String or a
    ///   Style added for another one, as it points past those of the file;
    /// - [`ErrorKind::EditRefused`], with the Sheet and the Cell, for a changed
    ///   Cell that a merge covers, of a pivot table, or of an array Formula or
    ///   data table whose first Cell is not changed; for a new array Formula
    ///   that shares a Cell with a merge, a table, a pivot table or a part of
    ///   another array, and a change of another Cell of its range; for a new
    ///   merge that hides a Value or shares a Cell with another merge, an
    ///   array, a table or a pivot table; and for a shared Formula whose
    ///   master is changed and that cannot be given to another of its Cells;
    /// - [`ErrorKind::EditRefused`], with the Cell or the part, for a Formula
    ///   that cites a renamed Sheet and that cellstream cannot read, or that
    ///   the new name makes longer than 8,192 characters, and for the controls
    ///   of a Sheet that cannot be read, if a Sheet is renamed;
    /// - [`ErrorKind::EditRefused`], with the Sheet or the part, if rows or
    ///   columns were inserted or deleted and one with something would go past
    ///   the end of the grid, or the Workbook has something else to move, as
    ///   [`insert_rows`](Self::insert_rows) says;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the index of the new package
    ///   does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails, or
    ///   a temporary file: that of the archive to encrypt, or that of the
    ///   parts that cite a renamed Sheet, or whose Cells move.
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        self.poisoned.check()?;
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
    /// a URL of the Binding, whose extension is checked as by
    /// [`save_path`](Self::save_path): nothing reaches the destination, which
    /// may be the source too, if anything fails (spec §9.6).
    pub(crate) fn save_temporary(mut self, name: &Path, options: SaveOptions) -> Result<TempFile> {
        self.check_extension(name)?;
        let file = self.temp.file()?;
        let mut file = self.save(file, options)?;
        file.rewind()
            .map_err(|source| Error::io("cannot read a temporary file", source))?;
        Ok(file)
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
