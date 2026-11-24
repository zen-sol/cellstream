//! The round trip of spec §12: a Workbook written by cellstream reads back
//! alike, once `normalize_for` has applied to what was written the losses
//! the spec declares. The model, the generator of the Workbooks the writers
//! accept, the writing, the reading and the comparison, shared by the
//! round trips of each File Format.

use std::collections::BTreeMap;
use std::io::Cursor;

use cellstream::{
    CellInput, Date, DateTime, Duration, ErrorValue, Format, ReadOptions, Reader, Style, Value,
    WriteOptions, Writer,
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

/// A Cell: its Value and its Style, compared by value (spec §12).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cell {
    pub(crate) value: Owned,
    pub(crate) style: Style,
}

/// A Sheet: its name and its Cells by row and column.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sheet {
    pub(crate) name: String,
    pub(crate) cells: BTreeMap<(u32, u16), Cell>,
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
            rows.entry(row)
                .or_default()
                .push((column, CellInput::new(cell.value.as_value())));
        }
        for (row, cells) in rows {
            writer.add_row(row, cells, None)?;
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
                cells.push(((row.index(), column), value, cell.style()));
            }
        }
        let cells = cells
            .into_iter()
            .map(|(at, value, style)| {
                let cell = Cell {
                    value,
                    style: reader.style(style).clone(),
                };
                (at, cell)
            })
            .collect();
        sheets.push(Sheet { name, cells });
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
                .map(|(&at, cell)| (at, normalized(cell)))
                // §9.1: an Empty Cell without a Style is not written.
                .filter(|(_, cell)| cell.value != Owned::Empty || cell.style != Style::default())
                .collect();
            Sheet {
                name: sheet.name.clone(),
                cells,
            }
        })
        .collect();
    Workbook { sheets }
}

fn normalized(cell: &Cell) -> Cell {
    let mut style = cell.style.clone();
    let value = match &cell.value {
        // §9.1: the empty string is written as an Empty Cell.
        Owned::String(text) if text.is_empty() => Owned::Empty,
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
    Cell { value, style }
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
    reason = "the size of a serial is what matters, not its last bits"
)]
fn date_time_serial(value: DateTime) -> f64 {
    let days = days_from_year_one(value.date()) - days_from_year_one(date(1899, 12, 31));
    let days = if days >= 60 { days + 1 } else { days };
    days as f64 + micros_of_day(value) as f64 / MICROS_PER_DAY as f64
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
        style: Style::default(),
    };
    Workbook {
        sheets: vec![Sheet {
            name: "Sheet1".to_owned(),
            cells: BTreeMap::from([((0, 0), cell)]),
        }],
    }
}

/// A Workbook that the writers accept: one Sheet with Cells of every Value.
pub(crate) fn workbook() -> impl Strategy<Value = Workbook> {
    let position = (
        prop_oneof![4 => 0_u32..30, 1 => Just(1_048_575_u32)],
        prop_oneof![4 => 0_u16..20, 1 => Just(16_383_u16)],
    );
    let cell = value().prop_map(|value| Cell {
        value,
        style: Style::default(),
    });
    prop::collection::btree_map(position, cell, 0..30).prop_map(|cells| Workbook {
        sheets: vec![Sheet {
            name: "Sheet1".to_owned(),
            cells,
        }],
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
