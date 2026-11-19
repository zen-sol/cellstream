//! Values as BIFF8 cells: numbers, date serials and error codes.

use crate::{Date, DateTime, Duration, Error, ErrorKind, ErrorValue, Result};

/// A Number as an `Xnum` ([MS-XLS] 2.5.342): never infinite, NaN,
/// subnormal or negative zero. Negative zero becomes zero, the same Number
/// (spec §9.2).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for NaN, an infinity or a subnormal number.
pub(crate) fn number(value: f64) -> Result<f64> {
    if !value.is_finite() {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("{value} is not a finite Number"),
        ));
    }
    if value.is_subnormal() {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("{value:e} is a subnormal Number, which xls cannot store"),
        ));
    }
    Ok(if value == 0.0 { 0.0 } else { value })
}

/// Days from 1970-01-01 to `date`, in the proleptic Gregorian calendar.
fn days_from_unix_epoch(date: Date) -> i64 {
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
                "date {:04}-{:02}-{:02} is before 1900-01-01, the first date of xls",
                date.year(),
                date.month(),
                date.day()
            ),
        ));
    }
    let serial = if days >= 60 { days + 1 } else { days };
    // At most 2,958,465 (9999-12-31): exact in an f64.
    Ok(f64::from(i32::try_from(serial).unwrap_or(i32::MAX)))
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
    Ok(date_serial(value.date())? + micros / MICROS_PER_DAY)
}

const MICROS_PER_DAY: f64 = 86_400_000_000.0;

/// A Duration in days, negative included (spec §5.1, §9.2).
pub(crate) fn duration_serial(value: Duration) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "an f64 is what xls stores; beyond 2^53 microseconds (285 years) it rounds"
    )]
    let micros = value.as_micros() as f64;
    micros / MICROS_PER_DAY
}

/// The `bBoolErr` of an Error Value ([MS-XLS] 2.5.10 Bes), after the common
/// rules of [`ErrorValue::for_writing`] (spec §5.1).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for a code that BIFF8 cannot store, such as
/// `#SPILL!`, or an [`ErrorValue::Other`] not shaped like a code.
pub(crate) fn error_code(value: &ErrorValue) -> Result<u8> {
    Ok(match value.for_writing()? {
        ErrorValue::Null => 0x00,
        ErrorValue::Div0 => 0x07,
        ErrorValue::Value => 0x0F,
        ErrorValue::Ref => 0x17,
        ErrorValue::Name => 0x1D,
        ErrorValue::Num => 0x24,
        ErrorValue::Na => 0x2A,
        ErrorValue::GettingData => 0x2B,
        other => {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!("error value {} cannot be written to xls", other.code()),
            ));
        }
    })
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

    // [MS-XLS] 2.5.342 Xnum.
    #[test]
    fn numbers_that_xnum_forbids() {
        for value in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            5e-324,
            f64::MIN_POSITIVE / 2.0,
        ] {
            assert_eq!(
                number(value).unwrap_err().kind(),
                ErrorKind::InvalidValue,
                "{value}"
            );
        }
        assert_eq!(number(-0.0).unwrap().to_bits(), 0.0_f64.to_bits());
        assert_eq!(number(f64::MIN_POSITIVE).unwrap(), f64::MIN_POSITIVE);
        assert_eq!(number(f64::MAX).unwrap(), f64::MAX);
    }

    // [MS-XLS] 2.5.10 Bes.
    #[test]
    fn error_codes() {
        let codes = [
            (ErrorValue::Null, 0x00),
            (ErrorValue::Div0, 0x07),
            (ErrorValue::Value, 0x0F),
            (ErrorValue::Ref, 0x17),
            (ErrorValue::Name, 0x1D),
            (ErrorValue::Num, 0x24),
            (ErrorValue::Na, 0x2A),
            (ErrorValue::GettingData, 0x2B),
        ];
        for (value, code) in codes {
            assert_eq!(error_code(&value).unwrap(), code);
        }
        assert_eq!(error_code(&ErrorValue::Other("#N/A".into())).unwrap(), 0x2A);
        for value in [
            ErrorValue::Spill,
            ErrorValue::Other("#NEW!".into()),
            ErrorValue::Other(String::new()),
            ErrorValue::Other("abc".into()),
        ] {
            assert_eq!(
                error_code(&value).unwrap_err().kind(),
                ErrorKind::InvalidValue
            );
        }
    }
}
