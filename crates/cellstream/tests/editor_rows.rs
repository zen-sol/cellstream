//! Rows added at the end of a Sheet with the Editor (spec §6, §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Read};

use cellstream::{
    ArrayKind, CellInput, Date, EditOptions, Editor, ErrorKind, ErrorValue, Font, Format,
    ReadOptions, Reader, RichText, SaveOptions, Script, Style, TextRun, Underline, Value,
    WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, same, with_part};

const SHEET: &str = "xl/worksheets/sheet1.xml";

fn open(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// An xlsx whose only Sheet has `rows` as its `<sheetData>`, then `after`.
fn sheet(rows: &str, after: &str) -> Vec<u8> {
    with_part(SHEET, |_| {
        format!(
            "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData>{rows}</sheetData>{after}</worksheet>"
        )
    })
}

fn part(file: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut text = String::new();
    zip.by_name(name)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// The Cells of the Sheet `sheet` of `file` with a Value or a Formula, such
/// as `A1=Number(1.0)`.
fn cells(file: &[u8], sheet: usize) -> Vec<String> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut found = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let row = row.to_row();
        for (column, cell) in row.cells() {
            if cell.value() != Value::Empty || cell.formula().is_some() {
                let letter = char::from(b'A' + u8::try_from(column).unwrap());
                let formula = cell.formula().unwrap_or_default();
                found.push(format!(
                    "{letter}{}{formula}={:?}",
                    row.index() + 1,
                    cell.value()
                ));
            }
        }
    }
    found
}

/// A Cell of column A with a Number.
fn number(value: f64) -> [(u16, CellInput<'static>); 1] {
    [(0, CellInput::new(value))]
}

/// The row, from 1, where a row added to `file` after `change` goes.
fn lands(file: Vec<u8>, change: impl Fn(&mut Editor<Cursor<Vec<u8>>>)) -> String {
    let mut editor = open(file);
    editor.append_row([(5, CellInput::new(-1.0))]).unwrap();
    change(&mut editor);
    let saved = save(editor);
    let cells = cells(&saved, 0);
    let at = cells.iter().find_map(|c| c.strip_suffix("=Number(-1.0)"));
    at.unwrap().to_owned()
}

// Spec §9.6: the rows go after the last one with a Value or a Formula, one
// without Cells stays blank, and those of each Sheet go on where they were.
#[test]
fn rows_go_after_the_last_one() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    for name in ["One", "Two"] {
        writer.start_sheet(name, &[]).unwrap();
        writer.add_row(0, number(1.0), None).unwrap();
    }
    let mut editor = open(writer.finish().unwrap());
    editor.append_row(number(2.0)).unwrap();
    editor.select_sheet(1).unwrap();
    editor.append_row(number(3.0)).unwrap();
    editor.select_sheet(0).unwrap();
    editor.append_row([]).unwrap();
    let two = [(0, CellInput::new(4.0)), (2, CellInput::new(5.0))];
    editor.append_row(two).unwrap();
    let saved = save(editor);
    assert_eq!(
        cells(&saved, 0),
        [
            "A1=Number(1.0)",
            "A2=Number(2.0)",
            "A4=Number(4.0)",
            "C4=Number(5.0)"
        ]
    );
    assert_eq!(cells(&saved, 1), ["A1=Number(1.0)", "A2=Number(3.0)"]);
    assert!(!part(&saved, SHEET).contains("r=\"3\""));
}

// Spec §9.6: `dimension` and `spans` stay true.
#[test]
fn the_dimension_and_the_spans_hold_the_new_cells() {
    let file = changed_part(sheet("", ""), SHEET, |text| {
        text.replace(
            "<sheetData>",
            "<dimension ref=\"A1:B2\"/><sheetData><row r=\"1\" spans=\"1:2\"><c><v>1</v></c></row>\
             <row r=\"2\" spans=\"1:2\"><c r=\"A2\" s=\"0\"/></row>",
        )
    });
    let mut editor = open(file);
    editor.append_row([(2, CellInput::new(5.0))]).unwrap();
    editor.append_row([]).unwrap();
    editor.append_row([(1, CellInput::new(6.0))]).unwrap();
    editor
        .append_row([(9, CellInput::new(Value::Empty))])
        .unwrap();
    let sheet = part(&save(editor), SHEET);
    assert!(sheet.contains("<dimension ref=\"A1:C4\"/>"), "{sheet}");
    assert!(
        sheet.contains("<row r=\"2\"><c r=\"A2\" s=\"0\"/><c r=\"C2\"><v>5</v></c></row>"),
        "{sheet}"
    );
    assert!(!sheet.contains("r=\"5\""), "{sheet}");
}

// Spec §9.6: only a Value or a Formula makes a row the last one, as the Reader
// gives them.
#[test]
fn a_row_with_only_styles_is_not_the_last_one() {
    let first = "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>";
    for (row, at) in [
        ("<c r=\"A5\" s=\"1\"/>", "F2"),
        ("<c r=\"A5\" t=\"s\"><v> </v></c>", "F2"),
        ("<c r=\"A5\" t=\"inlineStr\"><is><t/></is></c>", "F2"),
        ("<c r=\"A5\" t=\"inlineStr\"><is><t> </t></is></c>", "F6"),
        ("<c r=\"A5\" t=\"str\"><v></v></c>", "F6"),
        ("<c r=\"A5\"><f>1+1</f></c>", "F6"),
        ("<c><v>0</v></c>", "F6"),
    ] {
        let file = sheet(&format!("{first}<row r=\"5\">{row}</row>"), "");
        assert_eq!(lands(file, |_| ()), at, "{row}");
    }
    assert_eq!(lands(sheet("", ""), |_| ()), "F1");
}

// Spec §9.6 (user decision, D18): the rows start once every other change is
// made, in whatever order the calls come.
#[test]
fn the_other_changes_count_for_the_last_row() {
    let file = sheet(
        "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row><row r=\"4\"><c r=\"A4\"><v>1</v></c></row>",
        "",
    );
    let empty = |editor: &mut Editor<_>| editor.set_cell(3, 0, CellInput::new(Value::Empty));
    assert_eq!(lands(file.clone(), |_| ()), "F5");
    assert_eq!(lands(file.clone(), |editor| empty(editor).unwrap()), "F2");
    let at = lands(file.clone(), |editor| {
        editor.set_cell(99, 0, CellInput::new(1.0)).unwrap();
    });
    assert_eq!(at, "F101");
    // Styles alone are not a Value.
    let at = lands(file, |editor| {
        editor.set_style("A9:C9".parse().unwrap(), &bold()).unwrap();
        empty(editor).unwrap();
    });
    assert_eq!(at, "F2");
}

fn bold() -> Style {
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    bold
}

// Spec §9.6 (user decision, D18): a merge, an array Formula, a data table and
// a pivot table that start in the last row take their rows to the end.
#[test]
fn a_range_takes_its_rows_to_the_end() {
    let value = "<row r=\"10\"><c r=\"A10\"><v>1</v></c></row>";
    let merges = |ranges: &[&str]| {
        let merges = ranges.iter().map(|r| format!("<mergeCell ref=\"{r}\"/>"));
        format!("<mergeCells>{}</mergeCells>", merges.collect::<String>())
    };
    for (ranges, at) in [
        (&["A10:A12"][..], "F13"),
        // The second one starts in a row that the first takes.
        (&["B12:B14", "A10:A12"], "F15"),
        (&["A2:B4"], "F11"),
        // One further down does not count.
        (&["A12:B14"], "F11"),
        // One that starts above them ends below them (open question).
        (&["C9:C11"], "F12"),
    ] {
        assert_eq!(
            lands(sheet(value, &merges(ranges)), |_| ()),
            at,
            "{ranges:?}"
        );
    }
    for kind in ["array", "dataTable"] {
        let file = sheet(
            &format!("<row r=\"1\"><c r=\"A1\"><f t=\"{kind}\" ref=\"A1:B3\">1</f></c></row>"),
            "",
        );
        assert_eq!(lands(file.clone(), |_| ()), "F4");
        // Its first Cell replaces it whole.
        let at = lands(file, |editor| {
            editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
        });
        assert_eq!(at, "F2");
    }
    let file = std::fs::read(fixture("editing/arrays.xlsx")).unwrap();
    let at = lands(file, |editor| {
        // What is left are the results of the data table in H2:H4.
        editor.set_cell(3, 6, CellInput::new(Value::Empty)).unwrap();
    });
    assert_eq!(at, "F5");
}

/// The Sheet of a pivot table, on A1:B4 of the file, moved to `location`.
fn pivot(location: &str) -> Vec<u8> {
    let file = std::fs::read(fixture("editing/parts.xlsx")).unwrap();
    changed_part(file, "xl/pivotTables/pivotTable1.xml", |part| {
        part.replace("<location ref=\"A1:B4\"", &format!("<location {location}"))
    })
}

#[test]
fn a_pivot_table_takes_its_rows_to_the_end() {
    for (location, at) in [
        ("ref=\"A1:B9\"", "A10=Number(7.0)"),
        // The filters, in A4:B4, are the start of the one below.
        (
            "ref=\"A6:B9\" rowPageCount=\"1\" colPageCount=\"1\"",
            "A10=Number(7.0)",
        ),
    ] {
        let mut editor = open(pivot(location));
        editor.select_sheet(1).unwrap();
        editor.append_row(number(7.0)).unwrap();
        let cells = cells(&save(editor), 1);
        assert_eq!(cells.last().unwrap(), at, "{location}");
    }
}

// Spec §9.6: a Cell that a merge covers or of a pivot table is refused, where
// the rows meet one further down.
#[test]
fn an_added_cell_is_refused_like_a_changed_one() {
    let file = sheet(
        "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>",
        "<mergeCells><mergeCell ref=\"E9:F9\"/><mergeCell ref=\"A3:B4\"/></mergeCells>",
    );
    let refused = |file: &[u8], sheet: usize, rows: &[u16]| {
        let mut editor = open(file.to_vec());
        editor.select_sheet(sheet).unwrap();
        for &column in rows {
            editor.append_row([(column, CellInput::new(1.0))]).unwrap();
        }
        let error = editor.save(Vec::new(), SaveOptions::default()).err()?;
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        Some((error.location().row(), error.location().column()))
    };
    // The first Cell of the merge can take a Value.
    assert_eq!(refused(&file, 0, &[1, 0, 2]), None);
    assert_eq!(refused(&file, 0, &[1, 1]), Some((Some(2), Some(1))));
    assert_eq!(refused(&file, 0, &[1, 0, 0]), Some((Some(3), Some(0))));
    let file = pivot("ref=\"A6:B9\"");
    assert_eq!(refused(&file, 1, &[0, 2]), None);
    assert_eq!(refused(&file, 1, &[0, 1]), Some((Some(5), Some(1))));
}

/// The Style of the Cell at `row` and `column` of the first Sheet of `file`.
fn style(file: &[u8], row: u32, column: u16) -> Style {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    loop {
        let next = reader.next_row().unwrap().unwrap().to_row();
        if next.index() == row {
            let style = next.get(column).unwrap().style();
            return reader.style(style).unwrap().clone();
        }
    }
}

/// `=SORT(A1:A3)` as an array Formula alone in its Cell.
fn array(kind: ArrayKind) -> CellInput<'static> {
    let cell = CellInput::new(Value::Empty).with_formula("=SORT(A1:A3)");
    cell.with_array_kind(kind)
}

// Spec §9.6 (12.3f): an added row takes an array Formula alone in its Cell;
// with a range it is refused at once, as the row is not known (open question).
#[test]
fn an_added_row_takes_an_array_of_one_cell() {
    let mut editor = open(sheet("<row r=\"2\"><c r=\"A2\"><v>1</v></c></row>", ""));
    let ranged = array(ArrayKind::Classic).with_array_range("B3:B4".parse().unwrap());
    let error = editor.append_row([(1, ranged)]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(error.location().column(), Some(1));
    editor
        .append_row([
            (0, array(ArrayKind::Classic)),
            (1, array(ArrayKind::Dynamic)),
        ])
        .unwrap();
    let saved = save(editor);
    let mut reader = Reader::open(Cursor::new(&saved), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    reader.next_row().unwrap();
    let row = reader.next_row().unwrap().unwrap().to_row();
    let found = |column| {
        let cell = row.get(column).unwrap();
        cell.array_kind()
            .zip(cell.array_range().map(|r| r.to_string()))
    };
    assert_eq!(found(0), Some((ArrayKind::Classic, "A3:A3".to_owned())));
    assert_eq!(found(1), Some((ArrayKind::Dynamic, "B3:B3".to_owned())));
}

// Spec §9.6: the rows go below the range of a new array; the array of one is
// refused in a merge, also in its first Cell, and in a table that it grows.
#[test]
fn a_new_array_counts_for_the_added_rows() {
    let file = sheet("<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>", "");
    let landed = lands(file, |editor| {
        let cell = array(ArrayKind::Classic).with_array_range("C1:C4".parse().unwrap());
        editor.set_cell(0, 2, cell).unwrap();
    });
    assert_eq!(landed, "F5");
    let merged = sheet(
        "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>",
        "<mergeCells><mergeCell ref=\"A2:B2\"/></mergeCells>",
    );
    for (file, row) in [(merged, 1), (table("A1:B2"), 2), (table("A1:B5"), 2)] {
        let mut editor = open(file);
        editor.append_row([(0, array(ArrayKind::Classic))]).unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
        assert_eq!(error.location().row(), Some(row));
        assert_eq!(error.location().column(), Some(0));
    }
}

// Spec §9.6: a formatted row is filled and keeps its Style, one past it does
// not copy that of the row above; the Style of a Cell goes over the others.
#[test]
fn a_formatted_row_keeps_its_styles() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let bold = writer.add_style(bold()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let title = CellInput::new(1.0).with_style(bold);
    writer.add_row(0, [(0, title)], None).unwrap();
    for row in [1, 2] {
        let cell = CellInput::new(Value::Empty).with_style(bold);
        writer.add_row(row, [(0, cell)], None).unwrap();
    }
    let mut editor = open(writer.finish().unwrap());
    let mut italic = Style::default();
    italic.font.italic = Some(true);
    let italic = editor.add_style(&italic).unwrap();
    editor.append_row(number(2.0)).unwrap();
    let cells = [
        (0, CellInput::new(3.0).with_style(italic)),
        (1, CellInput::new(Value::Empty).with_style(italic)),
    ];
    editor.append_row(cells).unwrap();
    editor.append_row(number(4.0)).unwrap();
    let mut size = Style::default();
    size.font.size = Some(20.0);
    size.font.italic = Some(false);
    // Under the Style of the Cell, though it is given later.
    editor.set_style("A3:A3".parse().unwrap(), &size).unwrap();
    let saved = save(editor);
    let font = |row, column| style(&saved, row, column).font;
    assert_eq!(font(1, 0).bold, Some(true));
    assert_ne!(font(1, 0).italic, Some(true));
    assert_eq!(font(2, 0).bold, Some(true));
    assert_eq!(font(2, 0).italic, Some(true));
    assert_eq!(font(2, 0).size, Some(20.0));
    assert_eq!(font(2, 1).italic, Some(true));
    assert_ne!(font(3, 0).bold, Some(true));
}

/// A Rich Text whose runs say every property of a Font, or none.
fn rich() -> RichText {
    let mut whole = Font::default();
    whole.name = Some("Arial".to_owned());
    whole.size = Some(10.5);
    whole.bold = Some(false);
    whole.italic = Some(true);
    whole.underline = Some(Underline::DoubleAccounting);
    whole.strikethrough = Some(true);
    whole.color = Some("#C00010".parse().unwrap());
    whole.script = Some(Script::Subscript);
    let mut none = Font::default();
    none.underline = Some(Underline::None);
    none.script = Some(Script::Baseline);
    RichText::new([
        TextRun::new("a <").with_font(whole),
        TextRun::new(""),
        TextRun::new(" è "),
        TextRun::new("c").with_font(none),
        TextRun::new("d").with_font(Font::default()),
    ])
}

// Spec §9.6: an added Cell is as one that `set_cell` makes in its place.
#[test]
fn an_added_cell_is_the_one_that_set_cell_makes() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new("text"))], None)
        .unwrap();
    let file = writer.finish().unwrap();
    let rich = rich();
    let row = |bold| {
        vec![
            CellInput::new("text"),
            CellInput::new("new _x0041_ \r\n"),
            CellInput::new(Value::RichText(&rich)).with_style(bold),
            CellInput::new(-0.1),
            CellInput::new(true),
            CellInput::new(false),
            CellInput::new(ErrorValue::Div0),
            CellInput::new(Date::new(2026, 12, 29).unwrap()).with_style(bold),
            CellInput::new("").with_formula("=\"\""),
            CellInput::new("x").with_formula("=LET(x,1,x)"),
            CellInput::new(Value::Empty).with_formula("=A1"),
            CellInput::new(Value::Empty).with_style(bold),
            CellInput::new(Value::Empty),
            CellInput::new(Value::RichText(&rich)).with_formula("=A2"),
        ]
    };
    let mut set = open(file.clone());
    let style = set.add_style(&bold()).unwrap();
    for (column, cell) in (0..).zip(row(style)) {
        set.set_cell(1, column, cell).unwrap();
    }
    let mut added = open(file);
    let style = added.add_style(&bold()).unwrap();
    added.append_row((0..).zip(row(style))).unwrap();
    let (set, added) = (save(set), save(added));
    for name in [
        SHEET,
        "xl/sharedStrings.xml",
        "xl/styles.xml",
        "xl/workbook.xml",
    ] {
        assert_eq!(part(&added, name), part(&set, name), "{name}");
    }
    assert!(same(&added, &set));
}

// Spec §9.6: what is wrong with a row fails at once, and nothing of it is
// added.
#[test]
fn a_row_that_cannot_be_added_leaves_nothing() {
    let mut editor = open(sheet("", ""));
    let other = open(sheet("", "")).add_style(&bold()).unwrap();
    let one = || (0, CellInput::new(1.0));
    for (cell, kind) in [
        ((0, CellInput::new(1.0)), ErrorKind::Usage),
        ((3, CellInput::new(1.0).with_style(other)), ErrorKind::Usage),
        ((16_384, CellInput::new(1.0)), ErrorKind::LimitExceeded),
        ((3, CellInput::new(f64::NAN)), ErrorKind::InvalidValue),
        (
            (3, CellInput::new(1.0).with_formula("=Missing!A1")),
            ErrorKind::InvalidValue,
        ),
    ] {
        let column = cell.0;
        let error = editor.append_row([one(), cell]).unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), None);
        assert_eq!(error.location().column(), Some(column));
    }
    editor.append_row([one()]).unwrap();
    assert_eq!(cells(&save(editor), 0), ["A1=Number(1.0)"]);
}

// Spec §9.6: whether the grid has the rows is known only in `save`.
#[test]
fn rows_past_the_grid_are_an_error() {
    let file = sheet("<row r=\"1048575\"><c><v>1</v></c></row>", "");
    let mut editor = open(file);
    editor.append_row(number(1.0)).unwrap();
    editor.append_row([]).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    assert_eq!(error.location().sheet(), Some("Data"));
}

// Spec §8.2, §9.6: a temporary file that fails loses the rows, and nothing can
// be saved without them.
#[test]
fn a_failed_temporary_file_closes_the_editor() {
    let options = EditOptions::default().temp_dir("missing-directory");
    let mut editor = Editor::open(Cursor::new(sheet("", "")), options).unwrap();
    let error = editor.append_row(number(1.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    let error = editor.set_cell(0, 0, CellInput::new(1.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.6, §10: the rows and their texts do not have to fit in the Memory
// Budget; here the texts go to a table with a prefix.
#[test]
fn the_rows_can_be_more_than_the_memory_budget() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new("first"))], None)
        .unwrap();
    let table = "xl/sharedStrings.xml";
    let file = changed_part(writer.finish().unwrap(), table, |text| {
        text.replace("</", "</x:")
            .replace('<', "<x:")
            .replace("<x:/x:", "</x:")
            .replace("<x:?", "<?")
            .replace("xmlns=", "xmlns:x=")
    });
    let options = EditOptions::default().memory_budget(1 << 20);
    let mut editor = Editor::open(Cursor::new(file), options).unwrap();
    let text = |row: u32| format!("{row} {}", "long ".repeat(20));
    let rows = 20_000;
    for row in 1..=rows {
        let text = text(row);
        let cells = [(0, CellInput::new(&*text)), (1, CellInput::new("same"))];
        editor.append_row(cells).unwrap();
    }
    let saved = save(editor);
    let count = format!("uniqueCount=\"{}\"", rows + 2);
    assert!(part(&saved, table).contains(&count));
    let mut reader = Reader::open(Cursor::new(saved), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    reader.next_row().unwrap();
    for row in 1..=rows {
        let next = reader.next_row().unwrap().unwrap().to_row();
        assert_eq!(next.index(), row);
        assert_eq!(next.get(0).unwrap().value(), Value::String(&text(row)));
        assert_eq!(next.get(1).unwrap().value(), Value::String("same"));
    }
    assert!(reader.next_row().unwrap().is_none());
}

const TABLE: &str = "xl/tables/table1.xml";

/// `table.xlsx`, whose table is `range` and whose data end at row 2.
fn table(range: &str) -> Vec<u8> {
    let file = std::fs::read(fixture("editing").join("table.xlsx")).unwrap();
    let file = changed_part(file, SHEET, |sheet| {
        let start = sheet.find("<row r=\"3\"").unwrap();
        let end = sheet.find("</sheetData>").unwrap();
        format!("{}{}", &sheet[..start], &sheet[end..])
    });
    changed_part(file, TABLE, |part| {
        part.replace("ref=\"A1:B2\"", &format!("ref=\"{range}\""))
    })
}

/// The `ref`s of the table part of `file`: the table's and its filter's.
fn refs(file: &[u8]) -> Vec<String> {
    let part = part(file, TABLE);
    let found = part.split(" ref=\"").skip(1);
    found
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .collect()
}

/// The `ref`s after adding `rows`, each with a Number in the column given or
/// no Cell.
fn grown(file: Vec<u8>, rows: &[Option<u16>]) -> Vec<String> {
    let mut editor = open(file);
    for column in rows {
        let cells = column.map(|column| (column, CellInput::new(1.0)));
        editor.append_row(cells).unwrap();
    }
    refs(&save(editor))
}

/// `file` with a second table, of one column, in `range`, whose header is
/// `Other`.
fn beside(file: Vec<u8>, range: &str) -> Vec<u8> {
    let file = changed_part(file, "xl/worksheets/_rels/sheet1.xml.rels", |rels| {
        let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/table";
        let added =
            format!("<Relationship Id=\"rId9\" Type=\"{kind}\" Target=\"../tables/table2.xml\"/>");
        rels.replace("</Relationships>", &format!("{added}</Relationships>"))
    });
    let mut source = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..source.len() {
        target.raw_copy_file(source.by_index(i).unwrap()).unwrap();
    }
    let part = format!(
        "<table xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" id=\"2\" \
         displayName=\"Second\" ref=\"{range}\"><tableColumns count=\"1\">\
         <tableColumn id=\"1\" name=\"Other\"/></tableColumns></table>"
    );
    target
        .start_file(
            "xl/tables/table2.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    std::io::Write::write_all(&mut target, part.as_bytes()).unwrap();
    target.finish().unwrap().into_inner()
}

// Spec §9.6 (user decision, D19): tables side by side grow each for itself.
#[test]
fn tables_side_by_side_grow_each_for_itself() {
    let file = beside(table("A1:B2"), "D1:D2");
    let mut editor = open(file.clone());
    editor.append_row([(3, CellInput::new(1.0))]).unwrap();
    editor.append_row(number(1.0)).unwrap();
    editor.append_row([(3, CellInput::new(1.0))]).unwrap();
    let saved = save(editor);
    assert_eq!(refs(&saved), ["A1:B4", "A1:B4"]);
    assert!(part(&saved, "xl/tables/table2.xml").contains("ref=\"D1:D5\""));
    // One without rows of its own stays as it is.
    let mut editor = open(file.clone());
    editor.append_row(number(1.0)).unwrap();
    let saved = save(editor);
    let second = "xl/tables/table2.xml";
    assert_eq!(part(&saved, second), part(&file, second));
}

// Spec §9.6: an empty table says that its row is the one to insert into;
// grown, it has rows.
#[test]
fn a_grown_table_has_no_insert_row() {
    let empty = changed_part(table("A1:B2"), TABLE, |part| {
        part.replace(" totalsRowShown", " insertRow=\"1\" totalsRowShown")
    });
    let mut editor = open(empty);
    editor.append_row(number(1.0)).unwrap();
    let saved = save(editor);
    assert_eq!(refs(&saved), ["A1:B3", "A1:B3"]);
    assert!(!part(&saved, TABLE).contains("insertRow"));
}

// Spec §9.6: Excel opens no file whose table holds a merge, so a table that
// would take one, a pivot table or another table is refused.
#[test]
fn a_table_does_not_grow_over_a_merge() {
    let merged = changed_part(table("A1:B2"), SHEET, |sheet| {
        sheet.replace(
            "</sheetData>",
            "</sheetData><mergeCells count=\"1\"><mergeCell ref=\"A4:B4\"/></mergeCells>",
        )
    });
    let headerless = changed_part(
        beside(table("A1:B2"), "B4:B5"),
        "xl/tables/table2.xml",
        |p| p.replace(" ref=", " headerRowCount=\"0\" ref="),
    );
    for file in [merged, headerless] {
        let mut editor = open(file.clone());
        editor.append_row(number(1.0)).unwrap();
        let saved = save(editor);
        assert_eq!(refs(&saved), ["A1:B3", "A1:B3"]);
        let mut editor = open(file);
        editor.append_row(number(1.0)).unwrap();
        editor.append_row(number(1.0)).unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        assert_eq!(error.location().row(), Some(3));
        assert!(error.to_string().contains("Tabella1"), "{error}");
    }
}

// Spec §9.6 (user decision, D19): the rows right below a table grow it, down
// to the last one with a Cell in its columns.
#[test]
fn rows_right_below_a_table_grow_it() {
    let file = table("A1:B2");
    assert_eq!(grown(file.clone(), &[Some(0)]), ["A1:B3", "A1:B3"]);
    let rows = [Some(2), None, Some(1), Some(2), None];
    assert_eq!(grown(file.clone(), &rows), ["A1:B5", "A1:B5"]);
    assert_eq!(grown(file.clone(), &[Some(2), None]), ["A1:B2", "A1:B2"]);
    // Not by a set_cell, nor when what is below is taken.
    let mut editor = open(file.clone());
    editor.set_cell(2, 0, CellInput::new(1.0)).unwrap();
    editor.append_row(number(1.0)).unwrap();
    assert_eq!(refs(&save(editor)), ["A1:B2", "A1:B2"]);
    // Its empty rows are filled first.
    let long = table("A1:B5");
    assert_eq!(grown(long.clone(), &[Some(0); 3]), ["A1:B5", "A1:B5"]);
    assert_eq!(grown(long, &[Some(0); 4]), ["A1:B6", "A1:B6"]);
    // With the totals row it does not grow.
    let totals = std::fs::read(fixture("editing").join("table-totals.xlsx")).unwrap();
    assert_eq!(grown(totals, &[Some(0)]), ["A1:B3", "A1:B2"]);
}
