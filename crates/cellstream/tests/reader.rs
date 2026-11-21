//! Opening a Workbook for Streaming Read through the facade (spec §6, §7.2).
#![expect(clippy::panic, reason = "a test crate: a failure is a failing test")]

use std::fs::File;
use std::io::Cursor;
use std::path::PathBuf;

use cellstream::{
    CellInput, Date, DateTime, Duration, ErrorKind, ErrorValue, Format, ReadOptions, Reader,
    SheetVisibility, Value, WriteOptions, open_path,
};

// Spec §5.1, §6, §9.1: what the xlsx writer writes, the reader gives back
// (Strings wait for the Shared Strings Table, sub-part 4.16).
#[test]
fn xlsx_values_read_back() {
    let date = Date::new(2024, 3, 1).unwrap();
    let date_time = DateTime::new(date, 13, 45, 30, 0).unwrap();
    let elapsed = Duration::from_micros(-90_000_000);
    let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Values", &[]).unwrap();
    writer
        .add_row(
            0,
            [
                (0, CellInput::new(1.5)),
                (1, CellInput::new(true)),
                (2, CellInput::new(ErrorValue::from_code("#N/A"))),
                (4, CellInput::new(date)),
                (5, CellInput::new(date_time)),
                (6, CellInput::new(elapsed)),
            ],
            None,
        )
        .unwrap();
    writer
        .add_row(3, [(1, CellInput::new(-0.25))], None)
        .unwrap();
    let file = writer.finish().unwrap();
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet("Values").unwrap();
    let rows: Vec<cellstream::Row> = reader.rows().collect::<cellstream::Result<_>>().unwrap();
    let values: Vec<(u32, Vec<(u16, Value<'_>)>)> = rows
        .iter()
        .map(|row| {
            (
                row.index(),
                row.cells()
                    .map(|(column, cell)| (column, cell.value()))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        values,
        [
            (
                0,
                vec![
                    (0, Value::Number(1.5)),
                    (1, Value::Bool(true)),
                    (2, Value::Error(ErrorValue::from_code("#N/A"))),
                    (4, Value::Date(date)),
                    (5, Value::DateTime(date_time)),
                    (6, Value::Duration(elapsed)),
                ]
            ),
            (3, vec![(1, Value::Number(-0.25))]),
        ]
    );
}

// Spec §9.1: the rows of Workbooks saved by Excel desktop read to the end
// (those without a Shared Strings Table until sub-part 4.16).
#[test]
fn excel_xlsx_rows_read_to_the_end() {
    for name in [
        "formulas.xlsx",
        "column-widths-aptosnarrow11.xlsx",
        "column-widths-arial10.xlsx",
        "column-widths-calibri11.xlsx",
    ] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        let sheets = reader.sheets().unwrap().len();
        let mut rows = 0;
        for index in 0..sheets {
            reader.select_sheet(index).unwrap();
            while reader.next_row().unwrap().is_some() {
                rows += 1;
            }
        }
        assert!(rows > 0, "{name}");
    }
}

// Spec §9.0, §9.1: the Sheets of a Workbook resaved by Excel desktop, in
// order, with names that need escaping in XML; each can be selected.
#[test]
fn excel_xlsx_sheets_are_listed_and_selected() {
    let mut reader = open_path(fixture("excel-09-limits.xlsx"), ReadOptions::default()).unwrap();
    assert_eq!(reader.format(), Format::Xlsx);
    let names: Vec<(String, SheetVisibility)> = reader
        .sheets()
        .unwrap()
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    let expected = [
        "Corners",
        "Name with spaces",
        "Àccénti 日本",
        "Thirty-one characters, exactly!",
        "A & B <C>",
        "Empty",
    ];
    assert_eq!(
        names,
        expected.map(|name| (name.to_owned(), SheetVisibility::Visible))
    );
    for name in expected {
        reader.select_sheet(name).unwrap();
    }
    for name in [
        "excel-01-properties.xlsx",
        "excel-11-formulas.xlsx",
        "macro.xlsm",
        "dates-1904.xlsx",
    ] {
        let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
        let count = reader.sheets().unwrap().len();
        assert!(count > 0, "{name}");
        for index in 0..count {
            reader.select_sheet(index).unwrap();
        }
    }
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/files/excel")
        .join(name)
}

fn kind<T>(result: cellstream::Result<T>) -> ErrorKind {
    match result {
        Ok(_) => panic!("opening succeeded"),
        Err(error) => error.kind(),
    }
}

// Spec §10.1: a Memory Budget below 1 MiB is refused when opening.
#[test]
fn a_budget_below_one_mib_is_a_usage_error() {
    let options = ReadOptions::default().memory_budget(1024 * 1024 - 1);
    let source = File::open(fixture("excel-01-properties.xlsx")).unwrap();
    assert_eq!(
        kind(Reader::open(source, options.clone())),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(open_path(
            fixture("excel-01-properties.xls"),
            options.clone()
        )),
        ErrorKind::Usage
    );
    let csv = options.format(Format::Csv);
    assert_eq!(kind(Reader::open_csv(&b"a\r\n"[..], csv)), ErrorKind::Usage);
}

// Spec §6: a path that does not exist is an error of the operating system.
#[test]
fn a_missing_path_is_io() {
    let missing = fixture("does-not-exist.xlsx");
    assert_eq!(
        kind(open_path(missing, ReadOptions::default())),
        ErrorKind::Io
    );
}

// Spec §6, §7.2: csv is always declared, and ods and unknown content are
// not supported; csv and ods have no reader before phases 5 and 6.
#[test]
fn csv_ods_and_unknown_content_are_unsupported() {
    let csv = ReadOptions::default().format(Format::Csv);
    assert_eq!(
        kind(Reader::open_csv(&b"a,b\r\n"[..], csv.clone())),
        ErrorKind::UnsupportedFormat
    );
    assert_eq!(
        kind(Reader::open(Cursor::new(b"a,b\r\n".to_vec()), csv.clone())),
        ErrorKind::UnsupportedFormat
    );
    assert_eq!(
        kind(open_path(fixture("values-utf8.csv"), csv)),
        ErrorKind::UnsupportedFormat
    );
    for path in ["styles.ods", "values-utf8.csv", "README.md"] {
        assert_eq!(
            kind(open_path(fixture(path), ReadOptions::default())),
            ErrorKind::UnsupportedFormat,
            "{path}"
        );
    }
    assert_eq!(
        kind(Reader::open(
            Cursor::new(Vec::new()),
            ReadOptions::default()
        )),
        ErrorKind::UnsupportedFormat
    );
}

// Spec §6: a declared format other than the content is a usage error;
// open_csv only reads csv.
#[test]
fn a_declared_format_that_does_not_match_is_a_usage_error() {
    let xls = ReadOptions::default().format(Format::Xls);
    assert_eq!(
        kind(open_path(fixture("excel-01-properties.xlsx"), xls)),
        ErrorKind::Usage
    );
    let xlsx = ReadOptions::default().format(Format::Xlsx);
    assert_eq!(
        kind(open_path(fixture("excel-01-properties.xls"), xlsx.clone())),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(open_path(fixture("styles.ods"), xlsx.clone())),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(Reader::open_csv(&b"a\r\n"[..], xlsx)),
        ErrorKind::Usage
    );
}
