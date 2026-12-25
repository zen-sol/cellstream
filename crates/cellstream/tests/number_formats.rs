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

const OPENED: &[&str] = &[
    "DD/MM/YYYY",
    "dd/mm/yyyy",
    "YYYY-MM-DD HH:MM:SS",
    "HH:MM",
    "hh:mm AM/PM",
    "hh:mm am/pm",
    "[RED]0",
    "[Red]0",
    "[red]0",
    "0;0;0;[Red]@",
    "\"\"0",
    "0\"\"",
    "[$€-410] #,##0.00",
    "€ #,##0.00",
    "#,##0.00 €",
    "0 \"kg\"",
    "yyyy年m月",
    "D MMMM YYYY",
    "DDDD",
    "GENERAL",
    "general",
    "General",
    "0,00",
    "0.0.0",
    "[Blue][>5]0",
    "[>5][Blue]0",
    "[COLOR3]0",
    "[Color 3]0",
    "0E+00",
    "S",
    "ss.000",
    "[HH]:MM",
    "# ??/??",
    "yyyy\"/\"mm",
    "%0",
    "0%",
    "Dd",
    "mmmmmm",
    "yyy",
    "0 x",
    "@@",
    "0/0",
    "(0)",
    "+0",
    "0!",
    "0^2",
    "0&1",
    "0=1",
    "0<1",
    "0{1}",
    "0'a'",
    "0`",
    "0;[Red]-0",
    "0 ]",
    // Other forms Excel opens: letters that are no code, dates of the East
    // Asian and Buddhist calendars, colours and conditions after the content.
    "0 k",
    "0 à",
    "0 \\é",
    "0 |",
    "1/2",
    "0 0/1 x",
    ".",
    "%",
    "0[Red]",
    "[h][>5]",
    "[>5]0",
    "[h] h",
    "[m] m",
    "General x",
    "h:mm General",
    "h.",
    "yyyy ,",
    "@,",
    "@\\/",
    "@\"/\"@",
    // After an AM/PM Excel takes a `/`.
    "@ AM/PM/",
    "AM/PM /@",
    "[$]0",
    "ggge",
    "[$-411]ggge\"年\"m\"月\"d\"日\"",
    "aaaa",
    "e",
    "bb",
    "B2yyyy/mm/dd",
    "gg\"年\"m\"月\"",
    "Generall",
    "dd.mm.yyyy",
    "d mmmm, yyyy",
];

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

const REFUSED: &[&str] = &[
    "0.00 kg",
    "Standard",
    "E+00",
    "0e+00",
    "ss.0000",
    "\\",
    "0\\",
    "\"abc",
    "0_",
    "0*",
    "0;;;;@",
    "0 b",
    "0 n",
    "0 N",
    "0 [",
    "0 \"a",
    "0 é",
    "0 ñ",
    "0 ḋ",
    "n",
    "E",
    "yyyy B",
    "@y",
    "x/x",
    "@/",
    "/@",
    "@ / @",
    "0;0;0;@ / @",
    "@/ AM/PM",
    "0/",
    "E+0",
    "[h] [m]",
    "0;0;[>5]0",
    "0[Red][Blue]",
    "[ Red]0",
    "0 \u{1}",
    // Excel opens these as `/02/giovedì`: Italian codes for a date.
    "gg/mm/aaaa",
    "AAAA-MM-GG",
    "g/mm/aa",
    "gg mm aaaa",
    "mm/gg/aaaa",
    "gg\"/\"mm\"/\"aaaa",
];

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
        for number_format in OPENED {
            assert_eq!(
                read_back(format, number_format).as_deref(),
                // The default Number Format is no attribute (spec §5.3).
                Some(*number_format).filter(|f| *f != "General"),
                "{format:?} {number_format}"
            );
        }
    }
}

#[test]
fn every_format_refuses_what_excel_does_not_show() {
    for format in [Format::Xls, Format::Xlsx, Format::Ods] {
        for number_format in REFUSED {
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
    for number_format in OPENED {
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
