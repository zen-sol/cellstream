//! A Number as text in the files that store it as text (spec §9.1, `<v>` of
//! xlsx): the shortest form that reads back identical, in Excel's notation.

/// The text of a finite Number: the shortest digits that read back as the
/// same `f64`, in fixed notation, or as `1E+308` / `2.5E-7` when the decimal
/// exponent is 21 or more, or below −6. Negative zero is `0`.
///
/// The caller rejects NaN and ±∞ first (spec §5.1); for them the result is
/// Rust's own text and means nothing to a File Format.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the xlsx writer uses it from sub-part 2.3")
)]
pub(crate) fn number_text(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return if value == 0.0 {
            "0".to_owned()
        } else {
            value.to_string()
        };
    }
    // `LowerExp` gives the shortest digits that read back identical, such as
    // `2.2250738585072014e-308` or `1e308`.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if value < 0.0 { "-" } else { "" };
    if !(-6..21).contains(&exponent) {
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{mantissa}E{exponent_sign}{}",
            exponent.unsigned_abs()
        );
    }
    let mut text = String::from(sign);
    if exponent < 0 {
        text.push_str("0.");
        text.extend(std::iter::repeat_n(
            '0',
            exponent.unsigned_abs() as usize - 1,
        ));
        text.push_str(&digits);
    } else {
        let integer = exponent.unsigned_abs() as usize + 1;
        if digits.len() <= integer {
            text.push_str(&digits);
            text.extend(std::iter::repeat_n('0', integer - digits.len()));
        } else {
            text.push_str(&digits[..integer]);
            text.push('.');
            text.push_str(&digits[integer..]);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec §9.1: fixed notation with an exponent from −6 to 20.
    #[test]
    fn fixed_notation() {
        for (value, text) in [
            (0.0, "0"),
            (-0.0, "0"),
            (42.0, "42"),
            (-7.25, "-7.25"),
            (0.1, "0.1"),
            (123.456, "123.456"),
            (9_007_199_254_740_992.0, "9007199254740992"),
            (1e20, "100000000000000000000"),
            (1e-6, "0.000001"),
            (-0.000_012_5, "-0.0000125"),
        ] {
            assert_eq!(number_text(value), text, "{value:e}");
        }
    }

    // Spec §9.1: Excel's exponent notation, as in the fixture values.xlsx.
    #[test]
    fn exponent_notation() {
        for (value, text) in [
            (1e308, "1E+308"),
            (2.225_073_858_507_201_4e-308, "2.2250738585072014E-308"),
            (1e21, "1E+21"),
            (-1.5e22, "-1.5E+22"),
            (1e-7, "1E-7"),
            (5e-324, "5E-324"),
        ] {
            assert_eq!(number_text(value), text, "{value:e}");
        }
    }

    #[test]
    fn reads_back_identical() {
        let mut bits: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..10_000 {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            let value = f64::from_bits(bits);
            if !value.is_finite() {
                continue;
            }
            let text = number_text(value);
            let back: f64 = text.parse().unwrap();
            assert_eq!(back, if value == 0.0 { 0.0 } else { value }, "{text}");
        }
    }
}
