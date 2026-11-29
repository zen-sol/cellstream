//! The ISO 8601 pieces that the readers share: the `YYYY-MM-DD` dates of a
//! `t="d"` Cell of xlsx ([ECMA-376-1] §18.17.4.1), of the W3CDTF dates of
//! `docProps/core.xml` ([ECMA-376-2] §8.3.4), of the Type Inference of csv
//! (spec §9.4) and of the `office:date-value` of ods (spec §9.3).

use crate::Date;

/// The date of `YYYY-MM-DD`; with `partial`, also `YYYY` and `YYYY-MM`,
/// the start of their period.
pub(super) fn date(text: &str, partial: bool) -> Option<Date> {
    let mut parts = text.split('-');
    let year = digits(parts.next()?, 4)?;
    let mut next = || match parts.next() {
        Some(part) => digits(part, 2),
        None if partial => Some(1),
        None => None,
    };
    let (month, day) = (next()?, next()?);
    if parts.next().is_some() {
        return None;
    }
    Date::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )
}

/// The number in exactly `len` ASCII digits.
pub(super) fn digits(text: &str, len: usize) -> Option<u32> {
    if text.len() == len && text.bytes().all(|digit| digit.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

/// `hh:mm`, `hh:mm:ss` or `hh:mm:ss.fff…` (at most microseconds kept); a
/// time zone is not allowed.
pub(super) fn time(text: &str) -> Option<(u8, u8, u8, u32)> {
    let (clock, fraction) = match text.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (text, None),
    };
    let mut parts = clock.split(':');
    let hour = u8::try_from(digits(parts.next()?, 2)?).ok()?;
    let minute = u8::try_from(digits(parts.next()?, 2)?).ok()?;
    let second = match parts.next() {
        Some(second) => u8::try_from(digits(second, 2)?).ok()?,
        None if fraction.is_none() => 0,
        None => return None,
    };
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let micros = match fraction {
        None => 0,
        Some(fraction) => micros(fraction)?,
    };
    Some((hour, minute, second, micros))
}

/// The microseconds of the fraction of a second after the `.`: at least one
/// ASCII digit, those beyond the microsecond truncated (spec §5.1 `t="d"`).
pub(super) fn micros(fraction: &str) -> Option<u32> {
    if fraction.is_empty() || !fraction.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let kept: String = fraction
        .chars()
        .chain(std::iter::repeat('0'))
        .take(6)
        .collect();
    kept.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_whole_or_partial() {
        let day = |y, m, d| Date::new(y, m, d);
        assert_eq!(date("2026-11-25", false), day(2026, 11, 25));
        assert_eq!(date("2026-11", false), None);
        assert_eq!(date("2026-11", true), day(2026, 11, 1));
        assert_eq!(date("2026", true), day(2026, 1, 1));
        assert_eq!(date("2026-11-25-1", true), None);
        assert_eq!(date("26-11-25", false), None);
        assert_eq!(date("2026-02-30", false), None);
    }

    #[test]
    fn digits_are_exactly_ascii() {
        assert_eq!(digits("07", 2), Some(7));
        assert_eq!(digits("7", 2), None);
        assert_eq!(digits("+7", 2), None);
        assert_eq!(digits("٠٧", 2), None);
    }
}
