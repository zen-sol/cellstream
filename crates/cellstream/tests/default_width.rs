//! The default column width of a Sheet, read and written (spec §5.4, §9.1,
//! §9.2, §9.3; #827 11.3d, #175). The fixtures `default-width*` hold one form
//! per Sheet, and their log the pixels that Excel shows for each.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, ColumnWidths, ErrorKind, Format, ReadOptions, Reader, SheetOptions, WriteOptions,
    Writer, open_path,
};

#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures here")]
mod files;
#[path = "common/package.rs"]
mod package;

/// The most pixels of the API: 255 characters.
const MOST: u16 = 1790;

/// For each Sheet of the fixture `name`, what Excel shows, from the log: the
/// name of the Sheet and the pixels of columns A, B, C and the last one.
fn shown(name: &str) -> Vec<(String, Vec<u16>)> {
    let log = std::fs::read_to_string(files::fixture("generation-log-default-width.json"));
    let log = log.unwrap();
    let (_, sheets) = log.split_once(&format!("\"{name}\":")).unwrap();
    let (sheets, _) = sheets.split_once(']').unwrap();
    sheets
        .lines()
        .filter_map(|line| {
            let (sheet, widths) = line.split_once(" -\\u003e A, B, C and the last column: ")?;
            let (widths, _) = widths.split_once(" px")?;
            let sheet = sheet.trim().trim_start_matches('"').to_owned();
            let widths = widths.split(", ").map(|px| px.parse::<u16>().unwrap());
            Some((sheet, widths.collect()))
        })
        .collect()
}

/// The name and the widths of each Sheet of the fixture `name`.
fn read(name: &str) -> Vec<(String, ColumnWidths)> {
    let mut reader = open_path(files::fixture(name), ReadOptions::default()).unwrap();
    let sheets = reader.sheets().unwrap().iter();
    let names: Vec<String> = sheets.map(|sheet| sheet.name().to_owned()).collect();
    names
        .into_iter()
        .enumerate()
        .map(|(at, name)| {
            reader.select_sheet(at).unwrap();
            (name, reader.column_widths().unwrap())
        })
        .collect()
}

/// The pixels of `column` as Excel shows them: its own width, else the
/// default of the Sheet, else 64.
fn pixels(widths: &ColumnWidths, column: u16) -> u16 {
    widths
        .get_pixels(column)
        .or(widths.default_width_pixels())
        .unwrap_or(64)
}

/// The Sheets of `file` read as Excel shows those of `source`, but for the
/// Sheets of `except`.
fn reads_as_excel_shows(file: &str, source: &str, last: u16, except: &[&str]) {
    let shown = shown(source);
    let read = read(file);
    assert!(shown.len() > 10, "{file}");
    assert_eq!(shown.len(), read.len(), "{file}");
    // In the order of the Sheets: in ods Excel changes some of the names.
    for ((name, shown), (_, widths)) in shown.iter().zip(&read) {
        if except.contains(&name.as_str()) {
            continue;
        }
        let expected: Vec<u16> = shown.iter().map(|&px| px.min(MOST)).collect();
        let read: Vec<u16> = [0, 1, 2, last]
            .into_iter()
            .map(|column| pixels(widths, column))
            .collect();
        assert_eq!(read, expected, "{file}, {name}");
    }
}

fn default_of(widths: &[(String, ColumnWidths)], sheet: &str) -> Option<u16> {
    let found = widths.iter().find(|(name, _)| name == sheet);
    found.unwrap().1.default_width_pixels()
}

// Spec §9.1, [ECMA-376-1] §18.3.1.81 sheetFormatPr (user decision, 11.3d):
// `defaultColWidth` as the `width` of `<col>`, else `baseColWidth`; what
// cannot be read counts as not given.
#[test]
fn the_default_width_of_xlsx_is_the_one_excel_shows() {
    let (written, saved) = ("default-width-written.xlsx", "default-width.xlsx");
    // Excel hides every column for an empty `defaultColWidth`.
    reads_as_excel_shows(written, saved, 16_383, &["default empty"]);
    reads_as_excel_shows(saved, saved, 16_383, &[]);
    let widths = read(written);
    for (sheet, expected) in [
        ("none", None),
        ("base 8", None),
        ("base 10", Some(80)),
        ("default 0", Some(0)),
        ("default 9.140625", None),
        ("default 10.7109375", Some(75)),
        ("default empty", None),
        ("default text", None),
        ("default 9.140625, base 10", None),
        ("default text, base 10", Some(80)),
    ] {
        assert_eq!(default_of(&widths, sheet), expected, "{sheet}");
    }
}

// Spec §9.2, [MS-XLS] 2.4.89 DefColWidth, 2.4.98 DxGCol (user decision,
// 11.3d): `DxGCol` wins wherever it is, and of two records the last.
#[test]
fn the_default_width_of_xls_is_the_one_excel_shows() {
    let written = "default-width-xls.xls";
    // Excel drops the `ColInfo` of column B, which comes first here.
    reads_as_excel_shows(written, written, 255, &["def after the Cells"]);
    reads_as_excel_shows("default-width.xls", "default-width.xlsx", 255, &[]);
    reads_as_excel_shows("default-width-xls.xlsx", written, 255, &[]);
    let widths = read(written);
    for (sheet, expected) in [
        ("none", None),
        ("def 8", None),
        ("def 10", Some(80)),
        ("def 300", Some(MOST)),
        ("def 8, dx 0", Some(0)),
        ("def 8, dx 2340", None),
        ("dx 2742", Some(75)),
        ("def after the Cells", Some(152)),
        ("two dx", Some(140)),
    ] {
        assert_eq!(default_of(&widths, sheet), expected, "{sheet}");
    }
}

// Spec §9.3 (user decision, 11.3d): the last `table:table-column` (ODF 1.4
// Part 3 §9.1.6), if it ends with the grid and covers more than half of it.
// Excel saves the default it takes as the `defaultColWidth` of the xlsx.
#[test]
fn the_default_width_of_ods_follows_the_rule_of_excel() {
    let written = "default-width-ods.ods";
    // Spec §9.3 (Q11): columns that go past the grid are cut there, while
    // Excel ignores them.
    reads_as_excel_shows(written, written, 16_383, &["past the grid"]);
    reads_as_excel_shows("default-width.ods", "default-width.xlsx", 16_383, &[]);
    let (ods, xlsx) = (read(written), read("default-width-ods.xlsx"));
    for ((name, ods), (_, xlsx)) in ods.iter().zip(&xlsx) {
        let (ods, xlsx) = (ods.default_width_pixels(), xlsx.default_width_pixels());
        assert_eq!(ods, xlsx, "{name}");
    }
    assert_eq!(default_of(&ods, "8193 columns"), Some(113));
    assert_eq!(default_of(&ods, "8192 columns"), None);
    assert_eq!(default_of(&ods, "past the grid"), None);
    assert_eq!(default_of(&ods, "hidden at the end"), Some(0));
}

const FORMATS: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];

/// A Workbook of `format` with a Sheet of `options` and one Cell.
fn write<'a>(format: Format, options: impl Into<SheetOptions<'a>>) -> cellstream::Result<Vec<u8>> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default())?;
    writer.start_sheet("S", options)?;
    writer.add_row(0, [(0, CellInput::new(1.0))], None)?;
    writer.finish()
}

fn widths_of(file: Vec<u8>) -> ColumnWidths {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    reader.column_widths().unwrap()
}

// Spec §5.4: from 0 to 255 characters, back at the pixel; 0 hides the
// columns without a width of their own, 8.43 is as none.
#[test]
fn a_written_default_width_reads_back() {
    for format in FORMATS {
        for (chars, pixels) in [
            (0.0, Some(0)),
            (0.5, Some(6)),
            (8.43, None),
            (10.0, Some(75)),
            (255.0, Some(MOST)),
        ] {
            let file = write(format, SheetOptions::default().default_column_width(chars));
            let widths = widths_of(file.unwrap());
            assert_eq!(widths.default_width_pixels(), pixels, "{format:?}, {chars}");
        }
        let file = write(format, SheetOptions::default().default_column_width(10.0));
        assert_eq!(widths_of(file.unwrap()).default_width(), Some(10.0));
        assert_eq!(widths_of(write(format, &[]).unwrap()).default_width(), None);
    }
}

// Spec §5.4 (user decision, 11.3d): with a default, a column as wide as it
// is not written, one of 64 px is.
#[test]
fn a_column_is_written_when_it_differs_from_the_default() {
    let widths = [(0, 8.43), (1, 10.0), (2, 15.5), (3, 0.0)];
    for format in FORMATS {
        let options = SheetOptions::default()
            .column_widths(&widths)
            .default_column_width(10.0);
        let read = widths_of(write(format, options).unwrap());
        let shown: Vec<u16> = (0..6).map(|column| pixels(&read, column)).collect();
        assert_eq!(shown, [64, 75, 114, 0, 75, 75], "{format:?}");
        // In ods the columns of the default read as explicit too.
        if format != Format::Ods {
            assert_eq!(read.get_pixels(0), Some(64), "{format:?}");
            assert_eq!(read.get_pixels(1), None, "{format:?}");
        }
    }
}

// Spec §9.1, §9.3: the default comes before the `<cols>` in xlsx; in ods the
// columns without a width take the style of the default to the end of the
// grid.
#[test]
fn the_default_width_is_written_where_excel_reads_it() {
    let options = SheetOptions::default()
        .column_widths(&[(1, 15.5)])
        .default_column_width(10.0);
    let part = |format, name: &str| {
        let parts = package::parts(&write(format, options).unwrap());
        parts.into_iter().find(|(part, _)| part == name).unwrap().1
    };
    let sheet = part(Format::Xlsx, "xl/worksheets/sheet1.xml");
    let expected = "<sheetFormatPr defaultColWidth=\"10.7109375\" defaultRowHeight=\"15\"/>\
         <cols><col min=\"2\" max=\"2\" width=\"16.28515625\" customWidth=\"1\"/></cols>";
    assert!(sheet.contains(expected), "{sheet}");
    let content = part(Format::Ods, "content.xml");
    let expected = "<table:table-column table:style-name=\"co1\"/>\
         <table:table-column table:style-name=\"co2\"/>\
         <table:table-column table:style-name=\"co1\" table:number-columns-repeated=\"16382\"/>";
    assert!(content.contains(expected), "{content}");
}

// Spec §5.4: as the width of a column, and the Writer stays usable; a csv
// takes any.
#[test]
fn a_default_width_out_of_range_is_refused() {
    for wrong in [-1.0, 255.5, f64::NAN, f64::INFINITY] {
        let options = SheetOptions::default().default_column_width(wrong);
        for format in FORMATS {
            let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
            let error = writer.start_sheet("S", options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?}, {wrong}");
            writer.start_sheet("S", &[]).unwrap();
            writer.finish().unwrap();
        }
        write(Format::Csv, options).unwrap();
    }
}
