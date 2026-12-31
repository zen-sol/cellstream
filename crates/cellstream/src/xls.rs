//! xls: BIFF8 in a version 3 compound file ([MS-XLS] rev. 12.2).
//!
//! The Streaming Write keeps the Sheets and the Shared Strings Table in
//! anonymous temporary files and assembles the `Workbook` stream at
//! [`finish`](Writer::finish): the Globals Substream comes first but is
//! complete only at the end (spec §9.2).

mod add_in_names;
mod append;
mod cell;
mod cell_order;
pub(crate) mod container;
mod decrypt;
mod edit_cells;
mod edit_formulas;
mod edit_names;
mod edit_properties;
mod edit_removed;
mod edit_sheets;
mod edit_strings;
mod edit_styles;
mod edit_widths;
#[cfg(fuzzing)]
pub(crate) use decrypt::fuzz_file_pass;
mod editor;
mod formula;
#[cfg(fuzzing)]
pub(crate) use formula::{fuzz_compile, fuzz_decompile};
mod link_table;
mod links;
mod reader;
mod record;
mod records;
mod rewrite;
mod rows;
mod sheet;
mod sst;
mod string_table;
mod strings;
mod styles;
mod stylesheet;
mod summary_information;
#[cfg(test)]
#[path = "../tests/common/xls_records.rs"]
mod test_records;
mod theme;
mod unread;
mod xf_ext;

use std::cell::Cell;
use std::collections::HashSet;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::marker::PhantomData;
use std::mem::take;

pub(crate) use self::cell::error_code;
use self::cell::{CachedResult, FormulaCell, array_record, formula_records, ptg_exp};
use self::container::GLOBALS;
pub use self::editor::Editor;
use self::formula::{Holder, compile};
use self::links::Links;
pub use self::reader::Reader;
pub(crate) use self::record::kind;
use self::record::{Record, xl_unicode_string};
pub(crate) use self::sheet::GRID;
use self::sheet::{CellRecord, MAX_COLUMN, MAX_ROW, Sheet, SheetSummary, push_blank, push_number};
use self::sst::{FormatRun, SharedStrings, written_runs};
use self::styles::{CellXf, Styles, XfLookup};
use self::stylesheet::DEFAULT_XF;
use self::summary_information::CP_WINUNICODE;
use crate::cfb::{Stream, write_container};
use crate::cited_sheets::CitedSheets;
use crate::error::{Poison, fit};
use crate::memory::{Charge, MemoryBudget, recycled};
use crate::options::ActiveSheet;
use crate::process::{Owned, Process};
use crate::serial::date_serial_and_format;
use crate::sheet_name::check_sheet_name;
use crate::style::StyleRegistry;
use crate::temp::TempFile;
use crate::value::check_string_units;
use crate::{
    CellInput, CellRange, DocumentProperties, Error, ErrorKind, Format, HAlign, Result,
    SheetOptions, SheetVisibility, Style, StyleId, Value, WriteOptions,
};

/// The function that renames the output of
/// [`create_path`](crate::create_path) at `finish`.
type Rename<W> = Box<dyn FnOnce(&W) -> Result<()> + Send>;

/// [MS-XLS] 2.4.349 `WriteAccess`: the data, padded to 112 bytes.
const WRITE_ACCESS_LEN: usize = 112;
/// [MS-XLS] 2.4.241 `RRTabId`: the most Sheets it lists.
const MAX_RR_TAB_ID_SHEETS: u16 = 4112;
/// [MS-XLS] 2.4.345 Window1: the size of the window in twips, the scroll
/// bars and sheet tabs shown (`fDspHScroll`, `fDspVScroll`,
/// `fBotAdornment`), the tabs 60% of the scroll bar.
const WINDOW1_WIDTH: u16 = 16_384;
const WINDOW1_HEIGHT: u16 = 8_192;
const WINDOW1_FLAGS: u16 = 0x0038;
const WINDOW1_TAB_RATIO: u16 = 600;
/// [MS-XLS] 2.4.63 Country: the United States.
const COUNTRY_USA: u16 = 1;
/// [MS-XLS] 2.5.344 XTI: `itabFirst` and `itabLast` are `i16`.
const MAX_SHEETS: usize = 32_767;

/// Streaming Write of an xls Workbook: BIFF8 in a version 3 compound file.
///
/// Rows go to a temporary file as they come; the `Workbook` stream is
/// assembled and written to the sink at [`finish`](Self::finish), which is
/// mandatory. Every limit of xls (65,536 rows, 256 columns, 32,767
/// characters per String, the Style tables) is checked in the method that
/// would break it, before anything is written: the Writer stays usable.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, WriteOptions};
///
/// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[(0, 20.0)])?;
/// writer.add_row(0, [(0, CellInput::new("total")), (1, CellInput::new(42.0))], None)?;
/// let bytes = writer.finish()?;
/// assert_eq!(&bytes[..4], &[0xD0, 0xCF, 0x11, 0xE0]);
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Writer<W: Write> {
    sink: W,
    rename: Option<Rename<W>>,
    budget: MemoryBudget,
    registry: StyleRegistry,
    styles: Styles,
    strings: SharedStrings,
    /// The Sheets cited by formulas (spec §9.2).
    links: Links,
    /// The names of the Sheets cited by formulas, checked at `finish` (spec
    /// §5.2).
    cited: CitedSheets,
    /// The checked Cells of the row being written, reused across rows.
    prepared: Vec<PreparedCell<'static>>,
    /// The capacity of `prepared` in the Memory Budget.
    prepared_charge: Charge,
    /// The heap bytes of the Formulas in `prepared`, given back with the row.
    cells_charge: Charge,
    /// The Sheets, one after the other.
    body: BufWriter<Owned<TempFile>>,
    process: Process,
    sheets: Vec<SheetSummary>,
    active: ActiveSheet,
    current: Option<Sheet>,
    properties: DocumentProperties,
    poisoned: Poison,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<W: Write> std::fmt::Debug for Writer<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("xls::Writer")
            .field(
                "sheets",
                &(self.sheets.len() + usize::from(self.current.is_some())),
            )
            .field("poisoned", &self.poisoned.is_poisoned())
            .finish_non_exhaustive()
    }
}

impl<W: Write> Writer<W> {
    /// A Writer of an xls Workbook to `sink`.
    ///
    /// The temporary files are created here, in
    /// [`WriteOptions::temp_dir`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if the Memory Budget is below 1 MiB or the options
    /// declare another File Format; [`ErrorKind::LimitExceeded`] or
    /// [`ErrorKind::InvalidValue`] for Document Properties that no File Format
    /// can store or a [`WriteOptions::normal_font`] that xls cannot;
    /// [`ErrorKind::Io`] if the temporary files cannot be created.
    pub fn create(sink: W, options: WriteOptions) -> Result<Self> {
        Format::Xls.check_declared(options.common.format)?;
        options.check_password(Format::Xls)?;
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        options.properties.validate()?;
        let mut styles = Styles::new();
        if let Some(normal) = options.normal_style()? {
            styles = styles.with_normal(&normal.font)?;
        }
        // An xls has no password to write (spec §9.5).
        let dir = options.common.temp_dir(false);
        let registry = StyleRegistry::new(&mut budget)?;
        Ok(Self {
            sink,
            rename: None,
            budget,
            registry,
            styles,
            strings: SharedStrings::new(dir.file()?),
            links: Links::default(),
            cited: CitedSheets::default(),
            prepared: Vec::new(),
            prepared_charge: Charge::default(),
            cells_charge: Charge::default(),
            body: BufWriter::new(Owned::new(dir.file()?)),
            process: Process::current(),
            sheets: Vec::new(),
            active: ActiveSheet::default(),
            current: None,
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
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for an attribute no File Format accepts;
    /// [`ErrorKind::LimitExceeded`] beyond the 4,034 cell formats, 510 fonts
    /// or 210 custom Number Formats of xls, or for a font or a Number Format
    /// that xls cannot store.
    pub fn add_style(&mut self, style: Style) -> Result<StyleId> {
        self.guard(|this| {
            if let Some(id) = this.registry.find(&style)? {
                return Ok(id);
            }
            this.styles.check(&style)?;
            this.styles.add(&style, &mut this.budget)?;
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
    /// [`ErrorKind::InvalidValue`] for a name that xls does not accept (not
    /// empty, none of `[ ] : * ? / \`, no `'` at either end, unique
    /// regardless of case) or a width that is not a number from 0 to 255;
    /// [`ErrorKind::LimitExceeded`] for a name longer than 31 characters,
    /// beyond 32,767 Sheets, for a column beyond 256 or for frozen panes that
    /// leave no row or no column to scroll;
    /// [`ErrorKind::Usage`] for a column given twice.
    pub fn start_sheet<'a>(
        &mut self,
        name: &str,
        options: impl Into<SheetOptions<'a>>,
    ) -> Result<()> {
        let options = options.into();
        self.guard(|this| {
            // `itabFirst` and `itabLast` of an `XTI` ([MS-XLS] 2.5.344) are
            // `i16`: at most 32,767 Sheets.
            if this.sheets.len() + usize::from(this.current.is_some()) >= MAX_SHEETS {
                return Err(Error::new(
                    ErrorKind::LimitExceeded,
                    "a Workbook holds at most 32,767 Sheets in xls",
                ));
            }
            let others = this.sheets.iter().map(|s| s.name.as_str());
            check_sheet_name(name, others.chain(this.current.as_ref().map(Sheet::name)))?;
            let digit = this.styles.digit();
            let default = digit.check_options(options, GRID)?;
            this.active.add(options)?;
            this.close_sheet()?;
            let mut sheet = Sheet::new(name.into(), options.column_widths, default, digit)?;
            sheet.visibility = options.visibility;
            sheet.frozen_panes = options.frozen_panes;
            sheet.page_orientation = options.page_orientation;
            this.budget.reserve(sheet.estimate())?;
            this.current = Some(sheet);
            Ok(())
        })
    }

    fn close_sheet(&mut self) -> Result<()> {
        if let Some(sheet) = self.current.take() {
            let summary = sheet.close(&mut self.body, &mut self.budget)?;
            self.sheets.push(summary);
        }
        Ok(())
    }

    /// Merges the Cells of `range` in the current Sheet, before its first
    /// row is written.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] without a Sheet or after a row of the range;
    /// [`ErrorKind::LimitExceeded`] for a range of one Cell, outside the grid
    /// or overlapping one already declared; [`ErrorKind::InvalidValue`] for a
    /// range that shares a Cell with an array Formula.
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        self.guard(|this| {
            let sheet = this.current.as_mut().ok_or_else(Error::no_sheet)?;
            sheet
                .check_merge(range)
                .map_err(|e| e.with_location(sheet.location()))?;
            sheet.add_merge(range, &mut this.budget)
        })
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
    /// [`ErrorKind::LimitExceeded`] beyond 65,536 rows or 256 columns, for a
    /// String over 32,767 characters or beyond the 8,388,479 strings of the
    /// shared strings table, when a date needs a cell format beyond the
    /// 4,034 of xls, or for a Formula beyond the limits of xls
    /// (spec §9.2). For the Font of a run of a Rich Text, the errors of
    /// [`add_style`](Self::add_style), with the same 510 fonts.
    /// [`ErrorKind::InvalidValue`] for a Formula outside the
    /// Canonical Formula Syntax or that xls cannot hold, a Number that is
    /// not finite or is subnormal, a date before 1900 or an Error Value xls
    /// cannot store. For an array Formula, [`ErrorKind::Usage`] for a kind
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
        // Spec §8.2: a refused row has no effect, so the `XTI` its Formulas
        // added go (§9.2: none may point at no Sheet).
        // So do the Fonts that its runs added.
        let links = self.links.len();
        let fonts = self.styles.fonts_mark();
        match self.check_row(row, cells, row_style) {
            Ok(checked) => self.commit_row(row, checked),
            Err(error) => {
                self.links.truncate(links, &mut self.budget);
                self.styles.truncate_fonts(fonts, &mut self.budget);
                Err(error)
            }
        }
    }

    /// First pass of [`add_row`](Self::add_row): checks every Cell and
    /// compiles the Formulas, changing nothing but the `XTI` they cite and the
    /// Fonts of the runs of the Rich Texts.
    fn check_row<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        row_style: Option<StyleId>,
    ) -> Result<CheckedRow<'a>> {
        let sheet = self.current.as_ref().ok_or_else(Error::no_sheet)?;
        let location = sheet.location().with_row(row);
        if row > MAX_ROW {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "row beyond the 65,536 rows of xls",
            )
            .with_location(location));
        }
        if sheet.last_row().is_some_and(|last| row <= last) {
            return Err(Error::rows_out_of_order().with_location(location));
        }
        let row_style = self.registry.own(row_style, &location)?;
        // First pass: check every Cell, change nothing.
        let mut prepared: Vec<PreparedCell<'a>> = recycled(take(&mut self.prepared));
        let mut pending: Vec<NewDateXf> = Vec::new();
        let mut previous: Option<u16> = None;
        let mut new_strings = 0;
        if let Some(sheet) = self.current.as_mut() {
            sheet.start_row();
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
                    "column beyond the 256 columns of xls",
                )
                .with_location(at));
            }
            let sheet = self.current.as_mut().ok_or_else(Error::no_sheet)?;
            sheet
                .take_array((row, column), &input, &mut self.budget)
                .map_err(|e| e.with_location(at.clone()))?;
            let (mut cell, date_format) = self
                .prepare(&input, (row, column))
                .map_err(|e| e.with_location(at.clone()))?;
            let style = self.registry.own(input.style, &at)?.or(row_style);
            let style = style.unwrap_or(StyleId::DEFAULT);
            if let Prepared::String(text, runs) = &mut cell {
                if let Value::RichText(rich) = &input.value {
                    let font = self.registry.get(style).map(|style| &style.font);
                    *runs = written_runs(rich, font, &mut self.styles, &mut self.budget)
                        .map_err(|e| e.with_location(at.clone()))?;
                }
                self.strings
                    .check_room(text, runs, &mut new_strings)
                    .map_err(|e| e.with_location(at.clone()))?;
            }
            match self.styles.xfs.cell_format(style, date_format) {
                // Spec §9.2: an Empty becomes a Blank only with an XF other than XF 15.
                XfLookup::Found(DEFAULT_XF) if matches!(cell, Prepared::Empty) => continue,
                XfLookup::Found(_) => {}
                XfLookup::New(data) => {
                    let format = date_format.unwrap_or(0);
                    if !pending
                        .iter()
                        .any(|p| p.style == style && p.format == format)
                    {
                        pending.push(NewDateXf {
                            style,
                            format,
                            data,
                        });
                    }
                }
                XfLookup::Unknown => return Err(Error::unknown_style().with_location(at)),
            }
            let cell = PreparedCell {
                column,
                style,
                date_format,
                cell,
            };
            self.keep(&mut prepared, cell)
                .map_err(|e| e.with_location(at))?;
        }
        // Two Styles can share an XF: count the distinct new XFs.
        let new_xfs: HashSet<CellXf> = pending.iter().map(|p| p.data).collect();
        if !self.styles.xfs.has_room_for(new_xfs.len()) {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "a date needs a cell format (XF) beyond the 4,034 of xls",
            )
            .with_location(location));
        }
        // Spec §5.2: the Sheets the Formulas cite, checked at `finish`.
        let sheet = self.sheets.len();
        self.cited.add_row(
            (sheet, row),
            prepared.iter().map(|prepared| match &prepared.cell {
                Prepared::Formula(compiled, ..) => (prepared.column, compiled.sheets.as_slice()),
                _ => (prepared.column, &[][..]),
            }),
            &mut self.budget,
        )?;
        Ok(CheckedRow {
            cells: prepared,
            new_date_xfs: pending,
        })
    }

    /// Adds `cell` to `prepared`, the row buffer, counted in the Memory
    /// Budget with the heap bytes of its Formula or of its runs.
    fn keep<'a>(
        &mut self,
        prepared: &mut Vec<PreparedCell<'a>>,
        cell: PreparedCell<'a>,
    ) -> Result<()> {
        let bytes = match &cell.cell {
            Prepared::Formula(compiled, ..) => compiled.bytes(),
            Prepared::String(_, runs) => runs.capacity() * size_of::<FormatRun>(),
            _ => 0,
        };
        // Most Cells have none: not a call for each.
        if bytes > 0 {
            self.cells_charge.add(&mut self.budget, bytes)?;
        }
        self.prepared_charge.push(prepared, cell, &mut self.budget)
    }

    /// The record content of `input`, at `at`, and, for a date, its default
    /// built-in Number Format (spec §5.1). A Formula is compiled here, so
    /// that its errors refuse the row before anything is written.
    fn prepare<'a>(
        &mut self,
        input: &CellInput<'a>,
        at: (u32, u16),
    ) -> Result<(Prepared<'a>, Option<u16>)> {
        let Some(text) = input.formula else {
            return prepare_value(&input.value);
        };
        let holder = if input.array_kind.is_some() {
            Holder::Array
        } else {
            Holder::Cell
        };
        let compiled = compile(text, &mut self.links, &mut self.budget, holder)?;
        // Spec §5.2: the Cached Result follows the rules of a Value; in xls
        // the empty String and Empty are both a blank string (§9.2).
        let (result, format) = match (input.value.text(), &input.value) {
            (_, Value::Empty) => (CachedResult::Empty, None),
            (Some(text), _) => {
                check_string_units(text, "xls")?;
                (CachedResult::String(text), None)
            }
            (None, value) => match prepare_value(value)? {
                (Prepared::Number(n), format) => (CachedResult::Number(n), format),
                (Prepared::BoolErr(value, false), _) => (CachedResult::Bool(value != 0), None),
                (Prepared::BoolErr(code, true), _) => (CachedResult::Error(code), None),
                _ => (CachedResult::Empty, None),
            },
        };
        // Spec §5.2 (#176): xls has no dynamic array, which becomes a classic
        // one.
        let (row, column) = at;
        let array = input.array_at(row, column).map(|(_, range)| range);
        Ok((Prepared::Formula(compiled, result, array), format))
    }

    /// Second pass of [`add_row`](Self::add_row): writes a checked row.
    fn commit_row(&mut self, row: u32, mut checked: CheckedRow<'_>) -> Result<()> {
        for new in checked.new_date_xfs {
            self.styles.xfs.add_date_cell_format(
                new.style,
                new.format,
                new.data,
                &mut self.budget,
            )?;
        }
        let row16: u16 = fit(row, "rw")?;
        let sheet = self.current.as_mut().ok_or_else(Error::no_sheet)?;
        // Before the Cells: those of a range of this row are in it too.
        sheet.arrays.commit();
        let mut records = Vec::with_capacity(checked.cells.len());
        for PreparedCell {
            column,
            style,
            date_format,
            cell,
        } in checked.cells.drain(..)
        {
            let XfLookup::Found(xf) = self.styles.xfs.cell_format(style, date_format) else {
                return Err(Error::unknown_style());
            };
            // [MS-XLS] 2.4.127 Formula: `fFill` for a fill or
            // center-across-selection alignment.
            let fill = self.registry.get(style).is_some_and(|style| {
                matches!(style.h_align, Some(HAlign::Fill | HAlign::CenterContinuous))
            });
            let formula = |result, rgce, extra, units, always_calc| {
                formula_records(FormulaCell {
                    row: row16,
                    column,
                    xf,
                    result,
                    rgce,
                    extra,
                    units,
                    fill,
                    always_calc,
                })
            };
            let cell_records = match (cell, sheet.arrays.at(row, column)) {
                // Spec §9.2: the first Cell of an array has a `PtgExp` too,
                // and the `Array` with its Formula after it.
                (Prepared::Formula(compiled, result, Some(range)), _) => {
                    let exp = ptg_exp(row16, column);
                    let mut records = formula(result, &exp, &[], &[], compiled.volatile)?;
                    let array =
                        array_record(range, &compiled.rgce, &compiled.extra, compiled.volatile)?;
                    records.insert(1, array);
                    records
                }
                (Prepared::Formula(compiled, result, None), _) => formula(
                    result,
                    &compiled.rgce,
                    &compiled.extra,
                    &compiled.units,
                    compiled.volatile,
                )?,
                // Spec §5.2: a Value in the range of an array is the result
                // of its Cell.
                (cell, Some((first_row, first_column))) => {
                    let exp = ptg_exp(fit(first_row, "rw")?, first_column);
                    formula(cell.cached_result(), &exp, &[], &[], false)?
                }
                (Prepared::Empty, None) => {
                    push_blank(&mut records, (row16, column), xf);
                    continue;
                }
                (Prepared::Number(n), None) => {
                    push_number(&mut records, (row16, column), xf, n);
                    continue;
                }
                (Prepared::String(text, runs), None) => {
                    let index = self.strings.add(text, &runs, &mut self.budget)?;
                    vec![
                        Record::new(kind::LABEL_SST)
                            .u16(row16)
                            .u16(column)
                            .u16(xf)
                            .u32(index),
                    ]
                }
                (Prepared::BoolErr(value, error), None) => vec![
                    Record::new(kind::BOOL_ERR)
                        .u16(row16)
                        .u16(column)
                        .u16(xf)
                        .u8(value)
                        .u8(u8::from(error)),
                ],
            };
            records.push(CellRecord::new(column, cell_records));
        }
        self.prepared = recycled(checked.cells);
        sheet.add_row(row, records, &mut self.body, &mut self.budget)
    }

    /// Writes the Workbook to the sink and returns it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if no Sheet was started or none is visible;
    /// [`ErrorKind::InvalidValue`] if a Formula cites a Sheet the Workbook
    /// does not have, located at the first Cell that cites it;
    /// [`ErrorKind::LimitExceeded`] if the file would exceed the 2 GiB of a
    /// version 3 compound file, before writing anything; [`ErrorKind::Io`] if
    /// reading the temporary files or writing the sink fails.
    pub fn finish(mut self) -> Result<W> {
        self.poisoned.check()?;
        self.process.check_finish()?;
        self.close_sheet()?;
        if self.sheets.is_empty() {
            return Err(Error::no_sheet_to_finish());
        }
        let active = self.active.index()?;
        // Spec §5.2: every Sheet a Formula cites must exist.
        let names: Vec<&str> = self.sheets.iter().map(|s| s.name.as_str()).collect();
        self.cited.check(&names)?;
        let mut body = self
            .body
            .into_inner()
            .map_err(|e| Error::io("cannot write a Sheet to a temporary file", e.into_error()))?
            .into_inner();
        body.seek(SeekFrom::Start(0))
            .map_err(|e| Error::io("cannot read a Sheet from a temporary file", e))?;

        let globals = globals(&self.styles, self.sheets.len(), active)?;
        let bound_sheets_len: u64 = self
            .sheets
            .iter()
            .map(|s| bound_sheet(0, s).map(|record| record.len()))
            .sum::<Result<u64>>()?;
        // [MS-XLS] 2.4.63 Country: `iCountryDef` and `iCountryWinIni`.
        let country = Record::new(kind::COUNTRY).u16(COUNTRY_USA).u16(COUNTRY_USA);
        // [MS-XLS] 2.1.7.20.3: `Country *SUPBOOK *LBL … [SHAREDSTRINGS]`.
        let links = self.links.records(&names)?;
        let sst_at = globals.iter().map(Record::len).sum::<u64>()
            + bound_sheets_len
            + country.len()
            + links.iter().map(Record::len).sum::<u64>();
        let globals_len = sst_at + self.strings.sst_len() + self.strings.ext_sst_len() + 4;
        // Only the start of each Sheet is kept: its head is built again,
        // one Sheet at a time, while the stream is written.
        let mut starts = Vec::with_capacity(self.sheets.len());
        let mut start = globals_len;
        for summary in &self.sheets {
            let head_len: u64 = summary.head(start)?.iter().map(Record::len).sum();
            starts.push(start);
            start += head_len + summary.body_len();
        }
        let stream_len = start;
        let sheets = self.sheets;
        let strings = self.strings;
        let workbook = Stream::new("Workbook", stream_len, move |out| {
            let failed = |source| Error::io("cannot write the output", source);
            for record in &globals {
                record.write_to(out).map_err(failed)?;
            }
            for (summary, &start) in sheets.iter().zip(&starts) {
                bound_sheet(start, summary)?.write_to(out).map_err(failed)?;
            }
            country.write_to(out).map_err(failed)?;
            for record in &links {
                record.write_to(out).map_err(failed)?;
            }
            strings.write_to(out, sst_at)?;
            Record::new(kind::EOF).write_to(out).map_err(failed)?;
            for (at, (summary, &start)) in sheets.iter().zip(&starts).enumerate() {
                for record in summary.head(start)? {
                    record.write_to(out).map_err(failed)?;
                }
                copy_sheet(&mut body, summary.cells_len, out)?;
                for record in summary.window(at == active) {
                    record.write_to(out).map_err(failed)?;
                }
                copy_sheet(&mut body, summary.tail_len, out)?;
            }
            Ok(())
        });
        let properties = [
            (
                summary_information::STREAM_NAME,
                summary_information::encode(&self.properties)?,
            ),
            (
                summary_information::DOCUMENT_STREAM_NAME,
                summary_information::encode_document(&self.properties)?,
            ),
        ];
        let mut streams = vec![workbook];
        for (name, bytes) in &properties {
            if let Some(bytes) = bytes {
                streams.push(Stream::new(name, bytes.len() as u64, move |out| {
                    out.write_all(bytes)
                        .map_err(|e| Error::io("cannot write the output", e))
                }));
            }
        }
        let mut out = BufWriter::new(self.sink);
        write_container(&mut out, streams)?;
        let sink = out
            .into_inner()
            .map_err(|e| Error::io("cannot write the output", e.into_error()))?;
        if let Some(rename) = self.rename {
            rename(&sink)?;
        }
        Ok(sink)
    }
}

/// Copies the next `len` bytes of the Sheets in `body` to `out`.
fn copy_sheet(body: impl Read, len: u64, out: &mut (impl Write + ?Sized)) -> Result<()> {
    let failed = |source| Error::io("cannot copy a Sheet to the output", source);
    let copied = io::copy(&mut body.take(len), out).map_err(failed)?;
    if copied == len {
        Ok(())
    } else {
        Err(failed(io::ErrorKind::UnexpectedEof.into()))
    }
}

/// A Cell checked and ready to become records.
enum Prepared<'a> {
    Empty,
    Number(f64),
    /// A String, or the text of a Rich Text with its runs.
    String(&'a str, Vec<FormatRun>),
    BoolErr(u8, bool),
    /// A compiled Formula, its Cached Result and the range of an array
    /// (spec §9.2).
    Formula(formula::Compiled, CachedResult<'a>, Option<CellRange>),
}

impl<'a> Prepared<'a> {
    /// The Value of a Cell in the range of an array, as the Cached Result of
    /// its `Formula`.
    fn cached_result(self) -> CachedResult<'a> {
        match self {
            Prepared::Number(n) => CachedResult::Number(n),
            Prepared::String(text, _) => CachedResult::String(text),
            Prepared::BoolErr(value, false) => CachedResult::Bool(value != 0),
            Prepared::BoolErr(code, true) => CachedResult::Error(code),
            Prepared::Formula(_, result, _) => result,
            Prepared::Empty => CachedResult::Empty,
        }
    }
}

/// A Cell of a row that passed the checks of `add_row`.
struct PreparedCell<'a> {
    column: u16,
    style: StyleId,
    /// The built-in Number Format of a date (spec §5.1).
    date_format: Option<u16>,
    cell: Prepared<'a>,
}

/// The XF a date needs in a Style that has none yet (spec §5.1), added when
/// the row is written.
struct NewDateXf {
    style: StyleId,
    format: u16,
    data: CellXf,
}

/// A row that passed the checks of `add_row`, ready for `commit_row`.
struct CheckedRow<'a> {
    cells: Vec<PreparedCell<'a>>,
    new_date_xfs: Vec<NewDateXf>,
}

/// The record content of a Cell without Formula holding `value` and, for a
/// date, its default built-in Number Format (spec §5.1).
fn prepare_value<'a>(value: &Value<'a>) -> Result<(Prepared<'a>, Option<u16>)> {
    if let Some((serial, format)) = date_serial_and_format(value)? {
        return Ok((Prepared::Number(serial), Some(format)));
    }
    Ok(match value {
        Value::Empty => (Prepared::Empty, None),
        Value::String(text) => {
            check_string_units(text, "xls")?;
            // Spec §9.2: for Excel a LabelSst that points at an empty SST
            // entry is a Cell that is not blank (#74), so an empty String
            // is an empty Cell: a Blank with a Style, nothing without.
            if text.is_empty() {
                (Prepared::Empty, None)
            } else {
                (Prepared::String(text, Vec::new()), None)
            }
        }
        Value::RichText(rich) => prepare_value(&Value::String(rich.text()))?,
        Value::Number(n) => (Prepared::Number(cell::number(*n)?), None),
        Value::Bool(b) => (Prepared::BoolErr(u8::from(*b), false), None),
        Value::Error(e) => (Prepared::BoolErr(cell::error_code(e)?, true), None),
        Value::Date(_) | Value::DateTime(_) | Value::Duration(_) => {
            unreachable!("a date is prepared above")
        }
    })
}

/// The records of the Globals Substream before the `BoundSheet8` records
/// ([MS-XLS] 2.1.7.20.3), with only the mandatory ones, for `sheets` Sheets
/// of which the one at `active` is selected.
fn globals(styles: &Styles, sheets: usize, active: usize) -> Result<Vec<Record>> {
    // [MS-XLS] 2.4.349 WriteAccess: no user name, padded with spaces.
    let mut user_name = xl_unicode_string("")?;
    user_name.resize(WRITE_ACCESS_LEN, b' ');
    let mut records = vec![
        sheet::bof(GLOBALS),
        // [MS-XLS] 2.4.146 InterfaceHdr: `codePage`.
        Record::new(kind::INTERFACE_HDR).u16(CP_WINUNICODE),
        Record::new(kind::MMS).u8(0).u8(0),
        Record::new(kind::INTERFACE_END),
        Record::new(kind::WRITE_ACCESS).bytes(&user_name),
        // Spec §9.2: CodePage 1200, Unicode.
        Record::new(kind::CODE_PAGE).u16(CP_WINUNICODE),
        Record::new(kind::DSF).u16(0),
    ];
    // [MS-XLS] 2.4.241: absent beyond 4,112 Sheets.
    if let Ok(count) = u16::try_from(sheets)
        && count <= MAX_RR_TAB_ID_SHEETS
    {
        let mut tabs = Record::new(kind::RR_TAB_ID);
        for id in 1..=count {
            tabs = tabs.u16(id);
        }
        records.push(tabs);
    }
    records.extend([
        Record::new(kind::WIN_PROTECT).u16(0),
        Record::new(kind::PROTECT).u16(0),
        Record::new(kind::PASSWORD).u16(0),
        Record::new(kind::PROT4_REV).u16(0),
        Record::new(kind::PROT4_REV_PASS).u16(0),
        // [MS-XLS] 2.4.345 Window1.
        Record::new(kind::WINDOW1)
            .u16(0) // xWn
            .u16(0) // yWn
            .u16(WINDOW1_WIDTH) // dxWn
            .u16(WINDOW1_HEIGHT) // dyWn
            .u16(WINDOW1_FLAGS)
            .u16(fit(active, "itabCur")?)
            .u16(0) // itabFirst
            .u16(1) // ctabSel
            .u16(WINDOW1_TAB_RATIO), // wTabRatio
        Record::new(kind::BACKUP).u16(0),
        Record::new(kind::HIDE_OBJ).u16(0),
        // Spec §5.1: always the 1900 Date System.
        Record::new(kind::DATE_1904).u16(0),
        Record::new(kind::CALC_PRECISION).u16(1),
        Record::new(kind::REFRESH_ALL).u16(0),
        Record::new(kind::BOOK_BOOL).u16(0),
    ]);
    records.extend(styles.records()?);
    records.push(Record::new(kind::USES_ELFS).u16(0));
    Ok(records)
}

/// [MS-XLS] 2.4.28 `BoundSheet8` of the worksheet `sheet`, whose BOF is at
/// `start`.
fn bound_sheet(start: u64, sheet: &SheetSummary) -> Result<Record> {
    let state = match sheet.visibility {
        SheetVisibility::Visible => 0,
        SheetVisibility::Hidden => reader::HS_HIDDEN,
        SheetVisibility::VeryHidden => reader::HS_VERY_HIDDEN,
    };
    Ok(Record::new(kind::BOUND_SHEET8)
        .u32(fit(start, "lbPlyPos")?)
        .u8(state) // hsState
        .u8(0) // dt
        .bytes(&record::short_xl_unicode_string(&sheet.name)?))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::test_records::split_records;
    use super::*;
    use crate::ArrayKind;

    /// The records of the Workbook stream of `file`, with their offsets.
    fn workbook_records(file: &[u8]) -> Vec<(usize, u16, Vec<u8>)> {
        let mut container = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
        let mut stream = Vec::new();
        container
            .open_stream("/Workbook")
            .unwrap()
            .read_to_end(&mut stream)
            .unwrap();
        split_records(&stream)
    }

    // [MS-XLS] 2.1.7.20.3: `Country *SUPBOOK … [SHAREDSTRINGS]`, and the
    // offsets of the Sheets account for the new records.
    #[test]
    fn links_go_after_country_and_keep_the_offsets() {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        writer.start_sheet("A", &[]).unwrap();
        writer
            .add_row(0, [(0, CellInput::new("text"))], None)
            .unwrap();
        writer.start_sheet("Later", &[]).unwrap();
        writer
            .links
            .xti("later", "LATER", &mut writer.budget)
            .unwrap();
        writer.links.xti("A", "Later", &mut writer.budget).unwrap();
        let records = workbook_records(&writer.finish().unwrap());
        let kinds: Vec<u16> = records.iter().map(|(_, kind, _)| *kind).collect();
        let country = kinds.iter().position(|&k| k == kind::COUNTRY).unwrap();
        assert_eq!(
            kinds[country + 1..country + 4],
            [kind::SUP_BOOK, kind::EXTERN_SHEET, kind::SST]
        );
        assert_eq!(records[country + 1].2, [2, 0, 0x01, 0x04]);
        assert_eq!(
            records[country + 2].2,
            [2, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0]
        );
        // Each BoundSheet8 points at the BOF of its Sheet.
        let offsets: Vec<usize> = records.iter().map(|(at, _, _)| *at).collect();
        for (_, _, data) in records
            .iter()
            .filter(|(_, kind, _)| *kind == kind::BOUND_SHEET8)
        {
            let start = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
            let index = offsets.binary_search(&start).unwrap();
            assert_eq!(records[index].1, kind::BOF);
        }
    }

    // [MS-XLS] 2.4.345 Window1, 2.4.346 Window2: the active Sheet, the only
    // selected one, is the one asked for, or the first visible: two selected
    // Sheets would be a group.
    #[test]
    fn only_the_active_sheet_is_selected() {
        use SheetVisibility::{Hidden, VeryHidden, Visible};
        for (asked, active) in [(None, 2), (Some("D"), 3)] {
            let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
            for (name, visibility) in [
                ("A", Hidden),
                ("B", VeryHidden),
                ("C", Visible),
                ("D", Visible),
            ] {
                let options = SheetOptions::default()
                    .visibility(visibility)
                    .active(asked == Some(name));
                writer.start_sheet(name, options).unwrap();
            }
            let records = workbook_records(&writer.finish().unwrap());
            let of = |wanted: u16| {
                records
                    .iter()
                    .filter(move |(_, kind, _)| *kind == wanted)
                    .map(|(_, _, data)| data)
            };
            let window1 = of(kind::WINDOW1).next().unwrap();
            assert_eq!(window1[10..12], [active, 0]);
            let selected: Vec<bool> = of(kind::WINDOW2).map(|data| data[1] & 2 != 0).collect();
            let expected: Vec<bool> = (0..4).map(|at| at == active).collect();
            assert_eq!(selected, expected);
            let states: Vec<u8> = of(kind::BOUND_SHEET8).map(|data| data[4]).collect();
            assert_eq!(states, [1, 2, 0, 0]);
        }
    }

    // Spec §9.2: `itabFirst` and `itabLast` of an `XTI` ([MS-XLS] 2.5.344)
    // are `i16`, so `start_sheet` refuses the 32,768th Sheet at once and the
    // Writer stays usable. The Sheets before it skip the check of the names,
    // which would compare every pair.
    #[test]
    fn start_sheet_refuses_more_than_32767_sheets() {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        for i in 0..32_766 {
            let digit = writer.styles.digit();
            let sheet = Sheet::new(format!("S{i}"), &[], 64, digit).unwrap();
            writer.current = Some(sheet);
            writer.close_sheet().unwrap();
        }
        writer.start_sheet("Last", &[]).unwrap();
        let error = writer.start_sheet("Over", &[]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!(writer.current.as_ref().map(Sheet::name), Some("Last"));
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }

    // Spec §8.2: a refused row has no effect, so it leaves no `XTI`
    // ([MS-XLS] 2.5.344) that would point at no Sheet (`itab` = -1, §9.2).
    #[test]
    fn a_refused_row_leaves_no_links() {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        writer.start_sheet("A", &[]).unwrap();
        let used = writer.budget.used();
        // The reference is beyond the grid of xls.
        let beyond = CellInput::new(1.0).with_formula("=Missing!A70000");
        let error = writer.add_row(0, [(0, beyond)], None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        // The Formula compiles, another Cell of the row is refused.
        let cells = [
            (0, CellInput::new(1.0).with_formula("=Other!A1")),
            (1, CellInput::new(f64::NAN)),
        ];
        let error = writer.add_row(0, cells, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        // The row buffer stays, for the next row.
        assert_eq!(writer.budget.used(), used + writer.prepared_charge.bytes());
        let records = workbook_records(&writer.finish().unwrap());
        assert!(
            !records
                .iter()
                .any(|(_, kind, _)| *kind == kind::SUP_BOOK || *kind == kind::EXTERN_SHEET)
        );
    }

    // Spec §10: the range of an array Formula counts in the Memory Budget
    // while rows can still be in it.
    #[test]
    fn an_open_array_range_counts_in_the_memory_budget() {
        let used = |kind: Option<ArrayKind>| {
            let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
            writer.start_sheet("A", &[]).unwrap();
            let mut input = CellInput::new(1.0).with_formula("=1");
            input.array_kind = kind;
            writer.add_row(0, [(0, input)], None).unwrap();
            writer.budget.used()
        };
        assert!(used(Some(ArrayKind::Classic)) >= used(None) + size_of::<CellRange>());
    }

    // Spec §9.2: without Formulas citing other Sheets there is neither
    // [MS-XLS] 2.4.271 SupBook nor 2.4.106 ExternSheet.
    #[test]
    fn without_links_there_is_no_supbook() {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        writer.start_sheet("A", &[]).unwrap();
        let records = workbook_records(&writer.finish().unwrap());
        assert!(
            !records
                .iter()
                .any(|(_, kind, _)| *kind == kind::SUP_BOOK || *kind == kind::EXTERN_SHEET)
        );
    }
}
