//! Type Inference: the Value of a csv field from its text, recognising only
//! the forms the csv writer produces (spec §9.4).

use crate::Value;

/// The Value of the non-empty `field`: a Number if the whole text has the
/// form of one, with `decimal_separator`, else a String (spec §9.4).
pub(super) fn infer(field: &str, decimal_separator: char) -> Value<'_> {
    let number = match number_form(field.as_bytes(), decimal_separator) {
        Some(NumberForm::Integer) => parse_integer(field),
        Some(NumberForm::Decimal) => parse(field, decimal_separator),
        None => None,
    };
    match number {
        Some(number) => Value::Number(number),
        None => Value::String(field),
    }
}

/// The form of a Number in the text of a field.
enum NumberForm {
    /// Digits, with an optional `-`.
    Integer,
    /// With decimals or an exponent.
    Decimal,
}

/// 2^53: every integer up to it in absolute value is an exact `f64`.
const MAX_EXACT_INTEGER: u64 = 1 << 53;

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
/// value too small for it, that would be 0 (spec §9.4 Q6, 5.7).
fn parse(text: &str, decimal_separator: char) -> Option<f64> {
    let parsed: f64 = if decimal_separator == '.' {
        text.parse()
    } else {
        text.replace(decimal_separator, ".").parse()
    }
    .ok()?;
    let mantissa = text.split(['e', 'E']).next().unwrap_or(text);
    let nonzero = mantissa.bytes().any(|byte| matches!(byte, b'1'..=b'9'));
    (parsed.is_finite() && (parsed != 0.0 || !nonzero)).then_some(parsed)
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
    use crate::{CsvOptions, ReadOptions, Value};

    /// The Value of a field: a Number, or the text of a String.
    #[derive(Debug, PartialEq)]
    enum Field {
        Number(f64),
        String(String),
    }

    /// The Value of the one field in `input`, read with Type Inference,
    /// `decimal_separator` and `;` as delimiter.
    fn field_with(input: &str, decimal_separator: char) -> Field {
        let csv = CsvOptions::default()
            .infer_types(true)
            .decimal_separator(decimal_separator)
            .delimiter(';');
        let mut reader = Reader::open(input.as_bytes(), ReadOptions::default().csv(csv)).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        match row.get(0).unwrap().value() {
            Value::Number(number) => Field::Number(number),
            Value::String(text) => Field::String(text.to_owned()),
            other => panic!("neither a Number nor a String: {other:?}"),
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
}
