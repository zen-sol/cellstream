//! The page orientation of a Sheet, written and read (spec §6, §9.0; #827
//! 11.12d, #832).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::PageOrientation::{Landscape, Portrait};
use cellstream::{
    CellInput, CellRange, ErrorKind, Format, PageOrientation, ReadOptions, Reader, SheetOptions,
    SheetVisibility, WriteOptions, Writer,
};

#[path = "common/package.rs"]
mod package;

use crate::helpers::open;

const WORKBOOKS: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];
const SHEETS: [(&str, Option<PageOrientation>); 4] = [
    ("none", None),
    ("tall", Some(Portrait)),
    ("wide & <long>", Some(Landscape)),
    ("last", None),
];

fn options(orientation: Option<PageOrientation>) -> SheetOptions<'static> {
    let options = SheetOptions::default();
    orientation.map_or(options, |orientation| options.page_orientation(orientation))
}

fn write(format: Format, sheets: &[(&str, Option<PageOrientation>)]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
    for &(name, orientation) in sheets {
        writer.start_sheet(name, options(orientation)).unwrap();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }
    writer.finish().unwrap()
}

/// The orientation of the Sheet at `index`.
fn orientation(reader: &mut Reader<Cursor<Vec<u8>>>, index: usize) -> Option<PageOrientation> {
    reader.select_sheet(index).unwrap();
    while reader.next_row().unwrap().is_some() {}
    reader.page_orientation().unwrap()
}

#[test]
fn the_orientation_written_reads_back() {
    for format in WORKBOOKS {
        let mut reader = open(write(format, &SHEETS));
        for (index, (name, expected)) in SHEETS.iter().enumerate().rev() {
            for _ in 0..2 {
                let found = orientation(&mut reader, index);
                assert_eq!(found, *expected, "{format:?} {name}");
            }
        }
    }
}

#[test]
fn the_orientation_comes_after_the_last_row() {
    for format in WORKBOOKS {
        let mut reader = open(write(format, &[("A", Some(Landscape))]));
        let message = |reader: &mut Reader<_>| {
            let error = reader.page_orientation().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?}");
            error.to_string()
        };
        assert_eq!(
            message(&mut reader),
            "page_orientation needs a Sheet chosen with select_sheet"
        );
        reader.select_sheet(0).unwrap();
        assert_eq!(
            message(&mut reader),
            "page_orientation comes after the last row of the Sheet"
        );
        assert_eq!(orientation(&mut reader, 0), Some(Landscape), "{format:?}");
    }
}

// The merged ranges and the orientation share what follows the rows, whichever
// is asked first; in xls a Sheet without rows has no Cell record.
#[test]
fn the_orientation_goes_with_merges_hiding_and_no_rows() {
    let merge = CellRange::new(0, 0, 1, 1).unwrap();
    for format in WORKBOOKS {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("shown", &[]).unwrap();
        for (name, value) in [("wide", Landscape), ("tall", Portrait)] {
            let options = SheetOptions::default()
                .visibility(SheetVisibility::Hidden)
                .page_orientation(value);
            writer.start_sheet(name, options).unwrap();
            writer.merge_cells(merge).unwrap();
        }
        let mut reader = open(writer.finish().unwrap());
        assert_eq!(orientation(&mut reader, 0), None);
        for (index, expected) in [(1, Landscape), (2, Portrait)] {
            let sheet = &reader.sheets().unwrap()[index];
            assert_eq!(sheet.visibility(), SheetVisibility::Hidden, "{format:?}");
            assert_eq!(
                orientation(&mut reader, index),
                Some(expected),
                "{format:?}"
            );
            assert_eq!(reader.merged_ranges().unwrap(), [merge], "{format:?}");
            assert_eq!(reader.page_orientation().unwrap(), Some(expected));
        }
    }
}

#[test]
fn a_csv_ignores_the_orientation_and_has_none() {
    let file = write(Format::Csv, &[("S", Some(Landscape))]);
    assert_eq!(file, write(Format::Csv, &[("S", None)]));
    let options = ReadOptions::default().format(Format::Csv);
    let mut reader = Reader::open(Cursor::new(file), options).unwrap();
    assert_eq!(orientation(&mut reader, 0), None);
}

/// The orientation of each of the first `sheets` Sheets of the file `name` in
/// `tests/files`.
fn fixture(name: &str, sheets: usize) -> Vec<Option<PageOrientation>> {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let mut reader = open(std::fs::read(folder.join(name)).unwrap());
    (0..sheets)
        .map(|index| orientation(&mut reader, index))
        .collect()
}

// Sheets `none`, never set in Excel, `portrait` and `landscape`. LibreOffice
// writes the portrait of `none` in its ods.
#[test]
fn the_orientation_of_excel_and_libreoffice() {
    let said = [None, Some(Portrait), Some(Landscape)];
    for format in ["xlsx", "xls", "ods"] {
        let read = fixture(&format!("excel/page-orientation.{format}"), 3);
        assert_eq!(read, said, "{format}");
    }
    let read = fixture("libreoffice/page-orientation.ods", 3);
    assert_eq!(read, [Some(Portrait), Some(Portrait), Some(Landscape)]);
    // Only the Sheet `two`, the third after a chart sheet, has a page setup.
    for format in ["xlsx", "ods"] {
        let read = fixture(&format!("excel/unread-contents.{format}"), 4);
        assert_eq!(read, [None, None, Some(Portrait), None], "{format}");
    }
}

// The PDF that LibreOffice 26.8 prints of our landscape ods, and of a copy
// without the size of the page: the reason we write it (user decision, #827
// 11.12d). The log has the width and height of the pages, in points.
#[test]
fn libreoffice_prints_a_landscape_page_only_with_its_size() {
    let log = include_str!("files/libreoffice/page-orientation/log.json");
    let log: serde_json::Value = serde_json::from_str(log).unwrap();
    for (name, landscape) in [("written", true), ("without-size", false)] {
        let pages = log[name].as_array().unwrap();
        assert_eq!(pages.len(), 1, "{name}");
        let side = |index: usize| pages[0][index].as_f64().unwrap();
        assert_eq!(side(0) > side(1), landscape, "{name}");
        let book = format!("libreoffice/page-orientation/{name}.ods");
        assert_eq!(fixture(&book, 1), [Some(Landscape)], "{name}");
    }
}

// User decision (#827 11.12d): A4, and only where the orientation is given:
// without `paperSize` Excel and LibreOffice take Letter.
#[test]
fn an_xlsx_has_a_page_setup_only_with_an_orientation() {
    let parts = package::parts(&write(Format::Xlsx, &SHEETS));
    for (index, expected) in [
        "</sheetData></worksheet>",
        "</sheetData><pageSetup paperSize=\"9\" orientation=\"portrait\"/></worksheet>",
        "</sheetData><pageSetup paperSize=\"9\" orientation=\"landscape\"/></worksheet>",
        "</sheetData></worksheet>",
    ]
    .into_iter()
    .enumerate()
    {
        let part = format!("xl/worksheets/sheet{}.xml", index + 1);
        let (_, xml) = parts.iter().find(|(name, _)| *name == part).unwrap();
        assert!(xml.ends_with(expected), "{xml}");
    }
}

// The same decision: without the size of the page LibreOffice prints a
// landscape ods in portrait.
#[test]
fn an_ods_has_a_master_page_for_each_orientation_given() {
    let part = |file: &[u8], wanted: &str| {
        let parts = package::parts(file);
        let (_, xml) = parts.into_iter().find(|(name, _)| name == wanted).unwrap();
        xml
    };
    let none = part(&write(Format::Ods, &[("A", None)]), "styles.xml");
    assert!(!none.contains("page"), "{none}");
    let wide = write(Format::Ods, &[("A", None), ("B", Some(Landscape))]);
    let styles = part(&wide, "styles.xml");
    assert!(
        styles.contains(
            "fo:page-width=\"29.7cm\" fo:page-height=\"21cm\" style:print-orientation=\"landscape\""
        ),
        "{styles}"
    );
    assert_eq!(styles.matches("<style:master-page ").count(), 1);
    let content = part(&wide, "content.xml");
    assert_eq!(content.matches("style:master-page-name").count(), 1);
    let both = part(&write(Format::Ods, &SHEETS), "styles.xml");
    assert!(
        both.contains(
            "fo:page-width=\"21cm\" fo:page-height=\"29.7cm\" style:print-orientation=\"portrait\""
        ),
        "{both}"
    );
    assert_eq!(both.matches("<style:master-page ").count(), 2);
}
