//! The ISO 8601 pieces that the readers share: the `YYYY-MM-DD` dates of a
//! `t="d"` Cell of xlsx ([ECMA-376-1] §18.17.4.1), of the W3CDTF dates of
//! `docProps/core.xml` ([ECMA-376-2] §8.3.4), of the Type Inference of csv
//! (spec §9.4) and of the `office:date-value` and the dates of `meta.xml`
//! of ods (spec §9.3), and the durations of xlsx and ods.

use crate::serial::{SECONDS_PER_DAY, SECONDS_PER_HOUR, SECONDS_PER_MINUTE, days_from_unix_epoch};
use crate::{Date, Duration, Timestamp};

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

/// The Duration of an `office:time-value` or of a `t="d"` Cell, an ISO 8601
/// duration `[-]PnDTnHnMnS` (ODF 1.4 Part 3 §19.386, XML Schema `duration`;
/// spec §5.1, §9.3, Q8): years and months, which have no fixed length, and a
/// Duration past the `i64` of microseconds give `None`.
pub(super) fn duration(text: &str) -> Option<Duration> {
    const SECOND: i128 = 1_000_000;
    let whole = |digits: &str| -> Option<i128> {
        if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u64>().ok().map(i128::from)
    };
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let rest = rest.strip_prefix('P')?;
    let (days, clock) = match rest.split_once('T') {
        Some((days, clock)) => (days, Some(clock)),
        None => (rest, None),
    };
    let mut total = 0_i128;
    let mut parts = 0;
    if !days.is_empty() {
        total += whole(days.strip_suffix('D')?)? * i128::from(SECONDS_PER_DAY) * SECOND;
        parts += 1;
    }
    if let Some(mut clock) = clock {
        // Hours, minutes and seconds, each at most once and in this order.
        let units = [
            ('H', i128::from(SECONDS_PER_HOUR) * SECOND),
            ('M', i128::from(SECONDS_PER_MINUTE) * SECOND),
            ('S', SECOND),
        ];
        let mut units = units.iter();
        let mut in_clock = 0;
        while !clock.is_empty() {
            let at = clock.find(|c: char| !c.is_ascii_digit() && c != '.')?;
            let (number, unit) = (&clock[..at], clock[at..].chars().next()?);
            let &(_, scale) = units.find(|(name, _)| *name == unit)?;
            let amount = match number.split_once('.') {
                Some((integer, fraction)) if unit == 'S' => {
                    whole(integer)? * SECOND + i128::from(micros(fraction)?)
                }
                Some(_) => return None,
                None => whole(number)? * scale,
            };
            total += amount;
            in_clock += 1;
            clock = &clock[at + unit.len_utf8()..];
        }
        if in_clock == 0 {
            return None;
        }
        parts += in_clock;
    }
    if parts == 0 {
        return None;
    }
    let micros = i64::try_from(if negative { -total } else { total }).ok()?;
    Some(Duration::from_micros(micros))
}

/// The instant of a W3CDTF date (spec §5.6, §9.1, §9.3): `YYYY`,
/// `YYYY-MM`, `YYYY-MM-DD`, then `Thh:mm[:ss[.fraction]]` with `Z` or
/// `±hh:mm`, spaces around ignored. A partial date is the start of its
/// period; a time without a time zone is UTC; fractions of a second are
/// truncated.
pub(super) fn instant(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    let (date, time) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let date = self::date(date, true)?;
    let mut seconds = days_from_unix_epoch(date).checked_mul(SECONDS_PER_DAY)?;
    if let Some(time) = time {
        let (clock, offset) = match time.find(['Z', '+', '-']) {
            Some(at) => {
                let (clock, zone) = time.split_at(at);
                (clock, zone_offset(zone)?)
            }
            None => (time, 0),
        };
        let (hour, minute, second, _) = self::time(clock)?;
        let clock = i64::from(hour) * i64::from(SECONDS_PER_HOUR)
            + i64::from(minute) * i64::from(SECONDS_PER_MINUTE)
            + i64::from(second);
        seconds = seconds.checked_add(clock - offset)?;
    }
    Some(Timestamp::from_unix_seconds(seconds))
}

/// The seconds east of UTC of `Z` or `±hh:mm`.
fn zone_offset(zone: &str) -> Option<i64> {
    if zone == "Z" {
        return Some(0);
    }
    let (sign, rest) = zone.split_at_checked(1)?;
    let (hours, minutes) = rest.split_once(':')?;
    let (hours, minutes) = (digits(hours, 2)?, digits(minutes, 2)?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    let offset = i64::from(hours) * i64::from(SECONDS_PER_HOUR)
        + i64::from(minutes) * i64::from(SECONDS_PER_MINUTE);
    match sign {
        "+" => Some(offset),
        "-" => Some(-offset),
        _ => None,
    }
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

    // Spec §5.6, §9.1, §9.3: the time of a W3CDTF date is the one of
    // `time`, with a time zone; a fraction needs the seconds.
    #[test]
    fn instants_take_the_time_of_time() {
        let at = |seconds| Some(Timestamp::from_unix_seconds(seconds));
        assert_eq!(instant("1970-01-02"), at(86_400));
        assert_eq!(instant(" 1970-01-01T01:02Z "), at(3_720));
        assert_eq!(instant("1970-01-01T01:02:03.999+01:00"), at(123));
        assert_eq!(instant("1970-01-01T01:02:03"), at(3_723));
        for text in [
            "1970-01-01T01:02.5Z",
            "1970-01-01T01:02:03.Z",
            "1970-01-01T24:00Z",
            "1970-01-01T01Z",
            "1970-01-01T01:02+1:00",
        ] {
            assert_eq!(instant(text), None, "{text:?}");
        }
    }

    #[test]
    fn digits_are_exactly_ascii() {
        assert_eq!(digits("07", 2), Some(7));
        assert_eq!(digits("7", 2), None);
        assert_eq!(digits("+7", 2), None);
        assert_eq!(digits("٠٧", 2), None);
    }
}
