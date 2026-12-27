//! Conversion of a Workbook from a File Format to another in one call, over
//! the public Reader and Writer (spec §6).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io;
use std::path::Path;

use crate::grid::{GRID, Grid};
use crate::memory::{Charge, MemoryBudget};
use crate::reader::find_sheet;
use crate::sheet_name::sheet_name_key;
use crate::{
    CellInput, CellRef, DocumentProperties, Error, ErrorKind, ErrorValue, Format, Location,
    ReadOptions, Reader, Result, RichText, RowRef, SheetInfo, SheetKind, SheetOptions,
    SheetSelector, SheetVisibility, StyleFidelity, StyleId, TextRun, UnreadContent, Value,
    WriteOptions, Writer, create_path, formula, ods, open_path, xls, xlsx,
};

/// The losses of each reason that a report keeps, from the first.
const FIRST_LOSSES: usize = 10;

/// Bytes counted for a kept loss besides its texts: the error and its slot.
const LOSS_ESTIMATE: usize = 256;

/// Options of [`convert_path`].
///
/// # Examples
///
/// ```
/// use cellstream::{ConvertOptions, CsvOptions, WriteOptions};
///
/// let csv = CsvOptions::default().delimiter(';');
/// let options = ConvertOptions::default()
///     .write(WriteOptions::default().csv(csv))
///     .csv_sheet("Totals")
///     .strict(true);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct ConvertOptions<'a> {
    read: ReadOptions,
    write: WriteOptions,
    strict: bool,
    values_only: bool,
    csv_sheet: Option<SheetSelector<'a>>,
    remove_password: bool,
}

impl<'a> ConvertOptions<'a> {
    /// The options to read the source.
    #[must_use]
    pub fn read(mut self, options: ReadOptions) -> Self {
        self.read = options;
        self
    }

    /// The options to write the target. Each of the
    /// [`properties`](WriteOptions::properties) that is set replaces the one
    /// of the source, and so does the
    /// [`normal_font`](WriteOptions::normal_font), name and size; the others
    /// are copied.
    #[must_use]
    pub fn write(mut self, options: WriteOptions) -> Self {
        self.write = options;
        self
    }

    /// Makes the first loss an error, instead of a line of the report, but
    /// for the [`unread_contents`](ConversionReport::unread_contents). It
    /// implies [`StyleFidelity::Strict`]. Off by default.
    #[must_use]
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Writes the Cached Results in place of the Formulas, which is then not
    /// a loss. Off by default.
    #[must_use]
    pub fn values_only(mut self, values_only: bool) -> Self {
        self.values_only = values_only;
        self
    }

    /// The Sheet a csv target takes, by 0-based index or by name; ignored
    /// for the other File Formats. By default the first visible worksheet,
    /// or the first one if all are hidden, and the Sheets left out are a loss.
    #[must_use]
    pub fn csv_sheet(mut self, sheet: impl Into<SheetSelector<'a>>) -> Self {
        self.csv_sheet = Some(sheet.into());
        self
    }

    /// Writes the content of a source with a password to a target without
    /// one, which anyone can read: without this it is an error. It changes
    /// nothing for a source without a password, and does not go with a
    /// [`password`](WriteOptions::password) for the target. Off by default.
    #[must_use]
    pub fn remove_password(mut self, remove_password: bool) -> Self {
        self.remove_password = remove_password;
        self
    }
}

/// What a conversion lost, from [`convert_path`] or an
/// [`export`](crate::export).
///
/// The [`losses`](Self::losses) are what cellstream reads and the target
/// cannot hold; the [`unread_contents`](Self::unread_contents), such as
/// images, charts or comments, are what no Reader gives, and are always lost.
/// The approximation of a Style, which [`StyleFidelity::Strict`] refuses, is
/// in neither.
///
/// # Examples
///
/// ```
/// use cellstream::ConversionReport;
///
/// fn print(report: &ConversionReport) {
///     for losses in report.losses() {
///         println!("{:?}: {}", losses.reason(), losses.count());
///         for loss in losses.first() {
///             println!("  {loss}");
///         }
///     }
///     for (kind, count) in report.unread_contents() {
///         println!("{kind:?}: {count}");
///     }
/// }
/// # let _ = print;
/// ```
#[non_exhaustive]
#[derive(Debug, Default)]
pub struct ConversionReport {
    losses: Vec<Losses>,
    unread: Vec<(UnreadContent, u64)>,
    unread_incomplete: bool,
}

impl ConversionReport {
    /// `true` if nothing was lost, unread contents included; `false` also if
    /// their count is
    /// [incomplete](Self::unread_contents_incomplete).
    pub fn is_empty(&self) -> bool {
        self.losses.is_empty() && self.unread.is_empty() && !self.unread_incomplete
    }

    /// What the source holds and cellstream does not read, with how many of
    /// each, in the whole Workbook, as
    /// [`Reader::unread_contents`]. [`ConvertOptions::strict`] does not make
    /// it an error.
    pub fn unread_contents(&self) -> &[(UnreadContent, u64)] {
        &self.unread
    }

    /// `true` if a part of the source that cellstream does not read, such as
    /// a drawing, is missing or broken: the
    /// [`unread_contents`](Self::unread_contents) are then those that could
    /// be counted, and there may be more. [`Reader::unread_contents`] gives
    /// the error, which [`ConvertOptions::strict`] does not.
    pub fn unread_contents_incomplete(&self) -> bool {
        self.unread_incomplete
    }

    /// The losses by reason, in the order they were first found.
    pub fn losses(&self) -> &[Losses] {
        &self.losses
    }
}

/// The losses of one reason in a [`ConversionReport`].
///
/// # Examples
///
/// ```
/// use cellstream::{LossReason, Losses};
///
/// fn lost_formulas(losses: &[Losses]) -> u64 {
///     let formulas = losses.iter().find(|losses| losses.reason() == LossReason::Formula);
///     formulas.map_or(0, Losses::count)
/// }
/// # let _ = lost_formulas;
/// ```
#[non_exhaustive]
#[derive(Debug)]
pub struct Losses {
    reason: LossReason,
    count: u64,
    first: Vec<Error>,
}

impl Losses {
    /// What was lost.
    pub fn reason(&self) -> LossReason {
        self.reason
    }

    /// How many times.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The first 10, fewer if they do not fit in the Memory Budget: each is
    /// the error that [`ConvertOptions::strict`] would give, with its
    /// [`Location`] and, for a Formula the target refused, its
    /// [`FormulaError`](crate::FormulaError).
    pub fn first(&self) -> &[Error] {
        &self.first
    }
}

/// What a conversion can lose: the reason of [`Losses`].
///
/// # Examples
///
/// ```
/// use cellstream::LossReason;
///
/// assert_ne!(LossReason::Formula, LossReason::Style);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LossReason {
    /// A Formula the target cannot hold, that cannot be read, or that has a
    /// defined name, calls an unknown one or cites a Sheet left out: the Cell
    /// keeps its Value.
    Formula,
    /// An Error Value the target cannot store, such as `#CALC!`, alone or as
    /// a Cached Result: it becomes `#VALUE!`. In an
    /// [`export`](crate::export) any Error Value, which becomes `null`.
    ErrorValue,
    /// A Style the target refuses, counted once at the first Cell that has
    /// it: it loses its Number Format or, if that is not enough, everything.
    /// Also the Normal font, which has no [`Location`]: the target has the
    /// one of its File Format. And the runs of a Rich Text with a Font the
    /// target refuses, counted at each such Cell: it keeps the text alone.
    Style,
    /// A merged range the target refuses: the Cells stay apart.
    MergedRange,
    /// The Document Properties of the source, that cannot be read or that
    /// the target refuses: the target has only the ones given in
    /// [`ConvertOptions::write`].
    DocumentProperties,
    /// A Sheet left out: one that is not a worksheet, or that a csv has no
    /// room for.
    Sheet,
    /// The visibility of a Sheet: the first one is shown if no Sheet of the
    /// target would be, and in ods, which has no very hidden Sheets, one is
    /// hidden, so that the user can show it.
    Visibility,
    /// A character an [`export`](crate::export) cannot hold, as a control
    /// character in XML or a U+FEFF at the start of a TSV: a Value with one
    /// becomes `null`, and in the name of a Sheet or of a field it becomes
    /// U+FFFD.
    Character,
}

/// Converts the Workbook at `from` to a new file at `to`, in the File Format
/// of the extension of `to`, or of [`WriteOptions::format`].
///
/// It copies the worksheets with their visibility, Values with the runs of
/// their Rich Texts, Formulas, Styles, column widths, merged ranges, frozen
/// panes and page orientation (on A4), which one is active (the first visible one, if that is hidden or not
/// copied), the Normal font and the Document Properties, one row at a time in
/// constant memory: each Sheet is read twice, first for the merged ranges and
/// the Styles, except from or to a csv, and once more to count what cellstream
/// does not read, such as images, charts and comments, which is lost and
/// listed in the report. What `to` cannot hold is left out and listed there
/// too, and an Error Value becomes
/// `#VALUE!`; any other Value it cannot hold is an error, never changed. The
/// defined names are not copied, nor are the Formulas that use one or that
/// call a name which is no known function, such as one of a macro or of an
/// add-in: their Cells keep the Value. A function of Excel too new for
/// cellstream to know has the prefix `_xlfn.` and is copied, except to an xls.
/// As with [`create_path`], `to` never holds a partial file, and an existing
/// one stays intact if anything fails.
///
/// The File Format of `from` comes from its content or from
/// [`ReadOptions::format`]; a file with the extension `.csv` whose content is
/// none of the others is read as a csv.
///
/// A `from` with a password never becomes readable by mistake: `to` needs a
/// [`password`](WriteOptions::password) too, or
/// [`remove_password`](ConvertOptions::remove_password), which a csv and an
/// xls always need, since they hold none.
///
/// # Errors
///
/// - [`ErrorKind::Usage`] if `from` and `to` are the same file, for a
///   [`csv_sheet`](ConvertOptions::csv_sheet) that is not there or is not a
///   worksheet, for a Workbook without worksheets, or for a `from` with a
///   password and a `to` without one, unless
///   [`remove_password`](ConvertOptions::remove_password) says so, which
///   excludes a password for `to`;
/// - [`ErrorKind::InvalidValue`] or [`ErrorKind::LimitExceeded`] for a Value,
///   a Sheet name, a row or a column that `to` cannot hold, for a Style
///   or the Normal font refused by [`StyleFidelity::Strict`], and with
///   [`strict`](ConvertOptions::strict) for the first loss;
/// - those of [`open_path`], of [`create_path`] and of the methods of
///   [`Reader`] and [`Writer`].
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, ConvertOptions, LossReason, WriteOptions, convert_path, create_path};
///
/// let dir = std::env::temp_dir();
/// let from = dir.join("cellstream-doc-convert.xlsx");
/// let to = dir.join("cellstream-doc-convert.xls");
/// let mut writer = create_path(&from, WriteOptions::default())?;
/// writer.start_sheet("Dice", &[])?;
/// let roll = CellInput::new(4.0).with_formula("=RANDBETWEEN(1,6)");
/// writer.add_row(0, [(0, roll)], None)?;
/// writer.finish()?;
///
/// let report = convert_path(&from, &to, ConvertOptions::default())?;
/// // xls does not have the function: the Cell keeps the 4.
/// assert_eq!(report.losses()[0].reason(), LossReason::Formula);
/// # std::fs::remove_file(from).ok();
/// # std::fs::remove_file(to).ok();
/// # Ok::<(), cellstream::Error>(())
/// ```
pub fn convert_path(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    options: ConvertOptions<'_>,
) -> Result<ConversionReport> {
    let (from, to) = (from.as_ref(), to.as_ref());
    check_paths(from, to)?;
    let ConvertOptions {
        read,
        mut write,
        strict,
        values_only,
        csv_sheet,
        remove_password,
    } = options;
    let has_password = write.common.password.is_some();
    if remove_password && has_password {
        return Err(Error::new(
            ErrorKind::Usage,
            "a password for the target and the removal of the password exclude each other",
        ));
    }
    if strict {
        write.style_fidelity = StyleFidelity::Strict;
    }
    let mut log = LossLog::new(strict, write.common.memory_budget)?;
    let mut reader = if remove_password || has_password {
        open_source(from, read)?
    } else {
        open_unprotected(
            from,
            read,
            "the source has a password and the target would have none: give the target \
             one, or choose to remove the password",
        )?
    };
    let strict_styles = write.style_fidelity == StyleFidelity::Strict;
    let writer = create_target(&mut reader, to, write, &mut log)?;
    let mut conversion = Conversion {
        reader,
        writer,
        values_only,
        strict_styles,
        sheets: HashSet::new(),
        show_next: false,
        active: 0,
        styles: HashMap::new(),
        maps_charge: Charge::default(),
        log,
    };
    if matches!(conversion.writer, Writer::Csv(_)) {
        let index = conversion.sheet_for_csv(csv_sheet)?;
        conversion.copy_sheet(index)?;
    } else {
        conversion.copy_sheets()?;
    }
    // Before the target replaces a file: an error leaves that one intact.
    conversion.log.count_unread(&mut conversion.reader)?;
    conversion.writer.finish()?;
    Ok(conversion.log.report)
}

/// Checks that `from` and `to` are not the same file.
///
/// # Errors
///
/// [`ErrorKind::Usage`] if they are.
pub(crate) fn check_paths(from: &Path, to: &Path) -> Result<()> {
    // A path that does not resolve is no file yet, or fails when opened.
    if let (Ok(source), Ok(target)) = (from.canonicalize(), to.canonicalize())
        && source == target
    {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("'{}' is both the source and the target", from.display()),
        ));
    }
    Ok(())
}

/// The Workbook at `path`: a `.csv` whose content names no File Format is a
/// csv.
pub(crate) fn open_source(path: &Path, options: ReadOptions) -> Result<Reader<File>> {
    let undeclared = options.common.format.is_none();
    match open_path(path, options.clone()) {
        Err(error)
            if error.kind() == ErrorKind::UnsupportedFormat
                && undeclared
                && Format::from_path(path) == Some(Format::Csv) =>
        {
            open_path(path, options.format(Format::Csv))
        }
        opened => opened,
    }
}

/// The Workbook at `path` for a target without a password, which must not
/// make a protected one readable (spec §9.5): one that opens only with the
/// password of `options` is an error. One with the password that Excel tries
/// by itself opens without it, and protects nothing.
///
/// # Errors
///
/// Those of [`open_source`], a wrong password first, and
/// [`ErrorKind::Usage`], with the message `refusal`, for a protected Workbook.
pub(crate) fn open_unprotected(
    path: &Path,
    options: ReadOptions,
    refusal: &'static str,
) -> Result<Reader<File>> {
    // To read, an empty password is one not given.
    match open_source(path, options.clone().password("")) {
        Err(error)
            if error.kind() == ErrorKind::Encrypted && options.common.password().is_some() =>
        {
            open_source(path, options)?;
            Err(Error::new(ErrorKind::Usage, refusal))
        }
        opened => opened,
    }
}

/// The Writer to `path`, with the name and the size of the Normal font of
/// `reader` where `options` choose none, and its Document Properties where
/// `options` have none.
///
/// # Errors
///
/// Those of [`create_path`] and [`Reader::properties`], except for the
/// properties of the source that cannot be read or written and, without
/// [`StyleFidelity::Strict`], for its Normal font refused: a loss.
fn create_target(
    reader: &mut Reader<File>,
    path: &Path,
    mut options: WriteOptions,
    log: &mut LossLog,
) -> Result<Writer<File>> {
    let format = options.common.format.or_else(|| Format::from_path(path));
    if format == Some(Format::Csv) {
        return create_path(path, options);
    }
    let asked = options.normal_font.clone();
    // What the caller does not say of it comes from the source.
    options.normal_font = asked.over(&reader.normal_font());
    let given = options.properties.clone();
    options.properties = match reader.properties() {
        Ok(properties) => given.clone().or(properties),
        Err(error) if error.kind() == ErrorKind::Corrupt => {
            log.add(LossReason::DocumentProperties, error)?;
            given.clone()
        }
        Err(error) => return Err(error),
    };
    let mut created = create_path(path, options.clone());
    if refused(&created)
        && asked != options.normal_font
        && let Some(format) = format
        && let Err(error) = check_normal_font(format, &options)
    {
        if options.style_fidelity == StyleFidelity::Strict {
            return Err(error);
        }
        log.add(LossReason::Style, error)?;
        // Without the part of the source; one of the caller refused fails again.
        options.normal_font = asked;
        created = create_path(path, options.clone());
    }
    match created {
        // What else has one of these kinds, the properties of `options`,
        // fails again without those of the source.
        Err(error) if is_refusal(&error) && options.properties != given => {
            log.add(LossReason::DocumentProperties, error)?;
            create_path(path, options.properties(given))
        }
        created => created,
    }
}

/// Checks that a Writer to `format` takes the Normal font of `options`.
///
/// # Errors
///
/// Those of [`Writer::create`], with nothing else to refuse in `options`.
fn check_normal_font(format: Format, options: &WriteOptions) -> Result<()> {
    let options = options.clone().properties(DocumentProperties::default());
    Writer::create(io::sink(), format, options).map(drop)
}

fn refused(created: &Result<Writer<File>>) -> bool {
    created.as_ref().is_err_and(is_refusal)
}

/// Checks that a Writer to `format` stores `value`.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] if it does not.
fn check_error_value(format: Format, value: &ErrorValue) -> Result<()> {
    match format {
        Format::Csv => value.for_writing().map(drop),
        Format::Xls => xls::error_code(value).map(drop),
        Format::Xlsx => xlsx::error_code(value).map(drop),
        Format::Ods => ods::error_code(value).map(drop),
    }
}

/// Whether `error` is of a value the target cannot hold.
fn is_refusal(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::InvalidValue | ErrorKind::LimitExceeded
    )
}

/// The grid of the File Format that `writer` writes.
fn grid_of(writer: &Writer<File>) -> Grid {
    match writer {
        Writer::Xls(_) => xls::GRID,
        _ => GRID,
    }
}

/// The grid inside which `writer` takes a Cell with neither a Value nor a
/// Formula: a csv, which would only get an empty field, has none.
fn blank_grid(writer: &Writer<File>) -> Option<Grid> {
    match writer {
        Writer::Csv(_) => None,
        _ => Some(grid_of(writer)),
    }
}

/// Whether the copy leaves out `cell`, at `row` and `column`: it holds neither
/// a Value nor a Formula and is not inside `grid`. It is not a loss (user
/// decisions, #827 11.11 R1 and R2).
fn is_left_out(grid: Option<Grid>, row: u32, column: u16, cell: &CellRef<'_>) -> bool {
    !cell.has_formula()
        && matches!(cell.value(), Value::Empty)
        && grid.is_none_or(|grid| row > grid.last_row || column > grid.last_column)
}

/// The loss of the Formula at `location`, whose text the Reader does not give.
pub(crate) fn unreadable_formula(location: Location) -> Error {
    Error::new(ErrorKind::InvalidValue, "the Formula cannot be read").with_location(location)
}

/// The error of a Workbook with no Sheet to convert or to export.
pub(crate) fn no_worksheet() -> Error {
    Error::new(ErrorKind::Usage, "the Workbook has no worksheet")
}

/// The index of the worksheet that `selector` names among `sheets`.
///
/// # Errors
///
/// [`ErrorKind::Usage`] for one that is not there or is not a worksheet.
pub(crate) fn find_worksheet(sheets: &[SheetInfo], selector: SheetSelector<'_>) -> Result<usize> {
    let index = find_sheet(sheets, selector)?;
    match sheets.get(index) {
        Some(sheet) if sheet.kind() != SheetKind::Worksheet => Err(Error::new(
            ErrorKind::Usage,
            format!(
                "Sheet {:?} is a {:?}, not a worksheet",
                sheet.name(),
                sheet.kind()
            ),
        )),
        _ => Ok(index),
    }
}

/// The losses found so far, kept in a Memory Budget of their own with what
/// else the conversion holds.
pub(crate) struct LossLog {
    strict: bool,
    pub(crate) report: ConversionReport,
    pub(crate) budget: MemoryBudget,
}

impl LossLog {
    /// Adds to the report what `reader` does not read.
    pub(crate) fn count_unread(&mut self, reader: &mut Reader<File>) -> Result<()> {
        let report = &mut self.report;
        (report.unread, report.unread_incomplete) = reader.count_unread()?.into_partial();
        Ok(())
    }

    pub(crate) fn new(strict: bool, memory_budget: usize) -> Result<Self> {
        Ok(Self {
            strict,
            report: ConversionReport::default(),
            budget: MemoryBudget::new(memory_budget)?,
        })
    }

    /// Adds the loss that `error` tells.
    ///
    /// # Errors
    ///
    /// `error` itself if the conversion is strict.
    pub(crate) fn add(&mut self, reason: LossReason, error: Error) -> Result<()> {
        if self.strict {
            return Err(error);
        }
        self.note(reason, error);
        Ok(())
    }

    /// Adds the loss of `sheet`, left out for the reason in `message`.
    ///
    /// # Errors
    ///
    /// The loss itself if the conversion is strict.
    pub(crate) fn lose_sheet(&mut self, sheet: &SheetInfo, message: String) -> Result<()> {
        let location = Location::default().with_sheet(sheet.name());
        self.lose(LossReason::Sheet, message, location)
    }

    /// Adds the loss of what is invalid at `location`, for the reason in
    /// `message`.
    ///
    /// # Errors
    ///
    /// The loss itself if the conversion is strict.
    pub(crate) fn lose(
        &mut self,
        reason: LossReason,
        message: impl Into<String>,
        location: Location,
    ) -> Result<()> {
        let error = Error::new(ErrorKind::InvalidValue, message.into()).with_location(location);
        self.add(reason, error)
    }

    /// Adds the loss of a conversion that is not strict.
    fn note(&mut self, reason: LossReason, error: Error) {
        let all = &mut self.report.losses;
        let at = all.iter().position(|losses| losses.reason == reason);
        let at = at.unwrap_or_else(|| {
            all.push(Losses {
                reason,
                count: 0,
                first: Vec::new(),
            });
            all.len() - 1
        });
        let Some(losses) = all.get_mut(at) else {
            return;
        };
        losses.count += 1;
        if losses.first.len() < FIRST_LOSSES
            && self
                .budget
                .try_reserve(LOSS_ESTIMATE.saturating_add(error.to_string().len()))
        {
            losses.first.push(error);
        }
    }
}

/// A Formula of a row, by its column.
type RowFormula<'r> = (u16, Cow<'r, str>);

struct Conversion {
    reader: Reader<File>,
    writer: Writer<File>,
    values_only: bool,
    strict_styles: bool,
    /// The keys of the names of the Sheets that the Writer gets, unless it
    /// is a csv.
    sheets: HashSet<String>,
    /// Whether the next Sheet to copy is shown though it is hidden, since no
    /// worksheet is visible.
    show_next: bool,
    /// The index of the active Sheet of the Reader.
    active: usize,
    /// The Style of the Writer for each one of the Reader met so far, `None`
    /// for the default one.
    styles: HashMap<StyleId, Option<StyleId>>,
    /// What `sheets` and `styles` hold of the Memory Budget.
    maps_charge: Charge,
    log: LossLog,
}

impl Conversion {
    fn sheet(&mut self, index: usize) -> Result<Option<SheetInfo>> {
        Ok(self.reader.sheets()?.get(index).cloned())
    }

    /// Copies every worksheet; the other Sheets are a loss.
    fn copy_sheets(&mut self) -> Result<()> {
        self.active = self.reader.active_sheet()?;
        self.show_next = true;
        for sheet in self.reader.sheets()? {
            if sheet.kind() == SheetKind::Worksheet {
                self.show_next &= sheet.visibility() != SheetVisibility::Visible;
                let key = sheet_name_key(sheet.name());
                self.maps_charge.add(&mut self.log.budget, key.capacity())?;
                self.maps_charge
                    .insert_in_set(&mut self.sheets, key, &mut self.log.budget)?;
            }
        }
        // Before any loss, or a strict conversion fails on a chart instead.
        if self.sheets.is_empty() {
            return Err(no_worksheet());
        }
        for index in 0..self.reader.sheets()?.len() {
            let Some(sheet) = self.sheet(index)? else {
                continue;
            };
            if sheet.kind() == SheetKind::Worksheet {
                self.copy_sheet(index)?;
            } else {
                let message = format!("a {:?} has no Cells to convert", sheet.kind());
                self.log.lose_sheet(&sheet, message)?;
            }
        }
        Ok(())
    }

    /// The Sheet a csv takes: `chosen`, or the first visible worksheet, or
    /// the first one; without `chosen` the others are a loss.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a `chosen` that is not there or is not a
    /// worksheet, or for a Workbook without worksheets.
    fn sheet_for_csv(&mut self, chosen: Option<SheetSelector<'_>>) -> Result<usize> {
        let sheets = self.reader.sheets()?;
        if let Some(selector) = chosen {
            return find_worksheet(sheets, selector);
        }
        let is_worksheet = |sheet: &SheetInfo| sheet.kind() == SheetKind::Worksheet;
        let taken = sheets
            .iter()
            .position(|sheet| is_worksheet(sheet) && sheet.visibility() == SheetVisibility::Visible)
            .or_else(|| sheets.iter().position(is_worksheet))
            .ok_or_else(no_worksheet)?;
        for index in 0..sheets.len() {
            if index != taken
                && let Some(sheet) = self.sheet(index)?
            {
                let message = "a csv holds one Sheet only".to_owned();
                self.log.lose_sheet(&sheet, message)?;
            }
        }
        Ok(taken)
    }

    /// Copies the worksheet at `index`. A first pass over its rows gives its
    /// merged ranges, which the Writer takes before the rows, and its Styles,
    /// which the Reader gives between two rows only. A csv has neither, and
    /// is read once.
    fn copy_sheet(&mut self, index: usize) -> Result<()> {
        let Some(sheet) = self.sheet(index)? else {
            return Ok(());
        };
        self.reader.select_sheet(index)?;
        if matches!(self.reader, Reader::Csv(_)) || matches!(self.writer, Writer::Csv(_)) {
            self.writer.start_sheet(sheet.name(), &[])?;
        } else {
            self.copy_styles(sheet.name())?;
            let widths = self.reader.column_widths()?;
            // An ods gives a width to every column of its grid: those past the
            // one of an xls are not a loss, since a Value there is an error.
            let grid = grid_of(&self.writer);
            let columns: Vec<_> = widths
                .iter()
                .take_while(|&(column, _)| column <= grid.last_column)
                .collect();
            let (rows, frozen_columns) = self.reader.frozen_panes()?;
            let fits = rows <= grid.last_row && frozen_columns <= grid.last_column;
            let frozen = if fits { (rows, frozen_columns) } else { (0, 0) };
            let visibility = self.visibility(&sheet)?;
            // User decision (#827 11.12a): if the active one is hidden, the
            // first visible one is active, as the Writer does by itself.
            let active = visibility == SheetVisibility::Visible && index == self.active;
            let mut options = SheetOptions::from(&columns)
                .visibility(visibility)
                .active(active)
                .frozen_panes(frozen.0, frozen.1);
            options.default_column_width = widths.default_width();
            options.page_orientation = self.reader.page_orientation()?;
            self.writer.start_sheet(sheet.name(), options)?;
            for &range in self.reader.merged_ranges()? {
                match self.writer.merge_cells(range) {
                    Err(error) if is_refusal(&error) => {
                        let at = Location::default()
                            .with_sheet(sheet.name())
                            .with_row(range.first_row())
                            .with_column(range.first_column());
                        self.log
                            .add(LossReason::MergedRange, error.with_location(at))?;
                    }
                    merged => merged?,
                }
            }
            self.reader.select_sheet(index)?;
        }
        while let Some(row) = self.reader.next_row()? {
            let copy = RowCopy {
                writer: &mut self.writer,
                sheets: &self.sheets,
                styles: &self.styles,
                strict_styles: self.strict_styles,
                log: &mut self.log,
                sheet: sheet.name(),
                row,
            };
            copy.write(self.values_only)?;
        }
        Ok(())
    }

    /// The visibility of the copy of the worksheet `sheet`: the first one is
    /// shown if none is visible, which is a loss, as is a very hidden Sheet
    /// in ods, where the Writer only hides it.
    fn visibility(&mut self, sheet: &SheetInfo) -> Result<SheetVisibility> {
        let (visibility, message) = if std::mem::take(&mut self.show_next) {
            let message = "no worksheet is visible: the first one is shown";
            (SheetVisibility::Visible, message)
        } else if sheet.visibility() == SheetVisibility::VeryHidden
            && matches!(self.writer, Writer::Ods(_))
        {
            let message = "ods has no very hidden Sheets: it is hidden";
            (SheetVisibility::Hidden, message)
        } else {
            return Ok(sheet.visibility());
        };
        let location = Location::default().with_sheet(sheet.name());
        self.log.lose(LossReason::Visibility, message, location)?;
        Ok(visibility)
    }

    /// Reads the selected Sheet, `sheet`, to its end and registers in the
    /// Writer the Styles of its Cells, in the order they come.
    fn copy_styles(&mut self, sheet: &str) -> Result<()> {
        // Those of the row that are not registered yet, with their columns.
        let mut new: Vec<(StyleId, u16)> = Vec::new();
        let mut new_charge = Charge::default();
        let mut last = None;
        let grid = blank_grid(&self.writer);
        while let Some(row) = self.reader.next_row()? {
            let index = row.index();
            for (column, cell) in row.cells() {
                if is_left_out(grid, index, column, &cell) {
                    continue;
                }
                let id = cell.style();
                if last.replace(id) == Some(id) || self.styles.contains_key(&id) {
                    continue;
                }
                self.maps_charge
                    .insert(&mut self.styles, id, None, &mut self.log.budget)?;
                new_charge.push(&mut new, (id, column), &mut self.log.budget)?;
            }
            for (id, column) in new.drain(..) {
                let at = Location::default()
                    .with_sheet(sheet)
                    .with_row(index)
                    .with_column(column);
                let written = self.add_style(id, at)?;
                self.styles.insert(id, written);
            }
        }
        new_charge.clear(&mut self.log.budget);
        Ok(())
    }

    /// Registers in the Writer the Style `id` of the Reader, first met at
    /// `at`: refused, without its Number Format, or else the default one.
    ///
    /// # Errors
    ///
    /// The refusal itself under [`StyleFidelity::Strict`].
    fn add_style(&mut self, id: StyleId, at: Location) -> Result<Option<StyleId>> {
        let mut style = self.reader.style(id)?.clone();
        match self.writer.add_style(style.clone()) {
            Err(error) if is_refusal(&error) => {
                let error = error.with_location(at);
                if self.strict_styles {
                    return Err(error);
                }
                self.log.add(LossReason::Style, error)?;
            }
            added => return added.map(Some),
        }
        style.number_format = None;
        match self.writer.add_style(style) {
            Err(error) if is_refusal(&error) => Ok(None),
            added => added.map(Some),
        }
    }
}

/// A row on its way from the Reader to the Writer.
struct RowCopy<'r, 'c> {
    writer: &'c mut Writer<File>,
    sheets: &'c HashSet<String>,
    styles: &'c HashMap<StyleId, Option<StyleId>>,
    strict_styles: bool,
    log: &'c mut LossLog,
    sheet: &'c str,
    row: RowRef<'r>,
}

impl<'r> RowCopy<'r, '_> {
    /// Writes the row; a Formula the Writer refuses is a loss, and its Cell
    /// keeps the Value; so is an Error Value, which becomes `#VALUE!`. With
    /// `values_only` no Formula is written. A row whose Cells are all left out
    /// is not written.
    fn write(mut self, values_only: bool) -> Result<()> {
        let (grid, row) = (blank_grid(self.writer), self.row.index());
        let mut cells = self.row.cells();
        if cells.all(|(column, cell)| is_left_out(grid, row, column, &cell)) {
            return Ok(());
        }
        self.report_error_values()?;
        // A csv never holds a Formula, which is then not a loss.
        let mut charge = Charge::default();
        let mut formulas = if values_only || matches!(self.writer, Writer::Csv(_)) {
            Vec::new()
        } else {
            self.formulas(&mut charge)?
        };
        let mut riches = self.rich_texts(&mut charge)?;
        // shortcut: the row is written again after each Cell whose runs are
        // refused and, in xls, after each refused Formula; check them alone,
        // as `drop_refused` does, if such rows turn out slow.
        while let Err(error) = self.add_row(&formulas, &riches) {
            let column = error.location().column();
            let refused = formulas
                .iter()
                .position(|(at, _)| Some(*at) == column)
                .filter(|_| is_refusal(&error));
            // Without a Formula it is a run Font or the Value that the target
            // refuses.
            let Some(refused) = refused else {
                self.drop_runs(&mut riches, error)?;
                continue;
            };
            self.log.add(LossReason::Formula, error)?;
            formulas.remove(refused);
            self.drop_refused(&mut formulas, refused);
        }
        charge.clear(&mut self.log.budget);
        Ok(())
    }

    /// The Error Values of the row that the Writer does not store are losses.
    fn report_error_values(&mut self) -> Result<()> {
        let format = self.writer.format();
        for (column, cell) in self.row.cells() {
            if let Value::Error(value) = cell.value()
                && let Err(error) = check_error_value(format, &value)
            {
                let error = error.with_location(self.location(column));
                self.log.add(LossReason::ErrorValue, error)?;
            }
        }
        Ok(())
    }

    /// The Formulas of the row, counted in `charge`; one that cannot be read
    /// or does not hold in the copy is a loss.
    fn formulas(&mut self, charge: &mut Charge) -> Result<Vec<RowFormula<'r>>> {
        let mut formulas = Vec::new();
        let mut list = Charge::default();
        for (column, cell) in self.row.cells() {
            if !cell.has_formula() {
                continue;
            }
            // shortcut: the Writer parses the Formula again, 25% more time
            // on a file of Formulas only; check its own tree if that matters.
            let error = match cell.formula() {
                Some(text) => match formula::check_copy(&text, self.sheets) {
                    Ok(()) => {
                        charge.add(&mut self.log.budget, text.len())?;
                        list.push(&mut formulas, (column, text), &mut self.log.budget)?;
                        continue;
                    }
                    Err(error) => error.with_location(self.location(column)),
                },
                None => unreadable_formula(self.location(column)),
            };
            self.log.add(LossReason::Formula, error)?;
        }
        charge.absorb(&mut list);
        Ok(formulas)
    }

    /// The Rich Texts of the row, by column, counted in `charge`: built once,
    /// however many times the row is written. A csv has the text only.
    fn rich_texts(&mut self, charge: &mut Charge) -> Result<Vec<(u16, RichText)>> {
        let mut riches = Vec::new();
        if matches!(self.writer, Writer::Csv(_)) {
            return Ok(riches);
        }
        let mut list = Charge::default();
        for (column, cell) in self.row.cells() {
            if let Some(rich) = cell.rich_text() {
                let runs = rich.runs().len().saturating_mul(size_of::<TextRun>());
                let bytes = rich.text().len().saturating_mul(2).saturating_add(runs);
                charge.add(&mut self.log.budget, bytes)?;
                list.push(&mut riches, (column, rich), &mut self.log.budget)?;
            }
        }
        charge.absorb(&mut list);
        Ok(riches)
    }

    /// Takes out of `riches` the Cell that `error` refuses, which then has
    /// the text alone: a loss.
    ///
    /// # Errors
    ///
    /// `error` itself if it is of no Cell of `riches`, or under
    /// [`StyleFidelity::Strict`].
    fn drop_runs(&mut self, riches: &mut Vec<(u16, RichText)>, error: Error) -> Result<()> {
        let column = error.location().column();
        let refused = riches
            .iter()
            .position(|(at, _)| Some(*at) == column)
            .filter(|_| is_refusal(&error) && !self.strict_styles);
        let Some(refused) = refused else {
            return Err(error);
        };
        riches.remove(refused);
        self.log.add(LossReason::Style, error)
    }

    fn location(&self, column: u16) -> Location {
        Location::default()
            .with_sheet(self.sheet)
            .with_row(self.row.index())
            .with_column(column)
    }

    /// Gives the row to the Writer with `formulas` and `riches`, both in
    /// increasing columns, and `#VALUE!` for each Error Value it does not
    /// store.
    fn add_row(&mut self, formulas: &[RowFormula<'_>], riches: &[(u16, RichText)]) -> Result<()> {
        let format = self.writer.format();
        let mut formulas = formulas.iter().peekable();
        let mut riches = riches.iter().peekable();
        let (grid, row) = (blank_grid(self.writer), self.row.index());
        let cells = self.row.cells();
        let cells = cells.filter(|(column, cell)| !is_left_out(grid, row, *column, cell));
        let cells = cells.map(|(column, cell)| {
            let value = match riches.next_if(|(at, _)| *at == column) {
                Some((_, rich)) => Value::RichText(rich),
                None => match cell.value() {
                    Value::Error(value) if check_error_value(format, &value).is_err() => {
                        Value::Error(ErrorValue::Value)
                    }
                    value => value,
                },
            };
            let mut input: CellInput<'_> = CellInput::new(value);
            input.style = self.styles.get(&cell.style()).copied().flatten();
            if let Some((_, text)) = formulas.next_if(|(at, _)| *at == column) {
                input.formula = Some(text);
                input.array_kind = cell.array_kind();
                input.array_range = cell.array_range();
            }
            (column, input)
        });
        self.writer.add_row(row, cells, None)
    }

    /// After a Formula refused, drops the ones from `start` on whose text the
    /// target refuses too, so that a row full of them is not written again
    /// for each. Only in a conversion that is not strict.
    fn drop_refused(&mut self, formulas: &mut Vec<RowFormula<'_>>, start: usize) {
        let written = match self.writer {
            Writer::Xlsx(_) => formula::xlsx_text,
            Writer::Ods(_) => formula::ods_text,
            Writer::Xls(_) | Writer::Csv(_) => return,
        };
        let mut index = 0;
        formulas.retain(|(column, text)| {
            index += 1;
            if index <= start {
                return true;
            }
            let Err(error) = written(text) else {
                return true;
            };
            let error = error.with_location(self.location(*column));
            self.log.note(LossReason::Formula, error);
            false
        });
    }
}
