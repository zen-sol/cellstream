//! xlsx: `SpreadsheetML` in an OPC package ([ECMA-376-1], [MS-OI29500]),
//! read as Transitional and as Strict, written as Transitional.
//!
//! The Streaming Write compresses each Sheet straight into the ZIP archive
//! while its rows come; the other parts are written at
//! [`finish`](Writer::finish), in the order of spec §9.1.

pub(crate) mod append;
mod calc;
mod cell_metadata;
mod core;
mod custom;
mod decrypt;
mod edit_applied;
mod edit_blocks;
mod edit_drawings;
pub(crate) mod edit_merges;
mod edit_metadata;
mod edit_moves;
pub(crate) mod edit_names;
pub(crate) mod edit_properties;
mod edit_removed;
pub(crate) mod edit_strings;
pub(crate) mod edit_styles;
mod edit_tables;
mod edit_titles;
pub(crate) mod edit_widths;
mod editor;
mod encrypt;
pub(crate) mod package;
pub(crate) mod pivot;
mod reader;
pub(crate) mod rewrite;
mod rich_string;
mod shared_strings;
mod sheet;
mod sst;
mod strict;
mod styles;
mod stylesheet;
pub(crate) mod tables;
mod unread;
mod xstring;

use std::cell::Cell;
use std::fmt::Write as _;
use std::io::{BufWriter, Write};
use std::marker::PhantomData;
use std::mem::take;

pub(crate) use self::decrypt::INFO_STREAM;
#[cfg(fuzzing)]
pub(crate) use self::decrypt::{PACKAGE_STREAM, fuzz_info};
pub use self::editor::Editor;
pub(crate) use self::editor::{first_worksheet, without_sheet};
use self::encrypt::Sink;
use self::package::CHUNK;
pub use self::reader::Reader;
use self::sst::{SharedStrings, rich_si};
pub(crate) use self::strict::transitional_namespace;
use self::styles::{Styles, Xf, XfLookup};
pub(crate) use self::stylesheet::{ThemeColors, read_theme};
use self::xstring::{decode_xstring, push_xstring};
use crate::arrays::ArrayRanges;
use crate::cited_sheets::{self, CitedSheet, CitedSheets};
use crate::error::{Poison, column_name};
use crate::grid::{GRID, MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget, recycled};
use crate::merges::MergedRanges;
use crate::number_text::number_text;
use crate::options::ActiveSheet;
use crate::process::{Owned, Process};
use crate::row::Shift;
use crate::serial::date_serial_and_format;
use crate::sheet_name::check_sheet_name;
use crate::style::StyleRegistry;
use crate::value::{check_finite, check_normal, check_string_units};
use crate::xml::check_xml_text;
use crate::xml_reader::{Element, xsd_boolean};
use crate::zip_archive::ZipArchive;
use crate::{
    ArrayKind, CellInput, CellRange, DocumentProperties, Error, ErrorKind, ErrorValue, Font,
    Format, Location, Result, SheetOptions, SheetVisibility, Style, StyleId, Value, WriteOptions,
};

/// The [`ErrorKind::Corrupt`] error of an xlsx that cannot be read, for
/// `why`; the caller adds where.
fn broken(why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the xlsx is broken: {why}"))
}

/// The [`ErrorKind::Corrupt`] error of the part `part`, for `why`.
fn corrupt(part: &str, why: &str) -> Error {
    broken(why).at_part(part)
}

/// The xsd:boolean in the attribute `name` of `element`, if any.
///
/// # Errors
///
/// The error of `fail` for a value that is not a boolean.
fn flag(
    element: &Element<'_>,
    name: &str,
    fail: impl FnOnce(&str) -> Error,
) -> Result<Option<bool>> {
    element.attribute(None, name)?.map_or(Ok(None), |text| {
        xsd_boolean(&text)
            .map(Some)
            .ok_or_else(|| fail(&format!("{name} is {:?}, not a boolean", text.trim())))
    })
}

/// The Formula of the text of an `<f>` in Canonical Formula Syntax, without
/// `=`; `None` if it cannot be translated (spec §5.2). The text is an
/// `ST_Xstring`, whose `_xHHHH_` escapes are decoded; a lone LF, which XML
/// end-of-line handling makes of a CR LF ([XML 1.0] §2.11), is the CR LF of
/// the grammar (spec §9.1). The relative references move by `shift`.
pub(crate) fn read_formula(raw: &str, shift: Shift) -> Option<String> {
    crate::formula::from_xlsx(&formula_text(raw), shift)
}

/// The text of an `<f>` as the grammar reads it (see [`read_formula`]).
fn formula_text(raw: &str) -> String {
    let decoded = decode_xstring(raw);
    let mut text = String::with_capacity(decoded.len());
    let mut after_cr = false;
    for c in decoded.chars() {
        if c == '\n' && !after_cr {
            text.push('\r');
        }
        text.push(c);
        after_cr = c == '\r';
    }
    text
}

/// Bytes kept for a Sheet until `finish` besides its name.
const SHEET_ESTIMATE: usize = 64;

/// The function that renames the output of
/// [`create_path`](crate::create_path) at `finish`.
type Rename<W> = Box<dyn FnOnce(&W) -> Result<()> + Send>;

/// Streaming Write of an xlsx Workbook.
///
/// Each row is compressed into the ZIP archive as it comes; the Shared
/// Strings Table, the Styles, the Workbook part, the relationships and the
/// content types follow at
/// [`finish`](Self::finish), which is mandatory. Every limit is checked in
/// the method that would break it, before anything is written: the Writer
/// stays usable.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, WriteOptions};
///
/// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
/// let bold = writer.add_style({
///     let mut style = cellstream::Style::default();
///     style.font.bold = Some(true);
///     style
/// })?;
/// writer.start_sheet("Data", &[])?;
/// writer.add_row(0, [(0, CellInput::new("total")), (1, CellInput::new(42.0))], Some(bold))?;
/// let bytes = writer.finish()?;
/// assert_eq!(&bytes[..2], b"PK");
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Writer<W: Write> {
    zip: ZipArchive<BufWriter<Owned<Sink<W>>>>,
    process: Process,
    rename: Option<Rename<W>>,
    budget: MemoryBudget,
    registry: StyleRegistry,
    styles: Styles,
    /// The names of the Sheets, the current one last.
    sheets: Vec<String>,
    /// The visibility of each of `sheets`.
    visibilities: Vec<SheetVisibility>,
    active: ActiveSheet,
    current: Option<Sheet>,
    strings: SharedStrings,
    /// The XML of the row being written, reused.
    row: String,
    /// Bytes of `row` reserved in the Memory Budget.
    row_reserved: usize,
    /// The checked Cells of the row being written, reused across rows.
    prepared: Vec<(u16, u32, Prepared<'static>)>,
    /// The capacity of `prepared` in the Memory Budget.
    prepared_charge: Charge,
    /// The heap bytes of the Cells in `prepared`, given back with the row.
    cells_charge: Charge,
    /// The Sheets that Formulas cite (spec §5.2).
    cited: CitedSheets,
    /// Whether a Formula written calls `LET` or `LAMBDA` (spec §9.1).
    calc_features: bool,
    /// Whether a Cell written is a dynamic array (spec §9.1).
    dynamic_arrays: bool,
    /// Whether the options choose the Normal font (spec §9.1).
    normal_chosen: bool,
    properties: DocumentProperties,
    poisoned: Poison,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

/// The Sheet being written.
struct Sheet {
    last_row: Option<u32>,
    merges: MergedRanges,
    arrays: ArrayRanges,
    /// The `<pageSetup>`, if any.
    page_setup: &'static str,
}

impl Sheet {
    /// The most bytes of the end of the part: `</sheetData>`, the merged
    /// ranges, the page setup and `</worksheet>`, with `extra_merges` more
    /// ranges.
    fn tail_len(&self, extra_merges: usize) -> usize {
        let merges = self.merges.ranges().len() + extra_merges;
        let merge_cells = if merges == 0 {
            0
        } else {
            package::MERGE_CELLS_MAX + merges * package::MERGE_CELL_MAX
        };
        package::SHEET_DATA_END.len()
            + merge_cells
            + self.page_setup.len()
            + package::SHEET_END.len()
    }
}

impl<W: Write> std::fmt::Debug for Writer<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("xlsx::Writer")
            .field("sheets", &self.sheets.len())
            .field("poisoned", &self.poisoned.is_poisoned())
            .finish_non_exhaustive()
    }
}

impl<W: Write> Writer<W> {
    /// A Writer of an xlsx Workbook to `sink`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if the Memory Budget is below 1 MiB, the options
    /// declare another File Format, the compression level is not from 1 to 9
    /// or the password is empty; [`ErrorKind::LimitExceeded`] for a
    /// [`WriteOptions::password`] that is too long; the same or
    /// [`ErrorKind::InvalidValue`] for Document Properties that no File Format
    /// can store or with a character that XML 1.0 cannot hold, or a
    /// [`WriteOptions::normal_font`] that xlsx cannot store;
    /// [`ErrorKind::Io`] if a temporary file, of the Shared Strings Table or
    /// of the archive to encrypt, cannot be created in
    /// [`WriteOptions::temp_dir`].
    pub fn create(sink: W, options: WriteOptions) -> Result<Self> {
        Format::Xlsx.check_declared(options.common.format)?;
        options.check_password(Format::Xlsx)?;
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        let level = options.deflate_level()?;
        options.properties.validate()?;
        core::CORE.check(&options.properties)?;
        core::APP.check(&options.properties)?;
        let normal = options.normal_style()?;
        let mut styles = Styles::new();
        if let Some(normal) = &normal {
            styles = styles.with_normal(&normal.font)?;
        }
        let dir = options.common.temp_dir(options.common.password.is_some());
        let registry = StyleRegistry::new(&mut budget)?;
        let sink = match options.common.password() {
            Some(password) => Sink::encrypted(sink, dir.file()?, password.to_owned()),
            None => Sink::Clear(sink),
        };
        Ok(Self {
            zip: ZipArchive::with_level(BufWriter::new(Owned::new(sink)), level),
            process: Process::current(),
            rename: None,
            budget,
            registry,
            styles,
            sheets: Vec::new(),
            visibilities: Vec::new(),
            active: ActiveSheet::default(),
            current: None,
            strings: SharedStrings::new(dir.file()?),
            row: String::new(),
            row_reserved: 0,
            prepared: Vec::new(),
            prepared_charge: Charge::default(),
            cells_charge: Charge::default(),
            cited: CitedSheets::default(),
            calc_features: false,
            dynamic_arrays: false,
            normal_chosen: normal.is_some(),
            properties: options.properties,
            poisoned: Poison::default(),
            _not_sync: PhantomData,
        })
    }

    /// Renames the output over its destination at `finish`.
    pub(crate) fn with_rename(mut self, rename: Rename<W>) -> Self {
        self.rename = Some(rename);
        self
    }

    /// Runs `f`, unless the Writer is poisoned, and poisons it on an error
    /// that poisons (spec §8.2).
    fn guard<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.poisoned.check()?;
        let result = f(self);
        self.poisoned.record(result)
    }

    /// Registers `style` and returns its id; equal Styles share one id.
    ///
    /// Every attribute of the Style is representable in xlsx: the
    /// [`StyleFidelity`](crate::StyleFidelity) never applies.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for an attribute no File Format accepts,
    /// an empty font name, or a character that XML 1.0 cannot hold in the font
    /// name or the Number Format;
    /// [`ErrorKind::LimitExceeded`] beyond the 65,430 cell formats or 206
    /// custom Number Formats of xlsx, for a font name over 31 characters, a
    /// font size outside 1 to 409 points or a Number Format over 127
    /// characters.
    pub fn add_style(&mut self, style: Style) -> Result<StyleId> {
        self.guard(|this| {
            if let Some(id) = this.registry.find(&style)? {
                return Ok(id);
            }
            let plan = this.styles.plan(&style)?;
            this.styles.add(plan, &mut this.budget)?;
            this.registry.add(style, &mut this.budget)
        })
    }

    /// Starts a new Sheet named `name`, closing the previous one.
    ///
    /// `options` are the [`SheetOptions`], or the column widths alone as
    /// (column, width in characters) pairs.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a name that xlsx does not accept (not
    /// empty, none of `[ ] : * ? / \` nor a character that XML 1.0 cannot
    /// hold (spec §9.0), no `'` at either end, unique regardless of case) or
    /// a width that is not a number from 0 to 255;
    /// [`ErrorKind::LimitExceeded`] for a name longer than 31 characters, a
    /// column beyond 16,384 or frozen panes that leave no row or no column to
    /// scroll;
    /// [`ErrorKind::Usage`] for a column given twice; [`ErrorKind::Io`] if
    /// writing fails.
    pub fn start_sheet<'a>(
        &mut self,
        name: &str,
        options: impl Into<SheetOptions<'a>>,
    ) -> Result<()> {
        let options = options.into();
        self.guard(|this| {
            check_xml_text("Sheet name", name)?;
            check_sheet_name(name, this.sheets.iter().map(String::as_str))?;
            let digit = this.styles.digit();
            let default = digit.check_options(options, GRID)?;
            this.active.add(options)?;
            this.budget.reserve(name.len() + SHEET_ESTIMATE)?;
            this.close_sheet()?;
            this.zip
                .start_entry(&package::sheet_part(this.sheets.len()))?;
            let runs = digit.runs(options.column_widths, default);
            let frozen = options.frozen_panes;
            let head = package::sheet_head(frozen, &runs, default, digit, this.normal_chosen);
            this.zip.write(head.as_bytes())?;
            this.sheets.push(name.to_owned());
            this.visibilities.push(options.visibility);
            this.current = Some(Sheet {
                last_row: None,
                merges: MergedRanges::default(),
                arrays: ArrayRanges::default(),
                page_setup: package::page_setup(options.page_orientation),
            });
            Ok(())
        })
    }

    /// Writes the end of the current Sheet: `</sheetData>`, the merged
    /// ranges ([ECMA-376-1] §18.3.1.54, §18.3.1.55), the page setup and
    /// `</worksheet>`.
    fn close_sheet(&mut self) -> Result<()> {
        let Some(mut sheet) = self.current.take() else {
            return Ok(());
        };
        let mut xml = String::from(package::SHEET_DATA_END);
        let ranges = sheet.merges.ranges();
        if !ranges.is_empty() {
            let _ = write!(xml, "<mergeCells count=\"{}\">", ranges.len());
            for &range in ranges {
                package::push_merge_cell(&mut xml, "", range);
                if xml.len() >= CHUNK {
                    self.zip.write(xml.as_bytes())?;
                    xml.clear();
                }
            }
            xml.push_str("</mergeCells>");
        }
        xml.push_str(sheet.page_setup);
        xml.push_str(package::SHEET_END);
        self.zip.write(xml.as_bytes())?;
        sheet.merges.release(&mut self.budget);
        sheet.arrays.release(&mut self.budget);
        Ok(())
    }

    /// Merges the Cells of `range` in the current Sheet, before its first
    /// row is written.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] without a Sheet or after a row of the range;
    /// [`ErrorKind::LimitExceeded`] for a range of one Cell, outside the grid,
    /// overlapping one already declared, or when the Sheet would reach 4 GiB
    /// uncompressed; [`ErrorKind::InvalidValue`] for a range that shares a
    /// Cell with an array Formula.
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        self.guard(|this| {
            let location = this.location();
            let sheet = this.current.as_mut().ok_or_else(Error::no_sheet)?;
            sheet
                .merges
                .check(range, sheet.last_row, GRID)
                .and_then(|()| sheet.arrays.check_merge(range))
                .map_err(|e| e.with_location(location.clone()))?;
            this.zip
                .check_room(sheet.tail_len(1))
                .map_err(|e| e.with_location(location))?;
            sheet.merges.add(range, &mut this.budget)
        })
    }

    fn location(&self) -> Location {
        match self.sheets.last() {
            Some(name) => Location::default().with_sheet(name),
            None => Location::default(),
        }
    }

    /// Writes row `row` (0-based) with its Cells, in strictly increasing
    /// columns. `row_style` applies to every Cell without a Style of its own.
    ///
    /// The row is checked whole before anything is written: on an error
    /// nothing of it is written.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] without a Sheet, for a row not after the previous
    /// one, columns not increasing or a [`StyleId`] of another Writer or of a
    /// Reader;
    /// [`ErrorKind::LimitExceeded`] beyond 1,048,576 rows or 16,384 columns,
    /// for a String over 32,767 characters, when a date needs a cell format
    /// beyond the 65,430 of xlsx, or when the Sheet or the Shared Strings
    /// Table would reach 4 GiB uncompressed; [`ErrorKind::InvalidValue`] for
    /// a Formula outside the Canonical Formula Syntax, referring to another
    /// Workbook or holding a structured reference, a Number that is not finite
    /// or is subnormal, a date before 1900 or an Error Value xlsx cannot
    /// store, also as a Cached Result; [`ErrorKind::LimitExceeded`] also for a
    /// Formula beyond the limits of Excel (8,192 characters, 64 levels of
    /// nesting, 255 arguments, text constants of 255 characters in an array
    /// constant). For the Font of a run of a Rich Text, the errors of
    /// [`add_style`](Self::add_style). For an array Formula, [`ErrorKind::Usage`] for a kind
    /// without a Formula or a range without a kind,
    /// [`ErrorKind::InvalidValue`] for a range that starts at another Cell
    /// and [`ErrorKind::LimitExceeded`] for one outside the grid;
    /// [`ErrorKind::InvalidValue`] also for a Formula in the range of an array
    /// Formula, or an array Formula that shares a Cell with another or with a
    /// merged range.
    pub fn add_row<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        row_style: Option<StyleId>,
    ) -> Result<()> {
        let result = self.guard(|this| this.write_row(row, cells, row_style));
        self.cells_charge.clear(&mut self.budget);
        result
    }

    fn write_row<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        row_style: Option<StyleId>,
    ) -> Result<()> {
        let sheet = self.current.as_ref().ok_or_else(Error::no_sheet)?;
        let location = self.location().with_row(row);
        if row > MAX_ROW {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "row beyond the 1,048,576 rows of xlsx",
            )
            .with_location(location));
        }
        if sheet.last_row.is_some_and(|last| row <= last) {
            return Err(Error::rows_out_of_order().with_location(location));
        }
        let row_style = self.registry.own(row_style, &location)?;
        // First pass: check every Cell, change nothing. The date cell formats
        // to add get the indices they will have, in order.
        let mut prepared: Vec<(u16, u32, Prepared<'a>)> = recycled(take(&mut self.prepared));
        let mut new_xfs: Vec<Xf> = Vec::new();
        let mut new_dates: Vec<(StyleId, u16, Xf)> = Vec::new();
        let mut previous: Option<u16> = None;
        if let Some(sheet) = self.current.as_mut() {
            sheet.arrays.start_row(sheet.last_row);
        }
        for (column, input) in cells {
            let at = location.clone().with_column(column);
            if previous.is_some_and(|p| column <= p) {
                return Err(Error::columns_out_of_order().with_location(at));
            }
            previous = Some(column);
            if column > MAX_COLUMN {
                return Err(Error::new(
                    ErrorKind::LimitExceeded,
                    "column beyond the 16,384 columns of xlsx",
                )
                .with_location(at));
            }
            let sheet = self.current.as_mut().ok_or_else(Error::no_sheet)?;
            let (mut cell, date_format) = sheet
                .arrays
                .take((row, column), &input, GRID, &sheet.merges, &mut self.budget)
                .and_then(|()| prepare(&input, (row, column)))
                .map_err(|e| e.with_location(at.clone()))?;
            let style = self.registry.own(input.style, &at)?.or(row_style);
            let style = style.unwrap_or(StyleId::DEFAULT);
            // Not of a Formula, whose Cached Result is the plain text, nor
            // of a Rich Text without text, an empty Cell (spec §5.1).
            if let (Prepared::String(_), Value::RichText(rich)) = (&cell, &input.value) {
                let font = self.registry.get(style).map(|style| &style.font);
                let si = rich_si(rich, font.unwrap_or(&Font::default()), &self.styles);
                cell = Prepared::Rich(si.map_err(|e| e.with_location(at.clone()))?);
            }
            let xf = match self.styles.xfs().cell_format(style, date_format) {
                XfLookup::Found(xf) => xf,
                XfLookup::New(data) => {
                    let position = new_xfs.iter().position(|xf| *xf == data);
                    let position = position.unwrap_or_else(|| {
                        new_xfs.push(data);
                        new_xfs.len() - 1
                    });
                    let format = date_format.unwrap_or(0);
                    if !new_dates.iter().any(|d| d.0 == style && d.1 == format) {
                        new_dates.push((style, format, data));
                    }
                    self.styles
                        .xfs()
                        .next_index(position)
                        .map_err(|e| e.with_location(at.clone()))?
                }
                XfLookup::Unknown => {
                    return Err(Error::unknown_style().with_location(at));
                }
            };
            // Spec §9.1: an empty Cell is written only with a cell format.
            if matches!(cell, Prepared::Empty) && xf == 0 {
                continue;
            }
            self.cells_charge
                .add(&mut self.budget, cell.bytes())
                .map_err(|e| e.with_location(at.clone()))?;
            self.prepared_charge
                .push(&mut prepared, (column, xf, cell), &mut self.budget)
                .map_err(|e| e.with_location(at))?;
        }
        if !self.styles.xfs().has_room_for(new_xfs.len()) {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "a date needs a cell format beyond the 65,430 of xlsx",
            )
            .with_location(location));
        }
        if !prepared.is_empty() {
            self.commit_row(row, &prepared, &new_dates, location)?;
        }
        self.prepared = recycled(prepared);
        if let Some(sheet) = self.current.as_mut() {
            sheet.last_row = Some(row);
            sheet.arrays.commit();
        }
        Ok(())
    }

    /// Second pass of [`add_row`](Self::add_row): checks the room in the
    /// parts, then adds the date cell formats and the Strings and writes the
    /// row.
    fn commit_row(
        &mut self,
        row: u32,
        cells: &[(u16, u32, Prepared<'_>)],
        new_dates: &[(StyleId, u16, Xf)],
        at: Location,
    ) -> Result<()> {
        let strings = cells
            .iter()
            .filter(|(_, _, cell)| matches!(cell, Prepared::String(_) | Prepared::Rich(_)))
            .count();
        // The row with the widest indices bounds the row to write, so the
        // room is checked before the Strings change the table.
        self.serialize_row(row, cells, &vec![u32::MAX; strings])?;
        self.zip
            .check_room(self.row.len() + self.current.as_ref().map_or(0, |s| s.tail_len(0)))
            .map_err(|e| e.with_location(at.clone()))?;
        let new_bytes: u64 = cells
            .iter()
            .map(|(_, _, cell)| match cell {
                Prepared::String(text) => self.strings.new_bytes(text) as u64,
                Prepared::Rich(si) => self.strings.new_rich_bytes(si) as u64,
                _ => 0,
            })
            .sum();
        if !self.strings.has_room(new_bytes) {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "the Shared Strings Table would reach 4 GiB uncompressed, the most without Zip64",
            )
            .with_location(at.with_part(package::SHARED_STRINGS.name)));
        }
        // Spec §5.2: the Sheets the Formulas cite, checked at `finish`.
        let sheet = self.sheets.len().saturating_sub(1);
        self.cited.add_row(
            (sheet, row),
            cells.iter().map(|(column, _, cell)| match cell {
                Prepared::Formula(formula) => (*column, formula.sheets.as_slice()),
                _ => (*column, &[][..]),
            }),
            &mut self.budget,
        )?;
        self.calc_features |= cells
            .iter()
            .any(|(_, _, cell)| matches!(cell, Prepared::Formula(f) if f.has_parameters));
        self.dynamic_arrays |= cells.iter().any(|(_, _, cell)| {
            matches!(
                cell,
                Prepared::Formula(PreparedFormula {
                    array: Some((ArrayKind::Dynamic, _)),
                    ..
                })
            )
        });
        for &(style, format, data) in new_dates {
            self.styles
                .add_date_xf(style, format, data, &mut self.budget)?;
        }
        if strings == 0 {
            return self.zip.write(self.row.as_bytes());
        }
        let mut indices = Vec::with_capacity(strings);
        for (_, _, cell) in cells {
            match cell {
                Prepared::String(text) => {
                    indices.push(self.strings.add(text, &mut self.budget)?);
                }
                Prepared::Rich(si) => {
                    indices.push(self.strings.add_rich(si, &mut self.budget)?);
                }
                _ => {}
            }
        }
        self.serialize_row(row, cells, &indices)?;
        self.zip.write(self.row.as_bytes())
    }

    /// Writes the `<row>` element of a checked row to `self.row`, with its
    /// capacity in the Memory Budget. `indices` are those of its Strings in
    /// the Shared Strings Table, in order.
    fn serialize_row(
        &mut self,
        row: u32,
        cells: &[(u16, u32, Prepared<'_>)],
        indices: &[u32],
    ) -> Result<()> {
        let mut indices = indices.iter();
        self.row.clear();
        // [ECMA-376-1] §18.3.1.73 row, §18.3.1.4 c, §18.18.11 ST_CellType.
        let r = u64::from(row) + 1;
        let _ = write!(self.row, "<row r=\"{r}\">");
        for (column, xf, cell) in cells {
            let _ = write!(self.row, "<c r=\"{}{r}\"", column_name(*column));
            if *xf != 0 {
                let _ = write!(self.row, " s=\"{xf}\"");
            }
            let _ = match cell {
                Prepared::Empty => {
                    self.row.push_str("/>");
                    Ok(())
                }
                Prepared::String(_) | Prepared::Rich(_) => {
                    // `commit_row` gives one index per String, in order.
                    let Some(index) = indices.next() else {
                        unreachable!("`commit_row` gives one index per String");
                    };
                    write!(self.row, " t=\"s\"><v>{index}</v></c>")
                }
                Prepared::Number(text) => write!(self.row, "><v>{text}</v></c>"),
                Prepared::Bool(b) => write!(self.row, " t=\"b\"><v>{}</v></c>", u8::from(*b)),
                // The 8 codes of xlsx need no escape.
                Prepared::Error(code) => write!(self.row, " t=\"e\"><v>{code}</v></c>"),
                Prepared::Formula(formula) => {
                    push_formula(&mut self.row, (*column, r), formula);
                    Ok(())
                }
            };
        }
        self.row.push_str("</row>");
        let capacity = self.row.capacity();
        if capacity > self.row_reserved {
            self.budget.reserve(capacity - self.row_reserved)?;
            self.row_reserved = capacity;
        }
        Ok(())
    }

    /// Writes the Workbook to the sink and returns it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if no Sheet was started or none is visible;
    /// [`ErrorKind::InvalidValue`] if a Formula cites a Sheet the Workbook
    /// does not have, located at the first Cell that cites it;
    /// [`ErrorKind::LimitExceeded`] if with a password the file would exceed
    /// 2 GiB, before anything goes to the sink;
    /// [`ErrorKind::Io`] if writing the sink fails.
    pub fn finish(mut self) -> Result<W> {
        self.poisoned.check()?;
        self.process.check_finish()?;
        if self.sheets.is_empty() {
            return Err(Error::no_sheet_to_finish());
        }
        let active = self.active.index()?;
        // Spec §5.2: every Sheet a Formula cites must exist.
        self.cited.check(&self.sheets)?;
        self.close_sheet()?;
        // Spec §9.1: the order of the parts after the Sheets.
        let mut extra = Vec::new();
        if !self.strings.is_empty() {
            self.zip.start_entry(package::SHARED_STRINGS.name)?;
            self.strings.write_to(&mut self.zip)?;
            extra.push(&package::SHARED_STRINGS);
        }
        self.zip.start_entry(package::STYLES.name)?;
        self.styles.write_to(&mut self.zip)?;
        extra.push(&package::STYLES);
        if self.dynamic_arrays {
            self.zip.start_entry(package::METADATA.name)?;
            self.zip.write(package::DECLARATION.as_bytes())?;
            self.zip
                .write(package::dynamic_array_metadata().as_bytes())?;
            extra.push(&package::METADATA);
        }
        let sheets = self.sheets.len();
        // Spec §9.1: only the parts with properties.
        let mut properties = Vec::new();
        for (part, layout) in [
            (&package::CORE_PROPERTIES, &core::CORE),
            (&package::EXTENDED_PROPERTIES, &core::APP),
        ] {
            if layout.has_any(&self.properties) {
                let xml = layout.xml(&self.properties, package::DECLARATION);
                properties.push((part, xml));
            }
        }
        if !self.properties.custom.is_empty() {
            let xml = custom::xml(&self.properties.custom);
            properties.push((&package::CUSTOM_PROPERTIES, xml));
        }
        let documents: Vec<_> = properties.iter().map(|&(part, _)| part).collect();
        let names = self.sheets.iter().map(String::as_str);
        let listed: Vec<_> = names.zip(self.visibilities.iter().copied()).collect();
        let parts = [
            (
                package::WORKBOOK,
                package::workbook(&listed, active, self.calc_features),
            ),
            (
                package::WORKBOOK_RELATIONSHIPS,
                package::workbook_relationships(sheets, &extra),
            ),
            (
                package::PACKAGE_RELATIONSHIPS,
                package::package_relationships(&documents),
            ),
            (
                package::CONTENT_TYPES,
                package::content_types(sheets, &extra, &documents),
            ),
        ];
        for (name, xml) in parts {
            self.zip.start_entry(name)?;
            self.zip.write(xml.as_bytes())?;
            // Spec §9.1: the properties before the package relationships.
            if name == package::WORKBOOK_RELATIONSHIPS {
                for (part, xml) in &properties {
                    self.zip.start_entry(part.name)?;
                    self.zip.write(xml.as_bytes())?;
                }
            }
        }
        let sink = self
            .zip
            .finish()?
            .into_inner()
            .map_err(|e| Error::io("cannot write the output", e.into_error()))?
            .into_inner()
            .finish()?;
        if let Some(rename) = self.rename {
            rename(&sink)?;
        }
        Ok(sink)
    }
}

/// The rest of a `<c>` element with a Formula, after its `s`: `cm` of a
/// dynamic array, the type of the Cached Result, `<f>` and `<v>`
/// ([ECMA-376-1] §18.3.1.4 c, §18.3.1.40 f, spec §9.1). `at` is the column
/// and the 1-based row of the Cell.
fn push_formula(out: &mut String, at: (u16, u64), formula: &PreparedFormula<'_>) {
    let PreparedFormula {
        text,
        array,
        result,
        ..
    } = formula;
    let (array, result) = (*array, result.as_ref());
    // The one block of `package::dynamic_array_metadata`, counted from 1.
    if matches!(array, Some((ArrayKind::Dynamic, _))) {
        out.push_str(" cm=\"1\"");
    }
    out.push_str(match result {
        Prepared::String(_) => " t=\"str\">",
        Prepared::Bool(_) => " t=\"b\">",
        Prepared::Error(_) => " t=\"e\">",
        _ => ">",
    });
    if let Some((_, range)) = array {
        // `ref` starts at the Cell, and names it once if it ends there too.
        let (column, row) = at;
        let _ = write!(out, "<f t=\"array\" ref=\"{}{row}", column_name(column));
        let (last_row, last_column) = (range.last_row(), range.last_column());
        if (last_row, last_column) != (range.first_row(), range.first_column()) {
            let last_row = u64::from(last_row) + 1;
            let _ = write!(out, ":{}{last_row}", column_name(last_column));
        }
        out.push_str("\">");
    } else {
        out.push_str("<f>");
    }
    push_xstring(out, text);
    out.push_str("</f>");
    let _ = match result {
        Prepared::String(value) => {
            out.push_str("<v>");
            push_xstring(out, value);
            out.push_str("</v>");
            Ok(())
        }
        Prepared::Number(value) => write!(out, "<v>{value}</v>"),
        Prepared::Bool(b) => write!(out, "<v>{}</v>", u8::from(*b)),
        Prepared::Error(code) => write!(out, "<v>{code}</v>"),
        // A Cached Result is never a Rich Text.
        Prepared::Empty | Prepared::Formula(..) | Prepared::Rich(_) => Ok(()),
    };
    out.push_str("</c>");
}

/// A Cell checked and ready to become a `<c>` element.
enum Prepared<'a> {
    Empty,
    /// A String of 1 to 32,767 UTF-16 units.
    String(&'a str),
    /// The `<si>` of a Rich Text with a text as that of a String.
    Rich(String),
    /// The text of `<v>` (spec §9.1).
    Number(String),
    Bool(bool),
    /// The code of an Error Value.
    Error(&'static str),
    Formula(PreparedFormula<'a>),
}

/// A Formula ready to become a `<c>` element.
struct PreparedFormula<'a> {
    /// The text of `<f>`.
    text: String,
    /// The Sheets it cites.
    sheets: Vec<CitedSheet>,
    /// Whether it calls `LET` or `LAMBDA`.
    has_parameters: bool,
    /// The kind and the range of an array Formula.
    array: Option<(ArrayKind, CellRange)>,
    /// The Cached Result, whose String goes in `<v>` as `t="str"`, never in
    /// the Shared Strings Table, and may be empty (spec §9.1).
    result: Box<Prepared<'a>>,
}

impl Prepared<'_> {
    /// The heap bytes it holds, for the row buffer (spec §10).
    fn bytes(&self) -> usize {
        match self {
            Prepared::Number(text) | Prepared::Rich(text) => text.capacity(),
            Prepared::Formula(formula) => formula
                .text
                .capacity()
                .saturating_add(cited_sheets::bytes(&formula.sheets))
                .saturating_add(size_of::<Prepared<'_>>())
                .saturating_add(formula.result.bytes()),
            _ => 0,
        }
    }
}

/// The content of `input`, at `at`, as a `<c>` element and, for a date, its
/// default built-in Number Format (spec §5.1).
fn prepare<'a>(
    input: &CellInput<'a>,
    (row, column): (u32, u16),
) -> Result<(Prepared<'a>, Option<u16>)> {
    let Some(text) = input.formula else {
        return prepare_value(&input.value);
    };
    let formula = crate::formula::xlsx_text(text)?;
    // Spec §5.2: the Cached Result follows the rules of a Value, but an empty
    // String stays a String.
    let (result, format) = match input.value.text() {
        Some("") => (Prepared::String(""), None),
        _ => prepare_value(&input.value)?,
    };
    Ok((
        Prepared::Formula(PreparedFormula {
            text: formula.text,
            sheets: formula.sheets,
            has_parameters: formula.has_parameters,
            array: input.array_at(row, column),
            result: Box::new(result),
        }),
        format,
    ))
}

/// The content of a Cell without Formula holding `value`.
fn prepare_value<'a>(value: &Value<'a>) -> Result<(Prepared<'a>, Option<u16>)> {
    if let Some((serial, format)) = date_serial_and_format(value)? {
        return Ok((Prepared::Number(number_text(serial)), Some(format)));
    }
    Ok(match value {
        // Spec §9.1: an empty String is an empty Cell, as in xls.
        Value::Empty | Value::String("") => (Prepared::Empty, None),
        Value::String(text) => {
            check_string_units(text, "xlsx")?;
            (Prepared::String(text), None)
        }
        // Its runs need the Style of the Cell, which `write_row` knows.
        Value::RichText(rich) => prepare_value(&Value::String(rich.text()))?,
        Value::Number(n) => {
            check_finite(*n)?;
            // Spec §9.1: Excel reads a subnormal as 0, which would invent a value.
            check_normal(*n, "which Excel reads as 0")?;
            (Prepared::Number(number_text(*n)), None)
        }
        Value::Bool(b) => (Prepared::Bool(*b), None),
        Value::Error(e) => (Prepared::Error(error_code(e)?), None),
        Value::Date(_) | Value::DateTime(_) | Value::Duration(_) => {
            unreachable!("a date is prepared above")
        }
    })
}

/// The code of an Error Value in `<v>` of a `t="e"` Cell, after the common
/// rules of [`ErrorValue::for_writing`] (spec §5.1): the 8 codes of
/// [ECMA-376-1] §18.17.3, `#GETTING_DATA` included as in xls.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for any other code, such as `#SPILL!`, or an
/// [`ErrorValue::Other`] not shaped like a code.
pub(crate) fn error_code(value: &ErrorValue) -> Result<&'static str> {
    value.written_code(&ERROR_VALUES, "xlsx")
}

/// The Error Values of `t="e"` ([ECMA-376-1] §18.17.3; spec §9.1).
const ERROR_VALUES: [ErrorValue; 8] = [
    ErrorValue::Null,
    ErrorValue::Div0,
    ErrorValue::Value,
    ErrorValue::Ref,
    ErrorValue::Name,
    ErrorValue::Num,
    ErrorValue::Na,
    ErrorValue::GettingData,
];

#[cfg(test)]
mod tests {
    use super::*;

    // [ECMA-376-1] §18.17.3: the 8 codes of `t="e"` (spec §9.1).
    #[test]
    fn error_codes_are_the_8_of_xlsx() {
        assert_eq!(error_code(&ErrorValue::Div0).unwrap(), "#DIV/0!");
        assert_eq!(
            error_code(&ErrorValue::from_code("#N/A")).unwrap(),
            ErrorValue::Na.code()
        );
        assert_eq!(
            error_code(&ErrorValue::GettingData).unwrap(),
            ErrorValue::GettingData.code()
        );
        assert_eq!(
            error_code(&ErrorValue::Other("#SPILL!".into()))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidValue
        );
    }

    // Spec §10.1: the row being written counts in the Memory Budget.
    #[test]
    fn row_buffer_counts_in_the_budget() {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        let before = writer.budget.used();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
        assert!(writer.budget.used() > before);
        assert_eq!(
            writer.budget.used() - before,
            writer.row_reserved + writer.prepared_charge.bytes()
        );
    }
}
