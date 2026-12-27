//! The frozen panes of a Sheet, written and read (spec §6, §9.0; #827 11.12b,
//! #832).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, ErrorKind, Format, ReadOptions, Reader, SheetOptions, WriteOptions, Writer,
};

#[path = "common/package.rs"]
mod package;

use crate::helpers::open;

const WORKBOOKS: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];

/// A Workbook with a Sheet for each of `sheets`: its name, and its frozen
/// rows and columns.
fn write(format: Format, sheets: &[(&str, (u32, u16))]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
    for &(name, (rows, columns)) in sheets {
        let options = SheetOptions::default().frozen_panes(rows, columns);
        writer.start_sheet(name, options).unwrap();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }
    writer.finish().unwrap()
}

/// The frozen panes of the Sheet at `index`.
fn panes(reader: &mut Reader<Cursor<Vec<u8>>>, index: usize) -> (u32, u16) {
    reader.select_sheet(index).unwrap();
    while reader.next_row().unwrap().is_some() {}
    reader.frozen_panes().unwrap()
}

#[test]
fn the_frozen_panes_written_read_back() {
    for format in WORKBOOKS {
        let last_column = if format == Format::Xls { 255 } else { 16_383 };
        let last_row = if format == Format::Xls {
            65_535
        } else {
            1_048_575
        };
        let sheets = [
            ("A", (1, 0)),
            ("B & <C>", (0, 1)),
            ("none", (0, 0)),
            (" D", (2, 3)),
            ("last", (last_row, last_column)),
        ];
        let mut reader = open(write(format, &sheets));
        for (index, (name, expected)) in sheets.iter().enumerate().rev() {
            assert_eq!(panes(&mut reader, index), *expected, "{format:?} {name}");
        }
    }
}

#[test]
fn the_frozen_panes_come_after_the_last_row() {
    for format in WORKBOOKS {
        let mut reader = open(write(format, &[("A", (1, 0))]));
        let message = |reader: &mut Reader<_>| {
            let error = reader.frozen_panes().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?}");
            error.to_string()
        };
        assert_eq!(
            message(&mut reader),
            "frozen_panes needs a Sheet chosen with select_sheet"
        );
        reader.select_sheet(0).unwrap();
        assert_eq!(
            message(&mut reader),
            "frozen_panes comes after the last row of the Sheet"
        );
        assert_eq!(panes(&mut reader, 0), (1, 0), "{format:?}");
    }
}

// In xls the records of the view are then the first after the head.
#[test]
fn a_sheet_without_rows_has_frozen_panes() {
    for format in WORKBOOKS {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        let options = SheetOptions::default().frozen_panes(1, 2);
        writer.start_sheet("empty", options).unwrap();
        let mut reader = open(writer.finish().unwrap());
        assert_eq!(panes(&mut reader, 0), (1, 2), "{format:?}");
    }
}

#[test]
fn panes_past_the_grid_are_refused() {
    for format in WORKBOOKS {
        let (rows, columns) = if format == Format::Xls {
            (65_536, 256)
        } else {
            (1_048_576, 16_384)
        };
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        for (rows, columns) in [(rows, 0), (0, columns)] {
            let options = SheetOptions::default().frozen_panes(rows, columns);
            let error = writer.start_sheet("A", options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{format:?}");
        }
        // The refused Sheet is as if never started.
        writer.start_sheet("A", &[]).unwrap();
        writer.finish().unwrap();
    }
}

#[test]
fn a_csv_ignores_the_frozen_panes_and_has_none() {
    let file = write(Format::Csv, &[("S", (1, 1))]);
    assert_eq!(file, write(Format::Csv, &[("S", (0, 0))]));
    let options = ReadOptions::default().format(Format::Csv);
    let mut reader = Reader::open(Cursor::new(file), options).unwrap();
    assert_eq!(panes(&mut reader, 0), (0, 0));
}

/// The frozen panes of each of the first `sheets` Sheets of the file `name` in
/// `tests/files`.
fn fixture(name: &str, sheets: usize) -> Vec<(u32, u16)> {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let mut reader = open(std::fs::read(folder.join(name)).unwrap());
    (0..sheets).map(|index| panes(&mut reader, index)).collect()
}

// Sheets `both`, `row`, `column`, `scrolled` (frozen after scrolling to row 5)
// and `split`, frozen in the window of Excel. Excel writes no `settings.xml`.
#[test]
fn the_frozen_panes_of_excel_read_the_same_in_xlsx_and_xls() {
    let expected = [(2, 1), (1, 0), (0, 1), (2, 0), (0, 0)];
    for format in ["xlsx", "xls"] {
        let read = fixture(&format!("excel/frozen-panes.{format}"), 5);
        assert_eq!(read, expected, "{format}");
    }
    assert_eq!(fixture("excel/frozen-panes.ods", 5), [(0, 0); 5]);
}

/// The frozen rows and columns of the `<pane>` that Excel saves.
fn saved(pane: &str) -> (u32, u16) {
    let value = |name: &str| {
        let (_, rest) = pane.split_once(&format!(" {name}=\""))?;
        rest.split_once('"').map(|(value, _)| value)
    };
    if !matches!(value("state"), Some("frozen" | "frozenSplit")) {
        return (0, 0);
    }
    let count = |name| value(name).map_or(0, |count| count.parse().unwrap());
    (count("ySplit"), u16::try_from(count("xSplit")).unwrap())
}

// The log has the `<pane>` that Excel saves of each file, or that it refuses
// it: then we read what spec §9.1 says of an unreadable axis.
#[test]
fn a_pane_reads_as_excel_saves_it() {
    let log = include_str!("files/excel/generation-log-frozen-panes.json");
    let log: serde_json::Value = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let cases = log["frozenPanes"].as_object().unwrap();
    assert_eq!(cases.len(), 13);
    for (name, seen) in cases {
        let expected = match name.as_str() {
            "min.xlsx" => (1, 0),
            "negative.xlsx" | "rows-1048576.xlsx" => (0, 0),
            // Excel keeps it: spec §9.2 reads an `x` past 255 as 0.
            "x-256.xls" => (2, 0),
            _ => saved(seen["pane"].as_str().unwrap()),
        };
        let read = fixture(&format!("excel/frozen-panes/{name}"), 1);
        assert_eq!(read, [expected], "{name}");
    }
}

// Sheets `row`, `column` and `both`, written by cellstream in ods, and the xlsx
// that LibreOffice saves of it.
#[test]
fn libreoffice_keeps_the_frozen_panes_of_our_ods() {
    for name in ["written.ods", "written.xlsx"] {
        let read = fixture(&format!("libreoffice/frozen-panes/{name}"), 3);
        assert_eq!(read, [(1, 0), (0, 1), (2, 3)], "{name}");
    }
}

// Excel refuses an xlsx with a pane that has neither `topLeftCell` nor
// `activePane` (tried on 2026-12-26).
#[test]
fn an_xlsx_pane_names_its_top_left_cell() {
    let sheets = [("A", (1, 0)), ("B", (0, 2)), ("C", (3, 27)), ("D", (0, 0))];
    let parts = package::parts(&write(Format::Xlsx, &sheets));
    let view = |pane: &str| {
        format!(
            "<sheetViews><sheetView workbookViewId=\"0\">{pane}</sheetView></sheetViews><sheetData>"
        )
    };
    let expected = [
        view("<pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/>"),
        view("<pane xSplit=\"2\" topLeftCell=\"C1\" activePane=\"topRight\" state=\"frozen\"/>"),
        view(
            "<pane xSplit=\"27\" ySplit=\"3\" topLeftCell=\"AB4\" activePane=\"bottomRight\" state=\"frozen\"/>",
        ),
    ];
    for (index, expected) in expected.iter().enumerate() {
        let part = format!("xl/worksheets/sheet{}.xml", index + 1);
        let (_, xml) = parts.iter().find(|(name, _)| *name == part).unwrap();
        assert!(xml.contains(expected.as_str()), "{xml}");
    }
    let last = parts.iter().find(|(name, _)| name.ends_with("sheet4.xml"));
    assert!(!last.unwrap().1.contains("sheetViews"));
}

// Spec §9.3 (user decision, #827 11.12b): `settings.xml` also when only a
// Sheet has frozen panes, with the active Sheet too.
#[test]
fn an_ods_with_frozen_panes_has_settings() {
    let parts = package::parts(&write(Format::Ods, &[("A", (0, 0)), ("B", (1, 0))]));
    let settings = parts.iter().find(|(name, _)| name == "settings.xml");
    let (_, settings) = settings.unwrap();
    assert!(settings.contains("config:name=\"ActiveTable\" config:type=\"string\">A<"));
    assert_eq!(settings.matches("SplitMode").count(), 1);
    let none = package::parts(&write(Format::Ods, &[("A", (0, 0)), ("B", (0, 0))]));
    assert!(none.iter().all(|(name, _)| name != "settings.xml"));
}
