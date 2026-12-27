//! The Number Formats that the writers accept are the ones Excel opens,
//! written as given (spec §5.3.1, #183, #67). The verdicts are those of
//! Excel 16.0.20625, one format per file.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, ErrorKind, Format, ReadOptions, Reader, Style, StyleFidelity, WriteOptions, Writer,
};

/// One format per line: format, what Excel does with it in xlsx and in xls,
/// and the text the xlsx shows (`make-fixtures.ps1`).
const VERDICTS: &str = include_str!("files/excel/number-format-verdicts.txt");

/// Refused although Excel opens them: dates in the codes of the Italian
/// interface, which show as `/02/giovedì` (spec §5.3.1), U+0001, which the
/// ABNF of [MS-XLS] 2.4.126 does not hold, and `[DBNum10]`, which is none of
/// `[DBNum1]` to `[DBNum4]`.
const REFUSED_THOUGH_OPENED: [&str; 8] = [
    "[DBNum10]0",
    "gg/mm/aaaa",
    "AAAA-MM-GG",
    "g/mm/aa",
    "gg mm aaaa",
    "mm/gg/aaaa",
    "gg\"/\"mm\"/\"aaaa",
    "0 \u{1}",
];

/// The formats of the verdicts that the writers take, or the ones they refuse.
fn formats(taken: bool) -> Vec<String> {
    VERDICTS
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let format = fields.next().unwrap().replace("\\u{1}", "\u{1}");
            let opened = fields.next().unwrap() == "opens" && fields.next().unwrap() == "opens";
            let kept = opened && !REFUSED_THOUGH_OPENED.contains(&format.as_str());
            (kept == taken).then_some(format)
        })
        .collect()
}

/// In a date the dot and the comma are text, which ods keeps.
#[test]
fn ods_keeps_the_dots_and_commas_of_a_date() {
    for (given, read) in [
        ("dd.mm.yyyy", r"dd\.mm\.yyyy"),
        ("d mmmm, yyyy", "d mmmm\", \"yyyy"),
    ] {
        assert_eq!(
            read_back(Format::Ods, given).as_deref(),
            Some(read),
            "{given}"
        );
    }
}

fn style(format: &str) -> Style {
    let mut style = Style::default();
    style.number_format = Some(format.into());
    style
}

fn writer(format: Format, fidelity: StyleFidelity) -> Writer<Vec<u8>> {
    let options = WriteOptions::default().style_fidelity(fidelity);
    Writer::create(Vec::new(), format, options).unwrap()
}

/// The Number Format of the first Cell of the file that `writer` makes with
/// one Cell of `number_format`.
fn read_back(format: Format, number_format: &str) -> Option<String> {
    let mut writer = writer(format, StyleFidelity::Approximate);
    let id = writer.add_style(style(number_format)).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new(1.5).with_style(id))], None)
        .unwrap();
    let file = Cursor::new(writer.finish().unwrap());
    let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let (_, cell) = row.cells().next().unwrap();
    let id = cell.style();
    reader.style(id).unwrap().number_format.clone()
}

#[test]
fn xls_and_xlsx_keep_what_excel_opens_as_given() {
    for format in [Format::Xls, Format::Xlsx] {
        for number_format in &formats(true) {
            assert_eq!(
                read_back(format, number_format).as_deref(),
                // The default Number Format is no attribute (spec §5.3).
                Some(number_format.as_str()).filter(|f| *f != "General"),
                "{format:?} {number_format}"
            );
        }
    }
}

#[test]
fn every_format_refuses_what_excel_does_not_show() {
    for format in [Format::Xls, Format::Xlsx, Format::Ods] {
        for number_format in &formats(false) {
            let error = writer(format, StyleFidelity::Approximate)
                .add_style(style(number_format))
                .unwrap_err();
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidValue,
                "{format:?} {number_format}"
            );
        }
    }
}

#[test]
fn a_date_in_italian_codes_names_the_ones_to_use() {
    let error = writer(Format::Xlsx, StyleFidelity::Approximate)
        .add_style(style("gg/mm/aaaa"))
        .unwrap_err();
    assert!(error.to_string().contains("dd/mm/yyyy"), "{error}");
}

#[test]
fn ods_takes_what_excel_opens() {
    for number_format in &formats(true) {
        writer(Format::Ods, StyleFidelity::Approximate)
            .add_style(style(number_format))
            .unwrap();
        // Strict refuses what ods cannot hold, with the usual error.
        if let Err(error) =
            writer(Format::Ods, StyleFidelity::Strict).add_style(style(number_format))
        {
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{number_format}");
        }
    }
}

/// ods translates the form Excel gives to a code.
#[test]
fn ods_translates_the_form_of_excel() {
    for (given, shown) in [
        ("YYYY-MM-DD HH:MM:SS", "yyyy-mm-dd hh:mm:ss"),
        ("[RED]0", "[Red]0"),
        ("D MMMM YYYY", "d mmmm yyyy"),
        ("hh:mm am/pm", "hh:mm AM/PM"),
        ("Dd", "dd"),
        ("yyy", "yyyy"),
        ("mmmmmm", "mmmm"),
        ("GENERAL", "General"),
        ("[HH]:MM", "[hh]:mm"),
        ("0 ]", "0 \\]"),
    ] {
        assert_eq!(
            read_back(Format::Ods, given),
            read_back(Format::Ods, shown),
            "{given}"
        );
    }
}
