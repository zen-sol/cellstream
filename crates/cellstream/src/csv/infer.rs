//! Type Inference: the Value of a csv field from its text, recognising only
//! the forms the csv writer produces and the local ones the options declare
//! (spec §9.4).

use super::MAX_EXACT_INTEGER;
use crate::error::Result;
use crate::iso8601::{self, digits};
use crate::memory::MemoryBudget;
use crate::{CsvOptions, Date, DateOrder, DateTime, Duration, ErrorValue, Value};

/// The forms that Type Inference recognises, beside the fixed ones.
#[derive(Clone, Copy)]
pub(super) struct Forms {
    decimal_separator: char,
    /// The order of a local date and its separator.
    date_order: Option<(DateOrder, char)>,
    thousands_separator: Option<char>,
}

impl Forms {
    /// The forms of `options`, `None` with Type Inference off.
    pub(super) fn new(options: &CsvOptions) -> Option<Self> {
        options.infer_types.then_some(Self {
            decimal_separator: options.decimal_separator,
            date_order: options.date_order,
            thousands_separator: options.thousands_separator,
        })
    }
}

/// The Value of the non-empty `field`: a Number, Bool, Error Value, Date,
/// [`DateTime`] or Duration if the whole text has the form the csv writer
/// gives it or a local one of `forms`, else a String (spec §9.4).
///
/// # Errors
///
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if the copy of a Number with thousands, or a decimal separator other than
/// `.`, does not fit in `budget`.
pub(super) fn infer<'a>(
    field: &'a str,
    forms: Forms,
    budget: &mut MemoryBudget,
) -> Result<Value<'a>> {
    let decimal_separator = forms.decimal_separator;
    let mut parsed = number(field, decimal_separator, budget)?;
    if parsed.is_none()
        && let Some(thousands_separator) = forms.thousands_separator
    {
        parsed = grouped(field, thousands_separator, decimal_separator, budget)?;
    }
    Ok(parsed
        .map(Value::Number)
        .or_else(|| {
            let (order, separator) = forms.date_order?;
            local_date(field, order, separator)
        })
        .or_else(|| boolean(field).map(Value::Bool))
        // Spec §9.4 Q8: a known Error Value in any case.
        .or_else(|| ErrorValue::known_ignoring_case(field).map(Value::Error))
        .or_else(|| iso8601::date(field, false).map(Value::Date))
        .or_else(|| date_time(field).map(Value::DateTime))
        .or_else(|| duration(field).map(Value::Duration))
        .unwrap_or(Value::String(field)))
}

/// The Date of day, month and year in `order` around `separator`, or the
/// [`DateTime`] with a space and `h:mm` or `h:mm:ss` after it (spec §9.4,
/// #323).
fn local_date(text: &str, order: DateOrder, separator: char) -> Option<Value<'static>> {
    let (date, time) = match text.split_once(' ') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let mut parts = date.split(separator);
    let (first, second, third) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (year, month, day) = match order {
        DateOrder::DayMonthYear => (third, second, first),
        DateOrder::MonthDayYear => (third, first, second),
        DateOrder::YearMonthDay => (first, second, third),
    };
    let year = u16::try_from(digits(year, 4)?).ok()?;
    let date = Date::new(year, one_or_two_digits(month)?, one_or_two_digits(day)?)?;
    let Some(time) = time else {
        return Some(Value::Date(date));
    };
    let (hours, minute, second, micros) = if let Some(clock) = clock(time) {
        clock
    } else {
        let (hours, minute) = time.split_once(':')?;
        (hours, u8::try_from(digits(minute, 2)?).ok()?, 0, 0)
    };
    let hour = one_or_two_digits(hours)?;
    DateTime::new(date, hour, minute, second, micros).map(Value::DateTime)
}

/// The number in one or two ASCII digits.
fn one_or_two_digits(text: &str) -> Option<u8> {
    let number = digits(text, 1).or_else(|| digits(text, 2))?;
    u8::try_from(number).ok()
}

/// The Number of `text` with `thousands_separator` between groups of three
/// digits, the first of one to three without a leading zero, then optional
/// decimals and no exponent (spec §9.4, #323). The copy without separators
/// is held in `budget` while it is parsed.
fn grouped(
    text: &str,
    thousands_separator: char,
    decimal_separator: char,
    budget: &mut MemoryBudget,
) -> Result<Option<f64>> {
    let magnitude = text.strip_prefix('-').unwrap_or(text);
    let (integer, decimals) = match magnitude.split_once(decimal_separator) {
        Some((integer, decimals)) => (integer, Some(decimals)),
        None => (magnitude, None),
    };
    let all_digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let mut groups = integer.split(thousands_separator);
    let first = groups.next().unwrap_or_default();
    if !(1..=3).contains(&first.len())
        || !all_digits(first)
        || first.starts_with('0')
        || !groups.all(|group| group.len() == 3 && all_digits(group))
        || decimals.is_some_and(|decimals| !all_digits(decimals))
    {
        return Ok(None);
    }
    budget.reserve(text.len())?;
    let mut copy = String::with_capacity(text.len());
    copy.extend(text.chars().filter(|&c| c != thousands_separator));
    let parsed = number(&copy, decimal_separator, budget);
    drop(copy);
    budget.release(text.len());
    parsed
}

/// The Duration of `h:mm:ss` with an optional `-` and fraction, `None`
/// beyond the microseconds of an `i64` (spec §9.4).
fn duration(text: &str) -> Option<Duration> {
    let (negative, magnitude) = match text.strip_prefix('-') {
        Some(magnitude) => (true, magnitude),
        None => (false, text),
    };
    let (hours, minute, second, micros) = clock(magnitude)?;
    if hours.is_empty() || !hours.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    // Hours beyond a `u64` are beyond an `i64` of microseconds too; within
    // it, the `i128` below does not overflow.
    let hours: u64 = hours.parse().ok()?;
    let seconds = (i128::from(hours) * 60 + i128::from(minute)) * 60 + i128::from(second);
    let total = seconds * 1_000_000 + i128::from(micros);
    let total = if negative { -total } else { total };
    i64::try_from(total).ok().map(Duration::from_micros)
}

/// The [`DateTime`] of a date, `T` or a space, and `hh:mm:ss` with an optional
/// fraction (spec §9.4 Q7); hour 24 and time zones are not allowed.
fn date_time(text: &str) -> Option<DateTime> {
    let (date, time) = text.split_once(['T', ' '])?;
    let date = iso8601::date(date, false)?;
    let (hours, minute, second, micros) = clock(time)?;
    let hour = u8::try_from(digits(hours, 2)?).ok()?;
    DateTime::new(date, hour, minute, second, micros)
}

/// The parts of `h:mm:ss` with an optional `.` and 1 to 9 digits, whatever
/// the decimal separator: the unchecked hours, the minute and the second
/// from 0 to 59, the fraction truncated to microseconds (spec §9.4 Q7,
/// #343).
fn clock(text: &str) -> Option<(&str, u8, u8, u32)> {
    let (clock, micros) = match text.split_once('.') {
        Some((clock, fraction)) if fraction.len() <= 9 => (clock, iso8601::micros(fraction)?),
        Some(_) => return None,
        None => (text, 0),
    };
    let (hours, rest) = clock.split_once(':')?;
    let (minute, second) = rest.split_once(':')?;
    let minute = u8::try_from(digits(minute, 2)?).ok()?;
    let second = u8::try_from(digits(second, 2)?).ok()?;
    (minute < 60 && second < 60).then_some((hours, minute, second, micros))
}

/// The Number of `text` in the form of spec §9.4 Q6.
fn number(text: &str, decimal_separator: char, budget: &mut MemoryBudget) -> Result<Option<f64>> {
    Ok(match number_form(text.as_bytes(), decimal_separator) {
        None => None,
        Some(NumberForm::Integer) => parse_integer(text),
        Some(NumberForm::Decimal) => parse(text, decimal_separator, budget)?,
    })
}

/// The Bool of `TRUE` or `FALSE`, in any case (spec §9.4).
fn boolean(text: &str) -> Option<bool> {
    if text.eq_ignore_ascii_case("TRUE") {
        Some(true)
    } else if text.eq_ignore_ascii_case("FALSE") {
        Some(false)
    } else {
        None
    }
}

/// The form of a Number in the text of a field.
enum NumberForm {
    /// Digits, with an optional `-`.
    Integer,
    /// With decimals or an exponent.
    Decimal,
}

/// The `f64` of an integer, `None` beyond 2^53 in absolute value, where an
/// `f64` no longer tells consecutive integers apart (spec §9.4 Q6).
fn parse_integer(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let magnitude: u64 = digits.parse().ok()?;
    if magnitude > MAX_EXACT_INTEGER {
        return None;
    }
    // `-0` stays −0, the Number the writer writes as `-0`.
    text.parse().ok()
}

/// The `f64` of `text`, which has the form of a Number with
/// `decimal_separator`, rounded; `None` beyond the `f64`, or for a nonzero
/// value too small for it, that would be 0 (spec §9.4 Q6, 5.7). The copy
/// with `.` is held in `budget` while it is parsed.
fn parse(text: &str, decimal_separator: char, budget: &mut MemoryBudget) -> Result<Option<f64>> {
    let parsed: std::result::Result<f64, _> = if decimal_separator == '.' {
        text.parse()
    } else {
        budget.reserve(text.len())?;
        let mut copy = String::with_capacity(text.len());
        copy.extend(
            text.chars()
                .map(|c| if c == decimal_separator { '.' } else { c }),
        );
        let parsed = copy.parse();
        drop(copy);
        budget.release(text.len());
        parsed
    };
    let Ok(parsed) = parsed else {
        return Ok(None);
    };
    let mantissa = text.split(['e', 'E']).next().unwrap_or(text);
    let nonzero = mantissa.bytes().any(|byte| matches!(byte, b'1'..=b'9'));
    Ok((parsed.is_finite() && (parsed != 0.0 || !nonzero)).then_some(parsed))
}

/// The form of a Number that `text` has, if any: `-` optional, digits
/// without leading zeros, then optional `decimal_separator` and digits, then
/// an optional exponent: `e` or `E`, an optional sign, digits (spec §9.4 Q6).
fn number_form(text: &[u8], decimal_separator: char) -> Option<NumberForm> {
    let mut rest = text.strip_prefix(b"-").unwrap_or(text);
    let after = strip_digits(rest)?;
    // Leading zeros (`01`, `00`) stay String; `0` alone is a Number.
    if rest.len() - after.len() > 1 && rest[0] == b'0' {
        return None;
    }
    rest = after;
    let mut form = NumberForm::Integer;
    if let Some((&first, after)) = rest.split_first()
        && char::from(first) == decimal_separator
    {
        rest = strip_digits(after)?;
        form = NumberForm::Decimal;
    }
    if let Some(after) = rest.strip_prefix(b"e").or_else(|| rest.strip_prefix(b"E")) {
        let after = after
            .strip_prefix(b"+")
            .or_else(|| after.strip_prefix(b"-"))
            .unwrap_or(after);
        rest = strip_digits(after)?;
        form = NumberForm::Decimal;
    }
    rest.is_empty().then_some(form)
}

/// `text` without its leading ASCII digits, or `None` if it has none.
fn strip_digits(text: &[u8]) -> Option<&[u8]> {
    let count = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    (count > 0).then(|| &text[count..])
}

#[cfg(test)]
mod tests {
    use crate::csv::Reader;
    use crate::{CsvOptions, Date, DateOrder, DateTime, Duration, ErrorValue, ReadOptions, Value};

    /// The Value of a field, owned.
    #[derive(Debug, PartialEq)]
    enum Field {
        Number(f64),
        String(String),
        Bool(bool),
        Error(ErrorValue),
        Date(Date),
        DateTime(DateTime),
        Duration(Duration),
    }

    /// The Value of the one field in `input`, read with Type Inference,
    /// `decimal_separator` and `;` as delimiter.
    fn field_with(input: &str, decimal_separator: char) -> Field {
        field_of(
            input,
            CsvOptions::default().decimal_separator(decimal_separator),
        )
    }

    /// As [`field_with`], with the options of `csv`.
    fn field_of(input: &str, csv: CsvOptions) -> Field {
        let csv = csv.infer_types(true).delimiter(';');
        let mut reader = Reader::open(input.as_bytes(), ReadOptions::default().csv(csv)).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        match row.get(0).unwrap().value() {
            Value::Number(number) => Field::Number(number),
            Value::String(text) => Field::String(text.to_owned()),
            Value::Bool(value) => Field::Bool(value),
            Value::Error(value) => Field::Error(value),
            Value::Date(value) => Field::Date(value),
            Value::DateTime(value) => Field::DateTime(value),
            Value::Duration(value) => Field::Duration(value),
            other => panic!("not a Value of the csv: {other:?}"),
        }
    }

    fn field(input: &str) -> Field {
        field_with(input, '.')
    }

    // Spec §9.4 Q6: `-` optional, then digits.
    #[test]
    fn an_integer_is_a_number() {
        assert_eq!(field("42"), Field::Number(42.0));
    }

    // Spec §9.4 Q6: then optional decimals and exponent (`e` or `E`, an
    // optional sign, digits).
    #[test]
    fn a_number_has_a_sign_decimals_and_an_exponent() {
        assert_eq!(field("-1.25"), Field::Number(-1.25));
        assert_eq!(field("1.5e3"), Field::Number(1500.0));
        assert_eq!(field("-2E+21"), Field::Number(-2e21));
        assert_eq!(field("1E-07"), Field::Number(1e-7));
        assert_eq!(field("3e2"), Field::Number(300.0));
    }

    // Spec §9.4 Q6: the decimals follow `decimalSeparator`, and only it.
    #[test]
    fn the_decimals_follow_the_decimal_separator() {
        assert_eq!(field_with("-1,25e2", ','), Field::Number(-125.0));
        assert_eq!(field_with("1.25", ','), Field::String("1.25".into()));
        assert_eq!(field("1,25"), Field::String("1,25".into()));
    }

    // Spec §9.4 Q6: no leading `+`, thousands, `%` or currency; `.5` and
    // `1.` are not Numbers; spaces around prevent the inference; all or
    // nothing.
    #[test]
    fn other_forms_stay_strings() {
        for text in [
            "+1", ".5", "1.", "-", "-.5", "1e", "1e+", "e5", "1,000", "1 000", "5%", "$5", " 1",
            "1 ", "1\t", "1.5.2", "1e5e5", "inf", "-inf", "NaN", "infinity", "1_000", "0x10", "١٢",
            "１２",
        ] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
    }

    // Spec §9.4 Q6: leading zeros stay String (`01`, `00`); `0` and `0.5`
    // are Numbers. `-0` is how the writer writes −0.
    #[test]
    fn leading_zeros_stay_strings() {
        for text in ["01", "00", "-01", "00.5", "007e2"] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
        assert_eq!(field("0"), Field::Number(0.0));
        assert_eq!(field("0.5"), Field::Number(0.5));
        assert_eq!(field("0e5"), Field::Number(0.0));
        assert_eq!(field("0.05"), Field::Number(0.05));
        let Field::Number(negative_zero) = field("-0") else {
            panic!("`-0` is not a Number");
        };
        assert!(negative_zero == 0.0 && negative_zero.is_sign_negative());
    }

    // Spec §9.4 Q6: an integer without decimals or exponent beyond 2^53 in
    // absolute value stays String; with decimals or exponent, a decimal with
    // more digits than the `f64` holds is a rounded Number.
    #[test]
    fn integers_beyond_2_to_the_53_stay_strings() {
        assert_eq!(
            field("9007199254740992"),
            Field::Number(9_007_199_254_740_992.0)
        );
        assert_eq!(
            field("-9007199254740992"),
            Field::Number(-9_007_199_254_740_992.0)
        );
        for text in [
            "9007199254740993",
            "-9007199254740993",
            "123456789012345678901234567890",
        ] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
        assert_eq!(
            field("9007199254740993.0"),
            Field::Number(9_007_199_254_740_992.0)
        );
        assert_eq!(
            field("9007199254740993e0"),
            Field::Number(9_007_199_254_740_992.0)
        );
        assert_eq!(field("0.1000000000000000000001"), Field::Number(0.1));
    }

    // Spec §9.4 Q6, 5.7: values beyond the `f64`, or too small for it and so
    // 0, stay String; a zero and the subnormals are Numbers.
    #[test]
    fn values_outside_the_f64_stay_strings() {
        for text in ["1e400", "-1.8e308", "1e-400", "-2.4e-324", "0.1e-999"] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
        assert_eq!(field("1.7976931348623157e308"), Field::Number(f64::MAX));
        assert_eq!(field("5e-324"), Field::Number(5e-324));
        assert_eq!(field("0e-400"), Field::Number(0.0));
        assert_eq!(field("0.000e999"), Field::Number(0.0));
    }

    // Spec §9.4: the quotes don't count, so a Number may be quoted, as with
    // a `decimalSeparator` equal to the delimiter; without Type Inference
    // every field is a String.
    #[test]
    fn quotes_do_not_count_and_inference_is_off_by_default() {
        let input = &b"\"1,5\",x,\"-2\"\r\n"[..];
        let csv = CsvOptions::default()
            .infer_types(true)
            .decimal_separator(',');
        let mut reader = Reader::open(input, ReadOptions::default().csv(csv)).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        let values: Vec<_> = row.cells().map(|(_, cell)| cell.value()).collect();
        assert_eq!(
            values,
            [Value::Number(1.5), Value::String("x"), Value::Number(-2.0)]
        );

        let mut reader = Reader::open(&b"42\r\n"[..], ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        assert_eq!(row.get(0).unwrap().value(), Value::String("42"));
    }

    // Spec §9.4: `TRUE` and `FALSE`, without distinction between upper and
    // lower case.
    #[test]
    fn true_and_false_are_bools() {
        assert_eq!(field("TRUE"), Field::Bool(true));
        assert_eq!(field("false"), Field::Bool(false));
        assert_eq!(field("tRuE"), Field::Bool(true));
        for text in ["T", "yes", "1TRUE", "TRUE ", "VERO", "\u{130}TRUE"] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
    }

    // Spec §9.4 Q8: the known Error Values of §5.1, in any case; an unknown
    // code stays String.
    #[test]
    fn known_error_codes_are_error_values() {
        assert_eq!(field("#N/A"), Field::Error(ErrorValue::Na));
        assert_eq!(field("#n/a"), Field::Error(ErrorValue::Na));
        assert_eq!(field("#Div/0!"), Field::Error(ErrorValue::Div0));
        assert_eq!(
            field("#getting_data"),
            Field::Error(ErrorValue::GettingData)
        );
        assert_eq!(field("#UNKNOWN!"), Field::Error(ErrorValue::Unknown));
        for text in ["#FOO", "#N/A ", "#N/", "N/A", "#NAME", "##N/A"] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
    }

    // Spec §9.4: `2024-03-01`, the year always in 4 digits (`0001`–`9999`);
    // a date the model does not have stays String. A Date is never a Number.
    #[test]
    fn a_date_has_a_four_digit_year() {
        let date = |year, month, day| Field::Date(Date::new(year, month, day).unwrap());
        assert_eq!(field("2024-03-01"), date(2024, 3, 1));
        assert_eq!(field("0001-01-01"), date(1, 1, 1));
        assert_eq!(field("9999-12-31"), date(9999, 12, 31));
        assert_eq!(field("2024-02-29"), date(2024, 2, 29));
        for text in [
            "0000-01-01",
            "24-03-01",
            "02024-03-01",
            "2024-3-1",
            "2024-03",
            "2024-02-30",
            "2023-02-29",
            "2024-13-01",
            "2024/03/01",
            "-2024-03-01",
            "2024-03-01 ",
            "2024-03-01T",
            "２０２４-03-01",
        ] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
    }

    /// Italian forms: the day first after `/`, `.` for the thousands and `,`
    /// for the decimals.
    fn italian() -> CsvOptions {
        CsvOptions::default()
            .decimal_separator(',')
            .date_order(DateOrder::DayMonthYear, '/')
            .thousands_separator('.')
    }

    // Spec §9.4 (#323): the local forms are off by default.
    #[test]
    fn local_forms_are_off_by_default() {
        for text in ["01/03/2024", "01/03/2024 13:45", "1.000", "1.000,5"] {
            assert_eq!(field_with(text, ','), Field::String(text.into()));
        }
    }

    // Spec §9.4 (#323): day and month of 1 or 2 digits, the year of 4, in
    // the order and with the separator declared; the ISO form is still read.
    #[test]
    fn a_local_date_follows_the_order_and_the_separator() {
        let first_of_march = Field::Date(Date::new(2024, 3, 1).unwrap());
        for (order, separator, text) in [
            (DateOrder::DayMonthYear, '/', "01/03/2024"),
            (DateOrder::DayMonthYear, '/', "1/3/2024"),
            (DateOrder::DayMonthYear, '.', "1.3.2024"),
            (DateOrder::DayMonthYear, '-', "01-03-2024"),
            (DateOrder::DayMonthYear, '-', "2024-03-01"),
            (DateOrder::MonthDayYear, '/', "3/1/2024"),
            (DateOrder::MonthDayYear, '/', "2024-03-01"),
            (DateOrder::YearMonthDay, '/', "2024/03/01"),
            (DateOrder::YearMonthDay, '-', "2024-3-1"),
        ] {
            let csv = CsvOptions::default().date_order(order, separator);
            assert_eq!(field_of(text, csv), first_of_march, "{text:?}");
        }
        for text in [
            "01/03/24",
            "1/3/24",
            "01-03-2024",
            "01.03.2024",
            "2024/03/01",
            "31/02/2024",
            "13/13/2024",
            "03/2024",
            "01/03",
            "001/3/2024",
            "/3/2024",
            "01/03/2024/",
            "01/03/02024",
            "01/03/0000",
            " 01/03/2024",
            "2024-3-1",
            "٠١/03/2024",
        ] {
            assert_eq!(field_of(text, italian()), Field::String(text.into()));
        }
    }

    // Spec §9.4 (#323): after a space `hh:mm` or `hh:mm:ss`, the hour also of
    // one digit, the fraction after `.`.
    #[test]
    fn a_local_date_can_have_a_time() {
        for (text, expected) in [
            ("01/03/2024 13:45", date_time(13, 45, 0, 0)),
            ("1/3/2024 1:45", date_time(1, 45, 0, 0)),
            ("01/03/2024 13:45:07", date_time(13, 45, 7, 0)),
            ("01/03/2024 1:45:00.5", date_time(1, 45, 0, 500_000)),
            ("2024-03-01T13:45:00", date_time(13, 45, 0, 0)),
        ] {
            assert_eq!(field_of(text, italian()), expected, "{text:?}");
        }
        for text in [
            "01/03/2024 13:45:00,5",
            "01/03/2024T13:45:00",
            "01/03/2024 24:00",
            "01/03/2024 13:60",
            "01/03/2024 13:4",
            "01/03/2024 013:45",
            "01/03/2024 13:45.5",
            "01/03/2024  13:45",
            "01/03/2024 13",
            "01/03/2024 ",
            "2024-03-01 13:45",
            "13:45",
        ] {
            assert_eq!(field_of(text, italian()), Field::String(text.into()));
        }
    }

    // Spec §9.4 (#323): groups of exactly three digits after a first one of
    // one to three without a leading zero, then optional decimals.
    #[test]
    fn thousands_are_groups_of_three_digits() {
        for (text, expected) in [
            ("1.000", 1000.0),
            ("-1.000,5", -1000.5),
            ("1.000.000", 1_000_000.0),
            ("123.456,75", 123_456.75),
            ("1234,5", 1234.5),
            ("1000", 1000.0),
            ("1,5e3", 1500.0),
            ("9.007.199.254.740.992", 9_007_199_254_740_992.0),
        ] {
            assert_eq!(field_of(text, italian()), Field::Number(expected));
        }
        for text in [
            "1.00",
            "1.0000",
            "1.000000",
            "1.000.00",
            "1234.567",
            "01.000",
            "0.000",
            ".000",
            "1.",
            "1.000.",
            "1..000",
            "1.000,",
            "1.000,5,5",
            "1.000,500.000",
            "1.000e3",
            "1.000,5E+3",
            "+1.000",
            "--1.000",
            "1 000",
            "1.٠٠٠",
            "9.007.199.254.740.993",
        ] {
            assert_eq!(field_of(text, italian()), Field::String(text.into()));
        }
        for separator in [',', '\'', ' ', '\u{a0}', '\u{202f}'] {
            let csv = CsvOptions::default().thousands_separator(separator);
            let text = format!("12{separator}345.5");
            assert_eq!(field_of(&text, csv), Field::Number(12345.5));
        }
    }

    fn date_time(hour: u8, minute: u8, second: u8, microsecond: u32) -> Field {
        let date = Date::new(2024, 3, 1).unwrap();
        Field::DateTime(DateTime::new(date, hour, minute, second, microsecond).unwrap())
    }

    // Spec §9.4 Q7: a date, `T` or a space, `hh:mm:ss` with the seconds,
    // then an optional fraction of 1 to 9 digits, truncated to the
    // microsecond.
    #[test]
    fn a_date_time_has_seconds_and_an_optional_fraction() {
        assert_eq!(field("2024-03-01 13:45:00"), date_time(13, 45, 0, 0));
        assert_eq!(field("2024-03-01T00:00:59"), date_time(0, 0, 59, 0));
        assert_eq!(
            field("2024-03-01 23:59:59.5"),
            date_time(23, 59, 59, 500_000)
        );
        assert_eq!(
            field("2024-03-01 13:45:00.123456789"),
            date_time(13, 45, 0, 123_456)
        );
        assert_eq!(field("2024-03-01 13:45:00.000001"), date_time(13, 45, 0, 1));
    }

    // Spec §9.4 (#343): the fraction of the seconds comes after `.`
    // whatever `decimalSeparator` is, in a DateTime and in a Duration; a
    // `,` leaves a String.
    #[test]
    fn the_fraction_of_the_seconds_ignores_the_decimal_separator() {
        assert_eq!(
            field_with("2024-03-01 13:45:00.5", ','),
            date_time(13, 45, 0, 500_000)
        );
        assert_eq!(field_with("-0:00:01.25", ','), duration(-1_250_000));
        for text in ["2024-03-01 13:45:00,5", "0:00:01,25"] {
            assert_eq!(field_with(text, ','), Field::String(text.into()));
        }
    }

    // Spec §9.4 Q7: hour 24, a time zone and `Z` leave a String, and so do
    // the other forms the writer does not give.
    #[test]
    fn other_date_times_stay_strings() {
        for text in [
            "2024-03-01 24:00:00",
            "2024-03-01T13:45:00Z",
            "2024-03-01T13:45:00+01:00",
            "2024-03-01 13:45:00.5Z",
            "2024-03-01t13:45:00",
            "2024-03-01  13:45:00",
            "2024-03-01\t13:45:00",
            "2024-03-01 13:45",
            "2024-03-01 13:45:00.",
            "2024-03-01 13:45:00.1234567890",
            "2024-03-01 13:45:00,5",
            "2024-03-01 1:45:00",
            "2024-03-01 13:60:00",
            "2024-03-01 13:45:60",
            "2024-03-01 13:45:00 ",
            "2024-02-30 13:45:00",
            "2024-03-01 13:45:00:00",
        ] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
    }

    fn duration(micros: i64) -> Field {
        Field::Duration(Duration::from_micros(micros))
    }

    // Spec §9.4: `h:mm:ss`, `-` optional, hours with at least one digit
    // (also `01`), minutes and seconds from 00 to 59, the fraction as for a
    // DateTime; up to the microseconds of an `i64`.
    #[test]
    fn a_duration_has_hours_minutes_and_seconds() {
        let hour = 3_600_000_000;
        assert_eq!(field("36:30:00"), duration(36 * hour + hour / 2));
        assert_eq!(field("-36:30:00"), duration(-36 * hour - hour / 2));
        assert_eq!(field("0:30:00"), duration(hour / 2));
        assert_eq!(field("01:00:00"), duration(hour));
        assert_eq!(field("0:00:59.5"), duration(59_500_000));
        assert_eq!(field("-0:00:00.000001"), duration(-1));
        assert_eq!(field("-0:00:00"), duration(0));
        assert_eq!(field("2562047788:00:54.775807"), duration(i64::MAX));
        assert_eq!(field("-2562047788:00:54.775808"), duration(i64::MIN));
    }

    // Spec §9.4: `12:30` stays String, and so does a Duration beyond the
    // microseconds of an `i64`.
    #[test]
    fn other_durations_stay_strings() {
        for text in [
            "12:30",
            "1:2:03",
            "1:02:3",
            "1:60:00",
            "1:00:60",
            ":00:00",
            "-:00:00",
            "+1:00:00",
            "--1:00:00",
            " 1:00:00",
            "1:00:00.",
            "1:00:00.1234567890",
            "1:00:00:00",
            "1h:00:00",
            "١:00:00",
            "2562047788:00:54.775808",
            "-2562047788:00:54.775809",
            "99999999999999999999:00:00",
            "99999999999999999999999999999999999:00:00",
            "999999999999999999999999999999999999999999:00:00",
        ] {
            assert_eq!(field(text), Field::String(text.into()), "{text:?}");
        }
    }
}
