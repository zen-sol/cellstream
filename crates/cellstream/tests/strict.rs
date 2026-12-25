//! xlsx Strict in reading (spec §9.1, #827 11.6a): the same Workbook saved
//! by Excel as Strict and as Transitional.

use cellstream::{Date, DateTime, ReadOptions, Value};

#[path = "common/dump.rs"]
mod dump;
#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures here")]
mod files;

fn facts(name: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let read = dump::dump(&files::fixture(name), ReadOptions::default(), |line| {
        lines.push(line);
    });
    assert_eq!(read.map_err(|error| error.to_string()), Ok(()), "{name}");
    lines
}

// The Document Properties, the kinds of the Sheets, the widths, the merged
// ranges, and each Cell with its Value, Formula and Style.
#[test]
fn a_strict_workbook_reads_as_its_transitional_copy() {
    let mut transitional = facts("strict-transitional.xlsx");
    let mut strict = facts("strict.xlsx");
    // Excel saved the two a moment apart.
    for lines in [&mut transitional, &mut strict] {
        lines.retain(|line| !line.starts_with("property modified"));
    }
    assert_eq!(strict, transitional);
    // Not two empty reads.
    for expected in [
        "property company Some(\"Azienda\")",
        "property custom \"Integer\" Number(42.0)",
        "cell 0 7 0 Error(Spill)",
        "sheet 1 chart Visible Chartsheet",
    ] {
        assert!(
            strict.iter().any(|line| line.starts_with(expected)),
            "{expected}: {strict:#?}"
        );
    }
}

// Spec §5.1: Excel writes the dates of Strict as text, and the Number Format
// gives their type, as for a serial. Only the dates before 1900-03-01, on
// the Sheet `early`, are others, as Excel shows them.
#[test]
fn the_dates_of_a_strict_workbook_read_as_in_its_transitional_copy() {
    let same = |name| {
        let mut lines = facts(name);
        lines.retain(|line| line.starts_with("cell 0 "));
        lines
    };
    let strict = same("strict-dates.xlsx");
    let transitional = same("strict-dates-transitional.xlsx");
    assert_eq!((strict.len(), transitional.len()), (59, 59));
    for (strict, transitional) in strict.iter().zip(&transitional) {
        // 46380.123456789 as a Duration: a serial this large is precise to
        // about a microsecond (spec §5.1), its text has more digits.
        if strict.starts_with("cell 0 4 2 ") {
            assert!(strict.contains("micros: 4007242666666569 "), "{strict}");
            assert!(
                transitional.contains("micros: 4007242666666570 "),
                "{transitional}"
            );
        } else {
            assert_eq!(strict, transitional);
        }
    }
}

#[test]
fn the_early_dates_of_a_strict_workbook_are_those_excel_shows() {
    let mut reader =
        cellstream::open_path(files::fixture("strict-dates.xlsx"), ReadOptions::default()).unwrap();
    reader.select_sheet("early").unwrap();
    // The day, and the hour with `yyyy-mm-dd hh:mm:ss`; the column A has
    // `yyyy-mm-dd`, a Date at midnight.
    for (year, month, day, hour) in [
        (1899, 12, 30, 0),
        (1899, 12, 30, 6),
        (1899, 12, 31, 0),
        (1899, 12, 31, 12),
        (1900, 2, 27, 0),
        (1900, 2, 28, 0),
        (1900, 2, 28, 12),
    ] {
        let date = Date::new(year, month, day).unwrap();
        let date_time = Value::DateTime(DateTime::new(date, hour, 0, 0, 0).unwrap());
        let row = reader.next_row().unwrap().unwrap();
        let values: Vec<_> = row.cells().map(|(_, cell)| cell.value()).collect();
        let first = if hour == 0 {
            Value::Date(date)
        } else {
            date_time.clone()
        };
        assert_eq!(values, [first, date_time]);
    }
    assert!(reader.next_row().unwrap().is_none());
}
