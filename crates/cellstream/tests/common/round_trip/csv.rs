//! What the csv reads back of a Workbook with Type Inference (§9.4), and
//! the Strings of the generator that look like another Value.

use cellstream::{Date, DateTime, DocumentProperties, Duration, ErrorValue, Style};

use super::{Cell, Owned, Sheet, Workbook};

/// `workbook` as the csv reads it back with Type Inference (§9.4): one
/// Sheet `Sheet1` with the Values alone, a Formula's Cached Result without
/// the Formula, no Style, width, merged range nor Document Property; no
/// Cell for an Empty Value or an empty String, and a String that has the
/// form of another Value read back as that Value.
pub(super) fn normalized(workbook: &Workbook) -> Workbook {
    let sheets = workbook
        .sheets
        .iter()
        .take(1)
        .map(|sheet| {
            let cells = sheet
                .cells
                .iter()
                .filter_map(|(&at, cell)| {
                    let value = match &cell.value {
                        Owned::Empty => return None,
                        Owned::String(text) if text.is_empty() => return None,
                        Owned::String(text) => inferred(text),
                        // §5.1: an `Other` holding a known code is that code.
                        Owned::Error(error) => Owned::Error(ErrorValue::from_code(error.code())),
                        other => other.clone(),
                    };
                    let cell = Cell {
                        value,
                        rich_text: None,
                        style: Some(Style::default()),
                        formula: None,
                    };
                    Some((at, cell))
                })
                .collect();
            Sheet {
                cells,
                ..Sheet::new("Sheet1".to_owned())
            }
        })
        .collect();
    Workbook {
        sheets,
        active: Some(0),
        properties: DocumentProperties::default(),
        normal_font: None,
    }
}

/// What the Type Inference of the csv makes of `text` (§9.4): only the
/// forms the writer produces, the whole field, else the String.
fn inferred(text: &str) -> Owned {
    if let Some(number) = number(text) {
        return Owned::Number(number);
    }
    for (word, value) in [("TRUE", true), ("FALSE", false)] {
        if text.eq_ignore_ascii_case(word) {
            return Owned::Bool(value);
        }
    }
    let error = ErrorValue::from_code(&text.to_ascii_uppercase());
    if !matches!(error, ErrorValue::Other(_)) {
        return Owned::Error(error);
    }
    if let Some(date) = date(text) {
        return Owned::Date(date);
    }
    if let Some(date_time) = date_time(text) {
        return Owned::DateTime(date_time);
    }
    duration(text).map_or_else(|| Owned::String(text.to_owned()), Owned::Duration)
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A Number of the csv (§9.4): `-`, digits without leading zeros, then
/// `.` and digits, an exponent; an integer beyond 2^53, a value beyond the
/// `f64` or one that becomes 0 stays a String.
fn number(text: &str) -> Option<f64> {
    let body = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (body, None),
    };
    let (integer, fraction) = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (mantissa, None),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if !digits(integer) || !fraction.is_none_or(digits) || !exponent_ok {
        return None;
    }
    if integer.len() > 1 && integer.starts_with('0') {
        return None;
    }
    let number: f64 = text.parse().ok()?;
    let zero_digits = mantissa.bytes().all(|b| matches!(b, b'0' | b'.'));
    let integer_only = fraction.is_none() && exponent.is_none();
    // The integer as written, not the `f64` it rounds to.
    let beyond_2_53 = integer_only
        && !integer
            .parse::<u128>()
            .is_ok_and(|n| n <= 9_007_199_254_740_992);
    let underflow = number == 0.0 && !zero_digits;
    (number.is_finite() && !beyond_2_53 && !underflow).then_some(number)
}

/// A Date of the csv: `2024-03-01`, the year in 4 digits (§9.4).
fn date(text: &str) -> Option<Date> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let (year, month, day) = (&text[..4], &text[5..7], &text[8..]);
    if !digits(year) || !digits(month) || !digits(day) {
        return None;
    }
    Date::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

/// `ss` or `ss.fffffffff` (1 to 9 digits): the seconds from 00 to 59 and
/// the microseconds, the rest truncated (§9.4).
fn seconds(text: &str) -> Option<(u8, u32)> {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    if whole.len() != 2 || !digits(whole) {
        return None;
    }
    let micros = match fraction {
        None => 0,
        Some(fraction) if digits(fraction) && fraction.len() <= 9 => {
            format!("{fraction:0<6}")[..6].parse().ok()?
        }
        Some(_) => return None,
    };
    let second: u8 = whole.parse().ok()?;
    (second < 60).then_some((second, micros))
}

/// Two digits from 00 to `below` - 1.
fn two_digits(text: &str, below: u8) -> Option<u8> {
    let value: u8 = (text.len() == 2 && digits(text))
        .then(|| text.parse().ok())
        .flatten()?;
    (value < below).then_some(value)
}

/// A `DateTime` of the csv: the date, `T` or a space, `hh:mm:ss` and a
/// fraction (§9.4).
fn date_time(text: &str) -> Option<DateTime> {
    let date = date(text.get(..10)?)?;
    let rest = text.get(10..)?;
    let time = rest.strip_prefix(['T', ' '])?;
    let mut parts = time.splitn(3, ':');
    let hour = two_digits(parts.next()?, 24)?;
    let minute = two_digits(parts.next()?, 60)?;
    let (second, micros) = seconds(parts.next()?)?;
    DateTime::new(date, hour, minute, second, micros)
}

/// A Duration of the csv: `-`, hours of one digit or more, `mm:ss` and a
/// fraction, within the microseconds of an `i64` (§9.4).
fn duration(text: &str) -> Option<Duration> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(body) => (true, body),
        None => (false, text),
    };
    let mut parts = body.splitn(3, ':');
    let hours = parts.next()?;
    if !digits(hours) {
        return None;
    }
    let minute = two_digits(parts.next()?, 60)?;
    let (second, micros) = seconds(parts.next()?)?;
    let seconds = i128::from(hours.parse::<u64>().ok()?) * 3600
        + i128::from(minute) * 60
        + i128::from(second);
    let magnitude = seconds * 1_000_000 + i128::from(micros);
    let micros = if negative { -magnitude } else { magnitude };
    i64::try_from(micros).ok().map(Duration::from_micros)
}

/// Strings with the form of another Value of the csv, or just outside it,
/// which its Type Inference reads back as that Value or as a String
/// (§9.4).
pub(super) const LOOK_ALIKES: [&str; 26] = [
    "1",
    "-0",
    "1e3",
    "1.50",
    "1E+21",
    "007",
    ".5",
    "9007199254740992",
    "9007199254740993",
    "1e400",
    "1e-400",
    "0e-400",
    "true",
    "False",
    "#n/a",
    "#FOO",
    "2024-03-01",
    "2024-02-30",
    "2024-03-01T13:45:00.1234567",
    "2024-03-01 24:00:00",
    "2024-03-01 13:45",
    "0:30:00",
    "-36:30:00.5",
    "12:30",
    "1:60:00",
    "TRUE ",
];
