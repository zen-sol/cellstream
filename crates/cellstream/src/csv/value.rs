//! The text of a Value in a csv field (spec §9.4, Scrittura).

use std::fmt::Write as _;

use super::MAX_EXACT_INTEGER;
use crate::error::Result;
use crate::number_text::number_text;
use crate::value::check_finite;
use crate::{Date, Value};

/// Appends to `out` the text of `value` (spec §9.4): nothing for Empty, the
/// String itself, and for the other Values the form that Type Inference
/// reads back, with `decimal_separator` in a Number.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for NaN or ±∞, leaving `out` as it was.
pub(super) fn value_text(
    value: &Value<'_>,
    decimal_separator: char,
    out: &mut String,
) -> Result<()> {
    match value {
        Value::Empty => {}
        Value::String(text) => out.push_str(text),
        Value::RichText(rich) => out.push_str(rich.text()),
        Value::Number(number) => {
            check_finite(*number)?;
            number_into(*number, decimal_separator, out);
        }
        Value::Bool(bool) => out.push_str(if *bool { "TRUE" } else { "FALSE" }),
        Value::Error(error) => out.push_str(error.for_writing()?.code()),
        Value::Date(date) => date_into(*date, out),
        Value::DateTime(date_time) => {
            date_into(date_time.date(), out);
            let _ = write!(
                out,
                " {:02}:{:02}:{:02}",
                date_time.hour(),
                date_time.minute(),
                date_time.second()
            );
            fraction_into(date_time.microsecond(), out);
        }
        Value::Duration(duration) => {
            let micros = duration.as_micros();
            if micros < 0 {
                out.push('-');
            }
            let micros = micros.unsigned_abs();
            let seconds = micros / 1_000_000;
            let (hour, minute, second) = crate::serial::clock(seconds);
            let _ = write!(out, "{hour}:{minute:02}:{second:02}");
            // Below a million, so it fits.
            fraction_into((micros % 1_000_000) as u32, out);
        }
    }
    Ok(())
}

/// `2024-03-01`, the year with 4 digits (spec §9.4, Q15).
fn date_into(date: Date, out: &mut String) {
    let _ = write!(
        out,
        "{:04}-{:02}-{:02}",
        date.year(),
        date.month(),
        date.day()
    );
}

/// The fraction of the seconds, `.5` for 500 000 microseconds, with `.`
/// whatever the decimal separator, without trailing zeros and nothing when
/// zero (spec §9.4, Q7, #343).
fn fraction_into(microsecond: u32, out: &mut String) {
    if microsecond != 0 {
        let digits = format!("{microsecond:06}");
        out.push('.');
        out.push_str(digits.trim_end_matches('0'));
    }
}

/// The text of a finite Number: that of xlsx (`1E+21`, `0.5`), with
/// `decimal_separator`, `-0` for negative zero, at least two digits in the
/// exponent, as Excel writes a csv (`1E-07`), and the exponent also beyond
/// 2^53, where Type Inference reads a whole number as a String (5.11).
fn number_into(number: f64, decimal_separator: char, out: &mut String) {
    if number == 0.0 && number.is_sign_negative() {
        out.push('-');
    }
    let mut text = number_text(number);
    #[expect(clippy::cast_precision_loss, reason = "2^53 is an exact f64")]
    let max_exact_integer = MAX_EXACT_INTEGER as f64;
    if number.abs() > max_exact_integer {
        // The shortest digits, as `1.6103276411517024E19`.
        text = format!("{number:E}");
    }
    let (mantissa, exponent) = match text.split_once('E') {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text.as_str(), None),
    };
    out.extend(
        mantissa
            .chars()
            .map(|c| if c == '.' { decimal_separator } else { c }),
    );
    if let Some(exponent) = exponent {
        // `+7`, `-7` or `7`: the sign, then the digits.
        let digits = exponent.trim_start_matches(['+', '-']);
        out.push('E');
        out.push(if exponent.starts_with('-') { '-' } else { '+' });
        if digits.len() < 2 {
            out.push('0');
        }
        out.push_str(digits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv::infer::{Forms, infer};
    use crate::{CsvOptions, DateTime, Duration, ErrorKind, ErrorValue};

    /// The text of `value` with `decimal_separator`.
    fn written(value: &Value<'_>, decimal_separator: char) -> Result<String> {
        let mut out = String::new();
        value_text(value, decimal_separator, &mut out)?;
        Ok(out)
    }

    // Spec §9.4: the shortest form that reads back identical, the exponent
    // as in JavaScript but written as Excel writes it, `-0.0` as `-0`.
    #[test]
    fn a_number_is_its_shortest_text() {
        for (number, expected) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (42.0, "42"),
            (-7.25, "-7.25"),
            (0.1, "0.1"),
            (-9_007_199_254_740_992.0, "-9007199254740992"),
            // 5.11: beyond 2^53 a whole number without an exponent reads
            // back as a String.
            (9_007_199_254_740_994.0, "9.007199254740994E+15"),
            (-1.610_327_641_151_702_4e19, "-1.6103276411517024E+19"),
            (1e20, "1E+20"),
            (1e-6, "0.000001"),
            (1e21, "1E+21"),
            (-1.5e22, "-1.5E+22"),
            (1e-7, "1E-07"),
            (2.5e-7, "2.5E-07"),
            (1e308, "1E+308"),
            (5e-324, "5E-324"),
        ] {
            assert_eq!(
                written(&Value::Number(number), '.').unwrap(),
                expected,
                "{number:e}"
            );
        }
    }

    // Spec §9.4: `decimalSeparator` in place of the point, also before an
    // exponent.
    #[test]
    fn a_number_has_the_decimal_separator() {
        assert_eq!(written(&Value::Number(-7.25), ',').unwrap(), "-7,25");
        assert_eq!(written(&Value::Number(2.5e-7), ',').unwrap(), "2,5E-07");
        assert_eq!(written(&Value::Number(1e21), ',').unwrap(), "1E+21");
    }

    // Spec §5.1 and §9.4 (Q2): no csv text is NaN or ±∞, and nothing is
    // written.
    #[test]
    fn nan_and_infinities_are_invalid() {
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut out = String::from("a,");
            let error = value_text(&Value::Number(number), '.', &mut out).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{number}");
            assert_eq!(out, "a,");
        }
    }

    // Spec §9.4: Empty is an empty field, a String its own text, a Bool
    // `TRUE`/`FALSE`.
    #[test]
    fn empty_string_and_bool() {
        assert_eq!(written(&Value::Empty, '.').unwrap(), "");
        assert_eq!(written(&Value::String("a,\"b"), '.').unwrap(), "a,\"b");
        assert_eq!(written(&Value::Bool(true), '.').unwrap(), "TRUE");
        assert_eq!(written(&Value::Bool(false), '.').unwrap(), "FALSE");
    }

    // Spec §5.1: csv writes every code, as text; an Other holding a known
    // code is that code, and one not shaped like a code is invalid.
    #[test]
    fn an_error_value_is_its_code() {
        for (error, expected) in [
            (ErrorValue::Na, "#N/A"),
            (ErrorValue::Spill, "#SPILL!"),
            (ErrorValue::Other("#FOO".to_owned()), "#FOO"),
            (ErrorValue::Other("#DIV/0!".to_owned()), "#DIV/0!"),
        ] {
            assert_eq!(written(&Value::Error(error), '.').unwrap(), expected);
        }
        let mut out = String::from("a,");
        let shapeless = Value::Error(ErrorValue::Other("# x".to_owned()));
        let error = value_text(&shapeless, '.', &mut out).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(out, "a,");
    }

    fn date(year: u16, month: u8, day: u8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    fn date_time(date: Date, clock: (u8, u8, u8), microsecond: u32) -> Value<'static> {
        Value::DateTime(DateTime::new(date, clock.0, clock.1, clock.2, microsecond).unwrap())
    }

    // Spec §9.4 (Q15, Q7): the year with 4 digits, a space before the time,
    // the fraction of the seconds only when not zero, without trailing zeros.
    #[test]
    fn dates_and_date_times() {
        for (value, expected) in [
            (Value::Date(date(2024, 3, 1)), "2024-03-01"),
            (Value::Date(date(99, 1, 1)), "0099-01-01"),
            (Value::Date(date(1, 1, 1)), "0001-01-01"),
            (Value::Date(date(9999, 12, 31)), "9999-12-31"),
            (
                date_time(date(2024, 3, 1), (13, 45, 0), 0),
                "2024-03-01 13:45:00",
            ),
            (
                date_time(date(2024, 3, 1), (13, 45, 0), 500_000),
                "2024-03-01 13:45:00.5",
            ),
            (
                date_time(date(2024, 3, 1), (0, 0, 9), 1),
                "2024-03-01 00:00:09.000001",
            ),
            (
                date_time(date(9999, 12, 31), (23, 59, 59), 999_999),
                "9999-12-31 23:59:59.999999",
            ),
        ] {
            assert_eq!(written(&value, '.').unwrap(), expected);
        }
    }

    // Spec §9.4 (Q7): hours without leading zeros and beyond a day, the sign
    // of a negative span, the fraction as in a DateTime.
    #[test]
    fn durations() {
        let second = 1_000_000;
        for (micros, expected) in [
            (0, "0:00:00"),
            (30 * 60 * second, "0:30:00"),
            ((36 * 60 + 30) * 60 * second, "36:30:00"),
            (-(36 * 60 + 30) * 60 * second, "-36:30:00"),
            (-second / 2, "-0:00:00.5"),
            (61 * second + 250_000, "0:01:01.25"),
            (i64::MAX, "2562047788:00:54.775807"),
            (i64::MIN, "-2562047788:00:54.775808"),
        ] {
            let value = Value::Duration(Duration::from_micros(micros));
            assert_eq!(written(&value, '.').unwrap(), expected, "{micros}");
        }
    }

    // Spec §9.4 (#343): the fraction of the seconds comes after `.`,
    // whatever `decimalSeparator` is.
    #[test]
    fn the_fraction_of_the_seconds_ignores_the_decimal_separator() {
        let value = date_time(date(2024, 3, 1), (13, 45, 0), 500_000);
        assert_eq!(written(&value, ',').unwrap(), "2024-03-01 13:45:00.5");
        let value = Value::Duration(Duration::from_micros(-1_250_000));
        assert_eq!(written(&value, ',').unwrap(), "-0:00:01.25");
        let value = Value::Duration(Duration::from_micros(1_000_000));
        assert_eq!(written(&value, ',').unwrap(), "0:00:01");
    }

    // Spec §9.4: Type Inference reads back the Value written, with either
    // decimal separator.
    #[test]
    fn inference_reads_back_the_value() {
        let mut values = vec![
            Value::Number(-0.0),
            Value::Number(1e-7),
            Value::Number(1e21),
            Value::Number(5e-324),
            Value::Bool(false),
            Value::Error(ErrorValue::Calc),
            Value::Date(date(99, 1, 1)),
            date_time(date(2024, 3, 1), (13, 45, 0), 500_000),
            Value::Duration(Duration::from_micros(-1)),
            Value::Duration(Duration::from_micros(i64::MIN)),
        ];
        let mut bits: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..10_000 {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            let number = f64::from_bits(bits);
            if number.is_finite() {
                values.push(Value::Number(number));
            }
        }
        for decimal_separator in ['.', ','] {
            let options = CsvOptions::default()
                .infer_types(true)
                .decimal_separator(decimal_separator);
            let forms = Forms::new(&options).unwrap();
            for value in &values {
                let text = written(value, decimal_separator).unwrap();
                let back = infer(&text, forms, &mut crate::memory::budget()).unwrap();
                match (value, &back) {
                    // -0 and 0 are equal as f64: the bits tell the sign.
                    (Value::Number(a), Value::Number(b)) => {
                        assert_eq!(a.to_bits(), b.to_bits(), "{text}");
                    }
                    _ => assert_eq!(&back, value, "{text}"),
                }
            }
        }
    }
}
