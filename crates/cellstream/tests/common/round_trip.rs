//! The round trip of spec §12: a Workbook written by cellstream reads back
//! alike, once `normalize_for` has applied to what was written the losses
//! the spec declares. The model, the generator of the Workbooks the writers
//! accept, the writing, the reading and the comparison, shared by the
//! round trips of each File Format.

use std::collections::BTreeMap;
use std::io::Cursor;

use cellstream::{
    Border, BorderStyle, Borders, CellInput, Color, Date, DateTime, Duration, ErrorValue, Font,
    Format, HAlign, ReadOptions, Reader, Style, Underline, VAlign, Value, WriteOptions, Writer,
};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

/// A [`Value`] that owns its text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Owned {
    Empty,
    String(String),
    Number(f64),
    Bool(bool),
    Error(ErrorValue),
    Date(Date),
    DateTime(DateTime),
    Duration(Duration),
}

impl Owned {
    fn from_value(value: &Value<'_>) -> Result<Self, String> {
        Ok(match value {
            Value::Empty => Self::Empty,
            Value::String(text) => Self::String((*text).to_owned()),
            Value::Number(number) => Self::Number(*number),
            Value::Bool(bool) => Self::Bool(*bool),
            Value::Error(error) => Self::Error(error.clone()),
            Value::Date(date) => Self::Date(*date),
            Value::DateTime(date_time) => Self::DateTime(*date_time),
            Value::Duration(duration) => Self::Duration(*duration),
            other => return Err(format!("a Value the round trip does not know: {other:?}")),
        })
    }

    fn as_value(&self) -> Value<'_> {
        match self {
            Self::Empty => Value::Empty,
            Self::String(text) => Value::String(text),
            Self::Number(number) => Value::Number(*number),
            Self::Bool(bool) => Value::Bool(*bool),
            Self::Error(error) => Value::Error(error.clone()),
            Self::Date(date) => Value::Date(*date),
            Self::DateTime(date_time) => Value::DateTime(*date_time),
            Self::Duration(duration) => Value::Duration(*duration),
        }
    }
}

/// A Cell: its Value and its Style. Written, the Cell's own Style, if any;
/// read, the Style the Reader gives, compared by value (spec §12).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cell {
    pub(crate) value: Owned,
    pub(crate) style: Option<Style>,
    pub(crate) formula: Option<Formula>,
}

/// The text of a Formula and the text it reads back with, which the
/// generator builds with it (§5.2); read, the two are the same.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Formula {
    pub(crate) text: String,
    pub(crate) canonical: String,
}

/// A Sheet: its name, its Cells by row and column and, written, the
/// Styles of `add_row` by row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sheet {
    pub(crate) name: String,
    pub(crate) cells: BTreeMap<(u32, u16), Cell>,
    pub(crate) row_styles: BTreeMap<u32, Style>,
}

/// What the round trip writes and reads of a Workbook.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Workbook {
    pub(crate) sheets: Vec<Sheet>,
}

/// Writes `workbook` in `format`, reads it back and compares what it reads
/// with `normalize_for(format, workbook)`.
pub(crate) fn check(format: Format, workbook: &Workbook) -> Result<(), TestCaseError> {
    let bytes = write(format, workbook).map_err(|error| fail("write", &error))?;
    let read = read(bytes).map_err(|error| TestCaseError::fail(format!("read: {error}")))?;
    same(&normalize_for(format, workbook), &read)
}

fn fail(step: &str, error: &cellstream::Error) -> TestCaseError {
    TestCaseError::fail(format!("{step}: {error}"))
}

fn write(format: Format, workbook: &Workbook) -> cellstream::Result<Vec<u8>> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default())?;
    for sheet in &workbook.sheets {
        writer.start_sheet(&sheet.name, &[])?;
        let mut rows: BTreeMap<u32, Vec<(u16, CellInput<'_>)>> = BTreeMap::new();
        for (&(row, column), cell) in &sheet.cells {
            let mut input = CellInput::new(cell.value.as_value());
            if let Some(formula) = &cell.formula {
                input = input.with_formula(&formula.text);
            }
            if let Some(style) = &cell.style {
                input = input.with_style(writer.add_style(style.clone())?);
            }
            rows.entry(row).or_default().push((column, input));
        }
        for (row, cells) in rows {
            let row_style = match sheet.row_styles.get(&row) {
                Some(style) => Some(writer.add_style(style.clone())?),
                None => None,
            };
            writer.add_row(row, cells, row_style)?;
        }
    }
    writer.finish()
}

fn read(bytes: Vec<u8>) -> Result<Workbook, String> {
    let text = |error: cellstream::Error| error.to_string();
    let mut reader = Reader::open(Cursor::new(bytes), ReadOptions::default()).map_err(text)?;
    let names: Vec<String> = reader
        .sheets()
        .map_err(text)?
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let mut sheets = Vec::new();
    for (at, name) in names.into_iter().enumerate() {
        reader.select_sheet(at).map_err(text)?;
        let mut cells = Vec::new();
        while let Some(row) = reader.next_row().map_err(text)? {
            for (column, cell) in row.cells() {
                let value = Owned::from_value(&cell.value())?;
                let formula = if cell.has_formula() {
                    let text = cell.formula().ok_or("a Formula that reads as None")?;
                    Some(Formula {
                        text: text.to_string(),
                        canonical: text.into_owned(),
                    })
                } else {
                    None
                };
                cells.push(((row.index(), column), value, cell.style(), formula));
            }
        }
        let cells = cells
            .into_iter()
            .map(|(at, value, style, formula)| {
                let cell = Cell {
                    value,
                    style: Some(reader.style(style).clone()),
                    formula,
                };
                (at, cell)
            })
            .collect();
        sheets.push(Sheet {
            name,
            cells,
            row_styles: BTreeMap::new(),
        });
    }
    Ok(Workbook { sheets })
}

/// `workbook` with the losses of `format` that spec §12 declares: what it
/// reads back, but for the precision of the serials, which [`same`] allows.
pub(crate) fn normalize_for(format: Format, workbook: &Workbook) -> Workbook {
    assert_eq!(
        format,
        Format::Xlsx,
        "the losses of {format:?} are not known yet"
    );
    let sheets = workbook
        .sheets
        .iter()
        .map(|sheet| {
            let cells = sheet
                .cells
                .iter()
                .map(|(&at, cell)| (at, normalized(cell, sheet.row_styles.get(&at.0))))
                // §9.0, §9.1: an Empty Cell whose Style holds only the
                // defaults is not written, or not present when read.
                // A Cell with a Formula is always present.
                .filter(|(_, cell)| {
                    cell.value != Owned::Empty
                        || cell.style != Some(Style::default())
                        || cell.formula.is_some()
                })
                .collect();
            Sheet {
                name: sheet.name.clone(),
                cells,
                row_styles: BTreeMap::new(),
            }
        })
        .collect();
    Workbook { sheets }
}

fn normalized(cell: &Cell, row_style: Option<&Style>) -> Cell {
    // §5.3: the Style of the row is the Style of each Cell without its own.
    let mut style = cell
        .style
        .clone()
        .or_else(|| row_style.cloned())
        .unwrap_or_default();
    let value = match &cell.value {
        // §9.1: the empty string is written as an Empty Cell, but as the
        // Cached Result of a Formula it stays the empty string (§5.2).
        Owned::String(text) if text.is_empty() && cell.formula.is_none() => Owned::Empty,
        // §9.1: negative zero is written `0`.
        Owned::Number(number) if *number == 0.0 => Owned::Number(0.0),
        // §5.1: an `Other` holding a known code is that code.
        Owned::Error(error) => Owned::Error(ErrorValue::from_code(error.code())),
        other => other.clone(),
    };
    // §5.1: without a Number Format a date takes ID 14, 22 or 46, which
    // reads back with the strings of ECMA-376 §18.8.30 (§5.3.1).
    let default_format = match value {
        Owned::Date(_) => Some("mm-dd-yy"),
        Owned::DateTime(_) => Some("m/d/yy h:mm"),
        Owned::Duration(_) => Some("[h]:mm:ss"),
        _ => None,
    };
    if style.number_format.is_none() {
        style.number_format = default_format.map(str::to_owned);
    }
    let value = retyped(value, kind_of(style.number_format.as_deref()));
    // §5.2: the Formula reads back in its canonical text.
    let formula = cell.formula.as_ref().map(|formula| Formula {
        text: formula.canonical.clone(),
        canonical: formula.canonical.clone(),
    });
    Cell {
        value,
        style: Some(without_xlsx_defaults(style)),
        formula,
    }
}

/// What a Number Format makes of a serial (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Number,
    Date,
    DateTime,
    Duration,
}

/// The Number Formats of the generator, each with what it makes of a
/// serial by the rules of §5.1, written by hand: a time alone or an
/// elapsed time is a Duration. The first three are the default formats of
/// the dates; "General" is the default of the Workbook.
const FORMATS: [(&str, Kind); 22] = [
    ("mm-dd-yy", Kind::Date),
    ("m/d/yy h:mm", Kind::DateTime),
    ("[h]:mm:ss", Kind::Duration),
    ("General", Kind::Number),
    ("0", Kind::Number),
    ("0.00", Kind::Number),
    ("#,##0.00", Kind::Number),
    ("0%", Kind::Number),
    ("0.00E+00", Kind::Number),
    ("# ?/?", Kind::Number),
    ("@", Kind::Number),
    ("\"cost\" 0.00;[Red]-0.00", Kind::Number),
    ("yyyy-mm-dd", Kind::Date),
    ("d/m/yyyy", Kind::Date),
    ("[$-410]dddd d mmmm yyyy", Kind::Date),
    ("yyyy-mm-dd hh:mm:ss.000", Kind::DateTime),
    ("d mmm yyyy h:mm AM/PM", Kind::DateTime),
    ("hh:mm", Kind::Duration),
    ("h:mm:ss AM/PM", Kind::Duration),
    ("[mm]:ss", Kind::Duration),
    ("mm:ss.0", Kind::Duration),
    ("[Blue]0;\"negative\"", Kind::Number),
];

/// The kind of `format`: every format of the round trip is in [`FORMATS`],
/// and without one the Cell is General.
fn kind_of(format: Option<&str>) -> Kind {
    let format = format.unwrap_or("General");
    FORMATS
        .iter()
        .find(|(known, _)| *known == format)
        .map_or(Kind::Number, |(_, kind)| *kind)
}

/// `value` as it reads back under a Number Format of `kind` (§5.1): a
/// Number, `Date`, `DateTime` or `Duration` is a serial in the file, and
/// the format chooses the Value.
fn retyped(value: Owned, kind: Kind) -> Owned {
    let serial = match (&value, kind) {
        (Owned::Number(_), Kind::Number)
        | (Owned::Date(_), Kind::Date)
        | (Owned::DateTime(_), Kind::DateTime)
        | (Owned::Duration(_), Kind::Duration) => return value,
        (Owned::Number(number), _) => *number,
        (Owned::Date(date), _) => date_serial(*date),
        (Owned::DateTime(date_time), _) => date_time_serial(*date_time),
        (Owned::Duration(duration), _) => duration_serial(*duration),
        _ => return value,
    };
    read_serial(serial, kind)
}

/// The Value of `serial` under a Number Format of `kind` (§5.1), rounded
/// to the microsecond; a serial that is no date stays a Number.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "in range, checked first"
)]
fn read_serial(serial: f64, kind: Kind) -> Owned {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    let per_day = MICROS_PER_DAY as f64;
    match kind {
        Kind::Number => Owned::Number(serial),
        Kind::Duration => {
            let micros = (serial * per_day).round();
            if (-LIMIT..LIMIT).contains(&micros) {
                Owned::Duration(Duration::from_micros(micros as i64))
            } else {
                Owned::Number(serial)
            }
        }
        Kind::Date | Kind::DateTime => {
            if !(0.0..3_000_000.0).contains(&serial) {
                return Owned::Number(serial);
            }
            let mut days = serial.floor() as i64;
            let mut micros = ((serial - serial.floor()) * per_day).round() as i64;
            if micros == MICROS_PER_DAY {
                days += 1;
                micros = 0;
            }
            // Serial 0 and the 29 February 1900 of serial 60 are no date.
            if days == 0 || days == 60 {
                return Owned::Number(serial);
            }
            let days = if days > 60 { days - 1 } else { days };
            let Some(date) = date_after_1899_12_31(days) else {
                return Owned::Number(serial);
            };
            if kind == Kind::Date && micros == 0 {
                return Owned::Date(date);
            }
            let (seconds, microsecond) = (micros / 1_000_000, micros % 1_000_000);
            let time = DateTime::new(
                date,
                (seconds / 3600) as u8,
                (seconds / 60 % 60) as u8,
                (seconds % 60) as u8,
                microsecond as u32,
            );
            time.map_or(Owned::Number(serial), Owned::DateTime)
        }
    }
}

/// The date `days` after 1899-12-31, if it is in 9999 or before.
fn date_after_1899_12_31(days: i64) -> Option<Date> {
    let target = days_from_year_one(date(1899, 12, 31)) + days;
    let first_of = |year: u16, month: u8| Date::new(year, month, 1).map(days_from_year_one);
    let mut year = 1900_u16;
    while year < 9999 && first_of(year + 1, 1)? <= target {
        year += 1;
    }
    let mut month = 12_u8;
    while first_of(year, month)? > target {
        month -= 1;
    }
    let day = u8::try_from(target - first_of(year, month)? + 1).ok()?;
    Date::new(year, month, day)
}

/// `style` without the attributes equal to the default of an xlsx that
/// cellstream wrote (§5.3): `cellXfs[0]` with the font Calibri 11 (§9.1)
/// and the defaults of ECMA-376 for the rest.
fn without_xlsx_defaults(style: Style) -> Style {
    fn drop<T: PartialEq>(value: Option<T>, default: &T) -> Option<T> {
        value.filter(|value| value != default)
    }
    let mut out = style;
    out.font.name = out.font.name.filter(|name| name != "Calibri");
    out.font.size = drop(out.font.size, &11.0);
    out.font.bold = drop(out.font.bold, &false);
    out.font.italic = drop(out.font.italic, &false);
    out.font.strikethrough = drop(out.font.strikethrough, &false);
    out.h_align = drop(out.h_align, &HAlign::General);
    out.v_align = drop(out.v_align, &VAlign::Bottom);
    out.wrap_text = drop(out.wrap_text, &false);
    out.shrink_to_fit = drop(out.shrink_to_fit, &false);
    out.rotation = drop(out.rotation, &0);
    out.vertical_text = drop(out.vertical_text, &false);
    out.locked = drop(out.locked, &true);
    out.hidden = drop(out.hidden, &false);
    out.number_format = out.number_format.filter(|format| format != "General");
    out
}

/// Compares what was written, normalized, with what was read: equal, but
/// for the `DateTime` and `Duration` Values, which round trip at the precision of
/// their serial (§5.1, §12).
fn same(expected: &Workbook, read: &Workbook) -> Result<(), TestCaseError> {
    let names = |workbook: &Workbook| -> Vec<String> {
        workbook
            .sheets
            .iter()
            .map(|sheet| sheet.name.clone())
            .collect()
    };
    prop_assert_eq!(names(expected), names(read));
    for (expected, read) in expected.sheets.iter().zip(&read.sheets) {
        let at = |sheet: &Sheet| -> Vec<(u32, u16)> { sheet.cells.keys().copied().collect() };
        prop_assert_eq!(at(expected), at(read), "Sheet {}", expected.name);
        for ((at, expected), read) in expected.cells.iter().zip(read.cells.values()) {
            prop_assert_eq!(&expected.style, &read.style, "Cell {:?}", at);
            prop_assert_eq!(&expected.formula, &read.formula, "Cell {:?}", at);
            prop_assert!(
                same_value(&expected.value, &read.value),
                "Cell {:?}: written {:?}, read {:?}",
                at,
                expected.value,
                read.value
            );
        }
    }
    Ok(())
}

fn same_value(expected: &Owned, read: &Owned) -> bool {
    match (expected, read) {
        // Bit for bit, so that `-0` and `0` differ.
        (Owned::Number(expected), Owned::Number(read)) => expected.to_bits() == read.to_bits(),
        // §5.1: exact up to the serial 65,536; beyond, within one gap
        // between two serials (±20 µs in 9999).
        (Owned::DateTime(expected), Owned::DateTime(read)) => {
            let serial = date_time_serial(*expected);
            let allowed = if serial < 65_536.0 {
                0
            } else {
                gaps(serial, 1.0)
            };
            micros_of_date_time(*expected).abs_diff(micros_of_date_time(*read)) <= allowed
        }
        // §5.1: within two gaps between two serials, for the three roundings
        // of microseconds to `f64`, of the division into days and of the
        // product back; exact while that is below one microsecond.
        (Owned::Duration(expected), Owned::Duration(read)) => {
            let serial = duration_serial(*expected);
            expected.as_micros().abs_diff(read.as_micros()) <= gaps(serial, 2.0)
        }
        // §5.1: a Duration whose serial reads back past the microseconds of
        // an `i64` stays the Number of its serial.
        (Owned::Duration(expected), Owned::Number(read)) => {
            let serial = duration_serial(*expected);
            let edge =
                expected.as_micros().unsigned_abs() >= i64::MAX.unsigned_abs() - gaps(serial, 2.0);
            edge && (read - serial).abs()
                <= f64::from_bits(serial.abs().to_bits() + 1) - serial.abs()
        }
        _ => expected == read,
    }
}

const MICROS_PER_DAY: i64 = 86_400_000_000;

/// `count` gaps between two `f64` around `serial`, in whole microseconds.
fn gaps(serial: f64, count: f64) -> u64 {
    let serial = serial.abs();
    let gap = f64::from_bits(serial.to_bits() + 1) - serial;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "positive, at most a few thousand microseconds"
    )]
    let micros = (count * gap * MICROS_PER_DAY as f64).floor() as u64;
    micros
}

/// Days from 0001-01-01 to `date`, in the proleptic Gregorian calendar.
fn days_from_year_one(date: Date) -> i64 {
    const DAYS_BEFORE_MONTH: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let year = i64::from(date.year());
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let past = year - 1;
    past * 365 + past / 4 - past / 100
        + past / 400
        + DAYS_BEFORE_MONTH[usize::from(date.month() - 1)]
        + i64::from(leap && date.month() > 2)
        + i64::from(date.day())
        - 1
}

fn micros_of_day(value: DateTime) -> i64 {
    ((i64::from(value.hour()) * 60 + i64::from(value.minute())) * 60 + i64::from(value.second()))
        * 1_000_000
        + i64::from(value.microsecond())
}

fn micros_of_date_time(value: DateTime) -> i64 {
    days_from_year_one(value.date()) * MICROS_PER_DAY + micros_of_day(value)
}

/// The serial of `value` in the 1900 Date System (§5.1): 1899-12-31 is 0,
/// and from 1900-03-01 on one more for the 29 February 1900 of Excel.
#[expect(
    clippy::cast_precision_loss,
    reason = "at most 2,958,465: exact in an f64"
)]
fn date_serial(value: Date) -> f64 {
    let days = days_from_year_one(value) - days_from_year_one(date(1899, 12, 31));
    let days = if days >= 60 { days + 1 } else { days };
    days as f64
}

/// The serial of `value`: the serial of its date plus the fraction of the
/// day, kept below 10000-01-01 (§5.1).
#[expect(
    clippy::cast_precision_loss,
    reason = "below one day of microseconds: exact in an f64"
)]
fn date_time_serial(value: DateTime) -> f64 {
    const LAST: f64 = 2_958_466.0;
    let serial = date_serial(value.date()) + micros_of_day(value) as f64 / MICROS_PER_DAY as f64;
    if serial >= LAST {
        f64::from_bits(LAST.to_bits() - 1)
    } else {
        serial
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "the size of a serial is what matters, not its last bits"
)]
fn duration_serial(value: Duration) -> f64 {
    value.as_micros() as f64 / MICROS_PER_DAY as f64
}

#[expect(clippy::expect_used, reason = "only the constant dates of the tests")]
fn date(year: u16, month: u8, day: u8) -> Date {
    Date::new(year, month, day).expect("a valid date")
}

/// The last microsecond of 9999 (§5.1).
#[expect(clippy::expect_used, reason = "a constant time")]
pub(crate) fn last_date_time() -> Owned {
    let last = DateTime::new(date(9999, 12, 31), 23, 59, 59, 999_999);
    Owned::DateTime(last.expect("a valid time"))
}

/// A Workbook of one Sheet with `value` in A1.
pub(crate) fn one_cell(value: Owned) -> Workbook {
    let cell = Cell {
        value,
        style: None,
        formula: None,
    };
    Workbook {
        sheets: vec![Sheet {
            name: "Sheet1".to_owned(),
            cells: BTreeMap::from([((0, 0), cell)]),
            row_styles: BTreeMap::new(),
        }],
    }
}

/// A Workbook that the writers accept: one Sheet with Cells of every Value,
/// some with a Style of their own and some in a row with a Style, taken
/// from a few Styles so that they repeat.
pub(crate) fn workbook() -> impl Strategy<Value = Workbook> {
    let row = || prop_oneof![4 => 0_u32..30, 1 => Just(1_048_575_u32)];
    let position = (row(), prop_oneof![4 => 0_u16..20, 1 => Just(16_383_u16)]);
    let cell = (
        value(),
        prop::option::of(0_usize..4),
        prop::option::weighted(0.3, formula()),
    );
    let cells = prop::collection::btree_map(position, cell, 0..30);
    let row_styles = prop::collection::btree_map(row(), 0_usize..4, 0..5);
    let styles = prop::collection::vec(style(), 4);
    (cells, row_styles, styles).prop_map(|(cells, row_styles, styles)| {
        let cells = cells
            .into_iter()
            .map(|(at, (value, style, formula))| {
                let style = style.map(|index| styles[index].clone());
                let cell = Cell {
                    value,
                    style,
                    formula,
                };
                (at, cell)
            })
            .collect();
        let row_styles = row_styles
            .into_iter()
            .map(|(row, index)| (row, styles[index].clone()))
            .collect();
        Workbook {
            sheets: vec![Sheet {
                name: "Sheet1".to_owned(),
                cells,
                row_styles,
            }],
        }
    })
}

/// A piece of a Formula: the text written and the text it reads back with.
type Piece = (String, String);

/// A Formula that the writers accept (§5.2), with the canonical text it
/// reads back with: function names, references, booleans and error codes in
/// uppercase, Numbers in their shortest form, the rest as written.
fn formula() -> impl Strategy<Value = Formula> {
    let leaf = prop_oneof![
        number_text(),
        prop::sample::select(vec!["\"a\"\"b\"", "\"\"", "\"some text\"", "{1,2;3,4}"])
            .prop_map(|text| (text.to_owned(), text.to_owned())),
        cased(&["TRUE", "FALSE", "#N/A", "#DIV/0!", "#REF!"]),
        reference(),
        prop::sample::select(vec!["my_name", "Rate", "_total", "Name.With.Dots"])
            .prop_map(|name| (name.to_owned(), name.to_owned())),
    ];
    let expression = leaf.prop_recursive(3, 16, 4, |inner| {
        // §5.2: an unknown function keeps the case it was written with.
        let functions = prop_oneof![
            4 => cased(&[
                "SUM", "AVERAGE", "IF", "CONCAT", "ROUND", "MAX", "XLOOKUP", "TEXTJOIN",
            ]),
            1 => cased(&["MYFUNC", "UDF.TOTAL"]).prop_map(|(text, _)| (text.clone(), text)),
        ];
        let separator = prop::sample::select(vec![",", ", "]);
        let call = (
            functions,
            prop::collection::vec(inner.clone(), 0..4),
            separator,
        )
            .prop_map(|((name, upper), arguments, separator)| {
                let (written, canonical): (Vec<_>, Vec<_>) = arguments.into_iter().unzip();
                (
                    format!("{name}({})", written.join(separator)),
                    format!("{upper}({})", canonical.join(separator)),
                )
            });
        let operator = prop::sample::select(vec![
            "+", "-", "*", "/", "^", "&", "=", "<>", "<", ">", "<=", ">=",
        ]);
        let space = prop::sample::select(vec!["", " ", "\r\n"]);
        let binary = (inner.clone(), operator, space, inner.clone()).prop_map(
            |((a, a_upper), operator, space, (b, b_upper))| {
                (
                    format!("{a}{space}{operator}{space}{b}"),
                    format!("{a_upper}{space}{operator}{space}{b_upper}"),
                )
            },
        );
        prop_oneof![
            call,
            binary,
            inner
                .clone()
                .prop_map(|(text, upper)| (format!("-{text}"), format!("-{upper}"))),
            inner
                .clone()
                .prop_map(|(text, upper)| (format!("{text}%"), format!("{upper}%"))),
            inner.prop_map(|(text, upper)| (format!("({text})"), format!("({upper})"))),
        ]
    });
    expression.prop_map(|(text, canonical)| Formula {
        text: format!("={text}"),
        canonical: format!("={canonical}"),
    })
}

/// One of `words`, each letter in either case, and the word in uppercase.
fn cased(words: &[&'static str]) -> impl Strategy<Value = Piece> + use<> {
    (prop::sample::select(words.to_vec()), any::<u64>()).prop_map(|(word, bits)| {
        let written = word
            .chars()
            .enumerate()
            .map(|(at, c)| {
                if bits >> (at % 64) & 1 == 1 {
                    c.to_ascii_lowercase()
                } else {
                    c
                }
            })
            .collect();
        (written, word.to_owned())
    })
}

/// A Number as written, and in its shortest form.
fn number_text() -> impl Strategy<Value = Piece> {
    prop::sample::select(vec![
        ("1", "1"),
        ("2.5", "2.5"),
        ("100", "100"),
        ("1E+21", "1E+21"),
        ("1E-7", "1E-7"),
        ("1.50", "1.5"),
        (".5", "0.5"),
        ("1e3", "1000"),
        ("007", "7"),
    ])
    .prop_map(|(text, canonical)| (text.to_owned(), canonical.to_owned()))
}

/// A reference to a Cell, an area, columns or rows, with or without `$`
/// and the prefix of the Sheet, which keeps its case (§5.2).
fn reference() -> impl Strategy<Value = Piece> {
    let column = || cased(&["A", "B", "Z", "AA", "XFD"]);
    let row = || prop::sample::select(vec!["1", "2", "10", "1048576"]);
    let dollar = || prop::sample::select(vec!["", "$"]);
    let cell = || {
        (dollar(), column(), dollar(), row()).prop_map(|(d1, (c, c_upper), d2, r)| {
            (format!("{d1}{c}{d2}{r}"), format!("{d1}{c_upper}{d2}{r}"))
        })
    };
    let area = prop_oneof![
        cell(),
        (cell(), cell()).prop_map(|((a, a_upper), (b, b_upper))| {
            (format!("{a}:{b}"), format!("{a_upper}:{b_upper}"))
        }),
        (column(), column()).prop_map(|((a, a_upper), (b, b_upper))| {
            (format!("{a}:{b}"), format!("{a_upper}:{b_upper}"))
        }),
        (row(), row()).prop_map(|(a, b)| (format!("{a}:{b}"), format!("{a}:{b}"))),
    ];
    let sheet = prop::sample::select(vec!["", "Sheet1!", "sheet1!", "'Sheet1'!"]);
    (sheet, area)
        .prop_map(|(sheet, (text, upper))| (format!("{sheet}{text}"), format!("{sheet}{upper}")))
}

/// A Style that the xlsx writer accepts (§5.3, §9.1), every attribute
/// present or absent.
fn style() -> impl Strategy<Value = Style> {
    let alignment = (
        prop::option::of(prop::sample::select(vec![
            HAlign::General,
            HAlign::Left,
            HAlign::Center,
            HAlign::Right,
            HAlign::Fill,
            HAlign::Justify,
            HAlign::CenterContinuous,
            HAlign::Distributed,
        ])),
        prop::option::of(prop::sample::select(vec![
            VAlign::Top,
            VAlign::Center,
            VAlign::Bottom,
            VAlign::Justify,
            VAlign::Distributed,
        ])),
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
        // §5.3: vertical text only without a rotation.
        (
            prop::option::of(-90_i16..=90),
            prop::option::of(any::<bool>()),
        )
            .prop_filter("vertical text with a rotation", |(rotation, vertical)| {
                *vertical != Some(true) || rotation.unwrap_or(0) == 0
            }),
    );
    let protection = (
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
    );
    let format = prop::option::of(prop::sample::select(FORMATS.to_vec()));
    (
        font(),
        prop::option::of(color()),
        borders(),
        alignment,
        protection,
        format,
    )
        .prop_map(
            |(
                font,
                fill,
                borders,
                (h, v, wrap, shrink, (rotation, vertical)),
                (locked, hidden),
                format,
            )| {
                let mut style = Style::default();
                style.font = font;
                style.fill = fill;
                style.borders = borders;
                style.h_align = h;
                style.v_align = v;
                style.wrap_text = wrap;
                style.shrink_to_fit = shrink;
                style.rotation = rotation;
                style.vertical_text = vertical;
                style.locked = locked;
                style.hidden = hidden;
                style.number_format = format.map(|(format, _)| format.to_owned());
                style
            },
        )
}

/// A font of 1 to 31 characters and 1 to 409 points (§9.1).
fn font() -> impl Strategy<Value = Font> {
    let name = prop::sample::select(vec![
        "Calibri",
        "Arial",
        "Aptos Narrow",
        "Times New Roman",
        "X",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcde",
        "Ünïcödé €",
    ]);
    let size = prop_oneof![
        prop::sample::select(vec![1.0, 8.0, 10.0, 10.3, 11.0, 409.0]),
        1.0_f64..=409.0,
    ];
    (
        prop::option::of(name),
        prop::option::of(size),
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
        prop::option::of(prop::sample::select(vec![
            Underline::Single,
            Underline::Double,
        ])),
        prop::option::of(any::<bool>()),
        prop::option::of(color()),
    )
        .prop_map(
            |(name, size, bold, italic, underline, strikethrough, color)| {
                let mut font = Font::default();
                font.name = name.map(str::to_owned);
                font.size = size;
                font.bold = bold;
                font.italic = italic;
                font.underline = underline;
                font.strikethrough = strikethrough;
                font.color = color;
                font
            },
        )
}

fn color() -> impl Strategy<Value = Color> {
    any::<(u8, u8, u8)>().prop_map(|(r, g, b)| Color::rgb(r, g, b))
}

fn borders() -> impl Strategy<Value = Borders> {
    let border = || {
        let style = prop::sample::select(vec![
            BorderStyle::Thin,
            BorderStyle::Medium,
            BorderStyle::Dashed,
            BorderStyle::Dotted,
            BorderStyle::Thick,
            BorderStyle::Double,
            BorderStyle::Hair,
            BorderStyle::MediumDashed,
            BorderStyle::DashDot,
            BorderStyle::MediumDashDot,
            BorderStyle::DashDotDot,
            BorderStyle::MediumDashDotDot,
            BorderStyle::SlantDashDot,
        ]);
        prop::option::of(
            (style, prop::option::of(color())).prop_map(|(style, color)| Border::new(style, color)),
        )
    };
    (border(), border(), border(), border()).prop_map(|(top, right, bottom, left)| {
        let mut borders = Borders::default();
        borders.top = top;
        borders.right = right;
        borders.bottom = bottom;
        borders.left = left;
        borders
    })
}

fn value() -> impl Strategy<Value = Owned> {
    prop_oneof![
        Just(Owned::Empty),
        text().prop_map(Owned::String),
        number().prop_map(Owned::Number),
        any::<bool>().prop_map(Owned::Bool),
        error().prop_map(Owned::Error),
        a_date().prop_map(Owned::Date),
        date_time().prop_map(Owned::DateTime),
        duration().prop_map(Owned::Duration),
    ]
}

/// Any text within the limits, with the characters that the writers
/// escape (§9.1) more likely than chance.
fn text() -> impl Strategy<Value = String> {
    let special = prop::sample::select(vec![
        '_', 'x', '0', 'D', '\r', '\n', '\t', ' ', '\u{0}', '\u{1}', '\u{FFFE}', '<', '&', '"',
    ]);
    let chars = prop::collection::vec(prop_oneof![any::<char>(), special], 0..20)
        .prop_map(String::from_iter);
    prop_oneof![
        4 => chars,
        1 => prop::sample::select(vec!["", "_x000D_", "_x005F_x0041_", " edge ", "\r\n"])
            .prop_map(str::to_owned),
    ]
}

/// Any finite Number that is not subnormal (§9.1).
fn number() -> impl Strategy<Value = f64> {
    prop_oneof![
        (-1_000_000_i32..1_000_000).prop_map(f64::from),
        prop::num::f64::POSITIVE
            | prop::num::f64::NEGATIVE
            | prop::num::f64::NORMAL
            | prop::num::f64::ZERO,
        prop::sample::select(vec![
            -0.0,
            f64::MAX,
            f64::MIN,
            f64::MIN_POSITIVE,
            1e21,
            1e-7
        ]),
    ]
}

/// The codes xlsx and xls write (§5.1), also as `Other`.
fn error() -> impl Strategy<Value = ErrorValue> {
    let codes = vec![
        "#NULL!",
        "#DIV/0!",
        "#VALUE!",
        "#REF!",
        "#NAME?",
        "#NUM!",
        "#N/A",
        "#GETTING_DATA",
    ];
    (prop::sample::select(codes), any::<bool>()).prop_map(|(code, other)| {
        if other {
            ErrorValue::Other(code.to_owned())
        } else {
            ErrorValue::from_code(code)
        }
    })
}

/// A date of the 1900 Date System, from 1900-01-01 to 9999-12-31 (§5.1),
/// with its edges more likely than chance.
fn a_date() -> impl Strategy<Value = Date> {
    prop_oneof![
        4 => (1900_u16..=9999, 1_u8..=12, 1_u8..=31)
            .prop_filter_map("a valid date", |(y, m, d)| Date::new(y, m, d)),
        1 => prop::sample::select(vec![
            date(1900, 1, 1),
            date(1900, 2, 28),
            date(1900, 3, 1),
            date(2079, 6, 6),
            date(9999, 12, 31),
        ]),
    ]
}

fn date_time() -> impl Strategy<Value = DateTime> {
    let time = prop_oneof![
        4 => (0_u8..24, 0_u8..60, 0_u8..60, 0_u32..1_000_000),
        1 => prop::sample::select(vec![(0, 0, 0, 0), (0, 0, 0, 1), (23, 59, 59, 999_999)]),
    ];
    (a_date(), time).prop_filter_map("a valid time", |(date, (h, m, s, us))| {
        DateTime::new(date, h, m, s, us)
    })
}

fn duration() -> impl Strategy<Value = Duration> {
    prop_oneof![
        4 => (-1_000_000_000_000_i64..1_000_000_000_000).prop_map(Duration::from_micros),
        1 => any::<i64>().prop_map(Duration::from_micros),
        1 => prop::sample::select(vec![0, 1, -1, i64::MAX, i64::MIN]).prop_map(Duration::from_micros),
    ]
}
