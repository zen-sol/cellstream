//! Serials of the 1900 Date System, the number of days that xls and xlsx
//! store for a date, and the Value of a serial when reading (spec §5.1).

use crate::error::fit;
use crate::number_format::{DATE_FORMAT, DATE_TIME_FORMAT, DURATION_FORMAT};
use crate::{Date, DateTime, Duration, Error, ErrorKind, Result, Value};

/// Days from 1970-01-01 to `date`, in the proleptic Gregorian calendar.
pub(crate) fn days_from_unix_epoch(date: Date) -> i64 {
    // The algorithm of the "days from civil" family: years start in March
    // so that the leap day is the last day of the year.
    let (year, month, day) = (
        i64::from(date.year()),
        i64::from(date.month()),
        i64::from(date.day()),
    );
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The serial of `date` in the 1900 Date System: 1900-01-01 is 1, and from
/// 1900-03-01 on one more for the 29 February 1900 that Excel counts
/// (serial 60, spec §5.1).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] before 1900-01-01.
pub(crate) fn date_serial(date: Date) -> Result<f64> {
    // 1899-12-31 is serial 0.
    let days = days_from_unix_epoch(date) + 25_568;
    if days < 1 {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!(
                "date {:04}-{:02}-{:02} is before 1900-01-01, the first date of the 1900 Date System",
                date.year(),
                date.month(),
                date.day()
            ),
        ));
    }
    let serial = if days >= 60 { days + 1 } else { days };
    // At most 2,958,465 (9999-12-31): exact in an f64.
    Ok(f64::from(fit::<i32, _>(serial, "the serial of a date")?))
}

/// The serial of `value`: the date serial plus the fraction of the day.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] before 1900-01-01.
pub(crate) fn date_time_serial(value: DateTime) -> Result<f64> {
    let micros = ((u64::from(value.hour()) * 60 + u64::from(value.minute())) * 60
        + u64::from(value.second()))
        * 1_000_000
        + u64::from(value.microsecond());
    #[expect(
        clippy::cast_precision_loss,
        reason = "below 86,400,000,000, exact in an f64"
    )]
    let micros = micros as f64;
    let serial = date_serial(value.date())? + micros / MICROS_PER_DAY;
    // In the last microseconds of 9999 the sum rounds to 2,958,466, which is
    // 10000-01-01 and reads back as a Number: the serial just before keeps
    // the DateTime, at the precision of the serial (spec §5.1).
    Ok(if serial >= LAST_SERIAL {
        f64::from_bits(LAST_SERIAL.to_bits() - 1)
    } else {
        serial
    })
}

/// 10000-01-01, the first serial after the last date (spec §5.1).
const LAST_SERIAL: f64 = 2_958_466.0;

/// The seconds of one day.
pub(crate) const SECONDS_PER_DAY: i64 = 86_400;

/// The seconds of one hour.
pub(crate) const SECONDS_PER_HOUR: u16 = 3600;

/// The seconds of one minute.
pub(crate) const SECONDS_PER_MINUTE: u16 = 60;

/// The hours, minutes and seconds of a count of seconds that is not
/// negative; the hours are not wrapped at 24.
pub(crate) fn clock<T>(seconds: T) -> (T, T, T)
where
    T: Copy + From<u16> + std::ops::Div<Output = T> + std::ops::Rem<Output = T>,
{
    let (hour, minute) = (T::from(SECONDS_PER_HOUR), T::from(SECONDS_PER_MINUTE));
    (seconds / hour, seconds % hour / minute, seconds % minute)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "86,400,000,000, exact in an f64"
)]
const MICROS_PER_DAY: f64 = (SECONDS_PER_DAY * 1_000_000) as f64;

/// A Duration in days, negative included (spec §5.1).
pub(crate) fn duration_serial(value: Duration) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "an f64 is what xls and xlsx store; beyond 2^53 microseconds (285 years) it rounds"
    )]
    let micros = value.as_micros() as f64;
    micros / MICROS_PER_DAY
}

/// The serial of a Date, a `DateTime` or a Duration and the built-in Number
/// Format that shows it when the Cell has none (spec §5.1); `None` for any
/// other Value.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] before 1900-01-01.
pub(crate) fn date_serial_and_format(value: &Value<'_>) -> Result<Option<(f64, u16)>> {
    Ok(Some(match *value {
        Value::Date(date) => (date_serial(date)?, DATE_FORMAT),
        Value::DateTime(date_time) => (date_time_serial(date_time)?, DATE_TIME_FORMAT),
        Value::Duration(duration) => (duration_serial(duration), DURATION_FORMAT),
        _ => return Ok(None),
    }))
}

/// As [`date_serial_and_format`], with the serial of a date in `system`.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] before 1900-01-01, and in the 1904 Date System
/// before 1904-01-01.
pub(crate) fn date_serial_and_format_in(
    value: &Value<'_>,
    system: DateSystem,
) -> Result<Option<(f64, u16)>> {
    let Some((serial, format)) = date_serial_and_format(value)? else {
        return Ok(None);
    };
    if matches!(value, Value::Duration(_)) {
        return Ok(Some((serial, format)));
    }
    let serial = match system {
        // Without the 29 February 1900, one less up to serial 59.
        DateSystem::Strict1900 if serial < 60.0 => serial + 1.0,
        DateSystem::Base1900 | DateSystem::Strict1900 => serial,
        // 1904-01-01 is serial 1462 of the 1900 Date System.
        DateSystem::Base1904 if serial >= 1462.0 => serial - 1462.0,
        DateSystem::Base1904 => {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                "a date before 1904-01-01, the first date of the 1904 Date System",
            ));
        }
    };
    Ok(Some((serial, format)))
}

/// The Date System of a Workbook: where its serials start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DateSystem {
    /// Serial 1 is 1900-01-01, and serial 60 is the 29 February 1900 that
    /// does not exist.
    Base1900,
    /// The 1900 Date System of an xlsx Strict: serial 0 is 1899-12-30, and
    /// every day exists.
    Strict1900,
    /// Serial 0 is 1904-01-01.
    Base1904,
}

/// What a date Number Format shows of a serial (spec §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DateKind {
    /// A date without time.
    Date,
    /// A date with time.
    DateTime,
    /// A time only, or an elapsed time (`[h]`, `[m]`, `[s]`).
    Duration,
}

/// Days from 1970-01-01 to 1899-12-31, serial 0 of the 1900 Date System.
const UNIX_DAYS_OF_1899_12_31: i64 = -25_568;

/// Days from 1970-01-01 to 1899-12-30, serial 0 of the 1900 Date System of
/// an xlsx Strict.
const UNIX_DAYS_OF_1899_12_30: i64 = UNIX_DAYS_OF_1899_12_31 - 1;

/// Days from 1970-01-01 to 1904-01-01, serial 0 of the 1904 Date System.
const UNIX_DAYS_OF_1904_01_01: i64 = -24_107;

/// The Value of `serial` under a date Number Format of `kind` (spec §5.1).
///
/// The serial rounds to the nearest microsecond. A serial that is not a
/// valid date of `system` stays a Number: not finite, negative, past
/// 9999-12-31, and in the 1900 Date System 0 and 60. A Duration takes any
/// finite serial whose microseconds fit an `i64`, whatever the Date System.
pub(crate) fn serial_value(serial: f64, kind: DateKind, system: DateSystem) -> Value<'static> {
    let value = match kind {
        DateKind::Duration => duration_from_serial(serial).map(Value::Duration),
        DateKind::Date | DateKind::DateTime => date_time_from_serial(serial, system)
            .and_then(|(date, micros)| dated(date, micros, kind)),
    };
    value.unwrap_or(Value::Number(serial))
}

/// The Value of a date that an xlsx Strict writes as text, `date` (none for
/// a time alone or a duration, from serial 0) and `micros` after it: its
/// type is that of a serial under a Number Format of `kind`, a Number
/// without one (spec §5.1).
pub(crate) fn text_date_value(
    date: Option<Date>,
    micros: i64,
    kind: Option<DateKind>,
    system: DateSystem,
) -> Value<'static> {
    const DAY: i64 = SECONDS_PER_DAY * 1_000_000;
    let start = match system {
        DateSystem::Base1900 => UNIX_DAYS_OF_1899_12_31,
        DateSystem::Strict1900 => UNIX_DAYS_OF_1899_12_30,
        DateSystem::Base1904 => UNIX_DAYS_OF_1904_01_01,
    };
    let days = date.map_or(0, |date| days_from_unix_epoch(date) - start);
    // At most 3,700,000 days with a date, whose `micros` are below two days.
    let elapsed = Duration::from_micros(days * DAY + micros);
    let value = match kind {
        Some(DateKind::Duration) => Some(Value::Duration(elapsed)),
        Some(kind) => date_from_unix_days(start + elapsed.as_micros().div_euclid(DAY))
            .and_then(|date| dated(date, elapsed.as_micros().rem_euclid(DAY), kind)),
        None => None,
    };
    value.unwrap_or_else(|| Value::Number(duration_serial(elapsed)))
}

/// `date` at `micros` microseconds after midnight, under a Number Format of
/// `kind`: a Date only at midnight and without a time in the format.
fn dated(date: Date, micros: i64, kind: DateKind) -> Option<Value<'static>> {
    if kind == DateKind::Date && micros == 0 {
        Some(Value::Date(date))
    } else {
        date_time(date, micros).map(Value::DateTime)
    }
}

/// `serial` days as a Duration, rounded to the microsecond; `None` if not
/// finite or past the range of an `i64`.
fn duration_from_serial(serial: f64) -> Option<Duration> {
    // 2^63, the first f64 past i64::MAX.
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    let micros = (serial * MICROS_PER_DAY).round();
    #[expect(
        clippy::cast_possible_truncation,
        reason = "in range of an i64, checked just before"
    )]
    (-LIMIT..LIMIT)
        .contains(&micros)
        .then(|| Duration::from_micros(micros as i64))
}

/// The date of `serial` and the microseconds of its time of day, rounded to
/// the microsecond; `None` if it is not a valid date of `system`.
fn date_time_from_serial(serial: f64, system: DateSystem) -> Option<(Date, i64)> {
    // Past 3,000,000 no serial is a date of year 9999 or earlier; checking
    // first keeps the casts below in range. NaN fails the check too.
    if !(0.0..3_000_000.0).contains(&serial) {
        return None;
    }
    let days = serial.floor();
    // Exact: `serial` and `days` are close floats.
    let fraction = serial - days;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "below 3,000,000 days and 86,400,000,000 microseconds, checked above"
    )]
    let (mut days, mut micros) = (days as i64, (fraction * MICROS_PER_DAY).round() as i64);
    if micros == SECONDS_PER_DAY * 1_000_000 {
        days += 1;
        micros = 0;
    }
    let unix_days = match system {
        DateSystem::Base1900 => match days {
            0 | 60 => return None,
            ..60 => UNIX_DAYS_OF_1899_12_31 + days,
            _ => UNIX_DAYS_OF_1899_12_31 + days - 1,
        },
        DateSystem::Strict1900 => UNIX_DAYS_OF_1899_12_30 + days,
        DateSystem::Base1904 => UNIX_DAYS_OF_1904_01_01 + days,
    };
    Some((date_from_unix_days(unix_days)?, micros))
}

/// The date `days` after 1970-01-01, if it is in years 1 to 9999.
fn date_from_unix_days(days: i64) -> Option<Date> {
    let (year, month, day) = civil_from_days(days);
    Date::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )
}

/// The proleptic Gregorian year, month and day `days` after 1970-01-01,
/// the inverse of [`days_from_unix_epoch`]: years start in March so that
/// the leap day is the last day of the year.
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `date` at `micros` microseconds after midnight; `None` past one day.
pub(crate) fn date_time(date: Date, micros: i64) -> Option<DateTime> {
    let (seconds, microsecond) = (micros / 1_000_000, micros % 1_000_000);
    let (hour, minute, second) = clock(seconds);
    let parts = (
        u8::try_from(hour),
        u8::try_from(minute),
        u8::try_from(second),
        u32::try_from(microsecond),
    );
    match parts {
        (Ok(hour), Ok(minute), Ok(second), Ok(microsecond)) => {
            DateTime::new(date, hour, minute, second, microsecond)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: u16, m: u8, d: u8) -> Date {
        Date::new(y, m, d).unwrap()
    }

    // Spec §5.1: the serials of the 1900 Date System, the phantom
    // 29 February included.
    #[test]
    fn date_serials_1900() {
        assert_eq!(date_serial(date(1900, 1, 1)).unwrap(), 1.0);
        assert_eq!(date_serial(date(1900, 2, 28)).unwrap(), 59.0);
        assert_eq!(date_serial(date(1900, 3, 1)).unwrap(), 61.0);
        assert_eq!(date_serial(date(1970, 1, 1)).unwrap(), 25_569.0);
        assert_eq!(date_serial(date(2024, 2, 29)).unwrap(), 45_351.0);
        assert_eq!(date_serial(date(9999, 12, 31)).unwrap(), 2_958_465.0);
    }

    // Spec §5.1: a date written without a Number Format takes the built-in
    // format 14, 22 or 46.
    #[test]
    fn dates_take_their_default_format() {
        let noon = DateTime::new(date(1900, 1, 1), 12, 0, 0, 0).unwrap();
        let day = Duration::from_micros(86_400_000_000);
        assert_eq!(
            date_serial_and_format(&Value::Date(date(1900, 1, 1))).unwrap(),
            Some((1.0, 14))
        );
        assert_eq!(
            date_serial_and_format(&Value::DateTime(noon)).unwrap(),
            Some((1.5, 22))
        );
        assert_eq!(
            date_serial_and_format(&Value::Duration(day)).unwrap(),
            Some((1.0, 46))
        );
        assert_eq!(date_serial_and_format(&Value::Number(1.0)).unwrap(), None);
        assert!(date_serial_and_format(&Value::Date(date(1899, 12, 31))).is_err());
    }

    #[test]
    fn dates_before_1900_are_invalid() {
        let error = date_serial(date(1899, 12, 31)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(date_serial(date(1, 1, 1)).is_err());
    }

    #[test]
    fn date_time_and_duration_serials() {
        let noon = DateTime::new(date(1900, 1, 1), 12, 0, 0, 0).unwrap();
        assert_eq!(date_time_serial(noon).unwrap(), 1.5);
        let late = DateTime::new(date(2000, 1, 1), 18, 0, 0, 0).unwrap();
        assert_eq!(date_time_serial(late).unwrap(), 36_526.75);
        assert_eq!(
            duration_serial(Duration::from_micros(36 * 3_600_000_000 + 1_800_000_000)),
            1.520_833_333_333_333_3
        );
        assert_eq!(
            duration_serial(Duration::from_micros(-21_600_000_000)),
            -0.25
        );
    }

    fn date_time(
        serial: f64,
        kind: DateKind,
        system: DateSystem,
    ) -> (u16, u8, u8, u8, u8, u8, u32) {
        let Value::DateTime(value) = serial_value(serial, kind, system) else {
            panic!("{serial} is not a DateTime");
        };
        let date = value.date();
        (
            date.year(),
            date.month(),
            date.day(),
            value.hour(),
            value.minute(),
            value.second(),
            value.microsecond(),
        )
    }

    // Spec §5.1: a date Number Format turns the serial of the 1900 Date
    // System into a Date, past the phantom 29 February 1900.
    #[test]
    fn serials_of_the_1900_system_read_as_dates() {
        for (serial, expected) in [
            (1.0, date(1900, 1, 1)),
            (59.0, date(1900, 2, 28)),
            (61.0, date(1900, 3, 1)),
            (25_569.0, date(1970, 1, 1)),
            (45_351.0, date(2024, 2, 29)),
            (2_958_465.0, date(9999, 12, 31)),
        ] {
            assert_eq!(
                serial_value(serial, DateKind::Date, DateSystem::Base1900),
                Value::Date(expected),
                "{serial}"
            );
        }
    }

    // Spec §5.1: in the 1904 Date System serial 0 is 1904-01-01, and 1904
    // has a real 29 February.
    #[test]
    fn serials_of_the_1904_system_read_as_dates() {
        for (serial, expected) in [
            (0.0, date(1904, 1, 1)),
            (59.0, date(1904, 2, 29)),
            (60.0, date(1904, 3, 1)),
            (2_957_003.0, date(9999, 12, 31)),
        ] {
            assert_eq!(
                serial_value(serial, DateKind::Date, DateSystem::Base1904),
                Value::Date(expected),
                "{serial}"
            );
        }
    }

    // Spec §5.1: a serial that is not a valid date stays a Number: negative,
    // past 9999-12-31, 60 and 0 of the 1900 Date System.
    #[test]
    fn serials_that_are_not_dates_stay_numbers() {
        for (serial, system) in [
            (0.0, DateSystem::Base1900),
            (0.5, DateSystem::Base1900),
            (60.0, DateSystem::Base1900),
            (60.25, DateSystem::Base1900),
            (-1.0, DateSystem::Base1900),
            (-0.5, DateSystem::Base1904),
            (2_958_466.0, DateSystem::Base1900),
            (2_957_004.0, DateSystem::Base1904),
            (1e300, DateSystem::Base1900),
            (f64::NAN, DateSystem::Base1900),
            (f64::INFINITY, DateSystem::Base1904),
        ] {
            for kind in [DateKind::Date, DateKind::DateTime] {
                let value = serial_value(serial, kind, system);
                assert!(
                    matches!(value, Value::Number(n) if n.to_bits() == serial.to_bits()),
                    "{serial} {kind:?} {system:?}: {value:?}"
                );
            }
        }
    }

    // Spec §5.1: a date without time keeps a fraction of the day as a
    // DateTime; a date with time is always a DateTime.
    #[test]
    fn a_fraction_of_the_day_gives_a_date_time() {
        assert_eq!(
            date_time(45_351.5, DateKind::Date, DateSystem::Base1900),
            (2024, 2, 29, 12, 0, 0, 0)
        );
        assert_eq!(
            date_time(45_351.0, DateKind::DateTime, DateSystem::Base1900),
            (2024, 2, 29, 0, 0, 0, 0)
        );
        assert_eq!(
            date_time(36_526.75, DateKind::DateTime, DateSystem::Base1900),
            (2000, 1, 1, 18, 0, 0, 0)
        );
    }

    // Spec §5.1: the serial rounds to the nearest microsecond, carrying into
    // the next day.
    #[test]
    fn serials_round_to_the_nearest_microsecond() {
        assert_eq!(
            date_time(
                1.0 + 1.5 / 86_400.0,
                DateKind::DateTime,
                DateSystem::Base1900
            ),
            (1900, 1, 1, 0, 0, 1, 500_000)
        );
        assert_eq!(
            date_time(
                1.5 + 0.4 / 86_400e6,
                DateKind::DateTime,
                DateSystem::Base1900
            ),
            (1900, 1, 1, 12, 0, 0, 0)
        );
        assert_eq!(
            date_time(
                1.0 + 86_399.999_999 / 86_400.0,
                DateKind::DateTime,
                DateSystem::Base1900
            ),
            (1900, 1, 1, 23, 59, 59, 999_999)
        );
        // Less than 0.1 µs before midnight is the next day, without time.
        assert_eq!(
            serial_value(2.0 - 1e-12, DateKind::Date, DateSystem::Base1900),
            Value::Date(date(1900, 1, 2))
        );
        // Rounding up to the phantom 29 February 1900 is not a date.
        assert!(matches!(
            serial_value(60.0 - 1e-12, DateKind::Date, DateSystem::Base1900),
            Value::Number(_)
        ));
    }

    // Spec §5.1: a time-only or elapsed-time format gives a Duration for any
    // finite serial in range, negative and past one day included.
    #[test]
    fn durations_take_any_finite_serial() {
        for system in [DateSystem::Base1900, DateSystem::Base1904] {
            assert_eq!(
                serial_value(1.520_833_333_333_333_3, DateKind::Duration, system),
                Value::Duration(Duration::from_micros(36 * 3_600_000_000 + 1_800_000_000))
            );
            assert_eq!(
                serial_value(-0.25, DateKind::Duration, system),
                Value::Duration(Duration::from_micros(-21_600_000_000))
            );
            assert_eq!(
                serial_value(0.0, DateKind::Duration, system),
                Value::Duration(Duration::from_micros(0))
            );
            assert_eq!(
                serial_value(60.0, DateKind::Duration, system),
                Value::Duration(Duration::from_micros(60 * 86_400_000_000))
            );
        }
        // Past the microseconds of an i64 (about 106,751,991 days), or not
        // finite: a Number.
        for serial in [1e300, -1.1e8, 1.1e8, f64::NAN, f64::NEG_INFINITY] {
            let value = serial_value(serial, DateKind::Duration, DateSystem::Base1900);
            assert!(
                matches!(value, Value::Number(n) if n.to_bits() == serial.to_bits()),
                "{serial}: {value:?}"
            );
        }
    }

    // Spec §5.1: every date from 1900-01-01 to 9999-12-31 reads back from
    // the serial the writer gives it.
    #[test]
    fn every_date_reads_back_from_its_serial() {
        for serial in (1..=2_958_465).filter(|&serial| serial != 60) {
            let serial = f64::from(serial);
            let Value::Date(date) = serial_value(serial, DateKind::Date, DateSystem::Base1900)
            else {
                panic!("{serial} is not a Date");
            };
            assert_eq!(date_serial(date).unwrap(), serial);
            assert_eq!(
                serial_value(serial - 1462.0, DateKind::Date, DateSystem::Base1904),
                if serial >= 1462.0 {
                    Value::Date(date)
                } else {
                    Value::Number(serial - 1462.0)
                },
                "{serial}"
            );
        }
    }
}
