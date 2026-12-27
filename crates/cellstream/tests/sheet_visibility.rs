//! The visibility of the Sheets, written and read (spec §6, §9.0; #827 11.7a,
//! #473).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, ErrorKind, Format, ReadOptions, Reader, SheetInfo, SheetOptions, SheetVisibility,
    WriteOptions, Writer,
};

#[path = "common/package.rs"]
mod package;

use SheetVisibility::{Hidden, VeryHidden, Visible};

fn write(format: Format, visibilities: &[SheetVisibility]) -> Vec<u8> {
    try_write(format, visibilities).unwrap()
}

/// A Workbook with a Sheet of each of `visibilities`, named by its position,
/// or the error of `finish`.
fn try_write(format: Format, visibilities: &[SheetVisibility]) -> cellstream::Result<Vec<u8>> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
    for (at, &visibility) in visibilities.iter().enumerate() {
        let options = SheetOptions::default().visibility(visibility);
        writer.start_sheet(&format!("S{at}"), options).unwrap();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }
    writer.finish()
}

fn read(bytes: Vec<u8>) -> Vec<SheetVisibility> {
    let mut reader = Reader::open(Cursor::new(bytes), ReadOptions::default()).unwrap();
    let sheets = reader.sheets().unwrap().iter();
    sheets.map(SheetInfo::visibility).collect()
}

#[test]
fn the_visibility_reads_back() {
    for visibilities in [[Hidden, Visible, Hidden], [Visible, Hidden, Visible]] {
        for format in [Format::Xlsx, Format::Xls, Format::Ods] {
            let read = read(write(format, &visibilities));
            assert_eq!(read, visibilities, "{format:?}");
        }
    }
    let visibilities = [VeryHidden, Visible, Hidden, VeryHidden];
    for format in [Format::Xlsx, Format::Xls] {
        let read = read(write(format, &visibilities));
        assert_eq!(read, visibilities, "{format:?}");
    }
}

#[test]
fn ods_writes_a_very_hidden_sheet_as_hidden() {
    let read = read(write(Format::Ods, &[Visible, VeryHidden]));
    assert_eq!(read, [Visible, Hidden]);
}

// Excel does not hide the last visible Sheet, nor open an xlsx without one.
#[test]
fn a_workbook_without_a_visible_sheet_is_refused() {
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
        for visibilities in [&[Hidden][..], &[VeryHidden, Hidden]] {
            let error = try_write(format, visibilities).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?}");
            assert_eq!(error.to_string(), "at least one Sheet must be visible");
        }
    }
}

// Excel shows the first Sheet of an xlsx, hidden or not, if no other one is
// active.
#[test]
fn the_first_visible_sheet_of_an_xlsx_is_active() {
    let workbook = |visibilities: &[SheetVisibility]| {
        let parts = package::parts(&write(Format::Xlsx, visibilities));
        let part = parts
            .into_iter()
            .find(|(name, _)| name == "xl/workbook.xml");
        part.unwrap().1
    };
    let xml = workbook(&[Hidden, VeryHidden, Visible, Visible]);
    let views = "<bookViews><workbookView activeTab=\"2\"/></bookViews><sheets>";
    assert!(xml.contains(views), "{xml}");
    let xml = workbook(&[Visible, Hidden]);
    assert!(!xml.contains("bookViews"), "{xml}");
}

// The reason a Workbook without a visible Sheet is refused: what Excel does
// with three files of its own, patched to have none (`Visible` of each Sheet in
// the log: -1 visible, 0 hidden, 2 very hidden). The xlsx does not open, the
// xls opens with no tab, the ods shows its first Sheet.
#[test]
fn excel_and_a_workbook_without_a_visible_sheet() {
    let log = include_str!("files/excel/generation-log-sheet-visibility.json");
    let log: serde_json::Value = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let log = &log["sheetVisibility"];
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/excel");
    for (name, sheets, excel) in [
        ("hidden.xlsx", [Hidden, Hidden, VeryHidden], None),
        ("hidden.xls", [Hidden, Hidden, VeryHidden], Some([0, 0, 2])),
        ("hidden.ods", [Hidden, Hidden, Hidden], Some([-1, 0, 0])),
    ] {
        assert_eq!(log[name]["visible"], serde_json::json!(excel), "{name}");
        let file = std::fs::read(format!("{folder}/sheet-visibility/{name}")).unwrap();
        assert_eq!(read(file), sheets, "{name}");
        // Unpatched, the same Workbook opens with its first Sheet visible.
        let base = name.replace("hidden", "base");
        assert_eq!(log[&base]["visible"][0], -1, "{base}");
    }
}

#[test]
fn a_csv_ignores_the_visibility() {
    assert_eq!(
        write(Format::Csv, &[Hidden]),
        write(Format::Csv, &[Visible])
    );
}
