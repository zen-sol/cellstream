//! Changing the Cells of an existing ods with the Editor (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeSet;
use std::io::Cursor;

use cellstream::{
    CellInput, Date, DateTime, Duration, EditOptions, Editor, ErrorKind, ErrorValue, Font, Format,
    ReadOptions, Reader, RichText, SaveOptions, SheetOptions, SheetVisibility, Style, TextRun,
    Value, WriteOptions, Writer,
};

use crate::editor::files::{files, fixture};
use crate::editor::{changed_part, same};

const CONTENT: &str = "content.xml";

pub(crate) fn open(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

pub(crate) fn try_save(editor: Editor<Cursor<Vec<u8>>>) -> cellstream::Result<Vec<u8>> {
    editor.save(Vec::new(), SaveOptions::default())
}

/// `file` with the Values of `cells` set in its first Sheet.
fn edited(file: Vec<u8>, cells: &[(u32, u16, Value<'_>)]) -> cellstream::Result<Vec<u8>> {
    let mut editor = open(file);
    for (row, column, value) in cells {
        editor.set_cell(*row, *column, CellInput::new(value.clone()))?;
    }
    try_save(editor)
}

/// The text of `content.xml` in `file`.
pub(crate) fn content(file: &[u8]) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    std::io::read_to_string(zip.by_name(CONTENT).unwrap()).unwrap()
}

/// An ods whose first Sheet, `Data`, has `rows` as its rows; its automatic
/// cell styles are `date`, `bold` and `time`.
pub(crate) fn ods(rows: &str) -> Vec<u8> {
    ods_table(&format!("<table:table-column/>{rows}"))
}

/// An ods whose first Sheet, `Data`, has `inner` as its content.
pub(crate) fn ods_table(inner: &str) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.start_sheet("Other", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    let styles = r#"
        <number:date-style style:name="D"><number:year number:style="long"/><number:text>-</number:text><number:month/></number:date-style>
        <number:time-style style:name="T" number:truncate-on-overflow="false"><number:hours/><number:text>:</number:text><number:minutes number:style="long"/></number:time-style>
        <style:style style:name="date" style:family="table-cell" style:data-style-name="D"/>
        <style:style style:name="time" style:family="table-cell" style:data-style-name="T"/>
        <style:style style:name="bold" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style>
        </office:automatic-styles>"#;
    changed_part(writer.finish().unwrap(), CONTENT, |xml| {
        let start = xml.find("<table:table ").unwrap();
        let end = xml.find("</table:table>").unwrap();
        let table = format!("<table:table table:name=\"Data\">{inner}");
        let xml = format!("{}{table}{}", &xml[..start], &xml[end..]);
        if xml.contains("<office:automatic-styles/>") {
            let styles = format!("<office:automatic-styles>{styles}");
            return xml.replace("<office:automatic-styles/>", &styles);
        }
        assert!(xml.contains("</office:automatic-styles>"));
        xml.replace("</office:automatic-styles>", styles)
    })
}

/// The first table of `file`, from its columns on.
fn table(file: &[u8]) -> String {
    let xml = content(file);
    let start = xml.find("<table:table ").unwrap();
    let end = xml.find("</table:table>").unwrap();
    let table = &xml[start..end];
    table[table.find('>').unwrap() + 1..].to_owned()
}

/// The rows of the first table of `file`, made by [`ods`].
pub(crate) fn rows(file: &[u8]) -> String {
    let table = table(file);
    table
        .strip_prefix("<table:table-column/>")
        .unwrap()
        .to_owned()
}

/// A Cell read: its row, its column, its Value and its Style.
pub(crate) type Read = (u32, u16, String, Style);

/// Every Cell of the Sheet `sheet`.
pub(crate) fn cells(file: &[u8], sheet: usize) -> Vec<Read> {
    let mut reader = Reader::open(Cursor::new(file.to_vec()), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut found = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let index = row.index();
        for (column, cell) in row.cells() {
            found.push((index, column, format!("{:?}", cell.value()), cell.style()));
        }
    }
    found
        .into_iter()
        .map(|(row, column, value, style)| {
            let style = reader.style(style).unwrap().clone();
            (row, column, value, style)
        })
        .collect()
}

/// The Cells of the first Sheet without their Styles.
fn values(file: &[u8]) -> Vec<(u32, u16, String)> {
    let cells = cells(file, 0).into_iter();
    cells
        .map(|(row, column, value, _)| (row, column, value))
        .collect()
}

fn number(n: f64) -> String {
    format!("{:?}", Value::Number(n))
}

pub(crate) const ONE: &str = r#"<table:table-cell office:value-type="float" office:value="1"><text:p>1</text:p></table:table-cell>"#;

// Spec §9.6: a new Value takes the place of the old one, and what no change
// touches stays as it was, byte for byte.
#[test]
fn a_present_cell_takes_a_new_value_and_the_rest_stays() {
    let file = ods(&format!(
        "<table:table-row>{ONE}<table:table-cell table:style-name=\"bold\" \
         office:value-type=\"percentage\" office:value=\"0.5\" calcext:value-type=\"percentage\" \
         table:content-validation-name=\"v\" xmlns:calcext=\"urn:org:documentfoundation:names:\
         experimental:calc:xmlns:calcext:1.0\"><text:p>50%</text:p></table:table-cell> \
         <!-- kept --></table:table-row>"
    ));
    let saved = edited(file.clone(), &[(0, 1, Value::Number(7.5))]).unwrap();
    let (before, after) = (content(&file), content(&saved));
    let old = before
        .find("<table:table-cell table:style-name=\"bold\"")
        .unwrap();
    assert_eq!(after[..old], before[..old]);
    let end = before.find(" <!-- kept -->").unwrap();
    assert!(after.ends_with(&before[end..]));
    assert_eq!(
        after[old..after.len() - (before.len() - end)],
        *"<table:table-cell table:style-name=\"bold\" table:content-validation-name=\"v\" \
          xmlns:calcext=\"urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0\" \
          office:value-type=\"float\" office:value=\"7.5\"><text:p/></table:table-cell>"
    );
}

const EMPTY: &str = "<table:table-cell/>";

fn a_number(n: &str) -> String {
    format!(
        "<table:table-cell office:value-type=\"float\" office:value=\"{n}\"><text:p/>\
         </table:table-cell>"
    )
}

// Spec §9.6: a repetition is divided around the changed Cells; each run
// keeps what it had.
#[test]
fn a_repeated_cell_is_divided_around_the_changed_ones() {
    let bold = |more: &str| format!("<table:table-cell table:style-name=\"bold\"{more}/>");
    let run = |n: u32| bold(&format!(" table:number-columns-repeated=\"{n}\""));
    let new = |n: &str| a_number(n).replace("-cell ", "-cell table:style-name=\"bold\" ");
    let row = |cells: &str| format!("<table:table-row>{cells}</table:table-row>");
    let gap = "<table:table-cell table:number-columns-repeated=\"2\"/>";
    let cases: [(&[u16], String); 5] = [
        (&[3], run(3) + &new("0") + &run(6)),
        (&[0], new("0") + &run(9)),
        (&[9], run(9) + &new("0")),
        (
            &[1, 2, 8],
            bold("") + &new("0") + &new("1") + &run(5) + &new("2") + &bold(""),
        ),
        (&[10, 13], run(10) + &a_number("0") + gap + &a_number("1")),
    ];
    for (columns, expected) in cases {
        let changes: Vec<_> = columns
            .iter()
            .zip(0_i32..)
            .map(|(&column, n)| (0, column, Value::Number(f64::from(n))))
            .collect();
        let saved = edited(ods(&row(&run(10))), &changes).unwrap();
        assert_eq!(rows(&saved), row(&expected), "{columns:?}");
    }
}

// Spec §9.6: the same for a repeated row, whose other copies stay whole.
#[test]
fn a_repeated_row_is_divided_around_the_changed_ones() {
    let row = |n: u32, cells: &str| {
        let repeated = match n {
            1 => String::new(),
            n => format!(" table:number-rows-repeated=\"{n}\""),
        };
        format!("<table:table-row table:style-name=\"ro1\"{repeated}>{cells}</table:table-row>")
    };
    let many = "<table:table-cell table:number-columns-repeated=\"3\"/>";
    let two = "<table:table-cell table:number-columns-repeated=\"2\"/>";
    let file = ods(&(row(1, ONE) + &row(100, &format!("{ONE}{many}"))));
    let set = |row, column, n| (row, column, Value::Number(n));
    let changes = [
        set(50, 1, 5.0),
        set(51, 0, 6.0),
        set(100, 3, 7.0),
        set(100, 5, 8.0),
    ];
    let saved = edited(file, &changes).unwrap();
    let expected = [
        row(1, ONE),
        row(49, &format!("{ONE}{many}")),
        row(1, &format!("{ONE}{}{two}", a_number("5"))),
        row(1, &format!("{}{many}", a_number("6"))),
        row(48, &format!("{ONE}{many}")),
        row(
            1,
            &format!("{ONE}{two}{}{EMPTY}{}", a_number("7"), a_number("8")),
        ),
    ];
    assert_eq!(rows(&saved), expected.concat());
}

// Spec §9.6: missing rows and Cells are made in their place, after the rows
// and before what follows them.
#[test]
fn missing_rows_and_cells_are_made_in_their_place() {
    let set = |row, column| (row, column, Value::Number(9.0));
    let nine = a_number("9");
    let row = |cells: &str| format!("<table:table-row>{cells}</table:table-row>");
    let header =
        |cells: &str| format!("<table:table-header-rows>{cells}</table:table-header-rows>");
    let after = "<table:named-expressions/>";
    let file = ods(&(header(&row(ONE)) + after));
    let saved = edited(file, &[set(0, 1), set(1, 0), set(4, 2)]).unwrap();
    let two = "<table:table-cell table:number-columns-repeated=\"2\"/>";
    let expected = [
        header(&row(&format!("{ONE}{nine}"))),
        row(&nine),
        format!("<table:table-row table:number-rows-repeated=\"2\">{EMPTY}</table:table-row>"),
        row(&format!("{two}{nine}")),
        after.to_owned(),
    ];
    assert_eq!(rows(&saved), expected.concat());

    // The last Cell of the grid, in a table without rows and in an empty row.
    for rows in ["", "<table:table-row/>"] {
        let saved = edited(ods(rows), &[set(0, 0), set(1_048_575, 16_383)]).unwrap();
        let expected = [(0, 0, number(9.0)), (1_048_575, 16_383, number(9.0))];
        assert_eq!(values(&saved), expected, "{rows:?}");
    }
}

// Spec §9.6: emptying leaves the Style, makes no Cell and divides no
// repetition for nothing.
#[test]
fn an_emptied_cell_keeps_its_style_and_a_missing_one_is_not_made() {
    let styled = ONE.replace("-cell ", "-cell table:style-name=\"bold\" ");
    let tail = "<table:table-row table:number-rows-repeated=\"1048575\"><table:table-cell \
                table:number-columns-repeated=\"16384\"/></table:table-row>";
    let file = ods(&format!(
        "<table:table-row>{styled}</table:table-row>{tail}"
    ));
    let empty = |row, column| (row, column, Value::Empty);
    let changes = [
        empty(0, 0),
        empty(0, 7),
        empty(9, 9),
        (3, 3, Value::String("")),
    ];
    let saved = edited(file, &changes).unwrap();
    let bold = "<table:table-row><table:table-cell table:style-name=\"bold\"/></table:table-row>";
    assert_eq!(rows(&saved), format!("{bold}{tail}"));
}

// Spec §9.6: every Value reads back, with the text rules of the Writer.
#[test]
fn every_value_reads_back() {
    let date = Date::new(2026, 12, 29).unwrap();
    let time = DateTime::new(date, 6, 30, 1, 0).unwrap();
    let rich = RichText::new([]);
    let values = [
        ("bold", Value::Number(-1.5e-7)),
        ("bold", Value::Bool(true)),
        ("bold", Value::Bool(false)),
        ("bold", Value::String(" a  <b>\t&\n\nc ")),
        ("bold", Value::Error(ErrorValue::Na)),
        ("date", Value::Date(date)),
        ("date", Value::DateTime(time)),
        (
            "time",
            Value::Duration(Duration::from_micros(90_000_000_000)),
        ),
        (
            "time",
            Value::Duration(Duration::from_micros(-90_000_000_000)),
        ),
        ("bold", Value::Number(0.0)),
    ];
    let row = values
        .each_ref()
        .map(|(style, _)| format!("<table:table-cell table:style-name=\"{style}\"/>"));
    let row = format!("<table:table-row>{}{ONE}</table:table-row>", row.concat());
    let mut changes: Vec<_> = (0..)
        .zip(&values)
        .map(|(column, (_, value))| (0, column, value.clone()))
        .collect();
    changes.push((0, 10, Value::RichText(&rich)));
    let saved = edited(ods(&row), &changes).unwrap();
    let read: Vec<_> = cells(&saved, 0).into_iter().map(|cell| cell.2).collect();
    let expected: Vec<_> = values
        .iter()
        .map(|(_, value)| format!("{value:?}"))
        .collect();
    assert_eq!(read, expected);
}

// Spec §9.6 (user decision, D9; tried in Excel and LibreOffice, 12.0c): a new
// Cell takes the default Style of its row, else that of its column.
#[test]
fn a_new_cell_takes_the_style_of_its_row_or_of_its_column() {
    let columns = "<table:table-column table:number-columns-repeated=\"2\"/>\
                   <table:table-column table:default-cell-style-name=\"bold\"/>";
    let row = "<table:table-row table:default-cell-style-name=\"date\">";
    let file = ods_table(&format!("{columns}{row}{ONE}</table:table-row>"));
    let day = Date::new(2026, 12, 29).unwrap();
    let changes = [
        (0, 2, Value::Date(day)),
        (1, 1, Value::Number(1.0)),
        (1, 2, Value::Number(2.0)),
    ];
    let saved = edited(file, &changes).unwrap();
    let styles: Vec<_> = cells(&saved, 0)
        .into_iter()
        .map(|(row, column, _, style)| (row, column, style.font.bold, style.number_format))
        .collect();
    let date = Some("yyyy-m".to_owned());
    assert_eq!(
        styles,
        [
            (0, 0, None, date.clone()),
            // Between the two, empty.
            (0, 1, None, date.clone()),
            (0, 2, None, date),
            (1, 1, None, None),
            (1, 2, Some(true), None),
        ]
    );

    // As Excel saves them: the Cells of the column without a Style too.
    let file = std::fs::read(fixture("editing/columns.ods")).unwrap();
    let column = cells(&file, 0)
        .into_iter()
        .find(|cell| cell.1 == 1)
        .unwrap()
        .3;
    let set = |row| (row, 1, Value::Number(3.0));
    let saved = edited(file, &[set(1), set(700)]).unwrap();
    let made: Vec<_> = cells(&saved, 0)
        .into_iter()
        .filter(|cell| cell.1 == 1 && (cell.0 == 1 || cell.0 == 700))
        .collect();
    assert_eq!(
        made,
        [
            (1, 1, number(3.0), column.clone()),
            (700, 1, number(3.0), column)
        ]
    );
}

// Spec §9.6 (user decision, D23): the comment, the shapes, the validation and
// the merge of a changed Cell stay; its text goes, the links in it too.
#[test]
fn what_is_anchored_to_a_changed_cell_stays() {
    let note = "<office:annotation><text:p>note</text:p></office:annotation>";
    let shape = "<draw:frame draw:name=\"chart\"><draw:object/><text:p/></draw:frame>";
    let merge = "table:number-columns-spanned=\"2\" table:number-rows-spanned=\"1\"";
    let file = |value: &str, text: &str, rest: &str| {
        let namespace = "xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\"";
        ods(&format!(
            "<table:table-row {namespace}><table:table-cell {merge}{value}>{note}{text}{shape}\
             {rest}</table:table-cell><table:covered-table-cell/></table:table-row>"
        ))
    };
    let old = file(
        " office:value-type=\"string\"",
        "<text:p>see <text:a>this</text:a></text:p>",
        "<text:p>and more</text:p>",
    );
    let saved = edited(old.clone(), &[(0, 0, Value::Number(2.0))]).unwrap();
    let number = " office:value-type=\"float\" office:value=\"2\"";
    assert_eq!(rows(&saved), rows(&file(number, "<text:p/>", "")));
    let saved = edited(old, &[(0, 0, Value::Empty)]).unwrap();
    assert_eq!(rows(&saved), rows(&file("", "", "")));
}

// The tables in the text of a shape are not rows of the Sheet.
#[test]
fn the_shapes_of_a_sheet_are_copied_with_their_tables() {
    let shapes = format!(
        "<table:shapes><draw:frame xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\">\
         <draw:text-box><table:table table:name=\"in\"><table:table-column/>\
         <table:table-row>{ONE}</table:table-row></table:table></draw:text-box></draw:frame>\
         </table:shapes>"
    );
    let table = |cell: &str| {
        format!("{shapes}<table:table-column/><table:table-row>{cell}</table:table-row>")
    };
    let saved = edited(ods_table(&table(ONE)), &[(0, 0, Value::Number(4.0))]).unwrap();
    assert!(content(&saved).contains(&table(&a_number("4"))));
}

// Spec §9.6: the changes go to the current Sheet, at first the first visible.
#[test]
fn the_changes_go_to_the_current_sheet_of_an_ods() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    for (name, visibility) in [
        ("Hidden", SheetVisibility::Hidden),
        ("Shown", SheetVisibility::Visible),
        ("Last", SheetVisibility::Visible),
    ] {
        let options = SheetOptions::default().visibility(visibility);
        writer.start_sheet(name, options).unwrap();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }
    let mut editor = open(writer.finish().unwrap());
    editor.set_cell(0, 0, CellInput::new(2.0)).unwrap();
    editor.select_sheet("last").unwrap();
    editor.set_cell(0, 0, CellInput::new(3.0)).unwrap();
    editor.select_sheet(0).unwrap();
    editor.set_cell(0, 0, CellInput::new(9.0)).unwrap();
    editor.set_cell(0, 0, CellInput::new(4.0)).unwrap();
    let saved = try_save(editor).unwrap();
    let first = |sheet| cells(&saved, sheet).remove(0).2;
    assert_eq!([first(0), first(1), first(2)], [4.0, 2.0, 3.0].map(number));
}

// Spec §9.6: errors on the value given come at once, and change nothing.
#[test]
fn what_an_ods_cannot_hold_is_refused_at_once() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    let foreign = writer.add_style(Style::default()).unwrap();
    let mut nameless = Font::default();
    nameless.name = Some(String::new());
    let rich = RichText::new([TextRun::new("a").with_font(nameless)]);
    let file = ods(&format!("<table:table-row>{ONE}</table:table-row>"));
    let mut editor = open(file.clone());
    let one = || CellInput::new(1.0);
    let spill = CellInput::new(ErrorValue::Spill);
    let rich = CellInput::new(Value::RichText(&rich));
    let refused = [
        (0, 0, CellInput::new(f64::NAN), ErrorKind::InvalidValue),
        (0, 0, CellInput::new("\u{1}"), ErrorKind::InvalidValue),
        (0, 0, spill, ErrorKind::InvalidValue),
        (1_048_576, 0, one(), ErrorKind::LimitExceeded),
        (0, 16_384, one(), ErrorKind::LimitExceeded),
        (0, 0, one().with_style(foreign), ErrorKind::Usage),
        (0, 0, one().with_formula("1+1"), ErrorKind::InvalidValue),
        (0, 0, rich, ErrorKind::InvalidValue),
    ];
    for (row, column, cell, kind) in refused {
        let error = editor.set_cell(row, column, cell).unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), Some(row));
        assert_eq!(error.location().column(), Some(column));
    }
    assert!(same(&try_save(editor).unwrap(), &file));
}

// Spec §9.6: a Value takes the place of a Formula: an Error Value is one.
#[test]
fn a_value_takes_the_place_of_a_formula() {
    let row = "<table:table-row><table:table-cell table:formula=\"of:=#N/A\" \
        office:value-type=\"error\" office:string-value=\"#N/A\"><text:p>#N/A</text:p>\
        </table:table-cell></table:table-row>";
    let saved = edited(ods(row), &[(0, 0, Value::Number(1.0))]).unwrap();
    assert!(values(&saved).contains(&(0, 0, number(1.0))));
    assert!(!rows(&saved).contains("#N/A"));
}

// Namespaces in XML: the part chooses its prefixes, and a new Value declares
// those that it misses.
#[test]
fn the_prefixes_of_the_part_are_kept() {
    let xml = |cells: &str| {
        format!(
            "<o:document-content xmlns:o=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\">\
             <o:body><o:spreadsheet><t:table t:name=\"Data\" \
             xmlns:t=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\"><t:table-column/>\
             {cells}</t:table></o:spreadsheet></o:body></o:document-content>"
        )
    };
    let cells = "<t:table-row t:number-rows-repeated='3'><t:table-cell \
                 t:number-columns-repeated='3' o:value-type=\"float\" o:value=\"1\"/></t:table-row>";
    let file = changed_part(ods(""), CONTENT, |_| xml(cells));
    let two = |row, column| (row, column, Value::String("two"));
    let saved = edited(file, &[two(1, 1), two(2, 4), two(5, 0)]).unwrap();
    let text = format!("{:?}", Value::String("two"));
    let mut expected: Vec<_> = (0..3)
        .flat_map(|row| (0..3).map(move |column| (row, column, number(1.0))))
        .collect();
    expected[4].2.clone_from(&text);
    expected.push((2, 4, text.clone()));
    expected.push((5, 0, text));
    assert_eq!(values(&saved), expected);
}

// Spec §9.6: the changes go through the encryption too.
#[test]
fn a_changed_ods_keeps_or_takes_a_password() {
    let file = ods(&format!("<table:table-row>{ONE}</table:table-row>"));
    let first = |file: &[u8]| {
        let options = ReadOptions::default().password("one");
        let mut reader = Reader::open(Cursor::new(file.to_vec()), options).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap().to_row();
        format!("{:?}", row.get(0).unwrap().value())
    };
    let mut editor = open(file);
    editor.set_cell(0, 0, CellInput::new(2.0)).unwrap();
    let options = SaveOptions::default().password("one");
    let sealed = editor.save(Vec::new(), options).unwrap();
    assert_eq!(first(&sealed), number(2.0));

    let open = || {
        let options = EditOptions::default().password("one");
        let mut editor = Editor::open(Cursor::new(sealed.clone()), options).unwrap();
        editor.set_cell(0, 0, CellInput::new(3.0)).unwrap();
        editor
    };
    assert_eq!(first(&try_save(open()).unwrap()), number(3.0));
    let options = SaveOptions::default().remove_password(true);
    let clear = open().save(Vec::new(), options).unwrap();
    assert_eq!(values(&clear), [(0, 0, number(3.0))]);
}

/// The Cells of the Sheet `sheet` that have a Formula or that an array Formula
/// gives their Value.
fn computed(file: &[u8], sheet: usize) -> BTreeSet<(u32, u16)> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut found = BTreeSet::new();
    while let Some(row) = reader.next_row().unwrap() {
        let row = row.to_row();
        for (column, cell) in row.cells() {
            if cell.has_formula() {
                found.insert((row.index(), column));
            }
            if let Some(range) = cell.array_range() {
                for row in range.first_row()..=range.last_row() {
                    let columns = range.first_column()..=range.last_column();
                    found.extend(columns.map(|column| (row, column)));
                }
            }
        }
    }
    found
}

// Spec §9.6: in the files of Excel and of LibreOffice a change touches its
// Cell alone, and takes the Cached Results away.
#[test]
fn a_change_leaves_every_other_cell_of_real_files() {
    let mut tried = 0;
    let dirs = [fixture(""), fixture("../libreoffice")];
    for path in dirs.iter().flat_map(|dir| files(dir, &["ods"])) {
        let file = std::fs::read(&path).unwrap();
        let Ok(editor) = Editor::open(Cursor::new(file.clone()), EditOptions::default()) else {
            continue;
        };
        for sheet in 0..editor.sheets().len() {
            // The Cached Results go: what they were is compared no more.
            let computed = computed(&file, sheet);
            let mut before = cells(&file, sheet);
            before.retain(|cell| !computed.contains(&(cell.0, cell.1)));
            let present = before.get(before.len() / 2).map(|cell| (cell.0, cell.1));
            for (row, column) in present.into_iter().chain([(2, 300), (100_000, 2)]) {
                let mut editor = open(file.clone());
                editor.select_sheet(sheet).unwrap();
                editor.set_cell(row, column, CellInput::new(77.0)).unwrap();
                let saved = match try_save(editor) {
                    Ok(saved) => saved,
                    // A Cell of a merge, of an array or of a pivot.
                    Err(error) => {
                        assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
                        continue;
                    }
                };
                let name = path.display();
                let at = |cell: &Read| (cell.0, cell.1) == (row, column);
                let mut after = cells(&saved, sheet);
                let place = after.iter().position(at).unwrap();
                let (.., value, style) = after.remove(place);
                assert_eq!(value, number(77.0), "{name}");
                if let Some((.., old)) = before.iter().find(|cell| at(cell)) {
                    assert!(style == *old, "{name} {sheet} {row} {column}");
                }
                // The Reader gives the empty Cells with a default Style of
                // their row or column only before a present one.
                let filled =
                    |cell: &Read| cell.2 != "Empty" && !computed.contains(&(cell.0, cell.1));
                after.retain(filled);
                let mut before = before.clone();
                before.retain(|cell| filled(cell) && !at(cell));
                assert!(after == before, "{name} {sheet} {row} {column}");
                tried += 1;
            }
        }
    }
    assert!(tried > 200, "{tried}");
}
