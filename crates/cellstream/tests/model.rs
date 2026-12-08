//! The shared model through the public API.

use cellstream::{
    BorderStyle, Borders, CellInput, CellRange, Color, Date, DateTime, Duration, ErrorValue, Style,
    Timestamp, Value,
};

#[test]
fn dates_follow_the_gregorian_calendar() {
    assert!(Date::new(2000, 2, 29).is_some());
    assert!(Date::new(1900, 2, 29).is_none());
    assert!(Date::new(2024, 4, 31).is_none());
    assert!(Date::new(2024, 13, 1).is_none());
    assert!(Date::new(2024, 1, 0).is_none());
}

#[test]
fn dates_go_from_year_1_to_9999() {
    assert!(Date::new(1, 1, 1).is_some());
    assert!(Date::new(9999, 12, 31).is_some());
    assert!(Date::new(0, 1, 1).is_none());
    assert!(Date::new(10_000, 1, 1).is_none());
}

#[test]
fn date_times_reject_out_of_range_fields() {
    let date = Date::new(2024, 3, 1).unwrap();
    assert!(DateTime::new(date, 23, 59, 59, 999_999).is_some());
    assert!(DateTime::new(date, 0, 60, 0, 0).is_none());
    assert!(DateTime::new(date, 0, 0, 60, 0).is_none());
    assert!(DateTime::new(date, 0, 0, 0, 1_000_000).is_none());
}

#[test]
fn date_times_order_chronologically() {
    let early = DateTime::new(Date::new(2024, 3, 1).unwrap(), 23, 0, 0, 0).unwrap();
    let late = DateTime::new(Date::new(2024, 3, 2).unwrap(), 1, 0, 0, 0).unwrap();
    assert!(early < late);
}

#[test]
fn durations_are_signed_microseconds() {
    let minus_half_hour = Duration::from_micros(-30 * 60 * 1_000_000);
    assert_eq!(minus_half_hour.as_micros(), -1_800_000_000);
    assert_eq!(Duration::from_micros(i64::MIN).as_micros(), i64::MIN);
}

#[test]
fn unknown_error_codes_stay_as_written() {
    assert_eq!(
        ErrorValue::from_code("#n/a"),
        ErrorValue::Other("#n/a".into())
    );
    assert_eq!(ErrorValue::Other("#FOO!".into()).code(), "#FOO!");
}

#[test]
fn values_convert_from_their_content() {
    let date = Date::new(2024, 3, 1).unwrap();
    assert_eq!(Value::from(true), Value::Bool(true));
    assert_eq!(Value::from(date), Value::Date(date));
    assert_eq!(
        Value::from(Duration::from_micros(1)),
        Value::Duration(Duration::from_micros(1))
    );
}

#[test]
fn cell_input_from_a_value() {
    let input = CellInput::from(Value::String("=not a formula"));
    assert_eq!(input.value, Value::String("=not a formula"));
    assert_eq!(input.formula, None);
}

#[test]
fn single_cell_ranges_are_valid() {
    let range = CellRange::new(3, 2, 3, 2).unwrap();
    assert_eq!(range.first_row(), range.last_row());
    assert!(CellRange::new(0, 2, 0, 1).is_none());
}

#[test]
fn borders_all_sets_every_side() {
    let red = Color::rgb(0xFF, 0, 0);
    let borders = Borders::all(BorderStyle::Hair, Some(red));
    for side in [borders.top, borders.right, borders.bottom, borders.left] {
        let side = side.unwrap();
        assert_eq!(side.style, BorderStyle::Hair);
        assert_eq!(side.color, Some(red));
    }
}

#[test]
fn default_style_has_no_attribute() {
    let style = Style::default();
    assert_eq!(style.font.bold, None);
    assert_eq!(style.borders, Borders::default());
    assert_eq!(style.number_format, None);
}

#[test]
fn timestamps_order_in_time() {
    assert!(Timestamp::from_unix_seconds(0) < Timestamp::from_unix_seconds(1));
}

/// Compiles only if `T` is not `Sync`: for a `Sync` type both impls apply
/// and the call is ambiguous.
trait AmbiguousIfSync<A> {
    fn check() {}
}
impl<T: ?Sized> AmbiguousIfSync<()> for T {}
impl<T: ?Sized + Sync> AmbiguousIfSync<u8> for T {}

fn assert_send<T: Send>() {}

macro_rules! send_not_sync {
    ($($t:ty),*) => {$(
        assert_send::<$t>();
        <$t as AmbiguousIfSync<_>>::check();
    )*};
}

// The source and the sink are Sync: not being Sync comes from the type.
#[test]
fn readers_and_writers_are_send_but_not_sync() {
    use cellstream::{Reader, Writer, csv, ods, xls, xlsx};
    type Source = std::io::Cursor<Vec<u8>>;
    type Sink = Vec<u8>;
    send_not_sync!(
        Reader<Source>,
        csv::Reader<Source>,
        xlsx::Reader<Source>,
        xls::Reader<Source>,
        ods::Reader<Source>,
        Writer<Sink>,
        csv::Writer<Sink>,
        xlsx::Writer<Sink>,
        xls::Writer<Sink>,
        ods::Writer<Sink>
    );
}
