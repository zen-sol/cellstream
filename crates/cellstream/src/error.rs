//! The error type shared by every File Format.

use std::fmt;
use std::sync::Arc;

use crate::process::OtherProcess;

/// A [`std::result::Result`] whose error is [`cellstream::Error`](Error).
pub type Result<T> = std::result::Result<T, Error>;

/// An error of cellstream.
///
/// One opaque type for every File Format. [`kind`](Error::kind) says what
/// went wrong, [`location`](Error::location) where, and
/// [`source`](std::error::Error::source) gives the underlying cause, such as a
/// [`std::io::Error`]. The message is in English, names the rule or the limit,
/// and includes the location as a user sees it (cell `B5`, row numbers from 1),
/// while the [`Location`] getters stay 0-based.
///
/// # Examples
///
/// ```
/// use cellstream::ErrorKind;
///
/// let missing = std::env::temp_dir().join("cellstream-doc-missing-dir");
/// let error = cellstream::spool(&b"a,b"[..], &missing).unwrap_err();
/// assert_eq!(error.kind(), ErrorKind::Io);
/// assert!(std::error::Error::source(&error).is_some());
/// ```
pub struct Error {
    inner: Arc<Inner>,
}

#[derive(Debug, Clone)]
struct Inner {
    kind: ErrorKind,
    message: String,
    location: Location,
    formula: Option<FormulaError>,
    wrong_password: bool,
    source: Option<Arc<dyn std::error::Error + Send + Sync + 'static>>,
}

impl Error {
    /// Creates an error without location and without source.
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                kind,
                message: message.into(),
                location: Location::default(),
                formula: None,
                wrong_password: false,
                source: None,
            }),
        }
    }

    /// The [`ErrorKind::InvalidValue`] error of a value that the Binding
    /// refuses before a Writer or an Editor sees it, at what is known of its
    /// Cell (spec §8.3).
    #[doc(hidden)]
    pub fn invalid_value_at(
        message: &str,
        sheet: &str,
        row: Option<u32>,
        column: Option<u16>,
    ) -> Self {
        let mut location = Location::default().with_sheet(sheet);
        location.row = row;
        location.column = column;
        Self::new(ErrorKind::InvalidValue, message).with_location(location)
    }

    /// The [`ErrorKind::Encrypted`] error of a Workbook that the password of
    /// the options does not open (spec §9.5).
    pub(crate) fn wrong_password() -> Self {
        let mut error = Self::new(ErrorKind::Encrypted, "the password is wrong");
        Arc::make_mut(&mut error.inner).wrong_password = true;
        error
    }

    /// Creates the [`ErrorKind::InvalidValue`] error of the text of a
    /// Formula, refused for `reason` (spec §8.1).
    pub(crate) fn invalid_formula(reason: FormulaErrorReason, message: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::InvalidValue, message);
        Arc::make_mut(&mut error.inner).formula = Some(FormulaError {
            reason,
            position: None,
        });
        error
    }

    /// The same error as one of the text of a Formula (spec §8.1), at the
    /// 0-based character `position` unless it has one already: a limit has
    /// [`FormulaErrorReason::Limit`], a refused value without a reason
    /// [`FormulaErrorReason::Unsupported`], and any other kind stays as it is.
    #[must_use]
    pub(crate) fn in_formula(mut self, position: Option<u32>) -> Self {
        let reason = match self.kind() {
            ErrorKind::LimitExceeded => FormulaErrorReason::Limit,
            ErrorKind::InvalidValue => FormulaErrorReason::Unsupported,
            _ => return self,
        };
        let formula = Arc::make_mut(&mut self.inner)
            .formula
            .get_or_insert(FormulaError {
                reason,
                position: None,
            });
        formula.position = formula.position.or(position);
        self
    }

    /// Creates an [`ErrorKind::Io`] error caused by `source`, whose message is
    /// the one that counts for a Writer used by another process.
    pub(crate) fn io(message: impl Into<String>, source: std::io::Error) -> Self {
        let message = match source.get_ref().and_then(|e| e.downcast_ref()) {
            Some(other @ OtherProcess) => other.to_string(),
            None => message.into(),
        };
        Self::new(ErrorKind::Io, message).with_source(source)
    }

    /// Sets the location; a shared error is copied first.
    #[must_use]
    pub(crate) fn with_location(mut self, location: Location) -> Self {
        Arc::make_mut(&mut self.inner).location = location;
        self
    }

    /// Sets the location to the part `part` alone.
    #[must_use]
    pub(crate) fn at_part(self, part: impl Into<String>) -> Self {
        self.with_location(Location::in_part(part))
    }

    /// Changes the location with `change`, keeping what it does not set; a
    /// shared error is copied first.
    #[must_use]
    pub(crate) fn map_location(mut self, change: impl FnOnce(Location) -> Location) -> Self {
        let inner = Arc::make_mut(&mut self.inner);
        inner.location = change(std::mem::take(&mut inner.location));
        self
    }

    /// Sets the underlying cause; a shared error is copied first.
    #[must_use]
    pub(crate) fn with_source(
        mut self,
        source: impl Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    ) -> Self {
        Arc::make_mut(&mut self.inner).source = Some(Arc::from(source.into()));
        self
    }

    /// The same error, shared.
    pub(crate) fn share(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }

    /// An [`std::io::Error`] that carries this error, for a reader that has
    /// to implement [`std::io::Read`]; [`carried_by`](Self::carried_by) takes
    /// it back.
    pub(crate) fn into_io(self) -> std::io::Error {
        std::io::Error::other(self)
    }

    /// The error that `error` carries, if it came from
    /// [`into_io`](Self::into_io).
    pub(crate) fn carried_by(error: &std::io::Error) -> Option<Self> {
        error.get_ref()?.downcast_ref::<Self>().map(Self::share)
    }

    /// `true` for the kinds that poison a Reader or a Writer (spec §8.2).
    pub(crate) fn poisons(&self) -> bool {
        matches!(
            self.kind(),
            ErrorKind::Io | ErrorKind::Corrupt | ErrorKind::MemoryBudgetExceeded
        )
    }

    /// The [`ErrorKind::Usage`] error of every call on an object that this
    /// error poisoned, with this error as its source.
    fn poisoned_by(&self) -> Self {
        Self::new(
            ErrorKind::Usage,
            "the object is unusable after an earlier error",
        )
        .with_source(self.share())
    }

    /// The [`ErrorKind::Usage`] error of a Writer asked to write before
    /// `start_sheet`.
    pub(crate) fn no_sheet() -> Self {
        Self::new(ErrorKind::Usage, "no Sheet: call start_sheet first")
    }

    /// The [`ErrorKind::Usage`] error of a Reader whose `method` is called
    /// before `select_sheet`.
    pub(crate) fn no_selected_sheet(method: &str) -> Self {
        Self::new(
            ErrorKind::Usage,
            format!("{method} needs a Sheet chosen with select_sheet"),
        )
    }

    /// The [`ErrorKind::Usage`] error of a Reader whose `method` is called
    /// before the last row of the Sheet.
    pub(crate) fn before_last_row(method: &str) -> Self {
        Self::new(
            ErrorKind::Usage,
            format!("{method} comes after the last row of the Sheet"),
        )
    }

    /// The [`ErrorKind::Usage`] error of a Writer given a row not after the
    /// previous one.
    pub(crate) fn rows_out_of_order() -> Self {
        Self::new(ErrorKind::Usage, "rows must be written in increasing order")
    }

    /// The [`ErrorKind::Usage`] error of a Writer given a column not after
    /// the previous one of the row.
    pub(crate) fn columns_out_of_order() -> Self {
        Self::new(ErrorKind::Usage, "columns must increase within a row")
    }

    /// The [`ErrorKind::Usage`] error of a Writer given a [`StyleId`] of
    /// another Writer or of a Reader.
    ///
    /// [`StyleId`]: crate::StyleId
    pub(crate) fn unknown_style() -> Self {
        Self::new(
            ErrorKind::Usage,
            "the StyleId is not one of this Writer or Editor",
        )
    }

    /// The [`ErrorKind::Usage`] error of a Reader given a [`StyleId`] of
    /// another Reader or of a Writer.
    ///
    /// [`StyleId`]: crate::StyleId
    pub(crate) fn style_of_another_reader() -> Self {
        Self::new(ErrorKind::Usage, "the StyleId is not one of this Reader")
    }

    /// The [`ErrorKind::Usage`] error of a Writer finished without a Sheet.
    pub(crate) fn no_sheet_to_finish() -> Self {
        Self::new(
            ErrorKind::Usage,
            "a Workbook needs at least one Sheet: call start_sheet before finish",
        )
    }

    /// What went wrong.
    pub fn kind(&self) -> ErrorKind {
        self.inner.kind
    }

    /// Where it went wrong. Every field may be absent.
    pub fn location(&self) -> &Location {
        &self.inner.location
    }

    /// Why and where the text of a Formula to write was refused, for an
    /// [`InvalidValue`](ErrorKind::InvalidValue) or a
    /// [`LimitExceeded`](ErrorKind::LimitExceeded) that comes from it;
    /// `None` for any other error.
    pub fn formula(&self) -> Option<&FormulaError> {
        self.inner.formula.as_ref()
    }

    /// `true` for an [`Encrypted`](ErrorKind::Encrypted) Workbook that the
    /// password given does not open; `false` if none was given, if cellstream
    /// does not know the encryption, and for any other error.
    pub fn is_wrong_password(&self) -> bool {
        self.inner.wrong_password
    }
}

/// Why and where the text of a Formula was refused.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, ErrorKind, Format, FormulaErrorReason, WriteOptions, Writer};
///
/// let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let cell = CellInput::new(3.0).with_formula("=1+ROUND(2.5)");
/// let error = writer.add_row(0, [(0, cell)], None).unwrap_err();
/// assert_eq!(error.kind(), ErrorKind::InvalidValue);
/// let formula = error.formula().unwrap();
/// assert_eq!(formula.reason(), FormulaErrorReason::ArgumentCount);
/// assert_eq!(formula.position(), Some(3));
/// # Ok::<(), cellstream::Error>(())
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormulaError {
    reason: FormulaErrorReason,
    position: Option<u32>,
}

impl FormulaError {
    /// Why the Formula was refused.
    pub fn reason(&self) -> FormulaErrorReason {
        self.reason
    }

    /// The 0-based character of the text where the error is, the `=` being
    /// character 0; the message counts from 1. `None` for a limit of the
    /// whole Formula.
    pub fn position(&self) -> Option<u32> {
        self.position
    }
}

/// Why a Formula was refused: the reason of a [`FormulaError`].
///
/// # Examples
///
/// ```
/// use cellstream::{Error, FormulaErrorReason};
///
/// fn is_typo(error: &Error) -> bool {
///     error.formula().is_some_and(|formula| {
///         matches!(
///             formula.reason(),
///             FormulaErrorReason::Syntax | FormulaErrorReason::MissingSheet
///         )
///     })
/// }
/// # let _ = is_typo;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormulaErrorReason {
    /// The text is outside the Canonical Formula Syntax.
    Syntax,
    /// The target File Format does not have the function or, in a conversion,
    /// no File Format does.
    UnavailableFunction,
    /// The function does not take this number of arguments.
    ArgumentCount,
    /// A reference to what the Workbook to write cannot have: another
    /// Workbook, a table or, in xls and in a conversion, a defined name.
    UnsupportedReference,
    /// The Workbook has no Sheet with the name cited; found by `finish`, or
    /// in a conversion with the Cell.
    MissingSheet,
    /// The target File Format cannot hold another element of the Formula,
    /// such as `#` or `@` in xls and ods.
    Unsupported,
    /// A limit is exceeded: the reason of every
    /// [`LimitExceeded`](ErrorKind::LimitExceeded).
    Limit,
}

/// The poisoning of a Reader or a Writer (spec §8.2): after an error that
/// poisons, every call fails with [`ErrorKind::Usage`] and that error as its
/// source.
#[derive(Default)]
pub(crate) struct Poison(Option<Error>);

impl Poison {
    /// Fails with [`ErrorKind::Usage`] if an earlier error poisoned the
    /// object.
    pub(crate) fn check(&self) -> Result<()> {
        match &self.0 {
            Some(error) => Err(error.poisoned_by()),
            None => Ok(()),
        }
    }

    /// `result` as it is, after poisoning the object with its error if that
    /// error [poisons](Error::poisons).
    pub(crate) fn record<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result
            && error.poisons()
        {
            self.poison(error);
        }
        result
    }

    /// Poisons the object with `error`, whatever its kind: for the calls
    /// whose rule differs from [`Error::poisons`].
    pub(crate) fn poison(&mut self, error: &Error) {
        self.0 = Some(error.share());
    }

    /// `true` once an error poisoned the object.
    pub(crate) fn is_poisoned(&self) -> bool {
        self.0.is_some()
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.inner.message)?;
        let location = &self.inner.location;
        let mut parts = Vec::new();
        if let Some(sheet) = &location.sheet {
            parts.push(format!("sheet '{sheet}'"));
        }
        match (location.row, location.column) {
            (Some(row), Some(column)) => {
                parts.push(format!(
                    "cell {}{}",
                    column_name(column),
                    u64::from(row) + 1
                ));
            }
            (Some(row), None) => parts.push(format!("row {}", u64::from(row) + 1)),
            (None, Some(column)) => parts.push(format!("column {}", column_name(column))),
            (None, None) => {}
        }
        if let Some(part) = &location.part {
            parts.push(format!("part '{part}'"));
        }
        match location.position {
            Some(Position::Offset(offset)) => parts.push(format!("offset {offset}")),
            Some(Position::Line(line)) => parts.push(format!("line {}", u128::from(line) + 1)),
            None => {}
        }
        // The text of a syntax error has it already (spec §5.2).
        if let Some(FormulaError {
            reason,
            position: Some(position),
        }) = self.inner.formula
            && reason != FormulaErrorReason::Syntax
        {
            parts.push(format!(
                "character {} of the formula",
                u64::from(position) + 1
            ));
        }
        if !parts.is_empty() {
            write!(f, " ({})", parts.join(", "))?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.inner
            .source
            .as_deref()
            .map(|source| source as &(dyn std::error::Error + 'static))
    }
}

/// The category of an [`Error`].
///
/// | Kind | Effect on the Reader or Writer |
/// |---|---|
/// | [`Io`](Self::Io), [`Corrupt`](Self::Corrupt), [`MemoryBudgetExceeded`](Self::MemoryBudgetExceeded) | poisons it: every later call fails with [`Usage`](Self::Usage) |
/// | [`UnsupportedFormat`](Self::UnsupportedFormat), [`Encrypted`](Self::Encrypted) | raised when opening |
/// | [`EditRefused`](Self::EditRefused) | raised when opening or saving with an [`Editor`](crate::Editor) |
/// | [`LimitExceeded`](Self::LimitExceeded), [`InvalidValue`](Self::InvalidValue), [`Usage`](Self::Usage) | recoverable: the call has no effect |
///
/// # Examples
///
/// ```
/// use cellstream::ErrorKind;
///
/// fn should_retry(kind: ErrorKind) -> bool {
///     matches!(kind, ErrorKind::Io)
/// }
/// assert!(!should_retry(ErrorKind::Corrupt));
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// The operating system failed on the input, the output or the temporary
    /// directory.
    Io,
    /// The content is not recognised, or it is a recognised format outside
    /// the supported ones (xlsb, fods, BIFF5 and earlier).
    UnsupportedFormat,
    /// The Workbook is encrypted: the password is missing, wrong
    /// ([`Error::is_wrong_password`]), or cellstream does not know the
    /// encryption.
    Encrypted,
    /// The file breaks its specification in a way cellstream does not
    /// tolerate.
    Corrupt,
    /// A limit of the target File Format is exceeded; the message names it.
    LimitExceeded,
    /// The target File Format cannot represent a value.
    InvalidValue,
    /// A structure that cannot spill to disk outgrew the Memory Budget.
    MemoryBudgetExceeded,
    /// The Workbook does not allow the change, such as one with a digital
    /// signature: the message says why, the location the Sheet and the Cell.
    EditRefused,
    /// The API was misused, the object is poisoned, or options conflict.
    Usage,
}

/// Where an [`Error`] happened. Every field is optional.
///
/// Rows and columns are 0-based.
///
/// # Examples
///
/// ```
/// fn describe(error: &cellstream::Error) -> String {
///     let location = error.location();
///     match (location.sheet(), location.row()) {
///         (Some(sheet), Some(row)) => format!("{sheet}, row index {row}"),
///         _ => String::from("somewhere"),
///     }
/// }
/// # let _ = describe;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Location {
    sheet: Option<String>,
    row: Option<u32>,
    column: Option<u16>,
    part: Option<String>,
    position: Option<Position>,
}

/// Where in the file, besides the Cell: a byte offset in a part, or the
/// physical line of a csv.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    Offset(u64),
    /// 0-based, shown 1-based.
    Line(u64),
}

impl Location {
    /// The location of the part `part` alone.
    pub(crate) fn in_part(part: impl Into<String>) -> Self {
        Self::default().with_part(part)
    }

    /// Sets the name of the Sheet.
    #[must_use]
    pub(crate) fn with_sheet(mut self, sheet: impl Into<String>) -> Self {
        self.sheet = Some(sheet.into());
        self
    }

    /// Sets the 0-based row.
    #[must_use]
    pub(crate) fn with_row(mut self, row: u32) -> Self {
        self.row = Some(row);
        self
    }

    /// Sets the 0-based column.
    #[must_use]
    pub(crate) fn with_column(mut self, column: u16) -> Self {
        self.column = Some(column);
        self
    }

    /// Sets the part of the package or the stream of the container.
    #[must_use]
    pub(crate) fn with_part(mut self, part: impl Into<String>) -> Self {
        self.part = Some(part.into());
        self
    }

    /// Sets the byte offset in the part.
    #[must_use]
    pub(crate) fn with_offset(mut self, offset: u64) -> Self {
        self.position = Some(Position::Offset(offset));
        self
    }

    /// Sets the 0-based physical line of a csv; the message shows it
    /// 1-based (`line 7`, spec §9.4).
    #[must_use]
    pub(crate) fn with_line(mut self, line: u64) -> Self {
        self.position = Some(Position::Line(line));
        self
    }
}

impl Location {
    /// The name of the Sheet.
    pub fn sheet(&self) -> Option<&str> {
        self.sheet.as_deref()
    }

    /// The 0-based row.
    pub fn row(&self) -> Option<u32> {
        self.row
    }

    /// The 0-based column.
    pub fn column(&self) -> Option<u16> {
        self.column
    }

    /// The part of the package (for example `xl/worksheets/sheet2.xml`) or
    /// the stream of the container (for example `Workbook`).
    pub fn part(&self) -> Option<&str> {
        self.part.as_deref()
    }

    /// The byte offset in the part.
    pub fn offset(&self) -> Option<u64> {
        match self.position {
            Some(Position::Offset(offset)) => Some(offset),
            _ => None,
        }
    }

    /// The 0-based physical line of a csv, where the line ends of the file
    /// are counted, those inside enclosures too (spec §9.4).
    pub fn line(&self) -> Option<u64> {
        match self.position {
            Some(Position::Line(line)) => Some(line),
            _ => None,
        }
    }
}

/// `n` as the integer type of the field `field` of a file. The limits
/// checked before writing keep every count, index and offset in range; past
/// them this is an error that names the field, never a wrong value.
pub(crate) fn fit<T, S>(n: S, field: &str) -> Result<T>
where
    T: TryFrom<S>,
    S: Copy + fmt::Display,
{
    T::try_from(n).map_err(|_| {
        Error::new(
            ErrorKind::LimitExceeded,
            format!("{field} {n} does not fit its field in the file"),
        )
    })
}

/// The letters of a 0-based column: 0 is `A`, 25 is `Z`, 26 is `AA`.
pub(crate) fn column_name(column: u16) -> String {
    let mut letters = Vec::new();
    let mut n = u32::from(column) + 1;
    while n > 0 {
        let rem = (n - 1) % 26;
        letters.push(b'A' + u8::try_from(rem).unwrap_or(0));
        n = (n - 1) / 26;
    }
    letters.reverse();
    String::from_utf8(letters).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_beyond_its_field_is_an_error() {
        assert_eq!(fit::<u8, _>(255_usize, "cparams").unwrap(), 255);
        let error = fit::<u8, _>(256_usize, "cparams").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(error.to_string().contains("cparams 256"), "{error}");
    }

    // Spec §8.1 (#32): the kind that code already catches, told apart by a
    // method; a location and a source do not lose it.
    #[test]
    fn a_wrong_password_is_encrypted() {
        let error = Error::wrong_password().at_part("EncryptionInfo");
        assert_eq!(error.kind(), ErrorKind::Encrypted);
        assert!(error.is_wrong_password());
        assert!(error.to_string().starts_with("the password is wrong"));
        assert!(!Error::new(ErrorKind::Encrypted, "encrypted").is_wrong_password());
    }

    #[test]
    fn column_names_are_bijective_base_26() {
        assert_eq!(column_name(0), "A");
        assert_eq!(column_name(25), "Z");
        assert_eq!(column_name(26), "AA");
        assert_eq!(column_name(701), "ZZ");
        assert_eq!(column_name(702), "AAA");
        assert_eq!(column_name(16_383), "XFD");
        assert_eq!(column_name(u16::MAX), "CRXP");
    }

    #[test]
    fn message_shows_the_cell_in_a1_notation() {
        let error = Error::new(ErrorKind::Corrupt, "number not parsable").with_location(
            Location::default()
                .with_sheet("Data")
                .with_row(4)
                .with_column(1)
                .with_part("xl/worksheets/sheet1.xml")
                .with_offset(1234),
        );
        assert_eq!(
            error.to_string(),
            "number not parsable (sheet 'Data', cell B5, part 'xl/worksheets/sheet1.xml', offset 1234)"
        );
        assert_eq!(error.location().row(), Some(4));
        assert_eq!(error.location().column(), Some(1));
    }

    #[test]
    fn message_shows_rows_from_one() {
        let error = Error::new(ErrorKind::Usage, "rows must grow")
            .with_location(Location::default().with_row(u32::MAX));
        assert_eq!(error.to_string(), "rows must grow (row 4294967296)");
    }

    #[test]
    fn message_without_location_is_bare() {
        let error = Error::new(ErrorKind::InvalidValue, "NaN is not a Number");
        assert_eq!(error.to_string(), "NaN is not a Number");
        assert!(std::error::Error::source(&error).is_none());
    }

    #[test]
    fn io_errors_keep_their_source() {
        let error = Error::io("cannot write", std::io::Error::other("disk full"));
        assert_eq!(error.kind(), ErrorKind::Io);
        let source = std::error::Error::source(&error).map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("disk full"));
    }

    #[test]
    fn error_is_small_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Error>();
        assert_eq!(size_of::<Error>(), size_of::<usize>());
    }

    // A shared error is copied, not left unchanged.
    #[test]
    fn location_and_source_reach_a_shared_error() {
        let original = Error::new(ErrorKind::Io, "cannot write");
        let shared = original.share();
        let located = original
            .with_location(Location::default().with_row(2))
            .with_source(std::io::Error::other("disk full"));
        assert_eq!(located.location().row(), Some(2));
        let source = std::error::Error::source(&located).map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("disk full"));
        assert_eq!(shared.location().row(), None);
        assert!(std::error::Error::source(&shared).is_none());
    }

    // Spec §8.2: later calls fail with Usage, caused by the original error.
    #[test]
    fn poisoned_error_keeps_the_original_as_source() {
        let original = Error::io("cannot write", std::io::Error::other("disk full"));
        assert!(original.poisons());
        assert!(!Error::new(ErrorKind::LimitExceeded, "x").poisons());
        let later = original.poisoned_by();
        assert_eq!(later.kind(), ErrorKind::Usage);
        let source = std::error::Error::source(&later).unwrap();
        assert_eq!(source.to_string(), "cannot write");
        assert_eq!(original.to_string(), "cannot write");
    }
}
