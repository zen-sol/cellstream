//! Streaming Write of an ods (ODF 1.4 Parts 2 and 3; spec §9.3).
//!
//! The body of `content.xml` goes deflated to a temporary file while the
//! rows come; [`finish`](Writer::finish) writes the [`Package`], where
//! `content.xml` has the automatic styles deflated before the body, which is
//! not compressed again (spec §9.3, Q13, #42).

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::marker::PhantomData;
use std::mem::take;

use flate2::Compression;

use super::CONTENT;
use super::meta::{LAYOUT, META};
use super::package::{Package, StartKey};
use super::page_layout::{self, ORIENTATIONS, master_page};
use super::settings::SETTINGS;
use super::styles::STYLES;
use super::text_styles::TextStyles;
use crate::arrays::ArrayRanges;
use crate::cited_sheets::CitedSheet;
use crate::cited_sheets::CitedSheets;
use crate::columns::{DigitWidth, FrozenPanes};
use crate::error::Poison;
use crate::formula::{self, WrittenFormula};
use crate::grid::{GRID, MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget, recycled};
use crate::merges::MergedRanges;
use crate::number_format::date_kind;
use crate::number_format::ods::{approximate_style, boolean_style, data_style, default_style};
use crate::number_text::number_text;
use crate::options::ActiveSheet;
use crate::process::{Owned, Process};
use crate::reader::WidthRange;
use crate::serial::{DateKind, date_serial_and_format, duration_serial};
use crate::sheet_name::same_caseless;
use crate::style::StyleRegistry;
use crate::temp::TempFile;
use crate::value::check_finite;
use crate::xlsx::append::{read as xlsx_read, read_option, write_option};
use crate::xml::{check_xml_text, push_attribute, push_text};
use crate::zip_archive::Deflated;
use crate::{
    CellInput, CellRange, Date, DocumentProperties, Duration, Error, ErrorKind, ErrorValue, Font,
    Format, Location, PageOrientation, Result, SheetOptions, SheetVisibility, Style, StyleFidelity,
    StyleId, Value, WriteOptions,
};

/// The XML declaration of every part (spec §9.3).
pub(super) const DECLARATION: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
/// The row of a table without rows.
const EMPTY_ROW: &str = "<table:table-row><table:table-cell/></table:table-row>";
/// Bytes kept for a Sheet until `finish` besides its name.
const SHEET_ESTIMATE: usize = 64;
/// Bytes of a merged range in the queue of the ranges no row has reached,
/// besides those of [`MergedRanges`] (spec §5.5).
const PENDING_ESTIMATE: usize = 48;
/// Bytes kept for an automatic column style until `finish`.
const COLUMN_STYLE_ESTIMATE: usize = 16;
/// Bytes kept for a cell style with a default data style until `finish`.
const DEFAULT_STYLE_ESTIMATE: usize = 64;

/// The parts in their order; `settings.xml` is not in every ods.
const PARTS: [&str; 4] = [STYLES, CONTENT, META, SETTINGS];

/// As Excel writes it, so that `*` and `?` stay wildcards when a Formula is
/// recalculated (spec §9.3, #856).
const CALCULATION_SETTINGS: &str = r#"<table:calculation-settings table:case-sensitive="false" table:search-criteria-must-apply-to-whole-cell="true" table:use-wildcards="true" table:use-regular-expressions="false" table:automatic-find-labels="false"/>"#;

/// The namespaces of the document parts (ODF 1.4 Part 3 §3.1.3, Table 1).
fn namespaces() -> String {
    use super::{FO_NS, NUMBER_NS, OF_NS, OFFICE_NS, STYLE_NS, SVG_NS, TABLE_NS, TEXT_NS};
    format!(
        " xmlns:office=\"{OFFICE_NS}\" xmlns:style=\"{STYLE_NS}\" xmlns:text=\"{TEXT_NS}\" \
         xmlns:table=\"{TABLE_NS}\" xmlns:number=\"{NUMBER_NS}\" xmlns:fo=\"{FO_NS}\" \
         xmlns:svg=\"{SVG_NS}\" xmlns:of=\"{OF_NS}\""
    )
}

/// The function that renames the output of
/// [`create_path`](crate::create_path) at `finish`.
type Rename<W> = Box<dyn FnOnce(&W) -> Result<()> + Send>;

/// Streaming Write of an ods Workbook.
///
/// The rows go deflated to a temporary file in
/// [`WriteOptions::temp_dir`]; [`finish`](Self::finish), which is
/// mandatory, writes the whole package to the sink. Every limit is checked
/// in the method that would break it, before anything is written: the
/// Writer stays usable.
///
/// # Examples
///
/// ```
/// use cellstream::WriteOptions;
///
/// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let bytes = writer.finish()?;
/// assert_eq!(&bytes[30..38], b"mimetype");
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Writer<W: Write> {
    sink: W,
    rename: Option<Rename<W>>,
    budget: MemoryBudget,
    /// The deflate level of every entry.
    level: Compression,
    /// Of the password, if there is one.
    start_key: Option<StartKey>,
    /// The body of `content.xml`, the `table:table` of the Sheets, deflated.
    body: Deflated<BufWriter<Owned<TempFile>>>,
    process: Process,
    /// The bytes written to `body`.
    body_len: u64,
    /// The names of the Sheets, the current one last.
    sheets: Vec<String>,
    /// The table style of each of `sheets`.
    table_styles: Vec<TableStyle>,
    /// The frozen panes of each of `sheets`.
    frozen_panes: Vec<FrozenPanes>,
    active: ActiveSheet,
    current: Option<Sheet>,
    /// The XML of the row being written, reused.
    row: String,
    /// Bytes of `row` reserved in the Memory Budget.
    row_reserved: usize,
    /// The checked Cells of the row being written, reused across rows.
    prepared: Vec<(u16, CellName, Ready)>,
    /// The capacity of `prepared` in the Memory Budget.
    prepared_charge: Charge,
    /// The heap bytes of the Cells in `prepared`, given back with the row.
    cells_charge: Charge,
    fidelity: StyleFidelity,
    /// The registered Styles: [`StyleId`] `n` is the automatic style `cen`.
    registry: StyleRegistry,
    /// Each automatic style, by [`StyleId`]; the default is not written.
    cell_styles: Vec<CellStyle>,
    /// The data styles of the Number Formats: `Nn` for [`StyleId`] `n`.
    data_styles: String,
    /// The capacities of `cell_styles`, `data_styles` and `fonts` in the
    /// Memory Budget; their strings are reserved apart.
    style_charges: [Charge; 3],
    /// The cell styles with a default data style the Cells named so far,
    /// in order of first use.
    default_order: Vec<CellName>,
    defaults: HashSet<CellName>,
    /// The fonts the automatic styles name, each once, in order.
    fonts: Vec<String>,
    /// The widths in pixels of the automatic column styles: `con` is
    /// the width at `n - 1`, each once, in order of first use.
    column_styles: Vec<u16>,
    /// The Normal font, the one of the default style of the cells (spec
    /// §5.4), with its name and size.
    normal: Font,
    /// The automatic styles of the runs of the Rich Texts.
    texts: TextStyles,
    /// The digits of the Normal font.
    digit: DigitWidth,
    /// The Sheets the Formulas cite, checked at `finish` (spec §5.2).
    cited: CitedSheets,
    /// Written to `meta.xml`.
    properties: DocumentProperties,
    poisoned: Poison,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

/// The automatic style of a table (§17.15, §19.501, §20.416).
#[derive(Clone, Copy, Default, PartialEq)]
struct TableStyle {
    hidden: bool,
    orientation: Option<PageOrientation>,
}

impl TableStyle {
    fn of(options: SheetOptions<'_>) -> Self {
        Self {
            // ods has no very hidden Sheet (spec §9.3).
            hidden: options.visibility != SheetVisibility::Visible,
            orientation: options.page_orientation,
        }
    }

    /// `ta1` of a shown table and `ta2` of a hidden one, and after it the
    /// name of its master page.
    fn name(self) -> String {
        let name = if self.hidden { "ta2" } else { "ta1" };
        name.to_owned() + self.orientation.map_or("", master_page)
    }

    /// Appends the `style:style` of each style of `used`, and always the
    /// default one, `ta1`: `OpenSpout` 4.33 does not read a table without a
    /// style (spec §9.3).
    fn push_all(xml: &mut String, used: &[Self]) {
        for hidden in [false, true] {
            for orientation in [None].into_iter().chain(ORIENTATIONS.map(Some)) {
                let style = Self {
                    hidden,
                    orientation,
                };
                if style != Self::default() && !used.contains(&style) {
                    continue;
                }
                let _ = write!(
                    xml,
                    "<style:style style:name=\"{}\" style:family=\"table\"",
                    style.name()
                );
                if let Some(orientation) = orientation {
                    let master = master_page(orientation);
                    let _ = write!(xml, " style:master-page-name=\"{master}\"");
                }
                let _ = write!(
                    xml,
                    "><style:table-properties table:display=\"{}\"/></style:style>",
                    !hidden
                );
            }
        }
    }
}

/// The Sheet being written.
#[derive(Default)]
struct Sheet {
    /// The last row given to `add_row`, written or not.
    last_row: Option<u32>,
    /// The first row the table does not hold yet.
    next_row: u32,
    /// The merged ranges declared, for the checks of spec §5.5.
    merges: MergedRanges,
    /// The merged ranges no row has reached yet, by first row and column.
    pending: BTreeMap<(u32, u16), CellRange>,
    /// The merged ranges that cover the last row reached, by first column.
    active: Vec<CellRange>,
    /// The ranges of the array Formulas, for the checks of spec §5.2.
    arrays: ArrayRanges,
}

impl Sheet {
    /// Spec §5.5: a row in a merged range holds its anchors and covered
    /// Cells even without Cells to write.
    fn in_a_merge(&self, row: u32) -> bool {
        self.active
            .iter()
            .chain(
                self.pending
                    .range(..=(row, MAX_COLUMN))
                    .map(|(_, range)| range),
            )
            .any(|range| range.last_row() >= row)
    }

    /// Moves to `active` the merged ranges that cover `row`, not before the
    /// rows already reached.
    fn reach(&mut self, row: u32) {
        self.active.retain(|range| range.last_row() >= row);
        while let Some(entry) = self.pending.first_entry() {
            if entry.key().0 > row {
                break;
            }
            let range = entry.remove();
            if range.last_row() >= row {
                let at = self
                    .active
                    .partition_point(|other| other.first_column() < range.first_column());
                self.active.insert(at, range);
            }
        }
    }
}

impl<W: Write> std::fmt::Debug for Writer<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ods::Writer")
            .field("sheets", &self.sheets.len())
            .field("poisoned", &self.poisoned.is_poisoned())
            .finish_non_exhaustive()
    }
}

impl<W: Write> Writer<W> {
    /// A Writer of an ods Workbook to `sink`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if the Memory Budget is below 1 MiB, the options
    /// declare another File Format, the compression level is not from 1 to 9
    /// or the password is empty; [`ErrorKind::LimitExceeded`] for a
    /// [`WriteOptions::password`] that is too long; the same or
    /// [`ErrorKind::InvalidValue`] for Document Properties outside the
    /// limits of [`DocumentProperties`](crate::DocumentProperties), or with
    /// a character that XML 1.0 cannot hold, as for the name of
    /// [`WriteOptions::normal_font`]; [`ErrorKind::Io`] if the
    /// temporary file of the body cannot be created in
    /// [`WriteOptions::temp_dir`].
    pub fn create(sink: W, options: WriteOptions) -> Result<Self> {
        Format::Ods.check_declared(options.common.format)?;
        options.check_password(Format::Ods)?;
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        let level = options.deflate_level()?;
        options.properties.validate()?;
        LAYOUT.check(&options.properties)?;
        let font = options.normal_style()?.unwrap_or_default().font;
        let name = font.name.unwrap_or_else(|| DEFAULT_FONT.into());
        check_font_name(&name)?;
        let normal = Font {
            name: Some(name),
            size: Some(font.size.unwrap_or(DEFAULT_SIZE)),
            ..Font::default()
        };
        let registry = StyleRegistry::new(&mut budget)?;
        let dir = options.common.temp_dir(options.common.password.is_some());
        Ok(Self {
            sink,
            rename: None,
            budget,
            level,
            start_key: options.common.password().map(StartKey::of),
            body: Deflated::new(BufWriter::new(Owned::new(dir.file()?)), level),
            process: Process::current(),
            body_len: 0,
            sheets: Vec::new(),
            table_styles: Vec::new(),
            frozen_panes: Vec::new(),
            active: ActiveSheet::default(),
            current: None,
            row: String::new(),
            row_reserved: 0,
            prepared: Vec::new(),
            prepared_charge: Charge::default(),
            cells_charge: Charge::default(),
            fidelity: options.style_fidelity,
            registry,
            cell_styles: vec![CellStyle::default()],
            data_styles: String::new(),
            style_charges: Default::default(),
            default_order: Vec::new(),
            defaults: HashSet::new(),
            fonts: Vec::new(),
            column_styles: Vec::new(),
            texts: TextStyles::new(&normal, options.style_fidelity, "T".to_owned()),
            digit: DigitWidth::of_font(&normal),
            normal,
            cited: CitedSheets::default(),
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
    /// Each Style becomes an automatic cell style of `content.xml` (spec
    /// §9.3), with the properties of the fixed table of spec §5.3: with
    /// [`StyleFidelity::Approximate`](crate::StyleFidelity::Approximate) the
    /// attributes ods cannot hold are approximated.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for an attribute no File Format accepts,
    /// an empty font name, a character that XML 1.0 cannot hold in the font
    /// name, or, with [`StyleFidelity::Strict`](crate::StyleFidelity::Strict),
    /// an attribute ods can only approximate or a Number Format outside the
    /// subset ods can hold (spec §5.3.1), or, with any Style Fidelity, a
    /// Number Format that is malformed or with a character that XML 1.0
    /// cannot hold.
    pub fn add_style(&mut self, style: Style) -> Result<StyleId> {
        self.guard(|this| {
            if let Some(id) = this.registry.find(&style)? {
                return Ok(id);
            }
            if let Some(name) = &style.font.name {
                check_font_name(name)?;
            }
            let index = this.cell_styles.len();
            let mut general = false;
            let data_style = match &style.number_format {
                Some(format) => {
                    check_xml_text("Number Format", format)?;
                    let name = format!("N{index}");
                    let xml = if this.fidelity == StyleFidelity::Strict {
                        data_style(format, &name)?
                    } else if let Some(xml) = approximate_style(format, &name)? {
                        xml
                    } else {
                        general = true;
                        data_style("General", &name)?
                    };
                    Some((xml, name))
                }
                None => None,
            };
            let properties = crate::style::ods::properties(&style, this.fidelity)?;
            let new_font = style
                .font
                .name
                .clone()
                .filter(|name| !this.fonts.contains(name));
            let strings = properties.capacity()
                + new_font.as_ref().map_or(0, String::capacity)
                + data_style.as_ref().map_or(0, |(_, name)| name.capacity());
            this.budget.reserve(strings)?;
            let (data_len, fonts_len) = (this.data_styles.len(), this.fonts.len());
            let [cells, data, fonts] = &mut this.style_charges;
            let budget = &mut this.budget;
            let result = (|| {
                let data_style = match data_style {
                    Some((xml, name)) => {
                        data.push_str(&mut this.data_styles, &xml, budget)?;
                        Some(name)
                    }
                    None => None,
                };
                if let Some(font) = new_font {
                    fonts.push(&mut this.fonts, font, budget)?;
                }
                let cell_style = CellStyle {
                    data_style,
                    date_kind: style.number_format.as_deref().and_then(date_kind),
                    general,
                    properties,
                };
                cells.push(&mut this.cell_styles, cell_style, budget)?;
                this.registry.add(style, budget)
            })();
            if result.is_err() {
                // The capacities stay charged; the strings go.
                this.data_styles.truncate(data_len);
                this.fonts.truncate(fonts_len);
                this.cell_styles.truncate(index);
                this.budget.release(strings);
            }
            result
        })
    }

    /// Merges the Cells of `range` in the current Sheet, before its first
    /// row is written: ods holds the merged ranges in the rows (spec §5.5,
    /// §9.3).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] without a Sheet or after a row of the range;
    /// [`ErrorKind::LimitExceeded`] for a range of one Cell, outside the grid
    /// or overlapping one already declared; [`ErrorKind::InvalidValue`] for a
    /// range that shares a Cell with an array Formula.
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        self.guard(|this| {
            let location = this.location();
            let sheet = this.current.as_mut().ok_or_else(Error::no_sheet)?;
            sheet
                .merges
                .check(range, sheet.last_row, GRID)
                .and_then(|()| sheet.arrays.check_merge(range))
                .map_err(|e| e.with_location(location))?;
            this.budget.reserve(PENDING_ESTIMATE)?;
            if let Err(error) = sheet.merges.add(range, &mut this.budget) {
                this.budget.release(PENDING_ESTIMATE);
                return Err(error);
            }
            sheet
                .pending
                .insert((range.first_row(), range.first_column()), range);
            Ok(())
        })
    }

    /// Starts a new Sheet named `name`, closing the previous one, with its
    /// [`SheetOptions`], or the column widths alone as (column, width in
    /// characters) pairs (spec §5.4): each width becomes an automatic column
    /// style, 0 a hidden column. A default width is the one of every column
    /// after the last with a width of its own, so they read back as explicit
    /// too; Excel takes it as the default, and a Reader does, only if they
    /// are more than half of the grid.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a name that is empty, already used,
    /// regardless of case, or with a character that XML 1.0 cannot hold
    /// (spec §9.0), or a width that is not a number from 0 to 255;
    /// [`ErrorKind::LimitExceeded`] for a column beyond 16,384 or frozen
    /// panes that leave no row or no column to scroll;
    /// [`ErrorKind::Usage`] for a column given twice; [`ErrorKind::Io`] if
    /// writing the temporary file fails.
    pub fn start_sheet<'a>(
        &mut self,
        name: &str,
        options: impl Into<SheetOptions<'a>>,
    ) -> Result<()> {
        let options = options.into();
        self.guard(|this| {
            check_xml_text("Sheet name", name)?;
            check_name(name, this.sheets.iter().map(String::as_str))?;
            let default = this.digit.check_options(options, GRID)?;
            this.active.add(options)?;
            let runs = this.digit.runs(options.column_widths, default);
            let new_styles = runs
                .iter()
                .map(|run| run.pixels)
                .chain((default != this.digit.default_pixels()).then_some(default))
                .filter(|&px| px != 0 && !this.column_styles.contains(&px))
                .count();
            this.budget
                .reserve(name.len() + SHEET_ESTIMATE + new_styles * COLUMN_STYLE_ESTIMATE)?;
            this.close_sheet()?;
            let mut xml = String::from("<table:table table:name=\"");
            push_attribute(&mut xml, name);
            let style = TableStyle::of(options);
            let _ = write!(xml, "\" table:style-name=\"{}\">", style.name());
            this.push_columns(&mut xml, &runs, default);
            this.write_body(xml.as_bytes())?;
            this.sheets.push(name.to_owned());
            this.table_styles.push(style);
            this.frozen_panes.push(options.frozen_panes);
            this.current = Some(Sheet::default());
            Ok(())
        })
    }

    /// Appends the `table:table-column` elements of a table with the
    /// widths of `runs`, and `default` pixels for the other columns (spec
    /// §5.4, §9.3): they cover the grid, since the schema of `table:table`
    /// (ODF 1.4 Part 3 §9.1.2) asks for at least one.
    fn push_columns(&mut self, xml: &mut String, runs: &[WidthRange], default: u16) {
        let other = Some(default).filter(|&px| px != self.digit.default_pixels());
        let mut next: u32 = 0;
        for &WidthRange {
            first,
            last,
            pixels: px,
        } in runs
        {
            self.push_column(xml, other, u32::from(first) - next);
            self.push_column(xml, Some(px), u32::from(last - first) + 1);
            next = u32::from(last) + 1;
        }
        self.push_column(xml, other, u32::from(MAX_COLUMN) + 1 - next);
    }

    /// Appends the `table:table-column` of `count` columns, if any: a width
    /// in pixels has its automatic column style (§9.1.6), and a hidden
    /// column `table:visibility="collapse"` (§19.749.2).
    fn push_column(&mut self, xml: &mut String, pixels: Option<u16>, count: u32) {
        if count == 0 {
            return;
        }
        xml.push_str("<table:table-column");
        match pixels {
            None => {}
            // #531: no style, since the schema refuses a width of 0.
            Some(0) => xml.push_str(" table:visibility=\"collapse\""),
            Some(px) => {
                let styles = &mut self.column_styles;
                let index = styles.iter().position(|&p| p == px).unwrap_or_else(|| {
                    styles.push(px);
                    styles.len() - 1
                });
                let _ = write!(xml, " table:style-name=\"co{}\"", index + 1);
            }
        }
        push_repeated(xml, "columns", count);
        xml.push_str("/>");
    }

    /// Writes the end of the current Sheet; a table without rows gets one
    /// empty row, since the schema of ODF 1.4 Part 3 §9.1.2 asks for at
    /// least one.
    fn close_sheet(&mut self) -> Result<()> {
        // Spec §5.5: the rows of the merged ranges after the last row.
        let end = self.current.as_ref().map_or(0, |sheet| {
            sheet
                .active
                .iter()
                .chain(sheet.pending.values())
                .map(|range| range.last_row() + 1)
                .max()
                .unwrap_or(0)
        });
        self.fill_rows(end)?;
        let Some(mut sheet) = self.current.take() else {
            return Ok(());
        };
        self.budget
            .release(sheet.merges.ranges().len() * PENDING_ESTIMATE);
        sheet.merges.release(&mut self.budget);
        sheet.arrays.release(&mut self.budget);
        if sheet.next_row == 0 {
            self.write_body(EMPTY_ROW.as_bytes())?;
        }
        self.write_body(b"</table:table>")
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
    /// From 1900 on, a Date or a `DateTime` whose Number Format is not a
    /// date, and any Duration whose Number Format is not a time, are written
    /// as their serial and read back as a Number: Excel would ignore the
    /// format otherwise. A negative Duration is written in days, as Excel
    /// does, and reads back at the precision of an `f64`; so a negative
    /// Number whose Number Format is a time reads back as a Duration.
    ///
    /// The runs of a Rich Text next to each other with the same Font read
    /// back as one.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] without a Sheet, for a row not after the previous
    /// one, columns not increasing or a [`StyleId`] of another Writer or of a
    /// Reader; [`ErrorKind::LimitExceeded`] beyond 1,048,576 rows or
    /// 16,384 columns; [`ErrorKind::InvalidValue`] for a Number that is not
    /// finite, a String with a character that XML 1.0 cannot hold, an
    /// Error Value outside the 7 codes of OpenFormula, or a Formula outside
    /// the grammar of Canonical Formula Syntax or with `#GETTING_DATA`;
    /// [`ErrorKind::LimitExceeded`] also for a Formula beyond the limits of
    /// Excel; [`ErrorKind::Io`] if writing the temporary file fails. For the
    /// Font of a run of a Rich Text, the errors of
    /// [`add_style`](Self::add_style). For an
    /// array Formula, [`ErrorKind::Usage`] for a kind without a Formula or a
    /// range without a kind, [`ErrorKind::InvalidValue`] for a range that
    /// starts at another Cell and [`ErrorKind::LimitExceeded`] for one
    /// outside the grid; [`ErrorKind::InvalidValue`] also for a Formula in
    /// the range of an array Formula, or an array Formula that shares a Cell
    /// with another or with a merged range.
    pub fn add_row<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        row_style: Option<StyleId>,
    ) -> Result<()> {
        let result = self.guard(|this| {
            // Spec §8.2: a refused row has no effect, so the text styles its
            // runs added go.
            let texts = this.texts.mark();
            let written = this.write_row(row, cells, row_style);
            if written.is_err() {
                this.texts.truncate(texts, &mut this.budget);
            }
            written
        });
        self.cells_charge.clear(&mut self.budget);
        result
    }

    fn write_row<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        row_style: Option<StyleId>,
    ) -> Result<()> {
        let location = self.location().with_row(row);
        let sheet = self.current.as_mut().ok_or_else(Error::no_sheet)?;
        if row > MAX_ROW {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "row beyond the 1,048,576 rows of ods",
            )
            .with_location(location));
        }
        if sheet.last_row.is_some_and(|last| row <= last) {
            return Err(Error::rows_out_of_order().with_location(location));
        }
        let merged = sheet.in_a_merge(row);
        let row_style = self.registry.own(row_style, &location)?;
        // First pass: check every Cell, change nothing.
        let mut prepared = recycled(take(&mut self.prepared));
        let mut previous: Option<u16> = None;
        sheet.arrays.start_row(sheet.last_row);
        for (column, mut input) in cells {
            // Only for an error: a Location is a String to copy.
            let at = |error: Error| error.with_location(location.clone().with_column(column));
            if previous.is_some_and(|p| column <= p) {
                return Err(at(Error::columns_out_of_order()));
            }
            previous = Some(column);
            if column > MAX_COLUMN {
                return Err(at(Error::new(
                    ErrorKind::LimitExceeded,
                    "column beyond the 16,384 columns of ods",
                )));
            }
            let style = self.registry.own(input.style, &location).map_err(at)?;
            let style = style.or(row_style);
            let style = style.unwrap_or(StyleId::DEFAULT);
            let cell_style = style.index().and_then(|i| self.cell_styles.get(i));
            // Spec §5.3.1 (Q28, D6): without a Number Format, a date or a
            // Bool takes the default data style of its kind, and so does a
            // date whose format, of its type, ods cannot hold.
            let kind = DefaultKind::of(&input.value).filter(|_| {
                self.registry
                    .get(style)
                    .is_some_and(|s| s.number_format.is_none())
                    || cell_style.is_some_and(|s| s.general && s.same_type(&input.value))
            });
            let serial = match input.value {
                // Spec §9.3 (#433): Excel reads a negative `time` as an
                // error, and writes a negative Duration in days.
                Value::Duration(duration) if duration.as_micros() < 0 => {
                    Some(duration_serial(duration))
                }
                _ => cell_style.and_then(|style| style.serial_of(&input.value)),
            };
            if let Some(serial) = serial {
                input.value = Value::Number(serial);
            }
            let mut cell = sheet
                .arrays
                .take((row, column), &input, GRID, &sheet.merges, &mut self.budget)
                .and_then(|()| {
                    let in_array = sheet.arrays.at(row, column).is_some();
                    prepare(&input, (row, column), in_array)
                })
                .map_err(at)?;
            // Not of a Formula, whose Cached Result is the plain text, nor
            // of a Rich Text without text, an empty Cell (spec §5.1).
            if let (Prepared::String(text), Value::RichText(rich), None) =
                (&mut cell.value, &input.value, &cell.formula)
            {
                let font = self.registry.get(style).map(|style| &style.font);
                let runs = self.texts.paragraphs(rich, font, &mut self.budget);
                *text = runs.map_err(at)?;
            }
            let name = CellName { style, kind };
            // Spec §9.3: an empty Cell is written only with a Style.
            if cell.formula.is_some()
                || !matches!(cell.value, Prepared::Empty)
                || style != StyleId::DEFAULT
            {
                self.cells_charge
                    .add(&mut self.budget, cell.bytes())
                    .map_err(at)?;
                self.prepared_charge
                    .push(&mut prepared, (column, name, cell), &mut self.budget)
                    .map_err(at)?;
            }
        }
        // Spec §5.2: the Sheets the Formulas cite, checked at `finish`.
        let sheet = self.sheets.len().saturating_sub(1);
        self.cited.add_row(
            (sheet, row),
            prepared.iter().map(|(column, _, cell)| {
                let sheets = cell.formula.as_ref().map(|f| f.sheets.as_slice());
                (*column, sheets.unwrap_or_default())
            }),
            &mut self.budget,
        )?;
        self.add_defaults(&prepared)?;
        let write = !prepared.is_empty() || merged;
        if write {
            self.write_checked_row(row, &prepared)?;
        }
        self.prepared = recycled(prepared);
        if let Some(sheet) = self.current.as_mut() {
            sheet.last_row = Some(row);
            sheet.arrays.commit();
            if write {
                sheet.next_row = row + 1;
            }
        }
        Ok(())
    }

    /// Adds the cell styles with a default data style that the Cells of
    /// `prepared` are the first to name.
    fn add_defaults(&mut self, prepared: &[(u16, CellName, Ready)]) -> Result<()> {
        for &(_, name, _) in prepared {
            if name.kind.is_some() && !self.defaults.contains(&name) {
                self.budget.reserve(DEFAULT_STYLE_ESTIMATE)?;
                self.defaults.insert(name);
                self.default_order.push(name);
            }
        }
        Ok(())
    }

    /// Writes row `row`, its Cells checked, after the rows before it.
    fn write_checked_row(&mut self, row: u32, prepared: &[(u16, CellName, Ready)]) -> Result<()> {
        self.fill_rows(row)?;
        let active = self.current.as_mut().map_or_else(Vec::new, |sheet| {
            sheet.reach(row);
            std::mem::take(&mut sheet.active)
        });
        self.serialize_row(row, prepared, &active);
        if let Some(sheet) = self.current.as_mut() {
            sheet.active = active;
        }
        self.write_row_buffer()
    }

    /// Writes the rows from the first the table does not hold yet up to
    /// `until`, excluded, without Cells to write: an empty row where no
    /// merged range covers them, otherwise their anchors and covered Cells
    /// (spec §5.5, §9.3), equal rows as one with
    /// `table:number-rows-repeated` (ODF 1.4 Part 3 §19.685).
    fn fill_rows(&mut self, until: u32) -> Result<()> {
        let Some(mut sheet) = self.current.take() else {
            return Ok(());
        };
        let result = self.fill_sheet_rows(&mut sheet, until);
        self.current = Some(sheet);
        result
    }

    fn fill_sheet_rows(&mut self, sheet: &mut Sheet, until: u32) -> Result<()> {
        let mut row = sheet.next_row;
        while row < until {
            sheet.reach(row);
            // `reach` leaves only the ranges that start after `row`.
            let next_start = sheet
                .pending
                .first_key_value()
                .map_or(until, |(&(first, _), _)| first.min(until));
            let count = if sheet.active.is_empty() {
                next_start - row
            } else if sheet.active.iter().any(|range| range.first_row() == row) {
                1
            } else {
                sheet
                    .active
                    .iter()
                    .map(|range| range.last_row() + 1)
                    .min()
                    .unwrap_or(next_start)
                    .min(next_start)
                    - row
            };
            let xml = &mut self.row;
            xml.clear();
            xml.push_str("<table:table-row");
            push_repeated(xml, "rows", count);
            xml.push('>');
            if sheet.active.is_empty() {
                xml.push_str("<table:table-cell/>");
            } else {
                let end = sheet
                    .active
                    .last()
                    .map_or(0, |range| u32::from(range.last_column()) + 1);
                push_gap(xml, row, &sheet.active, 0, end);
            }
            xml.push_str("</table:table-row>");
            self.write_row_buffer()?;
            row += count;
            // A row refused leaves the rows written so far.
            sheet.next_row = row;
        }
        sheet.next_row = sheet.next_row.max(until);
        Ok(())
    }

    /// Writes `self.row` to the body, with its capacity in the Memory
    /// Budget.
    fn write_row_buffer(&mut self) -> Result<()> {
        let capacity = self.row.capacity();
        if capacity > self.row_reserved {
            self.budget.reserve(capacity - self.row_reserved)?;
            self.row_reserved = capacity;
        }
        let xml = std::mem::take(&mut self.row);
        let written = self.write_body(xml.as_bytes());
        self.row = xml;
        written
    }

    /// Writes the `table:table-row` of a checked row to `self.row`, with
    /// the anchors and covered Cells of the merged ranges `active` that
    /// cover it (ODF 1.4 Part 3 §9.1.3, §9.1.4, §9.1.5; spec §9.3).
    fn serialize_row(&mut self, row: u32, cells: &[(u16, CellName, Ready)], active: &[CellRange]) {
        let xml = &mut self.row;
        xml.clear();
        xml.push_str("<table:table-row>");
        let mut next_column = 0;
        for (column, name, cell) in cells {
            push_gap(xml, row, active, next_column, u32::from(*column));
            let merge = containing(active, *column);
            let anchor = merge.filter(|m| m.first_row() == row && m.first_column() == *column);
            let element = if merge.is_some() && anchor.is_none() {
                "table:covered-table-cell"
            } else {
                "table:table-cell"
            };
            push_cell(xml, element, *name, cell, anchor);
            next_column = u32::from(*column) + 1;
        }
        // The merged ranges do not overlap: the last one ends last.
        let end = active.last().map_or(0, |m| u32::from(m.last_column()) + 1);
        push_gap(xml, row, active, next_column, end);
        xml.push_str("</table:table-row>");
    }

    /// Writes `bytes` to the body, with no limit: past 4 GiB `content.xml`
    /// is a Zip64 entry (spec §9.3, #523 8.11 R9).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if writing fails.
    fn write_body(&mut self, bytes: &[u8]) -> Result<()> {
        self.body.write(bytes).map_err(|source| {
            Error::io("cannot write the temporary file of content.xml", source)
        })?;
        self.body_len += bytes.len() as u64;
        Ok(())
    }

    /// Writes the Workbook to the sink and returns it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if no Sheet was started or none is visible;
    /// [`ErrorKind::Io`] if reading the temporary file or writing the sink
    /// fails;
    /// [`ErrorKind::InvalidValue`] if a Formula cites a Sheet
    /// that does not exist, with the first Cell that cites it.
    pub fn finish(mut self) -> Result<W> {
        self.poisoned.check()?;
        self.process.check_finish()?;
        if self.sheets.is_empty() {
            return Err(Error::no_sheet_to_finish());
        }
        // Spec §9.3 (user decisions, #827 11.12a, 11.12b): only for frozen
        // panes or another active Sheet than the first, which is the one
        // without settings.
        let active = self.active.index()?;
        let none = FrozenPanes::default();
        let settings = active != 0 || self.frozen_panes.iter().any(|&panes| panes != none);
        self.close_sheet()?;
        self.cited.check(&self.sheets)?;
        self.write_body(b"</office:spreadsheet></office:body></office:document-content>")?;
        let write_error =
            |source| Error::io("cannot write the temporary file of content.xml", source);
        let (body, body_crc) = self.body.finish().map_err(write_error)?;
        let mut body = body
            .into_inner()
            .map_err(|e| write_error(e.into_error()))?
            .into_inner();
        let deflated_len = body
            .seek(SeekFrom::End(0))
            .and_then(|len| body.seek(SeekFrom::Start(0)).map(|_| len))
            .map_err(|source| Error::io("cannot read the temporary file of content.xml", source))?;
        let parts: Vec<&str> = PARTS
            .into_iter()
            .filter(|&part| settings || part != SETTINGS)
            .collect();
        let sink = BufWriter::new(self.sink);
        let mut package = Package::new(sink, self.level, &parts, self.start_key)?;
        let xml = styles(&self.normal, self.digit, &self.table_styles);
        package.add(STYLES, &mut self.budget, |write| write(xml.as_bytes()))?;
        let head = format!(
            "{DECLARATION}<office:document-content{} office:version=\"1.4\">{}\
             <office:body><office:spreadsheet>{CALCULATION_SETTINGS}",
            namespaces(),
            automatic_styles(
                &self.fonts,
                &self.data_styles,
                &self.cell_styles,
                &self.default_order,
                &self.texts,
                &self.column_styles,
                &self.table_styles,
            )
        );
        // The body is already deflated: only the head is compressed here.
        package.add_content(
            head.as_bytes(),
            body,
            &body_crc,
            self.body_len,
            deflated_len,
        )?;
        // Spec §9.3 (#850): without properties too, or PhpSpreadsheet refuses
        // the file.
        let xml = LAYOUT.xml(&self.properties, DECLARATION);
        package.add(META, &mut self.budget, |write| write(xml.as_bytes()))?;
        if settings {
            package.add(SETTINGS, &mut self.budget, |write| {
                write(DECLARATION.as_bytes())?;
                let active = self.sheets.get(active).map_or("", String::as_str);
                let names = self.sheets.iter().map(String::as_str);
                let sheets = names.zip(self.frozen_panes.iter().copied());
                super::settings::write_xml(active, sheets, write)
            })?;
        }
        let sink = package
            .finish()?
            .into_inner()
            .map_err(|e| Error::io("cannot write the output", e.into_error()))?;
        if let Some(rename) = self.rename {
            rename(&sink)?;
        }
        Ok(sink)
    }
}

/// The Normal font of a Workbook whose options say nothing (spec §5.4).
const DEFAULT_FONT: &str = "Liberation Sans";
const DEFAULT_SIZE: f64 = 10.0;

/// Checks the name of a font.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for one that is empty or that XML 1.0 cannot
/// hold.
pub(super) fn check_font_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::new(ErrorKind::InvalidValue, "font name is empty"));
    }
    check_xml_text("font name", name)
}

/// `styles.xml`: only the default styles of cells, with the Normal font of
/// digits `digit` (spec §5.4), and of columns, as wide as its default (spec
/// §9.3, Q13, Q29), and the master pages that `tables` name.
fn styles(normal: &Font, digit: DigitWidth, tables: &[TableStyle]) -> String {
    // The Writer gives it both.
    let name = normal.name.as_deref().unwrap_or(DEFAULT_FONT);
    let size = normal.size.unwrap_or(DEFAULT_SIZE);
    let mut attribute = String::new();
    push_attribute(&mut attribute, name);
    format!(
        "{DECLARATION}<office:document-styles{namespaces} office:version=\"1.4\">\
         <office:font-face-decls>{}</office:font-face-decls>\
         <office:styles>\
         <style:default-style style:family=\"table-cell\">\
         <style:text-properties style:font-name=\"{attribute}\" fo:font-size=\"{size}pt\"/>\
         </style:default-style>\
         <style:default-style style:family=\"table-column\">\
         <style:table-column-properties style:column-width=\"{}\"/>\
         </style:default-style>\
         </office:styles>{}</office:document-styles>",
        crate::style::ods::font_face(name),
        centimetres(digit.default_pixels()),
        page_layout::xml(|one| tables.iter().any(|table| table.orientation == Some(one))),
        namespaces = namespaces(),
    )
}

/// Spec §5.4, §9.3 (Q29): `px` at 96 DPI as a length in cm, with 15
/// significant digits and no trailing zeros, as Excel writes it
/// (`1.69333333333333cm` for 64 px).
pub(super) fn centimetres(px: u16) -> String {
    let cm = f64::from(px) * 2.54 / 96.0;
    let scientific = format!("{cm:.14e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or_default();
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let mut text = match usize::try_from(exponent + 1) {
        Ok(point) if point > 0 => format!("{}.{}", &digits[..point], &digits[point..]),
        _ => {
            let zeros = usize::try_from(-exponent - 1).unwrap_or_default();
            format!("0.{}{digits}", "0".repeat(zeros))
        }
    };
    let trimmed = text.trim_end_matches('0').trim_end_matches('.').len();
    text.truncate(trimmed);
    text.push_str("cm");
    text
}

/// A Value that takes a default data style without a Number Format (spec
/// §5.3.1, Q28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum DefaultKind {
    Date,
    DateTime,
    Duration,
    Bool,
}

impl DefaultKind {
    fn of(value: &Value<'_>) -> Option<Self> {
        Some(match value {
            Value::Date(_) => Self::Date,
            Value::DateTime(_) => Self::DateTime,
            Value::Duration(_) => Self::Duration,
            Value::Bool(_) => Self::Bool,
            _ => return None,
        })
    }

    const ALL: [Self; 4] = [Self::Date, Self::DateTime, Self::Duration, Self::Bool];

    /// The suffix of the names of its styles.
    fn suffix(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::DateTime => "datetime",
            Self::Duration => "duration",
            Self::Bool => "boolean",
        }
    }

    /// The name `N-suffix` of its default data style.
    fn data_style_name(self) -> String {
        format!("N-{}", self.suffix())
    }

    /// Its default data style, named [`data_style_name`](Self::data_style_name).
    fn data_style(self) -> String {
        let name = self.data_style_name();
        match self {
            Self::Date => default_style(DateKind::Date, &name),
            Self::DateTime => default_style(DateKind::DateTime, &name),
            Self::Duration => default_style(DateKind::Duration, &name),
            Self::Bool => boolean_style(&name),
        }
    }
}

/// The automatic cell style a Cell names: `cen` for the [`StyleId`] `n`,
/// none for the default, or `cen-suffix` for a Style without a Number
/// Format and a Value of a [`DefaultKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CellName {
    style: StyleId,
    kind: Option<DefaultKind>,
}

impl CellName {
    fn push(self, xml: &mut String) {
        let _ = write!(xml, "ce{}", self.style.index().unwrap_or_default());
        if let Some(kind) = self.kind {
            let _ = write!(xml, "-{}", kind.suffix());
        }
    }
}

/// An automatic cell style.
#[derive(Default)]
struct CellStyle {
    /// The name of its data style, if any.
    data_style: Option<String>,
    /// What its Number Format shows of a serial, if it is a date or a time.
    date_kind: Option<DateKind>,
    /// Its data style is `General` in place of a Number Format ods cannot
    /// hold.
    general: bool,
    /// Its formatting properties, the children of `style:style`.
    properties: String,
}

impl CellStyle {
    /// The serial to write in place of `value`, a date whose Number Format
    /// is not a date or a Duration whose Number Format is not a time: Excel
    /// ignores the format of another type (spec §9.3, #435). `None` keeps
    /// the Value, as for a date before 1900, which has no serial.
    fn serial_of(&self, value: &Value<'_>) -> Option<f64> {
        self.data_style.as_ref()?;
        if self.same_type(value) {
            return None;
        }
        let (serial, _) = date_serial_and_format(value).ok()??;
        Some(serial)
    }

    /// Whether `value` is a date and the Number Format too, or `value` a
    /// Duration and the Number Format a time.
    fn same_type(&self, value: &Value<'_>) -> bool {
        match value {
            Value::Date(_) | Value::DateTime(_) => {
                matches!(self.date_kind, Some(DateKind::Date | DateKind::DateTime))
            }
            Value::Duration(_) => self.date_kind == Some(DateKind::Duration),
            _ => false,
        }
    }
}

/// The part of `content.xml` before its body: the `style:font-face` of
/// `fonts` and of those of `texts`, then the data styles and the automatic
/// cell style `cen` of each Style but the default, then the text styles
/// `texts`, then the automatic column style `con` of each
/// width in pixels of `columns` (ODF 1.4 Part 3 §3.14, §3.15.3, §16.2,
/// §17.16; spec §9.3), only those that exist, and last the table styles of
/// `tables`.
fn automatic_styles(
    fonts: &[String],
    data_styles: &str,
    cell_styles: &[CellStyle],
    defaults: &[CellName],
    texts: &TextStyles,
    columns: &[u16],
    tables: &[TableStyle],
) -> String {
    let mut xml = String::new();
    let of_texts = texts.fonts().iter().filter(|name| !fonts.contains(name));
    let mut fonts = fonts.iter().chain(of_texts).peekable();
    if fonts.peek().is_some() {
        xml.push_str("<office:font-face-decls>");
        for name in fonts {
            xml.push_str(&crate::style::ods::font_face(name));
        }
        xml.push_str("</office:font-face-decls>");
    }
    xml.push_str("<office:automatic-styles>");
    xml.push_str(data_styles);
    for kind in DefaultKind::ALL {
        if defaults.iter().any(|name| name.kind == Some(kind)) {
            xml.push_str(&kind.data_style());
        }
    }
    let mut push_style = |name: CellName, data_style: Option<&str>| {
        let properties = name
            .style
            .index()
            .and_then(|i| cell_styles.get(i))
            .map_or("", |style| &style.properties);
        xml.push_str("<style:style style:name=\"");
        name.push(&mut xml);
        xml.push_str("\" style:family=\"table-cell\"");
        if let Some(data_style) = data_style {
            let _ = write!(xml, " style:data-style-name=\"{data_style}\"");
        }
        xml.push('>');
        xml.push_str(properties);
        xml.push_str("</style:style>");
    };
    for (index, style) in cell_styles.iter().enumerate().skip(1) {
        let name = CellName {
            style: StyleId::from_index(u32::try_from(index).unwrap_or_default()),
            kind: None,
        };
        push_style(name, style.data_style.as_deref());
    }
    for &name in defaults {
        let data_style = name.kind.map(DefaultKind::data_style_name);
        push_style(name, data_style.as_deref());
    }
    xml.push_str(texts.xml());
    for (index, &px) in columns.iter().enumerate() {
        let _ = write!(
            xml,
            "<style:style style:name=\"co{}\" style:family=\"table-column\">\
             <style:table-column-properties style:column-width=\"{}\"/></style:style>",
            index + 1,
            centimetres(px)
        );
    }
    TableStyle::push_all(&mut xml, tables);
    xml.push_str("</office:automatic-styles>");
    xml
}

/// Checks a Sheet name of ods: not empty and unique regardless of case,
/// without the limits of Excel (spec §9.3, #356).
pub(super) fn check_name<'a>(name: &str, others: impl IntoIterator<Item = &'a str>) -> Result<()> {
    if name.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            "a Sheet name cannot be empty",
        ));
    }
    let taken = |other: &&str| same_caseless(name, other);
    if let Some(other) = others.into_iter().find(taken) {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("Sheet name {name:?} is already used by Sheet {other:?}"),
        ));
    }
    Ok(())
}

/// Appends `table:number-{what}-repeated` for `count` repetitions, if more
/// than one (ODF 1.4 Part 3 §19.679, §19.681).
pub(super) fn push_repeated(xml: &mut String, what: &str, count: u32) {
    if count > 1 {
        let _ = write!(xml, " table:number-{what}-repeated=\"{count}\"");
    }
}

/// The merged range of `active`, sorted by first column and without
/// overlaps, that covers `column`.
fn containing(active: &[CellRange], column: u16) -> Option<&CellRange> {
    let i = active.partition_point(|m| m.last_column() < column);
    active.get(i).filter(|m| m.first_column() <= column)
}

/// Appends ` table:number-columns-spanned` and `-rows-spanned` of the anchor
/// of `range`, both as Excel writes them (ODF 1.4 Part 3 §19.681, §19.683;
/// spec §9.3, Q30).
pub(super) fn push_spans(xml: &mut String, range: &CellRange) {
    let _ = write!(
        xml,
        " table:number-columns-spanned=\"{}\" table:number-rows-spanned=\"{}\"",
        range.last_column() - range.first_column() + 1,
        range.last_row() - range.first_row() + 1
    );
}

/// Appends the columns `from..to` of row `row`, without Cells to write: an
/// empty anchor or `table:covered-table-cell` where the merged ranges of
/// `active` cover them (ODF 1.4 Part 3 §9.1.5), an empty `table:table-cell`
/// elsewhere, each run with its repetition.
fn push_gap(xml: &mut String, row: u32, active: &[CellRange], from: u32, to: u32) {
    let push_run = |xml: &mut String, element: &str, count: u32| {
        if count > 0 {
            let _ = write!(xml, "<{element}");
            push_repeated(xml, "columns", count);
            xml.push_str("/>");
        }
    };
    let mut at = from;
    let start = active.partition_point(|m| u32::from(m.last_column()) < from);
    for range in &active[start..] {
        let first = u32::from(range.first_column());
        if first >= to {
            break;
        }
        let low = first.max(at);
        push_run(xml, "table:table-cell", low - at);
        let high = (u32::from(range.last_column()) + 1).min(to);
        let mut covered = low;
        if range.first_row() == row && low == first {
            xml.push_str("<table:table-cell");
            push_spans(xml, range);
            xml.push_str("/>");
            covered += 1;
        }
        push_run(
            xml,
            "table:covered-table-cell",
            high.saturating_sub(covered),
        );
        at = high;
    }
    push_run(xml, "table:table-cell", to.saturating_sub(at));
}

/// Appends a checked Cell as `element`, `table:table-cell` or
/// `table:covered-table-cell`, with the spans of the merged range it
/// anchors.
fn push_cell(
    xml: &mut String,
    element: &str,
    name: CellName,
    cell: &Ready,
    anchor: Option<&CellRange>,
) {
    // Not `write!`, whose machinery costs every Cell of a large Sheet.
    xml.push('<');
    xml.push_str(element);
    if name.kind.is_some() || name.style != StyleId::DEFAULT {
        xml.push_str(" table:style-name=\"");
        name.push(xml);
        xml.push('"');
    }
    if let Some(range) = anchor {
        push_spans(xml, range);
    }
    push_value(xml, cell);
    if matches!(cell.value, Prepared::Empty) {
        xml.push_str("/>");
        return;
    }
    xml.push('>');
    push_paragraphs(xml, cell);
    for piece in ["</", element, ">"] {
        xml.push_str(piece);
    }
}

/// Appends the attributes of the Formula and of the Value of `cell` to the
/// open tag of its element.
pub(super) fn push_value(xml: &mut String, cell: &Ready) {
    // ODF 1.4 Part 3 §19.683, §19.684: the size of an array Formula.
    if let Some((columns, rows)) = cell.matrix {
        let _ = write!(
            xml,
            " table:number-matrix-columns-spanned=\"{columns}\" \
             table:number-matrix-rows-spanned=\"{rows}\""
        );
    }
    // ODF 1.4 Part 3 §19.642 table:formula (spec §9.3).
    if let Some(formula) = &cell.formula {
        xml.push_str(" table:formula=\"");
        push_attribute(xml, &formula.text);
        xml.push('"');
    }
    let (kind, attribute, text) = match &cell.value {
        Prepared::Empty => return,
        Prepared::String(_) => return xml.push_str(" office:value-type=\"string\""),
        Prepared::Number(text) => ("float", "value", text.as_str()),
        Prepared::Bool(true) => ("boolean", "boolean-value", "true"),
        Prepared::Bool(false) => ("boolean", "boolean-value", "false"),
        Prepared::Date(text) => ("date", "date-value", text.as_str()),
        Prepared::Duration(text) => ("time", "time-value", text.as_str()),
        // ODF 1.4 Part 3 §19.389 `error`, the code in office:string-value
        // and as the text (spec §9.3, Q23).
        Prepared::Error(code) => ("error", "string-value", *code),
    };
    for piece in [
        " office:value-type=\"",
        kind,
        "\" office:",
        attribute,
        "=\"",
        text,
        "\"",
    ] {
        xml.push_str(piece);
    }
}

/// Appends the paragraphs of `cell`, the content of its element.
pub(super) fn push_paragraphs(xml: &mut String, cell: &Ready) {
    let text = match &cell.value {
        Prepared::Empty => return,
        Prepared::String(paragraphs) => return xml.push_str(paragraphs),
        Prepared::Error(code) => *code,
        // Spec §9.3 (#850): PhpSpreadsheet skips a Cell without a paragraph;
        // with an empty one LibreOffice drops a zero Cached Result and
        // calculates the Formula again.
        Prepared::Number(text) if text == "0" => "0",
        Prepared::Bool(false) => "false",
        Prepared::Duration(text) if text == "PT00H00M00S" => "PT00H00M00S",
        _ => "",
    };
    if text.is_empty() || cell.formula.is_none() && !matches!(cell.value, Prepared::Error(_)) {
        xml.push_str("<text:p/>");
    } else {
        for piece in ["<text:p>", text, "</text:p>"] {
            xml.push_str(piece);
        }
    }
}

/// A Cell checked and ready to become a `table:table-cell`.
enum Prepared {
    Empty,
    /// The text of `office:value`.
    Number(String),
    Bool(bool),
    /// The text of `office:date-value`.
    Date(String),
    /// The text of `office:time-value`.
    Duration(String),
    /// The `<text:p>` elements of a String.
    String(String),
    /// The code of an Error Value.
    Error(&'static str),
}

/// The code of an Error Value, after the common rules of
/// [`ErrorValue::for_writing`] (spec §5.1): the 7 of OpenFormula (ODF 1.4
/// Part 4 §5.12 `Error`).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for any other code, `#GETTING_DATA` and
/// `#SPILL!` included, or an [`ErrorValue::Other`] not shaped like a code.
pub(crate) fn error_code(value: &ErrorValue) -> Result<&'static str> {
    value.written_code(&ERROR_VALUES, "ods")
}

/// The Error Values of OpenFormula (ODF 1.4 Part 4 §5.12 `Error`).
const ERROR_VALUES: [ErrorValue; 7] = [
    ErrorValue::Null,
    ErrorValue::Div0,
    ErrorValue::Value,
    ErrorValue::Ref,
    ErrorValue::Name,
    ErrorValue::Num,
    ErrorValue::Na,
];

/// A Cell checked and ready to become a `table:table-cell`: its
/// `table:formula`, if any, and its Value.
pub(super) struct Ready {
    formula: Option<WrittenFormula>,
    value: Prepared,
    /// The columns and rows of an array Formula.
    matrix: Option<(u16, u32)>,
}

impl Ready {
    /// A Cell without a Formula that holds the `<text:p>` elements
    /// `paragraphs`.
    pub(super) fn of_paragraphs(paragraphs: String) -> Self {
        Self {
            formula: None,
            value: Prepared::String(paragraphs),
            matrix: None,
        }
    }

    /// The Sheets that its Formula cites.
    pub(super) fn cited(&self) -> &[CitedSheet] {
        self.formula.as_ref().map_or(&[], |formula| &formula.sheets)
    }

    /// The `table:formula` of its Formula.
    pub(super) fn formula_mut(&mut self) -> Option<&mut String> {
        self.formula.as_mut().map(|formula| &mut formula.text)
    }

    /// Whether it has neither a Formula nor a Value.
    pub(super) fn is_empty(&self) -> bool {
        self.formula.is_none() && matches!(self.value, Prepared::Empty)
    }

    /// A Cell without a Formula or a Value.
    pub(super) fn empty() -> Self {
        Self {
            formula: None,
            value: Prepared::Empty,
            matrix: None,
        }
    }

    /// The range of its array Formula, if it has one, at `row` and `column`.
    pub(super) fn array(&self, row: u32, column: u16) -> Option<CellRange> {
        let (columns, rows) = self.matrix?;
        CellRange::new(row, column, row + rows - 1, column + columns - 1)
    }

    /// Writes it for [`Ready::read`]; the Sheets that it cites, checked, are
    /// not kept.
    pub(super) fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let formula = self.formula.as_ref();
        write_option(out, formula.map(|formula| formula.text.as_str()))?;
        let (kind, text) = match &self.value {
            Prepared::Empty => (0, ""),
            Prepared::Number(text) => (1, text.as_str()),
            Prepared::Bool(value) => (2, if *value { "1" } else { "" }),
            Prepared::Date(text) => (3, text.as_str()),
            Prepared::Duration(text) => (4, text.as_str()),
            Prepared::String(text) => (5, text.as_str()),
            Prepared::Error(code) => (6, *code),
        };
        out.write_all(&[kind])?;
        write_option(out, Some(text))?;
        // No array has 0 columns.
        let (columns, rows) = self.matrix.unwrap_or_default();
        out.write_all(&columns.to_le_bytes())?;
        out.write_all(&rows.to_le_bytes())
    }

    pub(super) fn read(from: &mut impl Read) -> io::Result<Self> {
        let formula = read_option(from)?.map(|text| WrittenFormula {
            text,
            sheets: Vec::new(),
            has_parameters: false,
        });
        let [kind] = xlsx_read(from)?;
        let text = read_option(from)?.unwrap_or_default();
        let value = match kind {
            0 => Prepared::Empty,
            1 => Prepared::Number(text),
            2 => Prepared::Bool(!text.is_empty()),
            3 => Prepared::Date(text),
            4 => Prepared::Duration(text),
            5 => Prepared::String(text),
            _ => {
                let value = ErrorValue::from_code(&text);
                Prepared::Error(error_code(&value).map_err(io::Error::other)?)
            }
        };
        let columns = u16::from_le_bytes(xlsx_read(from)?);
        let rows = u32::from_le_bytes(xlsx_read(from)?);
        Ok(Self {
            formula,
            value,
            matrix: (columns > 0).then_some((columns, rows)),
        })
    }

    /// The heap bytes it holds, for the row buffer (spec §10).
    pub(super) fn bytes(&self) -> usize {
        let value = match &self.value {
            Prepared::Number(text)
            | Prepared::Date(text)
            | Prepared::Duration(text)
            | Prepared::String(text) => text.capacity(),
            Prepared::Empty | Prepared::Bool(_) | Prepared::Error(_) => 0,
        };
        let formula = self.formula.as_ref().map_or(0, WrittenFormula::bytes);
        value.saturating_add(formula)
    }
}

/// The content of `input`, at `at`, as a `table:table-cell` (spec §5.2, §9.3);
/// `in_array` if the range of an array Formula holds the Cell.
pub(super) fn prepare(
    input: &CellInput<'_>,
    (row, column): (u32, u16),
    in_array: bool,
) -> Result<Ready> {
    let formula = input.formula.map(formula::ods_text).transpose()?;
    let value = match input.value.text() {
        // Spec §5.2: an empty String as Cached Result stays a String, an
        // `office:value-type="string"` without text (user decision 6.18).
        Some("") if formula.is_some() => Prepared::String(String::new()),
        _ => prepare_value(&input.value)?,
    };
    // Spec §9.3 (user decision 6.18): LibreOffice reads an error only as the
    // result of a formula, so an Error Value is the formula of its code, as
    // Excel writes it; not in an array, which has no second Formula.
    let formula = match (formula, &value) {
        (None, Prepared::Error(code)) if !in_array => Some(WrittenFormula {
            text: format!("of:={code}"),
            sheets: Vec::new(),
            has_parameters: false,
        }),
        (formula, _) => formula,
    };
    // Spec §5.2 (#176): ods has no dynamic array, which becomes a classic
    // one.
    let matrix = input.array_at(row, column).map(|(_, range)| {
        (
            range.last_column() - range.first_column() + 1,
            range.last_row() - range.first_row() + 1,
        )
    });
    Ok(Ready {
        formula,
        value,
        matrix,
    })
}

/// The content of a Cell holding `value`, or of a Cached Result.
fn prepare_value(value: &Value<'_>) -> Result<Prepared> {
    Ok(match *value {
        // Spec §9.3: an empty String is an empty Cell, as in xlsx.
        Value::Empty | Value::String("") => Prepared::Empty,
        Value::Number(n) => {
            check_finite(n)?;
            Prepared::Number(number_text(n))
        }
        Value::Bool(b) => Prepared::Bool(b),
        Value::String(text) => {
            // Spec §9.3: ods has no escape for what XML 1.0 cannot hold.
            check_xml_text("String", text)?;
            Prepared::String(paragraphs(text))
        }
        Value::RichText(rich) => prepare_value(&Value::String(rich.text()))?,
        Value::Error(ref code) => Prepared::Error(error_code(code)?),
        Value::Date(date) => Prepared::Date(date_text(date)),
        Value::DateTime(moment) => {
            let mut text = date_text(moment.date());
            let _ = write!(
                text,
                "T{:02}:{:02}:{:02}",
                moment.hour(),
                moment.minute(),
                moment.second()
            );
            push_fraction(&mut text, moment.microsecond());
            Prepared::Date(text)
        }
        Value::Duration(duration) => Prepared::Duration(duration_text(duration)),
    })
}

/// The `<text:p>` elements of `text`, which XML 1.0 can hold (spec §9.3,
/// Q6): a paragraph per line, where CR LF and a lone CR end a line as LF
/// does, since a literal CR would be a space; TAB as `<text:tab/>`; the
/// spaces that the white space handling of ODF 1.4 Part 3 §6.1.2 would drop
/// (at either end of a paragraph, after a tab, after another space) as
/// `<text:s/>` (§6.1.3).
fn paragraphs(text: &str) -> String {
    let mut xml = String::with_capacity(text.len() + 16);
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        if line.is_empty() {
            xml.push_str("<text:p/>");
            continue;
        }
        xml.push_str("<text:p>");
        push_line(&mut xml, line);
        xml.push_str("</text:p>");
    }
    xml
}

/// Appends `line`, the text of a paragraph of [`paragraphs`] or of a run of
/// it.
pub(super) fn push_line(xml: &mut String, line: &str) {
    // Whether the last thing written is a character other than a space or a
    // tab, after which one literal space is kept.
    let mut after_text = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                let mut run: u32 = 1;
                while chars.next_if_eq(&' ').is_some() {
                    run += 1;
                }
                let at_end = chars.peek().is_none();
                if after_text && !at_end {
                    xml.push(' ');
                    run -= 1;
                }
                match run {
                    0 => {}
                    1 => xml.push_str("<text:s/>"),
                    n => {
                        let _ = write!(xml, "<text:s text:c=\"{n}\"/>");
                    }
                }
                after_text = false;
            }
            '\t' => {
                xml.push_str("<text:tab/>");
                after_text = false;
            }
            c => {
                let mut buffer = [0; 4];
                push_text(xml, c.encode_utf8(&mut buffer));
                after_text = true;
            }
        }
    }
}

/// The `office:date-value` of `date`: `YYYY-MM-DD`, every year from 1 to
/// 9999 (ODF 1.4 Part 3 §19.374, XML Schema `date`; spec §9.3).
fn date_text(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

/// Appends the fraction of a second of `micros` microseconds, without its
/// trailing zeros, unless it is zero.
fn push_fraction(text: &mut String, micros: u32) {
    if micros != 0 {
        let fraction = format!("{micros:06}");
        text.push('.');
        text.push_str(fraction.trim_end_matches('0'));
    }
}

/// The `office:time-value` of `duration`, not negative (a negative one is
/// written in days): `PThhHmmMss[.fraction]S`, the hours without limit (ODF
/// 1.4 Part 3 §19.386, XML Schema `duration`; spec §9.3).
fn duration_text(duration: Duration) -> String {
    let magnitude = duration.as_micros().unsigned_abs();
    let (hour, minute, second) = crate::serial::clock(magnitude / 1_000_000);
    let mut text = format!("PT{hour:02}H{minute:02}M{second:02}");
    // Below 1,000,000: it fits.
    push_fraction(&mut text, (magnitude % 1_000_000) as u32);
    text.push('S');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Style with its own font and Number Format, so that it adds a
    /// font, a data style and an automatic cell style.
    fn styled(index: usize) -> Style {
        let mut style = Style::default();
        style.font.name = Some(format!("Font {index}"));
        style.number_format = Some("0.00".into());
        style
    }

    /// The heap bytes of the automatic styles of `writer`.
    fn style_heap(writer: &Writer<Vec<u8>>) -> usize {
        let cells: usize = writer
            .cell_styles
            .iter()
            .map(|style| {
                style.properties.capacity() + style.data_style.as_ref().map_or(0, String::capacity)
            })
            .sum();
        writer.cell_styles.capacity() * size_of::<CellStyle>()
            + cells
            + writer.data_styles.capacity()
            + writer.fonts.capacity() * size_of::<String>()
            + writer.fonts.iter().map(String::capacity).sum::<usize>()
    }

    // Spec §10: the tables of the Styles count their allocated capacity
    // (#523 8.17 R68): beyond the bytes of the registry, the automatic
    // styles hold at least the heap of their lists and strings.
    #[test]
    fn the_automatic_styles_count_their_capacity() {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        let mut budget = crate::memory::budget();
        let mut registry = StyleRegistry::new(&mut budget).unwrap();
        let (used, heap) = (writer.budget.used() - budget.used(), style_heap(&writer));
        for index in 0..200 {
            writer.add_style(styled(index)).unwrap();
            registry.add(styled(index), &mut budget).unwrap();
        }
        let held = writer.budget.used() - budget.used() - used;
        assert!(held >= style_heap(&writer) - heap, "{held}");
    }

    // Spec §10 (#523 8.17 R68): a Style that does not fit gives back what
    // it reserved, wherever it stops, the registry included; the capacity
    // of the lists stays charged as long as it is allocated.
    #[test]
    fn a_style_that_does_not_fit_gives_back_its_bytes() {
        for room in 0.. {
            let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
            let free = writer.budget.limit() - writer.budget.used();
            writer.budget.reserve(free - room).unwrap();
            let used = writer.budget.used();
            let Err(error) = writer.add_style(styled(0)) else {
                // Past the bytes of the strings, the lists and the registry.
                assert!(room > 200, "{room}");
                break;
            };
            assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded, "{room}");
            let lists: usize = writer.style_charges.iter().map(Charge::bytes).sum();
            assert_eq!(writer.budget.used() - used, lists, "{room}");
        }
    }
}
