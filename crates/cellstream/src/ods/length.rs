//! The lengths of ODF that the readers of ods share (ODF 1.4 Part 3
//! §18.3.19): the widths of the columns and the font sizes and the border
//! widths of the styles.

/// A length of ODF: a number with one of its units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Length {
    value: f64,
    /// How many of the unit make an inch.
    per_inch: f64,
}

impl Length {
    /// The length of `text`, spaces around ignored: the pattern of the
    /// schema `length`, `-?([0-9]+(\.[0-9]*)?|\.[0-9]+)` with `cm`, `mm`,
    /// `in`, `pt`, `pc` or `px` attached (user decision, 6.25 R4). Any
    /// other text, or a number too long for an `f64`, is `None`.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (number, unit) = split_number(text)?;
        let (negative, number) = match number.strip_prefix('-') {
            Some(unsigned) => (true, unsigned),
            None => (false, number),
        };
        let per_inch = match unit {
            "cm" => 2.54,
            "mm" => 25.4,
            "in" => 1.0,
            "pt" => 72.0,
            "pc" => 6.0,
            "px" => 96.0,
            _ => return None,
        };
        let value: f64 = number
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())?;
        Some(Self {
            value: if negative { -value } else { value },
            per_inch,
        })
    }

    /// The length in points, if it is a finite number of them.
    pub(crate) fn points(self) -> Option<f64> {
        Some(self.value * (72.0 / self.per_inch)).filter(|points| points.is_finite())
    }

    /// The length in pixels at 96 DPI, not rounded; a negative length,
    /// `-0` too, gives a negative number.
    pub(crate) fn pixels(self) -> f64 {
        self.value * (96.0 / self.per_inch)
    }
}

/// The number of `text`, spaces around ignored, if it is a `percent` of the
/// schema, `-?([0-9]+(\.[0-9]*)?|\.[0-9]+)%` (user decision, 8.17i).
pub(crate) fn percent(text: &str) -> Option<f64> {
    let (number, unit) = split_number(text)?;
    if unit == "%" {
        number.parse().ok()
    } else {
        None
    }
}

/// Whether `text` is a [`percent`].
pub(crate) fn is_percent(text: &str) -> bool {
    percent(text).is_some()
}

/// `text` without the spaces around split after the number of the schema
/// `-?([0-9]+(\.[0-9]*)?|\.[0-9]+)`, sign included, and what follows it.
fn split_number(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let rest = unsigned.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let number = &unsigned[..unsigned.len() - rest.len()];
    if number.matches('.').count() > 1 || !number.bytes().any(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((&text[..text.len() - rest.len()], rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ODF 1.4 schema `length`; user decision (6.25 R4): one grammar for
    // every length.
    #[test]
    fn lengths_follow_the_pattern_of_the_schema() {
        let points = |text| Length::parse(text).and_then(Length::points);
        assert_eq!(points("12pt"), Some(12.0));
        assert_eq!(points(" 1pc "), Some(12.0));
        assert_eq!(points("1in"), Some(72.0));
        assert_eq!(points("2.54cm"), Some(72.0));
        assert_eq!(points("25.4mm"), Some(72.0));
        assert_eq!(points("4px"), Some(3.0));
        assert_eq!(points("-.5pt"), Some(-0.5));
        assert_eq!(points("5.pt"), Some(5.0));
        for text in [
            "", "pt", ".pt", "-pt", "1", "+1pt", "1 pt", "1.2.3pt", "1e2pt", "1em", "1%", "1PT",
            "--1pt", "- 1pt",
        ] {
            assert_eq!(Length::parse(text), None, "{text:?}");
        }
    }

    // ODF 1.4 Part 3 §18.3.19: a length beyond the points of an `f64` has
    // none; in pixels it is infinite, for the caller to cap.
    #[test]
    fn lengths_too_long_have_no_points() {
        let length = Length::parse(&format!("{}in", "9".repeat(308))).unwrap();
        assert_eq!(length.points(), None);
        assert_eq!(length.pixels(), f64::INFINITY);
        assert_eq!(Length::parse(&format!("{}pt", "9".repeat(400))), None);
    }

    #[test]
    fn pixels_are_at_96_dpi() {
        let pixels = |text| Length::parse(text).map(Length::pixels);
        assert_eq!(pixels("2.54cm"), Some(96.0));
        assert_eq!(pixels("72pt"), Some(96.0));
        assert_eq!(pixels("1px"), Some(1.0));
        assert!(pixels("-0cm").is_some_and(f64::is_sign_negative));
    }
}
