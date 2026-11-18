//! Date and time types of the model, without time zone.

/// A calendar date without time zone, in the proleptic Gregorian calendar,
/// from year 1 to year 9999.
///
/// # Examples
///
/// ```
/// use cellstream::Date;
///
/// let date = Date::new(2024, 2, 29).unwrap();
/// assert_eq!((date.year(), date.month(), date.day()), (2024, 2, 29));
/// assert!(Date::new(2023, 2, 29).is_none());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// The date, or `None` if it does not exist or the year is outside
    /// 1..=9999.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        let valid = (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month);
        valid.then_some(Self { year, month, day })
    }

    /// The year, from 1 to 9999.
    pub fn year(self) -> u16 {
        self.year
    }

    /// The month, from 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1 to 31.
    pub fn day(self) -> u8 {
        self.day
    }
}

fn is_leap_year(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A date with a time of day, without time zone, to the microsecond.
///
/// # Examples
///
/// ```
/// use cellstream::{Date, DateTime};
///
/// let date = Date::new(2024, 3, 1).unwrap();
/// let moment = DateTime::new(date, 13, 45, 0, 250_000).unwrap();
/// assert_eq!(moment.date(), date);
/// assert_eq!(moment.microsecond(), 250_000);
/// assert!(DateTime::new(date, 24, 0, 0, 0).is_none());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime {
    date: Date,
    hour: u8,
    minute: u8,
    second: u8,
    microsecond: u32,
}

impl DateTime {
    /// The date and time, or `None` if a field is out of range. There is no
    /// leap second: `second` goes from 0 to 59.
    pub fn new(date: Date, hour: u8, minute: u8, second: u8, microsecond: u32) -> Option<Self> {
        let valid = hour < 24 && minute < 60 && second < 60 && microsecond < 1_000_000;
        valid.then_some(Self {
            date,
            hour,
            minute,
            second,
            microsecond,
        })
    }

    /// The date.
    pub fn date(self) -> Date {
        self.date
    }

    /// The hour, from 0 to 23.
    pub fn hour(self) -> u8 {
        self.hour
    }

    /// The minute, from 0 to 59.
    pub fn minute(self) -> u8 {
        self.minute
    }

    /// The second, from 0 to 59.
    pub fn second(self) -> u8 {
        self.second
    }

    /// The microsecond, from 0 to 999 999.
    pub fn microsecond(self) -> u32 {
        self.microsecond
    }
}

/// A signed span of time in microseconds, also beyond 24 hours. A time of
/// day without a date is a Duration too.
///
/// # Examples
///
/// ```
/// use cellstream::Duration;
///
/// // 36:30, the way a spreadsheet shows a span longer than a day.
/// let span = Duration::from_micros((36 * 60 + 30) * 60 * 1_000_000);
/// assert_eq!(span.as_micros(), 131_400_000_000);
/// assert!(Duration::from_micros(-1) < Duration::from_micros(0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration {
    micros: i64,
}

impl Duration {
    /// The Duration of `micros` microseconds, negative for a span backwards.
    pub fn from_micros(micros: i64) -> Self {
        Self { micros }
    }

    /// The length in microseconds.
    pub fn as_micros(self) -> i64 {
        self.micros
    }
}
