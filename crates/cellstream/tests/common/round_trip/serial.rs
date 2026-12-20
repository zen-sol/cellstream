//! The serials of xlsx and xls (§5.1): what a Number Format makes of a
//! serial, and the serial of a date, a `DateTime` and a Duration in the
//! 1900 Date System.

use cellstream::{Date, DateTime, Duration};

use super::Owned;

/// What a Number Format makes of a serial (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Number,
    Date,
    DateTime,
    Duration,
}

/// The Number Formats of the generator, each with what it makes of a
/// serial by the rules of §5.1, written by hand: a time alone or an
/// elapsed time is a Duration. The first three are the default formats of
/// the dates; "General" is the default of the Workbook.
pub(super) const FORMATS: [(&str, Kind); 22] = [
    ("m/d/yyyy", Kind::Date),
    ("m/d/yyyy h:mm", Kind::DateTime),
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
pub(super) fn kind_of(format: Option<&str>) -> Kind {
    let format = format.unwrap_or("General");
    FORMATS
        .iter()
        .find(|(known, _)| *known == format)
        .map_or(Kind::Number, |(_, kind)| *kind)
}

/// `value` as it reads back under a Number Format of `kind` (§5.1): a
/// Number, `Date`, `DateTime` or `Duration` is a serial in the file, and
/// the format chooses the Value.
pub(super) fn retyped(value: Owned, kind: Kind) -> Owned {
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

const MICROS_PER_DAY: i64 = 86_400_000_000;

/// `count` gaps between two `f64` around `serial`, in whole microseconds.
pub(super) fn gaps(serial: f64, count: f64) -> u64 {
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

pub(super) fn micros_of_day(value: DateTime) -> i64 {
    ((i64::from(value.hour()) * 60 + i64::from(value.minute())) * 60 + i64::from(value.second()))
        * 1_000_000
        + i64::from(value.microsecond())
}

pub(super) fn micros_of_date_time(value: DateTime) -> i64 {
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
pub(super) fn date_time_serial(value: DateTime) -> f64 {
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
pub(super) fn duration_serial(value: Duration) -> f64 {
    value.as_micros() as f64 / MICROS_PER_DAY as f64
}

#[expect(clippy::expect_used, reason = "only the constant dates of the tests")]
pub(super) fn date(year: u16, month: u8, day: u8) -> Date {
    Date::new(year, month, day).expect("a valid date")
}
