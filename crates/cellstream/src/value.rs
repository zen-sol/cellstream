//! Values of a Cell and the input of a Cell to write.

use std::fmt;

use crate::grid::Grid;
use crate::{CellRange, Date, DateTime, Duration, Error, ErrorKind, Result, RichText, StyleId};

/// The most UTF-16 code units in a String of xls and xlsx (spec §9.1,
/// §9.2) and in a Document Property (spec §5.6).
pub(crate) const MAX_STRING_UNITS: usize = 32_767;

/// A String within the [`MAX_STRING_UNITS`] of `format`, xls or xlsx.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a longer String.
pub(crate) fn check_string_units(text: &str, format: &str) -> Result<()> {
    if text.encode_utf16().count() > MAX_STRING_UNITS {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("String longer than the 32,767 characters of {format}"),
        ));
    }
    Ok(())
}

/// A Number that every Writer can store: not NaN nor ±∞ (spec §5.1).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for NaN or an infinity.
pub(crate) fn check_finite(number: f64) -> Result<()> {
    if !number.is_finite() {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("{number} is not a finite Number"),
        ));
    }
    Ok(())
}

/// A Number that is not subnormal, for xls and xlsx (spec §9.1, §9.2);
/// `consequence` ends the message with what the format would do with it.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for a subnormal Number.
pub(crate) fn check_normal(number: f64, consequence: &str) -> Result<()> {
    if number.is_subnormal() {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("{number:e} is a subnormal Number, {consequence}"),
        ));
    }
    Ok(())
}

/// The content of a Cell: exactly one of these.
///
/// A Formula is not a Value: the Value of a Cell with a Formula is its Cached
/// Result.
///
/// # Examples
///
/// ```
/// use cellstream::{ErrorValue, Value};
///
/// assert_eq!(Value::from("total"), Value::String("total"));
/// assert_eq!(Value::from(1.5), Value::Number(1.5));
/// assert_eq!(Value::from(ErrorValue::Na), Value::Error(ErrorValue::Na));
/// assert_eq!(Value::default(), Value::Empty);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Value<'a> {
    /// No content.
    #[default]
    Empty,
    /// Text. When reading, it is borrowed from the row.
    String(&'a str),
    /// A number. There is one numeric type: integers are numbers too.
    Number(f64),
    /// A boolean.
    Bool(bool),
    /// An Error Value, such as `#DIV/0!`.
    Error(ErrorValue),
    /// A date without time zone.
    Date(Date),
    /// A date with a time of day, without time zone.
    DateTime(DateTime),
    /// A signed span of time.
    Duration(Duration),
    /// Text with runs of different Fonts, only to write. A Reader gives a
    /// [`String`](Self::String), and the runs with
    /// [`CellRef::rich_text`](crate::CellRef::rich_text).
    RichText(&'a RichText),
}

impl<'a> Value<'a> {
    /// The text of a String or of a Rich Text.
    pub(crate) fn text(&self) -> Option<&'a str> {
        match *self {
            Self::String(text) => Some(text),
            Self::RichText(rich) => Some(rich.text()),
            _ => None,
        }
    }
}

impl<'a> From<&'a str> for Value<'a> {
    fn from(value: &'a str) -> Self {
        Self::String(value)
    }
}

impl From<f64> for Value<'_> {
    fn from(value: f64) -> Self {
        Self::Number(value)
    }
}

impl From<bool> for Value<'_> {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<ErrorValue> for Value<'_> {
    fn from(value: ErrorValue) -> Self {
        Self::Error(value)
    }
}

impl From<Date> for Value<'_> {
    fn from(value: Date) -> Self {
        Self::Date(value)
    }
}

impl From<DateTime> for Value<'_> {
    fn from(value: DateTime) -> Self {
        Self::DateTime(value)
    }
}

impl From<Duration> for Value<'_> {
    fn from(value: Duration) -> Self {
        Self::Duration(value)
    }
}

/// An Error Value: the known codes, plus [`Other`](Self::Other) for the rest.
///
/// # Examples
///
/// ```
/// use cellstream::ErrorValue;
///
/// assert_eq!(ErrorValue::from_code("#DIV/0!"), ErrorValue::Div0);
/// assert_eq!(ErrorValue::Spill.code(), "#SPILL!");
/// assert_eq!(ErrorValue::from_code("#NEW!"), ErrorValue::Other("#NEW!".into()));
/// assert_eq!(ErrorValue::Na.to_string(), "#N/A");
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ErrorValue {
    /// `#NULL!`
    Null,
    /// `#DIV/0!`
    Div0,
    /// `#VALUE!`
    Value,
    /// `#REF!`
    Ref,
    /// `#NAME?`
    Name,
    /// `#NUM!`
    Num,
    /// `#N/A`
    Na,
    /// `#GETTING_DATA`
    GettingData,
    /// `#SPILL!`
    Spill,
    /// `#CALC!`
    Calc,
    /// `#FIELD!`
    Field,
    /// `#BLOCKED!`
    Blocked,
    /// `#CONNECT!`
    Connect,
    /// `#BUSY!`
    Busy,
    /// `#UNKNOWN!`
    Unknown,
    /// Any other code, as written in the file.
    Other(String),
}

pub(crate) const KNOWN_CODES: [(ErrorValue, &str); 15] = [
    (ErrorValue::Null, "#NULL!"),
    (ErrorValue::Div0, "#DIV/0!"),
    (ErrorValue::Value, "#VALUE!"),
    (ErrorValue::Ref, "#REF!"),
    (ErrorValue::Name, "#NAME?"),
    (ErrorValue::Num, "#NUM!"),
    (ErrorValue::Na, "#N/A"),
    (ErrorValue::GettingData, "#GETTING_DATA"),
    (ErrorValue::Spill, "#SPILL!"),
    (ErrorValue::Calc, "#CALC!"),
    (ErrorValue::Field, "#FIELD!"),
    (ErrorValue::Blocked, "#BLOCKED!"),
    (ErrorValue::Connect, "#CONNECT!"),
    (ErrorValue::Busy, "#BUSY!"),
    (ErrorValue::Unknown, "#UNKNOWN!"),
];

impl ErrorValue {
    /// The Error Value of `code`. The comparison is exact, case included: a
    /// known code never becomes [`Other`](Self::Other).
    pub fn from_code(code: &str) -> Self {
        KNOWN_CODES
            .iter()
            .find(|(_, known)| *known == code)
            .map_or_else(|| Self::Other(code.to_owned()), |(value, _)| value.clone())
    }

    /// The known Error Value of `code` in any case, without copying it.
    pub(crate) fn known_ignoring_case(code: &str) -> Option<Self> {
        KNOWN_CODES
            .iter()
            .find(|(_, known)| known.eq_ignore_ascii_case(code))
            .map(|(value, _)| value.clone())
    }

    /// The Error Value a writer stores (spec §5.1, Error Value on
    /// writing): an [`Other`](Self::Other) holding a known code becomes
    /// that code. Which codes a File Format can store is up to its writer.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for an [`Other`](Self::Other) that is not
    /// shaped like a code: `#` followed by at least one character, with no
    /// Unicode space and no control character.
    pub(crate) fn for_writing(&self) -> Result<Self> {
        let Self::Other(code) = self else {
            return Ok(self.clone());
        };
        let shaped = code.strip_prefix('#').is_some_and(|rest| !rest.is_empty())
            && !code.chars().any(|c| c.is_whitespace() || c.is_control());
        if !shaped {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!(
                    "error value {code:?} is not an error code: it must start with '#', \
                     have at least one more character and contain no space or control character"
                ),
            ));
        }
        Ok(Self::from_code(code))
    }

    /// The code that `format` stores, after
    /// [`for_writing`](Self::for_writing), if it is one of `accepted`: the
    /// known Error Values that `format` holds.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for an Error Value outside `accepted`, or
    /// an [`Other`](Self::Other) not shaped like a code.
    pub(crate) fn written_code(&self, accepted: &[Self], format: &str) -> Result<&'static str> {
        let value = self.for_writing()?;
        KNOWN_CODES
            .iter()
            .find(|(known, _)| *known == value && accepted.contains(known))
            .map(|(_, code)| *code)
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidValue,
                    format!("error value {} cannot be written to {format}", value.code()),
                )
            })
    }

    /// The code, such as `#N/A`.
    pub fn code(&self) -> &str {
        match self {
            Self::Other(code) => code,
            known => KNOWN_CODES
                .iter()
                .find(|(value, _)| value == known)
                .map_or("", |(_, code)| code),
        }
    }
}

impl fmt::Display for ErrorValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// How an array Formula fills its Cells (spec §5.2).
///
/// A Formula without a kind works on single values: Excel shows `=SORT(A1:A3)`
/// as `=@SORT(A1:A3)`, with one result, because a file has to say which
/// Formulas may give an array.
///
/// # Examples
///
/// ```
/// use cellstream::{ArrayKind, CellInput};
///
/// // In xlsx Excel shows =SORT(A1:A3), which fills as many Cells as it needs.
/// let sorted = CellInput::new(1.0)
///     .with_formula("=SORT(A1:A3)")
///     .with_array_kind(ArrayKind::Dynamic);
/// assert_eq!(sorted.array_kind, Some(ArrayKind::Dynamic));
/// // {=SUM(A1:A3*B1:B3)}, as entered with Ctrl+Shift+Enter.
/// let product = CellInput::new(14.0)
///     .with_formula("=SUM(A1:A3*B1:B3)")
///     .with_array_kind(ArrayKind::Classic);
/// assert_eq!(product.array_range, None);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArrayKind {
    /// A dynamic array Formula: it spills over as many Cells as its result
    /// needs. Only xlsx has them: xls and ods write it as a
    /// [`Classic`](Self::Classic) one over its range, so without a range only
    /// the first value of its result shows.
    Dynamic,
    /// A classic array Formula, entered with Ctrl+Shift+Enter: it fills its
    /// range and no other Cell.
    Classic,
}

/// A Cell to write: its Value, optionally a Formula and a Style.
///
/// With a Formula, the Value is its Cached Result ([`Value::Empty`] if
/// unknown). An array Formula also has its [`ArrayKind`] and its range. The
/// Writer copies what it needs during the call.
///
/// To copy a Cell read from a Workbook, copy
/// [`array_kind`](crate::CellRef::array_kind) and
/// [`array_range`](crate::CellRef::array_range) only when
/// [`formula`](crate::CellRef::formula) gives a text: without a Formula they
/// are an [`ErrorKind::Usage`]. Its Value is the text alone: where
/// [`rich_text`](crate::CellRef::rich_text) gives the runs, write that
/// instead.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, Value};
///
/// let total = CellInput::new(6.0).with_formula("=SUM(A1:A3)");
/// assert_eq!(total.value, Value::Number(6.0));
/// assert_eq!(total.formula, Some("=SUM(A1:A3)"));
/// assert_eq!(total.style, None);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CellInput<'a> {
    /// The Value, or the Cached Result when there is a Formula.
    pub value: Value<'a>,
    /// The Formula in Canonical Formula Syntax, starting with `=`.
    pub formula: Option<&'a str>,
    /// The Style; `None` means the Style of the row, if any, or the default.
    pub style: Option<StyleId>,
    /// The kind of an array Formula; `None` for a Formula on single values.
    pub array_kind: Option<ArrayKind>,
    /// The Cells of an array Formula, from the Cell of the Formula; `None`
    /// means that Cell alone, from which Excel spills a
    /// [`Dynamic`](ArrayKind::Dynamic) one by itself.
    pub array_range: Option<CellRange>,
}

impl<'a> CellInput<'a> {
    /// A Cell with this Value, no Formula and no Style.
    pub fn new(value: impl Into<Value<'a>>) -> Self {
        Self {
            value: value.into(),
            formula: None,
            style: None,
            array_kind: None,
            array_range: None,
        }
    }

    /// Sets the Formula, in Canonical Formula Syntax.
    #[must_use]
    pub fn with_formula(mut self, formula: &'a str) -> Self {
        self.formula = Some(formula);
        self
    }

    /// Sets the Style.
    #[must_use]
    pub fn with_style(mut self, style: StyleId) -> Self {
        self.style = Some(style);
        self
    }

    /// Makes the Formula an array Formula.
    #[must_use]
    pub fn with_array_kind(mut self, kind: ArrayKind) -> Self {
        self.array_kind = Some(kind);
        self
    }

    /// Sets the Cells of the array Formula, from the Cell of the Formula.
    #[must_use]
    pub fn with_array_range(mut self, range: CellRange) -> Self {
        self.array_range = Some(range);
        self
    }

    /// Checks the array Formula of the Cell at `row` and `column` against
    /// `grid` (spec §5.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a kind without a Formula or a range without
    /// a kind; [`ErrorKind::InvalidValue`] for a range that starts at another
    /// Cell; [`ErrorKind::LimitExceeded`] for one outside the grid.
    pub(crate) fn check_array(&self, row: u32, column: u16, grid: Grid) -> Result<()> {
        if self.array_kind.is_some() && self.formula.is_none() {
            return Err(Error::new(
                ErrorKind::Usage,
                "an array kind needs a Formula",
            ));
        }
        let Some(range) = self.array_range else {
            return Ok(());
        };
        if self.array_kind.is_none() {
            return Err(Error::new(
                ErrorKind::Usage,
                "an array range needs an array kind",
            ));
        }
        if (range.first_row(), range.first_column()) != (row, column) {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!("the array range {range} does not start at the Cell of its Formula"),
            ));
        }
        if range.last_row() > grid.last_row || range.last_column() > grid.last_column {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("the array range {range} is outside {}", grid.name),
            ));
        }
        Ok(())
    }

    /// The kind and the range of the array Formula of the Cell at `row` and
    /// `column`; without a range it is the Cell alone (spec §5.2).
    pub(crate) fn array_at(&self, row: u32, column: u16) -> Option<(ArrayKind, CellRange)> {
        let kind = self.array_kind?;
        let range = self
            .array_range
            .or_else(|| CellRange::new(row, column, row, column))?;
        Some((kind, range))
    }
}

impl<'a> From<Value<'a>> for CellInput<'a> {
    fn from(value: Value<'a>) -> Self {
        Self::new(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec §5.1, §9.1, §9.2: a Writer refuses NaN, ±∞ and, in xls and
    // xlsx, a subnormal Number, with the texts of every Writer.
    #[test]
    fn refuses_a_number_not_finite_or_subnormal() {
        let error = check_finite(f64::NAN).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(error.to_string(), "NaN is not a finite Number");
        assert_eq!(
            check_finite(f64::NEG_INFINITY).unwrap_err().to_string(),
            "-inf is not a finite Number"
        );
        check_finite(1.5).unwrap();
        let error = check_normal(5e-324, "which xls cannot store").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(
            error.to_string(),
            "5e-324 is a subnormal Number, which xls cannot store"
        );
        check_normal(0.0, "which xls cannot store").unwrap();
    }

    // Spec §5.1, Error Value on writing: an Other holding a known code
    // counts as that code; the comparison is exact.
    #[test]
    fn for_writing_normalizes_a_known_code() {
        assert_eq!(
            ErrorValue::Other("#N/A".into()).for_writing().unwrap(),
            ErrorValue::Na
        );
        assert_eq!(
            ErrorValue::Other("#n/a".into()).for_writing().unwrap(),
            ErrorValue::Other("#n/a".into())
        );
        assert_eq!(ErrorValue::Spill.for_writing().unwrap(), ErrorValue::Spill);
        assert_eq!(
            ErrorValue::Other("#NEW!".into()).for_writing().unwrap(),
            ErrorValue::Other("#NEW!".into())
        );
    }

    // Spec §5.1: `#` plus at least one character, no Unicode space and no
    // control character.
    #[test]
    fn for_writing_rejects_what_is_not_shaped_like_a_code() {
        for code in [
            "",
            "#",
            "abc",
            "N/A",
            "#A B",
            "#A\u{a0}B",
            "#A\nB",
            "#A\u{0}",
        ] {
            let error = ErrorValue::Other(code.into()).for_writing().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{code:?}");
        }
        assert!(ErrorValue::Other("#日本!".into()).for_writing().is_ok());
    }

    #[test]
    fn every_known_code_round_trips() {
        for (value, code) in &KNOWN_CODES {
            assert_eq!(ErrorValue::from_code(code), *value);
            assert_eq!(value.code(), *code);
        }
    }
}
