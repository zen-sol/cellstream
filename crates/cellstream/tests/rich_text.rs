//! Rich Text: a String made of runs, each with its own Font (spec §5.1,
//! #827 11.9).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, Color, CsvOptions, Font, Format, ReadOptions, Reader, RichText, Script, Style,
    StyleFidelity, TextRun, Underline, Value, WriteOptions, Writer,
};

#[path = "common/dump.rs"]
mod dump;
#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures here")]
mod files;
#[path = "common/package.rs"]
mod package;

/// The runs of the Cells of the fixture `name`, a line each.
fn fixture_runs(name: &str) -> Vec<String> {
    let mut runs = Vec::new();
    let read = dump::dump(&files::fixture(name), ReadOptions::default(), |line| {
        runs.extend(line.strip_prefix("run 0 ").map(str::to_owned));
    });
    read.unwrap();
    runs
}

// §5.1, §9.1 (#827 11.9c): a file that Excel did not write reads as the copy
// that Excel saved of it, with the whole Font in every run.
#[test]
fn runs_read_as_in_the_copy_excel_saves() {
    let written = fixture_runs("rich-text-written.xlsx");
    assert_eq!(written, fixture_runs("rich-text-written-resaved.xlsx"));
    // Three Cells for each form of `scripts/rich_text_probes.py`.
    assert!(written.len() > 50, "{written:#?}");
}

// §5.1: what was typed in Excel, where a run formatted whole is the Style of
// the Cell and the first run gives the Cell its Font.
#[test]
fn the_runs_typed_in_excel_say_what_was_typed() {
    let runs = fixture_runs("rich-text.xlsx");
    insta::assert_snapshot!(runs.join("\n"));
}

// §9.2, §9.3 (#827 11.9d): the xls and the ods that Excel saves of the same
// Workbook say the same.
#[test]
fn the_xls_and_the_ods_of_excel_have_the_runs_of_its_xlsx() {
    let runs = fixture_runs("rich-text.xlsx");
    assert_eq!(fixture_runs("rich-text.xls"), runs);
    assert_eq!(fixture_runs("rich-text.ods"), runs);
}

// §5.1: a run without text is not read, also where Excel refuses the file
// (`generation-log-rich-text.json`, `emptyRun`).
#[test]
fn a_run_without_text_is_not_read() {
    for place in ["middle", "end"] {
        let path = files::fixture(&format!("rich-text-empty-run-{place}.xlsx"));
        let file = std::fs::read(path).unwrap();
        let text = (Some("abcd".to_owned()), false);
        assert_eq!(
            first_row(Format::Xlsx, file.clone(), 3),
            [text.clone(), text.clone(), text],
            "{place}"
        );
        assert_eq!(runs(file, 3), [None, None, None], "{place}");
    }
}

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

fn run(text: &str, font: impl FnOnce(&mut Font)) -> TextRun {
    let mut own = Font::default();
    font(&mut own);
    TextRun::new(text).with_font(own)
}

/// A red Arial of 20 points, bold, underlined, in superscript.
fn loud() -> Style {
    let mut style = Style::default();
    style.font.name = Some("Arial".into());
    style.font.size = Some(20.0);
    style.font.bold = Some(true);
    style.font.underline = Some(Underline::Double);
    style.font.color = Some(Color::rgb(0xFF, 0, 0));
    style.font.script = Some(Script::Superscript);
    style
}

/// A file with `cells` in A1, B1… and the Style `style` in all of them.
fn workbook(format: Format, style: Style, cells: &[&RichText]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
    let style = writer.add_style(style).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let cells = cells.iter().map(|&rich| CellInput::new(rich));
    writer.add_row(0, (0..).zip(cells), Some(style)).unwrap();
    writer.finish().unwrap()
}

/// The runs of the Cells of the first row of `file`.
fn runs(file: Vec<u8>, columns: u16) -> Vec<Option<RichText>> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let cells = (0..columns).map(|column| row.get(column).unwrap().rich_text());
    cells.collect()
}

// §5.1 (user decision, #827 11.9c): a run read says only what differs from
// the Font of its Cell, and a value takes away what the Cell has.
#[test]
fn the_runs_say_what_differs_from_the_cell() {
    let rich = RichText::new([
        TextRun::new(" as the Cell "),
        run("same", |font| *font = loud().font),
        run("not bold", |font| font.bold = Some(false)),
        run("no line", |font| font.underline = Some(Underline::None)),
        run("on the line", |font| font.script = Some(Script::Baseline)),
        run("all\r\n_x0041_ ", |font| {
            font.name = Some("Ünï & \"co\"".into());
            font.size = Some(10.3);
            font.bold = Some(false);
            font.italic = Some(true);
            font.underline = Some(Underline::SingleAccounting);
            font.strikethrough = Some(true);
            font.color = Some(Color::rgb(0, 0, 0));
            font.script = Some(Script::Subscript);
        }),
    ]);
    let mut expected = rich.runs().to_vec();
    expected[1].font = None;
    for format in [Format::Xls, Format::Xlsx, Format::Ods] {
        let mut expected = expected.clone();
        if format == Format::Ods {
            // §9.3: the lines end with a LF; the runs next to each other that
            // say the same are one, and an accounting underline is not there.
            let same = expected.remove(1).text;
            expected[0].text.push_str(&same);
            let all = expected.last_mut().unwrap();
            all.text = "all\n_x0041_ ".into();
            all.font.as_mut().unwrap().underline = Some(Underline::Single);
        }
        assert_eq!(
            runs(workbook(format, loud(), &[&rich]), 1),
            [Some(RichText::new(expected))],
            "{format:?}"
        );
    }
    // In a Cell without a Style, what says "no" says nothing.
    for (format, name, size) in [
        (Format::Xls, "Arial", 10.0),
        (Format::Xlsx, "Calibri", 11.0),
        (Format::Ods, "Liberation Sans", 10.0),
    ] {
        let nothing = RichText::new([
            run("a", |font| font.bold = Some(false)),
            run("b", |font| font.underline = Some(Underline::None)),
            run("c", |font| font.script = Some(Script::Baseline)),
            run("d", |font| {
                font.name = Some(name.into());
                font.size = Some(size);
            }),
        ]);
        let one = RichText::new([bold("one run")]);
        assert_eq!(
            runs(workbook(format, Style::default(), &[&nothing, &one]), 2),
            [None, Some(one)],
            "{format:?}"
        );
    }
}

/// The `<si>` elements of the Shared Strings Table of `file`, and its counts.
fn shared_strings(file: &[u8]) -> String {
    let parts = package::parts(file);
    let part = parts
        .into_iter()
        .find(|(name, _)| name == "xl/sharedStrings.xml");
    let (_, xml) = part.unwrap();
    xml[xml.find(" count").unwrap()..].to_owned()
}

// §9.1 (#827 11.9c), [ECMA-376-1] §18.4.4 r, §18.4.7 rPr: the elements in the
// order of Excel, each Font whole but that of a first run without one. The
// same text with other runs, or in a Cell with another Font, is another
// string; a run without text is not written, for Excel refuses the file.
#[test]
fn runs_go_to_the_shared_strings_table_with_their_whole_font() {
    let rich = RichText::new([
        TextRun::new("a "),
        TextRun::new(""),
        bold("<b>"),
        run("", |font| font.italic = Some(true)),
        TextRun::new("c"),
    ]);
    let plain = RichText::new([TextRun::new("a <b>c")]);
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let loud = writer.add_style(loud()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let cells = [
        CellInput::new(&rich),
        CellInput::new("a <b>c"),
        CellInput::new(&rich),
        CellInput::new(&rich).with_style(loud),
        CellInput::new(&plain),
    ];
    writer.add_row(0, (0..).zip(cells), None).unwrap();
    assert_eq!(
        shared_strings(&writer.finish().unwrap()),
        " count=\"5\" uniqueCount=\"4\">\
         <si><r><t xml:space=\"preserve\">a </t></r>\
         <r><rPr><b/><sz val=\"11\"/><rFont val=\"Calibri\"/></rPr><t>&lt;b&gt;</t></r>\
         <r><rPr><sz val=\"11\"/><rFont val=\"Calibri\"/></rPr><t>c</t></r></si>\
         <si><t>a &lt;b&gt;c</t></si>\
         <si><r><t xml:space=\"preserve\">a </t></r>\
         <r><rPr><b/><u val=\"double\"/><vertAlign val=\"superscript\"/><sz val=\"20\"/>\
         <color rgb=\"FFFF0000\"/><rFont val=\"Arial\"/></rPr><t>&lt;b&gt;</t></r>\
         <r><rPr><b/><u val=\"double\"/><vertAlign val=\"superscript\"/><sz val=\"20\"/>\
         <color rgb=\"FFFF0000\"/><rFont val=\"Arial\"/></rPr><t>c</t></r></si>\
         <si><r><t>a &lt;b&gt;c</t></r></si></sst>"
    );
}

/// The `text:p` elements of the Cells of `file`, an ods, a line each, and its
/// automatic styles from the first text style on.
fn spans(file: &[u8]) -> (Vec<String>, String) {
    let parts = package::parts(file);
    let (_, xml) = parts
        .into_iter()
        .find(|(name, _)| name == "content.xml")
        .unwrap();
    let cells = xml.split("office:value-type=\"string\">").skip(1);
    let cells = cells.map(|cell| cell.split("</table:").next().unwrap().to_owned());
    let styles = xml.split_once("<style:style style:name=\"T1\"");
    let styles = styles.map_or("", |(_, rest)| rest.split_once("</style:style>").unwrap().0);
    (cells.collect(), styles.to_owned())
}

// §9.3 (#827 11.9d), ODF 1.4 Part 3 §6.1.7, §6.1.2: a run is a `text:span`
// whose style has its whole Font, what it takes away from the Cell too, and
// one without a Font only its text; a line is a `text:p` of its own, and a
// space at the edge of a run is a `text:s`, that Excel and LibreOffice keep.
#[test]
fn the_runs_of_an_ods_are_spans_with_their_whole_font() {
    let rich = RichText::new([
        TextRun::new(" a "),
        TextRun::new(""),
        run("<b>\tc  \r", |font| font.bold = Some(false)),
        run("\n\n d", |font| font.bold = Some(false)),
        bold(""),
        TextRun::new("e"),
    ]);
    let one = "<text:span text:style-name=\"T1\">";
    let (cells, style) = spans(&workbook(Format::Ods, loud(), &[&rich, &rich]));
    let expected = format!(
        "<text:p><text:s/>a<text:s/>{one}&lt;b&gt;<text:tab/>c<text:s text:c=\"2\"/></text:span></text:p>\
         <text:p></text:p><text:p>{one}<text:s/>d</text:span>e</text:p>"
    );
    assert_eq!(cells, [&*expected, &*expected]);
    assert_eq!(
        style,
        " style:family=\"text\"><style:text-properties style:font-name=\"Arial\" \
         fo:font-size=\"20pt\" style:text-underline-style=\"solid\" \
         style:text-underline-type=\"double\" fo:color=\"#FF0000\" \
         style:text-position=\"super 58%\" fo:font-weight=\"normal\" \
         fo:font-style=\"normal\" style:text-line-through-style=\"none\"/>"
    );
    // What a Cell of the default Style has is said too.
    let (_, style) = spans(&workbook(
        Format::Ods,
        Style::default(),
        &[&RichText::new([bold("x")])],
    ));
    assert_eq!(
        style,
        " style:family=\"text\"><style:text-properties style:font-name=\"Liberation Sans\" \
         fo:font-size=\"10pt\" fo:font-weight=\"bold\" fo:font-style=\"normal\" \
         style:text-underline-style=\"none\" style:text-line-through-style=\"none\" \
         style:text-position=\"0% 100%\"/>"
    );
}

// §5.3, §8.2, §9.3: the Font of a run follows the Style Fidelity, and a
// refused row leaves no text style.
#[test]
fn a_refused_row_leaves_no_text_style_in_an_ods() {
    let line = RichText::new([run("x", |font| {
        font.underline = Some(Underline::SingleAccounting);
    })]);
    let options = WriteOptions::default().style_fidelity(StyleFidelity::Strict);
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let italic = RichText::new([run("x", |font| {
        font.italic = Some(true);
        font.name = Some("Nowhere".into());
    })]);
    let cells = [CellInput::new(&italic), CellInput::new(&line)];
    let error = writer.add_row(0, (0..).zip(cells), None).unwrap_err();
    assert_eq!(error.kind(), cellstream::ErrorKind::InvalidValue);
    assert_eq!(error.location().column(), Some(1));
    let one = RichText::new([bold("x")]);
    writer
        .add_row(0, [(0, CellInput::new(&one))], None)
        .unwrap();
    let file = writer.finish().unwrap();
    let content = &package::parts(&file)[3].1;
    assert!(!content.contains("Nowhere"), "{content}");
    assert_eq!(
        content.matches("style:family=\"text\"").count(),
        1,
        "{content}"
    );
    assert_eq!(runs(file, 1), [Some(one)]);
}

// §9.1: a String that spells the XML of a Rich Text is still a String.
#[test]
fn a_string_is_never_taken_for_a_rich_text() {
    let rich = RichText::new([TextRun::new("x")]);
    let cells = [
        CellInput::new(&rich),
        CellInput::new("<si><r><t>x</t></r></si>"),
        CellInput::new(&rich),
    ];
    let file = write(Format::Xlsx, WriteOptions::default(), &cells);
    let texts: Vec<_> = first_row(Format::Xlsx, file, 3)
        .into_iter()
        .map(|(text, _)| text.unwrap())
        .collect();
    assert_eq!(texts, ["x", "<si><r><t>x</t></r></si>", "x"]);
}

// §5.3, §9.1: the Font of a run has the limits of that of a Style, and an
// error leaves the Writer usable.
#[test]
fn the_font_of_a_run_is_checked_as_that_of_a_style() {
    use cellstream::ErrorKind::{InvalidValue, LimitExceeded};
    for format in [Format::Xls, Format::Xlsx, Format::Ods] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        let invalid = [
            (run("x", |font| font.size = Some(f64::NAN)), InvalidValue),
            (run("x", |font| font.size = Some(0.0)), InvalidValue),
            (
                run("x", |font| font.name = Some(String::new())),
                InvalidValue,
            ),
            (run("x", |font| font.name = Some("\0".into())), InvalidValue),
        ];
        // §9.3: the limits of Excel are not those of ods.
        let past = [
            (run("x", |font| font.size = Some(410.0)), LimitExceeded),
            (
                run("x", |font| font.name = Some("n".repeat(32))),
                LimitExceeded,
            ),
        ];
        let past = past.into_iter().filter(|_| format != Format::Ods);
        for (font, kind) in invalid.into_iter().chain(past) {
            let rich = RichText::new([TextRun::new("a"), font]);
            let error = writer
                .add_row(0, [(3, CellInput::new(&rich))], None)
                .unwrap_err();
            assert_eq!(error.kind(), kind, "{format:?} {rich:?}");
            assert_eq!(error.location().column(), Some(3), "{format:?} {rich:?}");
        }
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
        writer.finish().unwrap();
    }
}

/// A Rich Text of `count` runs, each of another size from `size` on.
fn sizes(count: u16, size: f64) -> RichText {
    RichText::new(
        (0..count).map(|index| run("x", |font| font.size = Some(size + f64::from(index) / 20.0))),
    )
}

// §8.2, §9.2, [MS-XLS] 2.5.129: an xls has 510 fonts, 4 of them fixed, those
// of the runs too; a refused row leaves none.
#[test]
fn a_refused_row_leaves_no_font_in_an_xls() {
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let (fits, too_many) = (sizes(506, 100.0), sizes(507, 20.0));
    for _ in 0..2 {
        let cells = [&fits, &too_many].map(CellInput::new);
        let error = writer.add_row(0, (0..).zip(cells), None).unwrap_err();
        assert_eq!(error.kind(), cellstream::ErrorKind::LimitExceeded);
        assert_eq!(error.location().column(), Some(1));
    }
    let cells = [CellInput::new(&fits), CellInput::new(&fits)];
    writer.add_row(0, (0..).zip(cells), None).unwrap();
    assert_eq!(
        runs(writer.finish().unwrap(), 2),
        [Some(fits.clone()), Some(fits)]
    );
}

// §9.2, [MS-XLS] 2.5.293: the Shared Strings Table goes on in Continue
// records after 8,224 bytes, wherever in a Rich Text that is.
#[test]
fn the_runs_of_an_xls_go_on_in_continue_records() {
    let rich = RichText::new([TextRun::new("ab"), bold("€"), TextRun::new("d"), bold("e")]);
    for length in 8_170..8_224 {
        let filler = "f".repeat(length);
        let cells = [
            CellInput::new(&*filler),
            CellInput::new(&rich),
            CellInput::new("end"),
        ];
        let file = write(Format::Xls, WriteOptions::default(), &cells);
        assert_eq!(runs(file, 3), [None, Some(rich.clone()), None], "{length}");
    }
}

// §9.2: the palette of an xls has 56 colours, and a run has no other place
// for its own: past them it has the nearest one.
#[test]
fn a_run_past_the_palette_of_an_xls_has_the_nearest_colour() {
    let red = |value| {
        run("x", |font| {
            font.color = Some(Color::rgb(value, 0, 0));
        })
    };
    let rich = RichText::new((0..=56).map(|index| red(index * 4)).chain([red(3)]));
    let mut expected = rich.runs().to_vec();
    expected[56] = red(55 * 4);
    expected[57] = red(4);
    assert_eq!(
        runs(workbook(Format::Xls, Style::default(), &[&rich]), 1),
        [Some(RichText::new(expected))]
    );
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
