//! Options of the Reader and of the Writer.

use std::path::PathBuf;

use crate::columns::FrozenPanes;
use crate::csv::Encoding;
use crate::style::validate;
use crate::temp::TempDir;
use crate::{DocumentProperties, Error, ErrorKind, Font, Format, Result, SheetVisibility, Style};

/// Options to open a Workbook for Streaming Read.
///
/// # Examples
///
/// ```
/// use cellstream::{Format, ReadOptions};
///
/// let options = ReadOptions::default()
///     .memory_budget(16 * 1024 * 1024)
///     .temp_dir("/var/tmp")
///     .raw_dates(true)
///     .format(Format::Csv);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct ReadOptions {
    pub(crate) common: CommonOptions,
    pub(crate) raw_dates: bool,
}

/// The options [`ReadOptions`], [`WriteOptions`] and [`EditOptions`] share.
#[derive(Debug, Clone)]
pub(crate) struct CommonOptions {
    pub(crate) memory_budget: usize,
    pub(crate) temp_dir: Option<PathBuf>,
    pub(crate) format: Option<Format>,
    pub(crate) csv: CsvOptions,
    pub(crate) password: Option<Password>,
}

/// The most UTF-16 code units of a password to write: Excel refuses to save
/// with a longer one (spec §9.5).
const MAX_PASSWORD_UNITS: usize = 255;

/// A password, which `Debug` never shows (#32, user decision).
#[derive(Clone)]
pub(crate) struct Password(pub(crate) String);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(..)")
    }
}

impl Default for CommonOptions {
    fn default() -> Self {
        Self {
            memory_budget: crate::DEFAULT_MEMORY_BUDGET,
            temp_dir: None,
            format: None,
            csv: CsvOptions::default(),
            password: None,
        }
    }
}

impl CommonOptions {
    /// The password, for the code that derives the keys from it: never for a
    /// message.
    pub(crate) fn password(&self) -> Option<&str> {
        self.password.as_ref().map(|Password(text)| text.as_str())
    }

    /// Takes the password to open a Workbook with: an empty one counts as
    /// not given.
    fn set_opening_password(&mut self, password: String) {
        self.password = (!password.is_empty()).then_some(Password(password));
    }

    /// Where the temporary files go, `encrypted` for a Workbook with a
    /// password (spec §9.5, §10.3).
    pub(crate) fn temp_dir(&self, encrypted: bool) -> TempDir {
        let path = self.temp_dir.clone();
        TempDir::new(path.unwrap_or_else(std::env::temp_dir), encrypted)
    }
}

impl ReadOptions {
    /// The Memory Budget in bytes; 64 MiB by default, at least 1 MiB (a
    /// smaller value gives [`ErrorKind::Usage`](crate::ErrorKind::Usage) when
    /// opening).
    #[must_use]
    pub fn memory_budget(mut self, bytes: usize) -> Self {
        self.common.memory_budget = bytes;
        self
    }

    /// The directory of the temporary files; [`std::env::temp_dir`] by
    /// default. cellstream never creates it.
    #[must_use]
    pub fn temp_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.common.temp_dir = Some(dir.into());
        self
    }

    /// Keeps the serial dates of xlsx and xls as Numbers instead of
    /// [`Date`](crate::Date), [`DateTime`](crate::DateTime) or
    /// [`Duration`](crate::Duration). Off by default.
    #[must_use]
    pub fn raw_dates(mut self, raw: bool) -> Self {
        self.raw_dates = raw;
        self
    }

    /// The File Format of the input. By default it is recognised from the
    /// content; csv must always be declared.
    #[must_use]
    pub fn format(mut self, format: Format) -> Self {
        self.common.format = Some(format);
        self
    }

    /// The options of a csv input, ignored for the other File Formats.
    #[must_use]
    pub fn csv(mut self, csv: CsvOptions) -> Self {
        self.common.csv = csv;
        self
    }

    /// The password of an encrypted Workbook, ignored for one that is not
    /// encrypted; an empty one counts as not given. A wrong one gives an
    /// error with [`Error::is_wrong_password`]. It never appears in an error
    /// or in the `Debug` of the options.
    ///
    /// An ods that `LibreOffice` 24.8 or later encrypted needs, only while
    /// opening, 64 MiB outside the Memory Budget to check the password, and
    /// an encrypted temporary file as large as the ods.
    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.common.set_opening_password(password.into());
        self
    }
}

/// Options to open an existing Workbook for Editing.
///
/// # Examples
///
/// ```
/// use cellstream::EditOptions;
///
/// let options = EditOptions::default()
///     .memory_budget(16 * 1024 * 1024)
///     .temp_dir("/var/tmp");
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct EditOptions {
    pub(crate) common: CommonOptions,
}

impl EditOptions {
    /// The Memory Budget in bytes, one for opening, the changes and saving;
    /// 64 MiB by default, at least 1 MiB (a smaller value gives
    /// [`ErrorKind::Usage`](crate::ErrorKind::Usage) when opening).
    #[must_use]
    pub fn memory_budget(mut self, bytes: usize) -> Self {
        self.common.memory_budget = bytes;
        self
    }

    /// The directory of the temporary files; [`std::env::temp_dir`] by
    /// default. cellstream never creates it.
    #[must_use]
    pub fn temp_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.common.temp_dir = Some(dir.into());
        self
    }

    /// The File Format of the Workbook. By default it is recognised from the
    /// content; csv must always be declared.
    #[must_use]
    pub fn format(mut self, format: Format) -> Self {
        self.common.format = Some(format);
        self
    }

    /// The options of a csv, ignored for the other File Formats.
    #[must_use]
    pub fn csv(mut self, csv: CsvOptions) -> Self {
        self.common.csv = csv;
        self
    }

    /// The password of an encrypted Workbook, as
    /// [`ReadOptions::password`]: ignored for one that is not encrypted.
    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.common.set_opening_password(password.into());
        self
    }
}

/// Options to save a Workbook open for Editing.
///
/// # Examples
///
/// ```
/// use cellstream::SaveOptions;
///
/// let options = SaveOptions::default().remove_password(true);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct SaveOptions {
    pub(crate) password: Option<Password>,
    pub(crate) remove_password: bool,
}

impl SaveOptions {
    /// Encrypts the saved Workbook with `password`, as
    /// [`WriteOptions::password`] does: an empty one gives
    /// [`ErrorKind::Usage`] when saving, one over 255 UTF-16 code units
    /// [`ErrorKind::LimitExceeded`]. It never appears in an error or in the
    /// `Debug` of the options.
    ///
    /// Without it an encrypted Workbook is saved with the password that
    /// opened it. An xlsx is always encrypted as Excel does today, with
    /// AES-256, also one that had a weaker encryption.
    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(Password(password.into()));
        self
    }

    /// Whether an encrypted Workbook is saved in clear, for anyone to open;
    /// off by default, and ignored for one that is not encrypted. With a
    /// [`password`](Self::password) too, saving gives [`ErrorKind::Usage`].
    #[must_use]
    pub fn remove_password(mut self, remove: bool) -> Self {
        self.remove_password = remove;
        self
    }

    /// The password to save a Workbook of `format` with, `None` to save it in
    /// clear; `opened` is the one that opened it (spec §9.6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] with both a password and `remove_password`, and
    /// those of [`WriteOptions::check_password`].
    pub(crate) fn password_after(
        self,
        opened: Option<Password>,
        format: Format,
    ) -> Result<Option<Password>> {
        if self.password.is_some() && self.remove_password {
            return Err(Error::new(
                ErrorKind::Usage,
                "a password to save with and remove_password contradict each other",
            ));
        }
        let mut options = WriteOptions::default();
        options.common.password = match self.password {
            None if !self.remove_password => opened,
            given => given,
        };
        options.check_password(format)?;
        Ok(options.common.password)
    }
}

/// Options to create a Workbook with Streaming Write.
///
/// # Examples
///
/// ```
/// use cellstream::{DocumentProperties, StyleFidelity, WriteOptions};
///
/// let mut properties = DocumentProperties::default();
/// properties.title = Some("Export".into());
/// let options = WriteOptions::default()
///     .style_fidelity(StyleFidelity::Strict)
///     .properties(properties);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct WriteOptions {
    pub(crate) common: CommonOptions,
    pub(crate) style_fidelity: StyleFidelity,
    pub(crate) properties: DocumentProperties,
    /// `None` is level 5 (#833, user decision).
    compression: Option<u8>,
    /// The Normal font: only the name and the size, each `None` for the one
    /// of the File Format.
    pub(crate) normal_font: Font,
}

impl WriteOptions {
    /// The Memory Budget in bytes; 64 MiB by default, at least 1 MiB (a
    /// smaller value gives [`ErrorKind::Usage`](crate::ErrorKind::Usage) when
    /// creating).
    #[must_use]
    pub fn memory_budget(mut self, bytes: usize) -> Self {
        self.common.memory_budget = bytes;
        self
    }

    /// The directory of the temporary files; [`std::env::temp_dir`] by
    /// default. cellstream never creates it.
    #[must_use]
    pub fn temp_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.common.temp_dir = Some(dir.into());
        self
    }

    /// What to do with a Style the File Format cannot represent;
    /// [`StyleFidelity::Approximate`] by default.
    #[must_use]
    pub fn style_fidelity(mut self, fidelity: StyleFidelity) -> Self {
        self.style_fidelity = fidelity;
        self
    }

    /// The Document Properties to write. Fixed at creation; by default none.
    #[must_use]
    pub fn properties(mut self, properties: DocumentProperties) -> Self {
        self.properties = properties;
        self
    }

    /// The compression level of xlsx and ods, as in zlib: from 1, the
    /// fastest, to 9, the smallest file; 5 by default. Another number gives
    /// [`ErrorKind::Usage`](crate::ErrorKind::Usage) when creating. Ignored
    /// for csv and xls, which are not compressed.
    #[must_use]
    pub fn compression(mut self, level: u8) -> Self {
        self.compression = Some(level);
        self
    }

    /// The level of [`compression`](Self::compression) for the ZIP writer.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if it is not from 1 to 9.
    pub(crate) fn deflate_level(&self) -> Result<flate2::Compression> {
        let level = self.compression.unwrap_or(5);
        if (1..=9).contains(&level) {
            Ok(flate2::Compression::new(level.into()))
        } else {
            Err(Error::new(
                ErrorKind::Usage,
                format!("the compression level must be from 1 to 9, {level} given"),
            ))
        }
    }

    /// The Normal font of the Workbook, with its size in points: the one of
    /// the Cells whose Style names no font, and the one that the widths of
    /// the columns are measured in. By default Calibri 11 in xlsx, Arial 10
    /// in xls and Liberation Sans 10 in ods; ignored for csv.
    ///
    /// The widths are the ones Excel shows with Calibri 11 and 12, Aptos
    /// Narrow 11 and 12, Arial 10 and 11, and Verdana 10. The digits of any
    /// other font count as 7 px wide: Excel then shows a width that can
    /// differ, by up to 0.2 characters in xlsx and xls; in ods, which holds
    /// lengths, by as much as the digits differ.
    ///
    /// Creating fails as [`add_style`](crate::Writer::add_style) does for
    /// the font of a Style: [`ErrorKind::InvalidValue`] for an empty name or
    /// a size that is not a finite number greater than 0, and in xlsx and
    /// xls [`ErrorKind::LimitExceeded`] for a name longer than 31 characters
    /// or a size outside 1 to 409 points.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{Format, WriteOptions, Writer};
    ///
    /// let options = WriteOptions::default().normal_font("Verdana", 10.0);
    /// let mut writer = Writer::create(Vec::new(), Format::Xlsx, options)?;
    /// writer.start_sheet("Data", &[(0, 20.0)])?;
    /// writer.finish()?;
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    #[must_use]
    pub fn normal_font(self, name: impl Into<String>, size: f64) -> Self {
        self.normal_font_parts(Some(name.into()), Some(size))
    }

    /// [`normal_font`](Self::normal_font) for the Binding, where each part
    /// can be missing: it is then the one of the File Format.
    #[doc(hidden)]
    #[must_use]
    pub fn normal_font_parts(mut self, name: Option<String>, size: Option<f64>) -> Self {
        self.normal_font.name = name;
        self.normal_font.size = size;
        self
    }

    /// The Normal font as the font of a Style, for the checks that a File
    /// Format makes of one; `None` if the options say nothing.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a size no File Format accepts.
    pub(crate) fn normal_style(&self) -> Result<Option<Style>> {
        if self.normal_font == Font::default() {
            return Ok(None);
        }
        let style = Style {
            font: self.normal_font.clone(),
            ..Style::default()
        };
        validate(&style)?;
        Ok(Some(style))
    }

    /// The File Format of the output. With [`create_path`](crate::create_path)
    /// it wins over the extension of the path; with
    /// [`Writer::create`](crate::Writer::create) it must match the format
    /// given there, or creating fails with
    /// [`ErrorKind::Usage`](crate::ErrorKind::Usage).
    #[must_use]
    pub fn format(mut self, format: Format) -> Self {
        self.common.format = Some(format);
        self
    }

    /// The options of a csv output, ignored for the other File Formats.
    #[must_use]
    pub fn csv(mut self, csv: CsvOptions) -> Self {
        self.common.csv = csv;
        self
    }

    /// Encrypts the Workbook with `password`, which never appears in an
    /// error or in the `Debug` of the options. An xlsx is encrypted as Excel
    /// does, and an ods in the standard way of ODF, both with AES-256. Excel
    /// opens no encrypted ods, not even with its password; `LibreOffice`
    /// does. Creating gives [`ErrorKind::Usage`] for an xls, whose
    /// encryption is weak, for a csv, which has none, and for an empty
    /// password, and [`ErrorKind::LimitExceeded`] for one over 255 UTF-16
    /// code units, the most that Excel takes.
    ///
    /// An encrypted xlsx stops at 2 GiB: past it, finishing gives
    /// [`ErrorKind::LimitExceeded`] and leaves the destination as it was.
    /// `VelvetSweatshop` protects no xlsx: Excel tries that password by
    /// itself, and so does [`Reader::open`](crate::Reader::open).
    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.common.password = Some(Password(password.into()));
        self
    }

    /// Checks that `format` can be written with the password, if there is
    /// one: every Writer calls it, so none ever writes in clear a Workbook
    /// that was to be encrypted. Public for the Binding, which needs its own
    /// exception.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if it cannot, or if the password is empty;
    /// [`ErrorKind::LimitExceeded`] if it is too long.
    #[doc(hidden)]
    pub fn check_password(&self, format: Format) -> Result<()> {
        let Some(Password(password)) = &self.common.password else {
            return Ok(());
        };
        let usage = |message| Err(Error::new(ErrorKind::Usage, message));
        if format == Format::Csv {
            return usage("a csv cannot have a password");
        }
        if password.is_empty() {
            return usage("the password is empty");
        }
        if format == Format::Xls {
            return usage(
                "an xls cannot have a password: its encryption, RC4, is weak; write an xlsx instead",
            );
        }
        if password.encode_utf16().count() > MAX_PASSWORD_UNITS {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("the password is longer than {MAX_PASSWORD_UNITS} UTF-16 code units"),
            ));
        }
        Ok(())
    }
}

/// The options of a Sheet, given to
/// [`Writer::start_sheet`](crate::Writer::start_sheet) (spec §5.4). A slice
/// of column widths alone converts into it.
///
/// # Examples
///
/// ```
/// use cellstream::{Format, SheetOptions, WriteOptions, Writer};
///
/// let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default())?;
/// let options = SheetOptions::default()
///     .column_widths(&[(0, 20.0)])
///     .default_column_width(12.0);
/// writer.start_sheet("Wide", options)?;
/// writer.start_sheet("Only column A", &[(0, 20.0)])?;
/// # writer.finish()?;
/// # Ok::<(), cellstream::Error>(())
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SheetOptions<'a> {
    pub(crate) column_widths: &'a [(u16, f64)],
    pub(crate) default_column_width: Option<f64>,
    pub(crate) visibility: SheetVisibility,
    pub(crate) active: bool,
    pub(crate) frozen_panes: FrozenPanes,
    pub(crate) page_orientation: Option<PageOrientation>,
}

impl<'a> SheetOptions<'a> {
    /// The widths of the columns as (0-based column, width in characters)
    /// pairs, from 0 to 255 characters; 0 hides the column. By default none.
    #[must_use]
    pub fn column_widths(mut self, widths: &'a [(u16, f64)]) -> Self {
        self.column_widths = widths;
        self
    }

    /// The width in characters of every column without one of its own, from
    /// 0 to 255; 0 hides them all. By default the 8.43 of Excel. In ods a
    /// Reader finds it only if no column past the 8,191st has another width.
    #[must_use]
    pub fn default_column_width(mut self, width: f64) -> Self {
        self.default_column_width = Some(width);
        self
    }

    /// Whether the Sheet is shown, as by default, or hidden; ignored in a
    /// csv. Without a visible Sheet [`Writer::finish`](crate::Writer::finish)
    /// gives [`ErrorKind::Usage`]. In ods a very hidden Sheet is written as
    /// hidden, so the user can show it: the format has no other.
    #[must_use]
    pub fn visibility(mut self, visibility: SheetVisibility) -> Self {
        self.visibility = visibility;
        self
    }

    /// Whether this is the Sheet that a program shows when it opens the
    /// Workbook; ignored in a csv. By default it is the first visible one. A
    /// second active Sheet, or one that is not visible, is an
    /// [`ErrorKind::Usage`] of
    /// [`Writer::start_sheet`](crate::Writer::start_sheet). A Sheet of
    /// [`Editor::add_sheet`](crate::Editor::add_sheet) takes the place of the
    /// active one of the file. Excel ignores the
    /// active Sheet of an ods, and shows the first one; `LibreOffice` does not.
    #[must_use]
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// How many `rows` from the first and `columns` from column A stay in
    /// view while the others scroll, such as `(1, 0)` for a header row; by
    /// default none. Ignored in a csv; Excel ignores them in an ods,
    /// `LibreOffice` does not.
    #[must_use]
    pub fn frozen_panes(mut self, rows: u32, columns: u16) -> Self {
        self.frozen_panes = FrozenPanes { rows, columns };
        self
    }

    /// How the Sheet is printed, on A4 paper; ignored in a csv. By default
    /// the file does not say it: programs then print in portrait, on their
    /// own default paper.
    #[must_use]
    pub fn page_orientation(mut self, orientation: PageOrientation) -> Self {
        self.page_orientation = Some(orientation);
        self
    }
}

/// How the pages of a Sheet are printed (spec §6), written with
/// [`SheetOptions::page_orientation`] and read with
/// [`Reader::page_orientation`](crate::Reader::page_orientation).
///
/// # Examples
///
/// ```
/// use cellstream::{PageOrientation, SheetOptions};
///
/// let options = SheetOptions::default().page_orientation(PageOrientation::Landscape);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageOrientation {
    /// Taller than wide.
    Portrait,
    /// Wider than tall.
    Landscape,
}

impl PageOrientation {
    /// The name in xlsx ([ECMA-376-1] §18.18.50 `ST_Orientation`) and in ods
    /// (ODF 1.4 Part 3 §20.333 style:print-orientation).
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        }
    }

    /// The orientation with this [`name`](Self::name), exactly, as in Excel;
    /// none for any other text (spec §9.0).
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        [Self::Portrait, Self::Landscape]
            .into_iter()
            .find(|orientation| orientation.name() == name)
    }
}

/// The orientation of a Sheet being read: the first page setup of the file
/// counts, even one that gives none (spec §9.0).
#[derive(Debug, Default)]
pub(crate) struct FirstPageSetup {
    met: bool,
    orientation: Option<PageOrientation>,
}

impl FirstPageSetup {
    /// Meets a page setup that gives `orientation`.
    pub(crate) fn meet(&mut self, orientation: Option<PageOrientation>) {
        if !self.met {
            self.met = true;
            self.orientation = orientation;
        }
    }

    pub(crate) fn orientation(&self) -> Option<PageOrientation> {
        self.orientation
    }
}

/// The active Sheet of a Workbook being written (spec §9.0): the one of
/// [`SheetOptions::active`], or the first visible. Excel shows the active
/// Sheet of an xlsx even if it is hidden.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ActiveSheet {
    sheets: usize,
    chosen: Option<usize>,
    first_visible: Option<usize>,
}

impl ActiveSheet {
    /// None chosen yet, among the Sheets that come after the `sheets` that an
    /// existing Workbook has.
    pub(crate) fn after(sheets: usize) -> Self {
        Self {
            sheets,
            ..Self::default()
        }
    }

    /// The index of the Sheet given as active, if any.
    pub(crate) fn chosen(&self) -> Option<usize> {
        self.chosen
    }

    /// The index that the next Sheet takes.
    pub(crate) fn next(&self) -> usize {
        self.sheets
    }

    /// Forgets that the Sheet `index`, which an Editor removes, is the active
    /// one.
    pub(crate) fn remove(&mut self, index: usize) {
        self.chosen.take_if(|chosen| *chosen == index);
    }

    /// Counts the next Sheet, with its `options`: called after its other
    /// checks, since an error leaves it out.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a second active Sheet or a hidden one.
    pub(crate) fn add(&mut self, options: SheetOptions<'_>) -> Result<()> {
        let visible = options.visibility == SheetVisibility::Visible;
        if options.active {
            let refused = |message| Err(Error::new(ErrorKind::Usage, message));
            if !visible {
                return refused("the active Sheet must be visible");
            }
            if self.chosen.is_some() {
                return refused("another Sheet is already the active one");
            }
            self.chosen = Some(self.sheets);
        }
        if visible {
            self.first_visible.get_or_insert(self.sheets);
        }
        self.sheets += 1;
        Ok(())
    }

    /// The index of the active Sheet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if no Sheet is visible (spec §9.0).
    pub(crate) fn index(&self) -> Result<usize> {
        self.chosen
            .or(self.first_visible)
            .ok_or_else(|| Error::new(ErrorKind::Usage, "at least one Sheet must be visible"))
    }
}

impl<'a> From<&'a [(u16, f64)]> for SheetOptions<'a> {
    fn from(widths: &'a [(u16, f64)]) -> Self {
        Self::default().column_widths(widths)
    }
}

impl<'a, const N: usize> From<&'a [(u16, f64); N]> for SheetOptions<'a> {
    fn from(widths: &'a [(u16, f64); N]) -> Self {
        Self::default().column_widths(widths)
    }
}

impl<'a> From<&'a Vec<(u16, f64)>> for SheetOptions<'a> {
    fn from(widths: &'a Vec<(u16, f64)>) -> Self {
        Self::default().column_widths(widths)
    }
}

/// The options of csv, for reading and for writing (spec §9.4).
///
/// Nothing is detected automatically except the BOM and the `sep=` line.
/// Opening or creating a csv with invalid options gives
/// [`ErrorKind::Usage`]; the options for writing only are ignored when
/// reading, those for reading only when writing.
///
/// # Examples
///
/// ```
/// use cellstream::{CsvOptions, LineEnding, ReadOptions};
///
/// let csv = CsvOptions::default()
///     .delimiter(';')
///     .decimal_separator(',')
///     .encoding("windows-1252")
///     .line_ending(LineEnding::Lf)
///     .infer_types(true);
/// let options = ReadOptions::default().csv(csv);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of spec §9.4, set through builders"
)]
pub struct CsvOptions {
    pub(crate) delimiter: Option<char>,
    pub(crate) enclosure: char,
    pub(crate) escape: Option<char>,
    pub(crate) encoding: String,
    pub(crate) line_ending: LineEnding,
    pub(crate) sep_line: bool,
    pub(crate) bom: bool,
    pub(crate) infer_types: bool,
    pub(crate) decimal_separator: char,
    pub(crate) escape_formulas: bool,
    /// The order of a local date and its separator.
    pub(crate) date_order: Option<(DateOrder, char)>,
    pub(crate) thousands_separator: Option<char>,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            delimiter: None,
            enclosure: '"',
            escape: None,
            encoding: "UTF-8".to_owned(),
            line_ending: LineEnding::CrLf,
            sep_line: false,
            bom: false,
            infer_types: false,
            decimal_separator: '.',
            escape_formulas: false,
            date_order: None,
            thousands_separator: None,
        }
    }
}

impl CsvOptions {
    /// The field delimiter, an ASCII character other than CR and LF. By
    /// default the one of a `sep=` line when reading, otherwise `,`; an
    /// explicit delimiter makes a `sep=` line a data row.
    #[must_use]
    pub fn delimiter(mut self, delimiter: char) -> Self {
        self.delimiter = Some(delimiter);
        self
    }

    /// The enclosure, an ASCII character other than CR and LF; `"` by
    /// default. Inside an enclosed field it is doubled.
    #[must_use]
    pub fn enclosure(mut self, enclosure: char) -> Self {
        self.enclosure = enclosure;
        self
    }

    /// The escape, an ASCII character other than CR and LF; off by default.
    /// Inside an enclosed field it gives the character after it.
    #[must_use]
    pub fn escape(mut self, escape: char) -> Self {
        self.escape = Some(escape);
        self
    }

    /// The WHATWG label of the encoding, or `utf-32`, `utf-32le` or
    /// `utf-32be`; `UTF-8` by default. A BOM wins over it when reading.
    #[must_use]
    pub fn encoding(mut self, label: impl Into<String>) -> Self {
        self.encoding = label.into();
        self
    }

    /// The end of each written record; [`LineEnding::CrLf`] by default.
    /// Writing only.
    #[must_use]
    pub fn line_ending(mut self, line_ending: LineEnding) -> Self {
        self.line_ending = line_ending;
        self
    }

    /// Writes a `sep=` line with the delimiter first. Off by default;
    /// writing only.
    #[must_use]
    pub fn sep_line(mut self, sep_line: bool) -> Self {
        self.sep_line = sep_line;
        self
    }

    /// Writes the BOM of a Unicode encoding (UTF-8, UTF-16, UTF-32). Off by
    /// default; writing only.
    #[must_use]
    pub fn bom(mut self, bom: bool) -> Self {
        self.bom = bom;
        self
    }

    /// Type Inference: recognises the forms the csv writer produces instead
    /// of reading every field as a String. Off by default; reading only.
    #[must_use]
    pub fn infer_types(mut self, infer_types: bool) -> Self {
        self.infer_types = infer_types;
        self
    }

    /// The decimal separator of Numbers, `.` (the default) or `,`.
    #[must_use]
    pub fn decimal_separator(mut self, separator: char) -> Self {
        self.decimal_separator = separator;
        self
    }

    /// Prefixes `'` to a String that starts with `=`, `+`, `-`, `@`, tab or
    /// CR, so that a spreadsheet does not run it as a formula. Off by
    /// default; writing only.
    #[must_use]
    pub fn escape_formulas(mut self, escape_formulas: bool) -> Self {
        self.escape_formulas = escape_formulas;
        self
    }

    /// Type Inference also recognises the dates of a country, with the parts
    /// in `order` around `separator`, one of `/`, `-` and `.`: day and month
    /// of one or two digits, the year of four (`1/3/2024`), then optionally a
    /// space and `h:mm` or `h:mm:ss`. Off by default; reading only.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{CsvOptions, Date, DateOrder, ReadOptions, Value, csv};
    ///
    /// let options = CsvOptions::default()
    ///     .delimiter(';')
    ///     .infer_types(true)
    ///     .decimal_separator(',')
    ///     .thousands_separator('.')
    ///     .date_order(DateOrder::DayMonthYear, '/');
    /// let options = ReadOptions::default().csv(options);
    /// let mut reader = csv::Reader::open(&b"01/03/2024;1.234,5"[..], options)?;
    /// reader.select_sheet(0)?;
    /// let row = reader.next_row()?.unwrap();
    /// let date = Date::new(2024, 3, 1).unwrap();
    /// assert_eq!(row.get(0).unwrap().value(), Value::Date(date));
    /// assert_eq!(row.get(1).unwrap().value(), Value::Number(1234.5));
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    #[must_use]
    pub fn date_order(mut self, order: DateOrder, separator: char) -> Self {
        self.date_order = Some((order, separator));
        self
    }

    /// Type Inference also recognises Numbers with this separator between
    /// groups of exactly three digits (`1.000.000`): `.`, `,`, `'`, a space,
    /// U+00A0 or U+202F, and never the decimal separator. Off by default;
    /// reading only.
    #[must_use]
    pub fn thousands_separator(mut self, separator: char) -> Self {
        self.thousands_separator = Some(separator);
        self
    }

    /// The delimiter, `,` when it is null: the one written, and the one
    /// read without a `sep=` line (spec §9.4).
    pub(crate) fn delimiter_or_comma(&self) -> char {
        self.delimiter.unwrap_or(',')
    }

    /// Checks the options that apply to reading (spec §9.4), as opening a csv
    /// does.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for an invalid option.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{CsvOptions, ErrorKind};
    ///
    /// let options = CsvOptions::default().enclosure(',');
    /// assert_eq!(options.validate_read().unwrap_err().kind(), ErrorKind::Usage);
    /// ```
    pub fn validate_read(&self) -> Result<()> {
        self.read_encoding().map(drop)
    }

    /// Checks the options that apply to writing (spec §9.4), as creating a
    /// csv does.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for an invalid option.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{CsvOptions, ErrorKind};
    ///
    /// let options = CsvOptions::default().encoding("windows-1252").bom(true);
    /// assert!(options.validate_read().is_ok());
    /// assert_eq!(options.validate_write().unwrap_err().kind(), ErrorKind::Usage);
    /// ```
    pub fn validate_write(&self) -> Result<()> {
        self.write_encoding().map(drop)
    }

    /// [`Self::validate_read`], giving the encoding of the label.
    pub(crate) fn read_encoding(&self) -> Result<Encoding> {
        if let Some((_, separator)) = self.date_order
            && !matches!(separator, '/' | '-' | '.')
        {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("the csv date separator {separator:?} is not '/', '-' or '.'"),
            ));
        }
        if let Some(separator) = self.thousands_separator {
            if !matches!(separator, '.' | ',' | '\'' | ' ' | '\u{a0}' | '\u{202f}') {
                return Err(Error::new(
                    ErrorKind::Usage,
                    format!(
                        "the csv thousands separator {separator:?} is not '.', ',', an \
                         apostrophe, a space, U+00A0 or U+202F"
                    ),
                ));
            }
            if separator == self.decimal_separator {
                return Err(Error::new(
                    ErrorKind::Usage,
                    "the csv thousands and decimal separators are the same character",
                ));
            }
        }
        self.shared_encoding()
    }

    /// Checks the options that apply to both reading and writing, giving the
    /// encoding of the label.
    fn shared_encoding(&self) -> Result<Encoding> {
        if let Some(delimiter) = self.delimiter {
            check_character("delimiter", delimiter)?;
        }
        check_character("enclosure", self.enclosure)?;
        if let Some(escape) = self.escape {
            check_character("escape", escape)?;
        }
        // A null delimiter is checked as the `,` it falls back to.
        let delimiter = self.delimiter_or_comma();
        let clash = if delimiter == self.enclosure {
            Some("delimiter and enclosure")
        } else if self.escape == Some(delimiter) {
            Some("delimiter and escape")
        } else if self.escape == Some(self.enclosure) {
            Some("enclosure and escape")
        } else {
            None
        };
        if let Some(pair) = clash {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("the csv {pair} are the same character"),
            ));
        }
        if !matches!(self.decimal_separator, '.' | ',') {
            return Err(Error::new(
                ErrorKind::Usage,
                format!(
                    "the csv decimal separator {:?} is neither '.' nor ','",
                    self.decimal_separator
                ),
            ));
        }
        Encoding::for_label(&self.encoding)
    }

    /// [`Self::validate_write`], giving the encoding of the label.
    pub(crate) fn write_encoding(&self) -> Result<Encoding> {
        let encoding = self.shared_encoding()?;
        if self.bom && encoding.bom().is_none() {
            return Err(Error::new(
                ErrorKind::Usage,
                format!(
                    "a BOM needs UTF-8, UTF-16 or UTF-32, but the csv encoding is {:?}",
                    self.encoding
                ),
            ));
        }
        Ok(encoding)
    }
}

/// Checks a delimiter, enclosure or escape: ASCII, never CR or LF.
fn check_character(option: &str, character: char) -> Result<()> {
    if !character.is_ascii() {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("the csv {option} {character:?} is not an ASCII character"),
        ));
    }
    if matches!(character, '\r' | '\n') {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("the csv {option} cannot be CR or LF"),
        ));
    }
    Ok(())
}

/// The order of day, month and year in the dates of a csv, for
/// [`CsvOptions::date_order`].
///
/// # Examples
///
/// ```
/// use cellstream::{CsvOptions, DateOrder};
///
/// let american = CsvOptions::default().date_order(DateOrder::MonthDayYear, '/');
/// # let _ = american;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DateOrder {
    /// `31/12/2024`.
    DayMonthYear,
    /// `12/31/2024`.
    MonthDayYear,
    /// `2024/12/31`.
    YearMonthDay,
}

/// The end of a written csv record.
///
/// # Examples
///
/// ```
/// use cellstream::LineEnding;
///
/// assert_eq!(LineEnding::default(), LineEnding::CrLf);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LineEnding {
    /// CR LF, as Excel writes.
    #[default]
    CrLf,
    /// LF.
    Lf,
    /// CR.
    Cr,
}

impl LineEnding {
    /// The characters of the line ending.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::CrLf => "\r\n",
            Self::Lf => "\n",
            Self::Cr => "\r",
        }
    }
}

/// How faithful a written Style must be when the File Format cannot
/// represent it.
///
/// It applies neither to column widths, nor to csv (which drops Styles). Of
/// the Number Format it applies only to one ods cannot hold.
///
/// # Examples
///
/// ```
/// use cellstream::StyleFidelity;
///
/// assert_eq!(StyleFidelity::default(), StyleFidelity::Approximate);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum StyleFidelity {
    /// Approximates the attribute in a deterministic, documented way.
    #[default]
    Approximate,
    /// Rejects the Style with [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue)
    /// when it is registered.
    Strict,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let read = ReadOptions::default();
        assert_eq!(read.common.memory_budget, crate::DEFAULT_MEMORY_BUDGET);
        assert_eq!(read.common.temp_dir, None);
        assert!(!read.raw_dates);
        assert_eq!(read.common.format, None);
        let write = WriteOptions::default();
        assert_eq!(write.common.memory_budget, crate::DEFAULT_MEMORY_BUDGET);
        assert_eq!(write.common.temp_dir, None);
        assert_eq!(write.style_fidelity, StyleFidelity::Approximate);
        assert_eq!(write.properties, DocumentProperties::default());
    }

    #[test]
    fn builders_set_the_fields() {
        let read = ReadOptions::default()
            .memory_budget(2 << 20)
            .temp_dir("tmp")
            .raw_dates(true)
            .format(Format::Ods);
        assert_eq!(read.common.memory_budget, 2 << 20);
        assert_eq!(read.common.temp_dir, Some(PathBuf::from("tmp")));
        assert!(read.raw_dates);
        assert_eq!(read.common.format, Some(Format::Ods));
    }
}
