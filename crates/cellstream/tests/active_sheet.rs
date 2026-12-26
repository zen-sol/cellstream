//! The active Sheet, written and read (spec §6, §9.0; #827 11.12a, #831).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, ErrorKind, Format, ReadOptions, Reader, SheetKind, SheetOptions, SheetVisibility,
    WriteOptions, Writer,
};

#[path = "common/package.rs"]
mod package;

use SheetVisibility::{Hidden, Visible};

const WORKBOOKS: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];
const SHEET_KINDS_XLS: &[u8] = include_bytes!("files/excel/sheet-kinds.xls");

/// A Workbook with a Sheet for each of `sheets`, its name, its visibility and
/// whether it is the active one.
fn write(format: Format, sheets: &[(&str, SheetVisibility, bool)]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
    for &(name, visibility, active) in sheets {
        let options = SheetOptions::default()
            .visibility(visibility)
            .active(active);
        writer.start_sheet(name, options).unwrap();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }
    writer.finish().unwrap()
}

/// A Workbook whose first Sheet is hidden, with none said to be active.
fn first_hidden(format: Format) -> Vec<u8> {
    write(
        format,
        &[("hidden", Hidden, false), ("shown", Visible, false)],
    )
}

/// The index, the name and the kind of the active Sheet of `file`.
fn active(file: Vec<u8>) -> (usize, String, SheetKind) {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    let index = reader.active_sheet().unwrap();
    let sheet = &reader.sheets().unwrap()[index];
    (index, sheet.name().to_owned(), sheet.kind())
}

#[test]
fn the_sheet_written_as_active_reads_back() {
    for format in WORKBOOKS {
        for wanted in 0..3 {
            let names = ["A", "B & <C>", " D"];
            let sheets: Vec<_> = (0..3)
                .map(|at| (names[at], Visible, at == wanted))
                .collect();
            let expected = (wanted, names[wanted].to_owned(), SheetKind::Worksheet);
            assert_eq!(active(write(format, &sheets)), expected, "{format:?}");
        }
    }
}

// Spec §9.0: the first visible Sheet, which Excel and LibreOffice open.
#[test]
fn without_an_active_sheet_the_first_visible_one_is() {
    for format in WORKBOOKS {
        let expected = (1, "shown".to_owned(), SheetKind::Worksheet);
        assert_eq!(active(first_hidden(format)), expected, "{format:?}");
    }
}

// User decision (#827 11.12a); the refused Sheet is as if never started.
#[test]
fn a_second_active_sheet_and_a_hidden_one_are_refused() {
    for format in WORKBOOKS {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        let options = SheetOptions::default().active(true);
        let hidden = options.visibility(Hidden);
        let error = writer.start_sheet("H", hidden).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{format:?}");
        assert_eq!(error.to_string(), "the active Sheet must be visible");
        writer.start_sheet("A", &[]).unwrap();
        writer.start_sheet("B", options).unwrap();
        let error = writer.start_sheet("C", options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{format:?}");
        assert_eq!(error.to_string(), "another Sheet is already the active one");
        writer.start_sheet("C", &[]).unwrap();
        let expected = (1, "B".to_owned(), SheetKind::Worksheet);
        assert_eq!(active(writer.finish().unwrap()), expected, "{format:?}");
    }
}

#[test]
fn a_csv_ignores_the_active_sheet() {
    let hidden = write(Format::Csv, &[("S", Hidden, true)]);
    assert_eq!(hidden, write(Format::Csv, &[("S", Visible, false)]));
}

// Spec §9.3: `settings.xml` only when it says something, and then the
// manifest lists it (ODF 1.4 Part 2 §4.3).
#[test]
fn an_ods_has_settings_only_if_another_sheet_than_the_first_is_active() {
    let parts = |second: bool| {
        let sheets = [("A", Visible, !second), ("B", Visible, second)];
        package::parts(&write(Format::Ods, &sheets))
    };
    let listed = "manifest:full-path=\"settings.xml\"";
    let has = |parts: &[(String, String)]| {
        let manifest = parts
            .iter()
            .find(|(name, _)| name.ends_with("manifest.xml"));
        let part = parts.iter().any(|(name, _)| name == "settings.xml");
        (part, manifest.unwrap().1.contains(listed))
    };
    assert_eq!(has(&parts(false)), (false, false));
    assert_eq!(has(&parts(true)), (true, true));
}

#[test]
fn the_sheet_of_a_csv_is_active() {
    let options = ReadOptions::default().format(Format::Csv);
    let mut reader = Reader::open(Cursor::new(b"a,b\n".to_vec()), options).unwrap();
    assert_eq!(reader.active_sheet().unwrap(), 0);
}

// Excel shows a chart or a dialog sheet that is active, and refuses an xls
// whose `itabCur` is past the last Sheet (tried on 2026-12-26).
#[test]
fn a_sheet_of_any_kind_can_be_active_in_an_xls() {
    // [MS-XLS] 2.4.345 Window1: the only one of the file, `itabCur` at 10.
    let window1 = SHEET_KINDS_XLS
        .windows(4)
        .position(|head| head == [0x3D, 0, 18, 0])
        .unwrap();
    for (tab, name, kind) in [
        (0_u16, "work1", SheetKind::Worksheet),
        (1, "chart", SheetKind::Chartsheet),
        (2, "dialog", SheetKind::DialogSheet),
        (4, "work2", SheetKind::Worksheet),
        (9, "work1", SheetKind::Worksheet),
        (0xFFFF, "work1", SheetKind::Worksheet),
    ] {
        let mut file = SHEET_KINDS_XLS.to_vec();
        file[window1 + 14..window1 + 16].copy_from_slice(&tab.to_le_bytes());
        let (_, read, read_kind) = active(file);
        assert_eq!((read.as_str(), read_kind), (name, kind), "{tab}");
    }
}

#[test]
fn the_active_sheet_is_known_while_the_rows_of_another_are_read() {
    for format in WORKBOOKS {
        let file = Cursor::new(first_hidden(format));
        let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
        reader.select_sheet("shown").unwrap();
        reader.active_sheet().unwrap();
        assert!(reader.next_row().unwrap().is_some(), "{format:?}");
    }
}
