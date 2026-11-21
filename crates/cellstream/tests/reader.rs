//! Opening a Workbook for Streaming Read through the facade (spec §6, §7.2).
#![expect(clippy::panic, reason = "a test crate: a failure is a failing test")]

use std::fs::File;
use std::io::Cursor;
use std::path::PathBuf;

use cellstream::{ErrorKind, Format, ReadOptions, Reader, open_path};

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
