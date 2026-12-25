//! Rich Text: a String made of runs, each with its own Font (spec §5.1,
//! #827 11.9).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, CsvOptions, Font, Format, ReadOptions, Reader, RichText, TextRun, Value,
    WriteOptions, Writer,
};

const FORMATS: [Format; 4] = [Format::Csv, Format::Xls, Format::Xlsx, Format::Ods];

fn bold(text: &str) -> TextRun {
    let mut font = Font::default();
    font.bold = Some(true);
    TextRun::new(text).with_font(font)
}

fn write(format: Format, options: WriteOptions, cells: &[CellInput<'_>]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(0, (0..).zip(cells.iter().cloned()), None)
        .unwrap();
    writer.finish().unwrap()
}

/// The first row of `file`: the text of each Cell, `None` for one that is not
/// there or has no String, and whether it has a Formula.
fn first_row(format: Format, file: Vec<u8>, columns: u16) -> Vec<(Option<String>, bool)> {
    let options = ReadOptions::default().format(format);
    let mut reader = Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    (0..columns)
        .map(|column| match row.get(column) {
            Some(cell) => {
                let text = match cell.value() {
                    Value::String(text) => Some(text.to_owned()),
                    _ => None,
                };
                (text, cell.has_formula())
            }
            None => (None, false),
        })
        .collect()
}

// §5.1: the Value of a Cell with a Rich Text reads as its text; without any
// text it is an Empty Cell, as an empty String is.
#[test]
fn a_rich_text_reads_as_the_string_of_its_text() {
    let total = RichText::new([TextRun::new("Total "), bold("due")]);
    let empty = RichText::new([bold("")]);
    let cells = [
        CellInput::new(&total),
        CellInput::new(&empty),
        CellInput::new("end"),
    ];
    for format in FORMATS {
        let file = write(format, WriteOptions::default(), &cells);
        assert_eq!(
            first_row(format, file, 3),
            [
                (Some("Total due".into()), false),
                (None, false),
                (Some("end".into()), false)
            ],
            "{format:?}"
        );
    }
}

// §5.1 (user decision, #827 11.9b): as a Cached Result and in a csv a Rich
// Text is written as its plain text, byte for byte.
#[test]
fn a_cached_result_and_a_csv_take_the_plain_text() {
    let rich = RichText::new([bold("a"), TextRun::new("b\n"), bold("c")]);
    let empty = RichText::new([]);
    for format in FORMATS {
        let formula = |value: Value<'static>| CellInput::new(value).with_formula("=A9");
        let plain = [formula(Value::String("ab\nc")), formula(Value::String(""))];
        let runs = [
            CellInput::new(&rich).with_formula("=A9"),
            CellInput::new(&empty).with_formula("=A9"),
        ];
        assert!(
            write(format, WriteOptions::default(), &plain)
                == write(format, WriteOptions::default(), &runs),
            "{format:?}"
        );
    }
}

// §9.4: the options of a csv treat a Rich Text as the String it is.
#[test]
fn a_csv_escapes_the_text_of_a_rich_text() {
    let formula = RichText::new([TextRun::new("=1"), bold("+1")]);
    let options = WriteOptions::default().csv(CsvOptions::default().escape_formulas(true));
    let file = write(Format::Csv, options, &[CellInput::new(&formula)]);
    assert_eq!(file, b"'=1+1\r\n");
}

// §9.1, §9.2: the limit of a String is that of the whole text.
#[test]
fn the_runs_together_have_the_limit_of_a_string() {
    let half = "x".repeat(16_384);
    let rich = RichText::new([bold(&half), TextRun::new(&*half)]);
    for format in [Format::Xls, Format::Xlsx] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        for cell in [
            CellInput::new(&rich),
            CellInput::new(&rich).with_formula("=A9"),
        ] {
            let error = writer.add_row(0, [(0, cell)], None).unwrap_err();
            assert_eq!(error.kind(), cellstream::ErrorKind::LimitExceeded);
        }
    }
}
