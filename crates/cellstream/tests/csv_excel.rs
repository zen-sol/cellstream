//! The csv reader against Excel (spec §9.4): the fixtures `csv-probes`,
//! that Excel opened, and the csv files that Excel saved from `values`
//! (`tests/files/excel/README.md`).
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::fs::File;

#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures here")]
mod files;

use cellstream::csv::Reader;
use cellstream::{
    Cell, CsvOptions, Date, DateTime, Duration, ErrorKind, ErrorValue, ReadOptions, Row, Value,
};
use files::fixture;
use serde_json::Value as Json;

/// A Value as both sides can give it: a Number to 15 significant digits,
/// as COM gives `Value2`, the Date as days and the `DateTime` and the
/// Duration as milliseconds from the epoch 1899-12-30 of Excel.
#[derive(Debug, PartialEq, Clone)]
enum Seen {
    String(String),
    Number(String),
    Bool(bool),
    Error(ErrorValue),
    Date(i64),
    DateTime(i64),
    Duration(i64),
    /// A Formula that Excel made of the field; never ours.
    Formula(String),
}

const DAY_MS: f64 = 86_400_000.0;

fn digits(number: f64) -> String {
    format!("{number:.14e}")
}

/// The days from 1899-12-30, the day 0 of the serial dates of Excel after
/// the 1900 leap year bug (spec §5.1), counted with the proleptic calendar.
fn days(date: Date) -> i64 {
    let (year, month, day) = (
        i64::from(date.year()),
        i64::from(date.month()),
        i64::from(date.day()),
    );
    let civil = |year: i64, month: i64, day: i64| {
        let year = if month <= 2 { year - 1 } else { year };
        let era = year.div_euclid(400);
        let year_of_era = year - era * 400;
        let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era
    };
    civil(year, month, day) - civil(1899, 12, 30)
}

/// Our Value as Seen; an Empty field has no Cell in Excel.
fn ours(value: Value<'_>) -> Option<Seen> {
    Some(match value {
        Value::Empty => return None,
        Value::String(text) => Seen::String(text.to_owned()),
        Value::Number(number) => Seen::Number(digits(number)),
        Value::Bool(bool) => Seen::Bool(bool),
        Value::Error(error) => Seen::Error(error),
        Value::Date(date) => Seen::Date(days(date)),
        Value::DateTime(date_time) => {
            let time = (i64::from(date_time.hour()) * 3600
                + i64::from(date_time.minute()) * 60
                + i64::from(date_time.second()))
                * 1000
                + i64::from(date_time.microsecond() + 500) / 1000;
            Seen::DateTime(days(date_time.date()) * 86_400_000 + time)
        }
        Value::Duration(duration) => Seen::Duration((duration.as_micros() + 500).div_euclid(1000)),
        other => panic!("{other:?} from a csv"),
    })
}

/// A Cell of the log: `type` and `Value2` of COM, with the Number Format
/// that Excel gave to the field telling a Date, a `DateTime` or a Duration
/// from a Number.
fn excel(cell: &Json) -> Seen {
    let text = |key: &str| {
        cell[key]
            .as_str()
            .unwrap_or_else(|| panic!("{key} in {cell}"))
    };
    if let Some(formula) = cell["formula"].as_str() {
        return Seen::Formula(formula.to_owned());
    }
    let value2 = text("value2");
    match text("type") {
        "String" => Seen::String(value2.to_owned()),
        "Boolean" => Seen::Bool(value2 == "True"),
        "Int32" => {
            // The HRESULT 0x800A07D0 plus the code of the error (CVErr).
            let code: i64 = value2.parse().unwrap();
            let error = match code + (1 << 32) - 0x800A_07D0 {
                0 => "#NULL!",
                7 => "#DIV/0!",
                15 => "#VALUE!",
                23 => "#REF!",
                29 => "#NAME?",
                36 => "#NUM!",
                42 => "#N/A",
                43 => "#GETTING_DATA",
                45 => "#SPILL!",
                50 => "#CALC!",
                other => panic!("error code {other} in {cell}"),
            };
            Seen::Error(ErrorValue::from_code(error))
        }
        "Double" => {
            let serial: f64 = value2.parse().unwrap();
            #[expect(clippy::cast_possible_truncation, reason = "serials of years 1-9999")]
            let ms = (serial * DAY_MS).round() as i64;
            match text("numberFormat") {
                "m/d/yyyy" => Seen::Date(ms / 86_400_000),
                "m/d/yyyy h:mm" => Seen::DateTime(ms),
                "mm:ss.0" if serial >= 1.0 => Seen::DateTime(ms),
                "mm:ss.0" | "h:mm" | "h:mm:ss" | "[h]:mm:ss" => Seen::Duration(ms),
                _ => Seen::Number(digits(serial)),
            }
        }
        other => panic!("type {other} in {cell}"),
    }
}

/// `A1` for the record `row` and the field `column`, both from 0.
fn address(row: u32, column: u16) -> String {
    let mut letters = Vec::new();
    let mut column = u32::from(column) + 1;
    while column > 0 {
        column -= 1;
        letters.push(char::from(b'A' + u8::try_from(column % 26).unwrap()));
        column /= 26;
    }
    letters.iter().rev().collect::<String>() + &(row + 1).to_string()
}

/// The Cells that our reader gives for the probe, with Type Inference and
/// the options matching how Excel opened it, and the error that stopped it.
fn read(probe: &str, open: &str) -> (BTreeMap<String, Seen>, Option<ErrorKind>) {
    let mut csv = CsvOptions::default().infer_types(true);
    if open == "it" {
        // Excel in Italian splits on the list separator `;` without a line
        // `sep=`, while a null delimiter splits on `,`.
        csv = csv.decimal_separator(',');
        if !probe.starts_with("sep-") {
            csv = csv.delimiter(';');
        }
    }
    let path = fixture(&format!("csv-probes/{probe}.csv"));
    let mut reader = Reader::open(File::open(path).unwrap(), ReadOptions::default().csv(csv))
        .unwrap_or_else(|error| panic!("{probe}: {error}"));
    reader.select_sheet(0).unwrap();
    let mut cells = BTreeMap::new();
    loop {
        match reader.next_row() {
            Ok(Some(row)) => {
                for (column, cell) in row.cells() {
                    if let Some(seen) = ours(cell.value()) {
                        cells.insert(address(row.index(), column), seen);
                    }
                }
            }
            Ok(None) => return (cells, None),
            Err(error) => return (cells, Some(error.kind())),
        }
    }
}

/// Where spec §9.4 departs from what Excel did with the probe: our Cell,
/// or `None` for a Cell of Excel that we do not give.
fn differences() -> Vec<(&'static str, &'static str, Option<Value<'static>>)> {
    let date = Date::new(2024, 3, 1).unwrap();
    let hours = |hours: i64| Value::Duration(Duration::from_micros(hours * 3_600_000_000));
    vec![
        // A quote never closed is Corrupt: nothing of its record is read.
        ("unclosed-quote", "A1", None),
        ("unclosed-quote", "B1", None),
        ("unclosed-at-eof", "A2", None),
        ("unclosed-at-eof", "B2", None),
        // `sep="` and a quoted `"sep=;"` are lines of data.
        ("sep-quote", "A1", Some(Value::String("sep=\""))),
        ("sep-quote", "B1", None),
        ("sep-quote", "A2", Some(Value::String("a\"b"))),
        ("sep-quoted", "A1", Some(Value::String("sep=;"))),
        ("sep-quoted", "B1", None),
        ("sep-quoted", "A2", Some(Value::String("a;b"))),
        // Type Inference knows only the forms of the writer. Not a Number:
        // leading zeros, `.5`, `1.`, `+`, thousands, `%`, currency, spaces
        // around, an integer beyond 2^53.
        ("types", "A2", Some(Value::String("01"))),
        ("types", "A3", Some(Value::String("00"))),
        ("types", "A8", Some(Value::String(".5"))),
        ("types", "A9", Some(Value::String("1."))),
        ("types", "A10", Some(Value::String("-.5"))),
        ("types", "A17", Some(Value::String("+1"))),
        ("types", "A18", Some(Value::String("1,000"))),
        ("types", "A21", Some(Value::String("9007199254740993"))),
        ("types", "A23", Some(Value::String("5%"))),
        ("types", "A24", Some(Value::String("$5"))),
        ("types", "A25", Some(Value::String(" 1"))),
        ("types", "A26", Some(Value::String("1 "))),
        ("types", "A28", Some(Value::String("01"))),
        ("types-it", "A6", Some(Value::String("1.000"))),
        ("types-it", "A7", Some(Value::String("1.000,5"))),
        ("types-it", "A9", Some(Value::String("01"))),
        // `-0` keeps its sign, that Excel drops.
        ("types", "A4", Some(Value::Number(-0.0))),
        ("types-it", "A8", Some(Value::Number(-0.0))),
        // Bool and Error Value only in English, in any case.
        ("types-it", "A10", Some(Value::String("VERO"))),
        ("types-it", "A11", Some(Value::String("FALSO"))),
        ("types-it", "A12", Some(Value::Bool(true))),
        ("types-it", "A13", Some(Value::String("#N/D"))),
        ("types-it", "A14", Some(Value::Error(ErrorValue::Na))),
        ("types-it", "A15", Some(Value::String("#VALORE!"))),
        // Dates of any year from 0001, the `T`, a Duration below zero.
        (
            "types",
            "A48",
            Some(Value::Date(Date::new(99, 1, 1).unwrap())),
        ),
        (
            "types",
            "A49",
            Some(Value::Date(Date::new(1899, 12, 31).unwrap())),
        ),
        (
            "types",
            "A52",
            Some(Value::DateTime(DateTime::new(date, 13, 45, 0, 0).unwrap())),
        ),
        ("types", "A61", Some(hours(-1))),
        (
            "types",
            "A62",
            Some(Value::Duration(Duration::from_micros(-131_400_000_000))),
        ),
        ("types-it", "A24", Some(hours(-1))),
        // Not a Date, a DateTime or a Duration: other orders of the date,
        // no seconds, the hour 24, a minute 60.
        ("types", "A53", Some(Value::String("2024-03-01 13:45"))),
        ("types", "A56", Some(Value::String("2024-03-01 24:00:00"))),
        ("types", "A58", Some(Value::String("12:30"))),
        ("types", "A65", Some(Value::String("1:60:00"))),
        ("types-it", "A17", Some(Value::String("01/03/2024"))),
        ("types-it", "A18", Some(Value::String("1/3/2024"))),
        ("types-it", "A20", Some(Value::String("01/03/2024 13:45"))),
        ("types-it", "A21", Some(Value::String("13:45"))),
        // A field is never a Formula.
        ("types", "A67", Some(Value::String("=1+1"))),
        ("types", "A69", Some(Value::String("+x"))),
        ("types", "A70", Some(Value::String("-x"))),
    ]
}

/// The probes that our reader stops with an error, spec §9.4.
const ERRORS: &[(&str, ErrorKind)] = &[
    ("unclosed-quote", ErrorKind::Corrupt),
    ("unclosed-at-eof", ErrorKind::Corrupt),
];

/// The records of a `values` csv read with the Italian separators.
fn values_rows(name: &str, csv: CsvOptions) -> Vec<Row> {
    let csv = csv.delimiter(';').decimal_separator(',').infer_types(true);
    let file = File::open(fixture(name)).unwrap();
    let mut reader = Reader::open(file, ReadOptions::default().csv(csv)).unwrap();
    reader.select_sheet(0).unwrap();
    reader.rows().map(Result::unwrap).collect()
}

/// The second field of every record, by record.
fn second_column(rows: &[Row]) -> Vec<(u32, Option<Value<'_>>)> {
    rows.iter()
        .map(|row| (row.index(), row.get(1).map(Cell::value)))
        .collect()
}

/// The values of the workbook `values` as Excel saves them in csv with the
/// Italian settings: the text shown, with `,` as decimal separator.
fn values_saved_by_excel<'a>(non_ascii: &'a str, x: &'a str) -> Vec<(u32, Option<Value<'a>>)> {
    let date = Date::new(2025, 1, 21).unwrap();
    let hours = |hours: i64| Value::Duration(Duration::from_micros(hours * 3_600_000_000));
    let text = |text: &'a str| Some(Value::String(text));
    let values = [
        text("hello"),
        text(non_ascii),
        text("line1\nline2"),
        // Spaces around are not quoted by Excel, and not trimmed.
        text("  padded  "),
        text(x),
        // The apostrophe is lost, and no Type Inference makes 00123 a Number.
        text("00123"),
        text("1.5"),
        Some(Value::Number(42.0)),
        Some(Value::Number(-7.25)),
        Some(Value::Number(0.1)),
        Some(Value::Number(1e308)),
        // General shows 5 significant digits: the subnormal and 2^53+1
        // are lost in the file.
        Some(Value::Number(2.2251e-308)),
        Some(Value::Number(9.0072e15)),
        // Bool and Error Value are written in Italian: only those that
        // read the same in English are recognized.
        text("VERO"),
        text("FALSO"),
        Some(Value::Error(ErrorValue::Null)),
        Some(Value::Error(ErrorValue::Div0)),
        text("#VALORE!"),
        text("#RIF!"),
        text("#NOME?"),
        Some(Value::Error(ErrorValue::Num)),
        text("#N/D"),
        Some(Value::Date(date)),
        // The built-in date format 14 shows the Italian short date.
        text("21/01/2025"),
        Some(Value::DateTime(DateTime::new(date, 12, 0, 0, 0).unwrap())),
        // A time of day is read as a Duration.
        Some(hours(18)),
        Some(hours(36)),
        None,
        text("bold and red"),
    ];
    (0..).zip(values).collect()
}

// Spec §9.4: the csv files that Excel saves, "CSV UTF-8" with the BOM and
// "CSV" in windows-1252, read with the Italian separators and Type
// Inference, give what Excel showed.
#[test]
fn the_csv_saved_by_excel_reads_as_it_shows() {
    let x = "x".repeat(32_767);
    let rows = values_rows("values-utf8.csv", CsvOptions::default());
    assert_eq!(
        second_column(&rows),
        values_saved_by_excel("àèéìòù € ß 日本語 😀", &x)
    );
    // The characters that windows-1252 lacks are written as `?`.
    let rows = values_rows(
        "values-local.csv",
        CsvOptions::default().encoding("windows-1252"),
    );
    assert_eq!(
        second_column(&rows),
        values_saved_by_excel("àèéìòù € ß ??? ??", &x)
    );
}

// Spec §9.4: every csv that Excel opened gives the Cells of Excel, but for
// the declared differences.
#[test]
fn the_csv_probes_read_as_excel_opened_them() {
    let log = std::fs::read_to_string(fixture("generation-log-csv-probes.json")).unwrap();
    let log: Json = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let probes = log["csvProbes"].as_array().unwrap();
    assert_eq!(probes.len(), 39);
    let differences = differences();
    let mut failures = Vec::new();
    for probe in probes {
        let name = probe["probe"].as_str().unwrap();
        let mut expected: BTreeMap<String, Seen> = probe["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|cell| (cell["cell"].as_str().unwrap().to_owned(), excel(cell)))
            .collect();
        for (_, cell, value) in differences.iter().filter(|entry| entry.0 == name) {
            let ours = value.clone().and_then(ours);
            assert_ne!(
                expected.get(*cell),
                ours.as_ref(),
                "{name} {cell}: not a difference"
            );
            match ours {
                Some(seen) => expected.insert((*cell).to_owned(), seen),
                None => expected.remove(*cell),
            };
        }
        let error = ERRORS
            .iter()
            .find(|entry| entry.0 == name)
            .map(|entry| entry.1);
        let actual = read(name, probe["open"].as_str().unwrap());
        if actual != (expected.clone(), error) {
            failures.push(format!(
                "{name}:\n  ours     {actual:?}\n  expected {:?}",
                (expected, error)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
