//! Dates and intervals between PHP and the Core (§7.1): `\DateTimeInterface`
//! for a Timestamp, a Date and a `DateTime`, `DateInterval` for a Duration.

use std::cell::OnceCell;
use std::{mem, ptr};

use ext_php_rs::convert::{FromZval, IntoZval};
use ext_php_rs::flags::DataType;
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendCallable, ZendObject, Zval};
use ext_php_rs::zend::ClassEntry;

use crate::exception::{self, Refused};
use crate::values::instance_of;

/// A `\DateTimeInterface` of the user, kept as the same object: the getter
/// gives back what the constructor got (`===`).
pub struct Date(Zval);

impl Clone for Date {
    fn clone(&self) -> Self {
        Self(self.0.shallow_clone())
    }
}

impl FromZval<'_> for Date {
    const TYPE: DataType = DataType::object("DateTimeInterface");

    fn from_zval(zval: &Zval) -> Option<Self> {
        instance_of(zval, "DateTimeInterface").map(|_| Self(zval.shallow_clone()))
    }
}

impl IntoZval for Date {
    const TYPE: DataType = DataType::object("DateTimeInterface");
    const NULLABLE: bool = false;

    fn set_zval(self, zval: &mut Zval, _persistent: bool) -> ext_php_rs::error::Result<()> {
        *zval = self.0;
        Ok(())
    }
}

impl Date {
    /// `timestamp` as a `DateTimeImmutable` in the time zone `UTC`, rather
    /// than the `+00:00` that `@` gives.
    ///
    /// # Errors
    ///
    /// When PHP cannot create the date.
    pub fn utc(timestamp: cellstream::Timestamp) -> PhpResult<Self> {
        let zone = ZendCallable::try_from_name("timezone_open")?.try_call(vec![&"UTC"])?;
        let date = ZendCallable::try_from_name("date_create_immutable")?
            .try_call(vec![&format!("@{}", timestamp.unix_seconds())])?;
        Ok(Self(date.try_call_method("setTimezone", vec![&zone])?))
    }

    /// The instant of the date (7.14a, user decision).
    ///
    /// # Errors
    ///
    /// When `getTimestamp()` fails.
    pub fn timestamp(&self) -> PhpResult<cellstream::Timestamp> {
        let seconds = self.0.try_call_method("getTimestamp", vec![])?;
        let seconds = seconds.long().ok_or("getTimestamp() gave no int")?;
        Ok(cellstream::Timestamp::from_unix_seconds(seconds))
    }
}

/// `date_time` as a `DateTimeImmutable` in the time zone of
/// `date_default_timezone_get()`, with its wall time unchanged (§7.1).
///
/// # Errors
///
/// When PHP cannot create the date.
pub fn wall_time(date_time: cellstream::DateTime) -> PhpResult<Date> {
    let date = date_time.date();
    let text = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}",
        date.year(),
        date.month(),
        date.day(),
        date_time.hour(),
        date_time.minute(),
        date_time.second(),
        date_time.microsecond()
    );
    let created = ZendCallable::try_from_name("date_create_immutable")?.try_call(vec![&text])?;
    if created.object().is_none() {
        return Err(format!("PHP cannot create the date {text}").into());
    }
    Ok(Date(created))
}

/// The start of `php_date_obj` in `ext/date/php_date.h`, which ext-php-rs
/// does not bind: the `timelib_time` of the date, then its `zend_object`.
#[repr(C)]
struct DateObject {
    time: *const TimelibTime,
    std: ZendObject,
}

/// The first fields of `timelib_time` in `ext/date/lib/timelib.h`, whose
/// `timelib_sll` is `int64_t`: the wall time `format()` prints.
#[repr(C)]
struct TimelibTime {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    microsecond: i64,
}

/// `DateTime` and `DateTimeImmutable`, looked up once per thread: an
/// internal class lives as long as the process.
fn date_classes() -> Option<[&'static ClassEntry; 2]> {
    thread_local! {
        static CLASSES: OnceCell<Option<[&'static ClassEntry; 2]>> = const { OnceCell::new() };
    }
    CLASSES.with(|classes| {
        *classes.get_or_init(|| {
            Some([
                ClassEntry::try_find("DateTime")?,
                ClassEntry::try_find("DateTimeImmutable")?,
            ])
        })
    })
}

/// The wall time of a `DateTime` or `DateTimeImmutable` read from its
/// `timelib_time`, without calling `format()`, which costs a PHP call per
/// date (#523 8.11 R8, user decision); `None` for any other object, one not
/// initialized by its constructor, or a year outside 1..=9999.
fn wall_time_of(date: &ZendObject) -> Option<cellstream::DateTime> {
    let classes = date_classes()?;
    if !classes.iter().any(|&class| date.instance_of(class)) {
        return None;
    }
    let address = ptr::from_ref(date).expose_provenance() - mem::offset_of!(DateObject, std);
    // SAFETY: ext/date creates every DateTime and DateTimeImmutable, its
    // subclasses included, as a php_date_obj with its zend_object `std`
    // after the pointer `time`; `time` is NULL until the constructor runs,
    // and otherwise points to the timelib_time of the date, which lives as
    // long as the object `date` borrows.
    let time = unsafe {
        let object = ptr::with_exposed_provenance::<DateObject>(address);
        (*object).time.as_ref()?
    };
    let date = cellstream::Date::new(
        time.year.try_into().ok()?,
        time.month.try_into().ok()?,
        time.day.try_into().ok()?,
    )?;
    cellstream::DateTime::new(
        date,
        time.hour.try_into().ok()?,
        time.minute.try_into().ok()?,
        time.second.try_into().ok()?,
        time.microsecond.try_into().ok()?,
    )
}

/// The wall time of the `\DateTimeInterface` `date`, its time zone ignored
/// (§7.1): from its `timelib_time`, else from `format()`, which gives the
/// error of PHP for a date not initialized and the text of a year outside
/// 1..=9999.
///
/// # Errors
///
/// `InvalidValue` for a year outside 1..=9999, which a `DateTime` does not
/// hold.
pub fn date_time_of(date: &ZendObject) -> Result<cellstream::DateTime, Refused> {
    if let Some(date_time) = wall_time_of(date) {
        return Ok(date_time);
    }
    let text = date.try_call_method("format", vec![&"Y-m-d H:i:s.u"])?;
    let text = text.string().ok_or("format() gave no string")?;
    // A negative year starts with '-', so its first field is empty.
    let mut fields = text.split(['-', ' ', ':', '.']);
    let mut field = || fields.next()?.parse::<u32>().ok();
    let made = (|| {
        let date = cellstream::Date::new(
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
        )?;
        cellstream::DateTime::new(
            date,
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
            field()?.try_into().ok()?,
            field()?,
        )
    })();
    made.ok_or_else(|| {
        exception::invalid_value(format!("the date {text} is outside the years 1 to 9999"))
    })
}

/// The Duration of the `DateInterval` `interval`: a day is 24 hours, and the
/// days of `diff()` count its years and months (§7.1, 7.13b, user decision).
///
/// # Errors
///
/// `InvalidValue` for years or months without the days of `diff()`, which
/// have no fixed length, and for a span beyond the microseconds of an `i64`.
pub fn duration_of(interval: &ZendObject) -> Result<cellstream::Duration, Refused> {
    // The properties, not format(), whose %h and the like wrap at 32 bits.
    let field = |name: &str| interval.get_property::<i64>(name);
    // days is false for a DateInterval that diff() did not make.
    let days = match field("days").ok() {
        Some(days) => days,
        None if field("y")? == 0 && field("m")? == 0 => field("d")?,
        None => {
            return Err(exception::invalid_value(
                "a DateInterval with years or months and no days of diff() has no fixed length",
            ));
        }
    };
    let (hours, minutes, seconds) = (field("h")?, field("i")?, field("s")?);
    let invert = field("invert")? != 0;
    let fraction = (interval.get_property::<f64>("f")? * 1e6).round();
    let span = (|| {
        // Also false for NaN.
        #[expect(clippy::cast_possible_truncation, reason = "within an i64, checked")]
        let fraction = (fraction.abs() < 9.2e18).then_some(fraction as i64)?;
        let hours = days.checked_mul(24)?.checked_add(hours)?;
        let minutes = hours.checked_mul(60)?.checked_add(minutes)?;
        let seconds = minutes.checked_mul(60)?.checked_add(seconds)?;
        let micros = seconds.checked_mul(1_000_000)?.checked_add(fraction)?;
        if invert {
            micros.checked_neg()
        } else {
            Some(micros)
        }
    })();
    span.map(cellstream::Duration::from_micros).ok_or_else(|| {
        exception::invalid_value("a DateInterval is beyond the microseconds of an i64")
    })
}

/// `duration` as a `DateInterval` in hours, minutes, seconds and `f`, without
/// days, as `new DateInterval('PT36H30M')`, with `invert` when negative
/// (§7.1).
///
/// # Errors
///
/// When PHP cannot create the interval.
pub fn interval(duration: cellstream::Duration) -> PhpResult<Zval> {
    let micros = duration.as_micros();
    let span = std::time::Duration::from_micros(micros.unsigned_abs());
    let seconds = span.as_secs();
    let spec = format!(
        "PT{}H{}M{}S",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    let class = ClassEntry::try_find("DateInterval").ok_or("DateInterval is missing")?;
    let mut interval = ZendObject::new(class).into_zval(false)?;
    interval.try_call_method("__construct", vec![&spec])?;
    let object = interval
        .object_mut()
        .ok_or("the DateInterval is not an object")?;
    object.set_property("f", f64::from(span.subsec_micros()) / 1e6)?;
    object.set_property("invert", i64::from(micros < 0))?;
    Ok(interval)
}
