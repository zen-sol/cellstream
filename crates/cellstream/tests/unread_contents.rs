//! What a Workbook holds and cellstream does not read, counted (spec §6, §9.0;
//! #827 11.7f, #835). The numbers are those that `make-fixtures.ps1` puts in
//! `unread-contents`.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;
use std::path::PathBuf;

use UnreadContent::{
    Chart, Comment, ConditionalFormat, DataValidation, DefinedName, Image, Macro, PivotTable, Table,
};
use cellstream::{
    ConvertOptions, Format, ReadOptions, Reader, UnreadContent, WriteOptions, Writer, convert_path,
    open_path,
};

fn fixture(name: &str) -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "tests/files", name]
        .iter()
        .collect()
}

fn unread(name: &str) -> Vec<(UnreadContent, u64)> {
    let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
    reader.unread_contents().unwrap()
}

#[test]
fn an_xlsx_of_excel() {
    let expected = [
        (Image, 4),
        (Chart, 3),
        (Comment, 3),
        (PivotTable, 2),
        (DataValidation, 3),
        (ConditionalFormat, 5),
        (Table, 1),
        (DefinedName, 3),
    ];
    assert_eq!(unread("excel/unread-contents.xlsx"), expected);
    // The chart is in a Choice with a Fallback; the data bar is a rule and
    // its extension, the other rule the extension alone.
    let expected = [(Image, 1), (Chart, 1), (ConditionalFormat, 2)];
    assert_eq!(unread("excel/unread-contents-modern.xlsx"), expected);
}

// Excel does not save in an xls the validation that names another Sheet.
#[test]
fn an_xls_of_excel() {
    let expected = [
        (Image, 4),
        (Chart, 3),
        (Comment, 3),
        (PivotTable, 2),
        (DataValidation, 2),
        (ConditionalFormat, 5),
        (Table, 1),
        (DefinedName, 3),
    ];
    assert_eq!(unread("excel/unread-contents.xls"), expected);
}

// Excel saves in an ods neither the color scale, the data bar nor the icons,
// and the background of a Sheet as the one of its page.
#[test]
fn an_ods_of_excel() {
    let expected = [
        (Image, 3),
        (Chart, 3),
        (Comment, 3),
        (PivotTable, 2),
        (DataValidation, 3),
        (ConditionalFormat, 2),
        (Table, 1),
        (DefinedName, 3),
    ];
    assert_eq!(unread("excel/unread-contents.ods"), expected);
}

// LibreOffice writes a rule with a condition twice, and an image in place of
// each chart.
#[test]
fn an_ods_of_libreoffice() {
    let expected = [
        (Image, 3),
        (Chart, 3),
        (Comment, 3),
        (PivotTable, 2),
        (DataValidation, 3),
        (ConditionalFormat, 5),
        (Table, 1),
        (DefinedName, 3),
    ];
    assert_eq!(unread("libreoffice/unread-contents.ods"), expected);
    let expected = [(Image, 1), (Chart, 1), (ConditionalFormat, 2)];
    assert_eq!(unread("libreoffice/unread-contents-modern.ods"), expected);
}

// A Workbook has macros or it has none, in VBA or in a macro sheet.
#[test]
fn the_macros_count_once() {
    assert_eq!(unread("excel/macro.xlsm"), [(Macro, 1)]);
    let expected = [(Chart, 1), (Macro, 1)];
    assert_eq!(unread("excel/sheet-kinds.xls"), expected);
    assert_eq!(unread("excel/sheet-kinds.xlsm"), expected);
}

#[test]
fn an_xlsx_strict() {
    assert_eq!(unread("excel/strict-transitional.xlsx"), [(Chart, 1)]);
    assert_eq!(unread("excel/strict.xlsx"), [(Chart, 1)]);
}

#[test]
fn a_csv_and_a_file_of_cellstream_have_none() {
    for format in [Format::Csv, Format::Xlsx, Format::Xls, Format::Ods] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        let options = ReadOptions::default().format(format);
        let source = Cursor::new(writer.finish().unwrap());
        let mut reader = Reader::open(source, options).unwrap();
        assert_eq!(reader.unread_contents().unwrap(), [], "{format:?}");
    }
}

/// The Values and the merged ranges of the first Sheet of `name`, asking for
/// the unread contents before each row with `ask`.
fn rows(name: &str, ask: bool) -> Vec<String> {
    let mut reader = open_path(fixture(name), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut rows = Vec::new();
    loop {
        if ask {
            assert_ne!(reader.unread_contents().unwrap(), []);
        }
        let Some(row) = reader.next_row().unwrap() else {
            break;
        };
        let cells = row.cells().map(|(at, cell)| (at, cell.value()));
        rows.push(format!("{} {:?}", row.index(), cells.collect::<Vec<_>>()));
    }
    rows.push(format!("{:?}", reader.merged_ranges().unwrap()));
    rows
}

#[test]
fn the_reading_goes_on_from_where_it_was() {
    for name in ["xlsx", "xls", "ods"].map(|format| format!("excel/unread-contents.{format}")) {
        let expected = rows(&name, false);
        assert!(expected.len() > 5, "{name}");
        assert_eq!(rows(&name, true), expected, "{name}");
    }
}

// They are not losses: `strict` goes on, but the report is not empty.
#[test]
fn a_conversion_reports_them_apart() {
    let dir = tempfile::tempdir().unwrap();
    for from in ["excel/unread-contents-modern.xlsx", "excel/macro.xlsm"] {
        for extension in ["xlsx", "xls", "ods", "csv"] {
            let to = dir.path().join("to").with_extension(extension);
            let options = ConvertOptions::default().csv_sheet(0).strict(true);
            let report = convert_path(fixture(from), &to, options).unwrap();
            assert_eq!(report.unread_contents(), unread(from), "{extension}");
            assert!(report.losses().is_empty(), "{extension}");
            assert!(!report.is_empty(), "{extension}");
        }
    }
}
