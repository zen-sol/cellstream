//! Changing the Cells of an existing Workbook with the Editor (spec §6,
//! §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Read};

use cellstream::{
    ArrayKind, CellInput, Date, DateTime, Duration, EditOptions, Editor, ErrorKind, ErrorValue,
    Format, ReadOptions, Reader, Row, SaveOptions, SheetKind, SheetOptions, SheetSelector,
    SheetVisibility, Style, Value, WriteOptions, Writer, edit_path,
};

use crate::editor::files::fixture;
use crate::editor::{raw, same, with_part};

/// An xlsx with one Sheet of one row of Numbers, the first with a bold Style.
fn numbers() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    let bold = writer.add_style(bold).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(
            0,
            [
                (0, CellInput::new(1.0).with_style(bold)),
                (1, CellInput::new(2.0)),
                (2, CellInput::new(3.0)),
                (3, CellInput::new(4.0)),
            ],
            None,
        )
        .unwrap();
    writer.finish().unwrap()
}

fn open(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// The first row of the Sheet `sheet` of `file`, and its Reader.
fn first_row(file: Vec<u8>, sheet: usize) -> (Reader<Cursor<Vec<u8>>>, Row) {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    let row = reader.next_row().unwrap().unwrap().to_row();
    (reader, row)
}

// Spec §9.6: a new Value keeps the Style of the Cell; the last one counts.
#[test]
fn present_cells_take_the_new_values_and_keep_their_styles() {
    let mut editor = open(numbers());
    editor.set_cell(0, 3, CellInput::new(9.0)).unwrap();
    editor.set_cell(0, 0, CellInput::new(1.5)).unwrap();
    editor.set_cell(0, 1, CellInput::new(true)).unwrap();
    editor
        .set_cell(0, 2, CellInput::new(ErrorValue::Na))
        .unwrap();
    editor.set_cell(0, 3, CellInput::new(-8.0)).unwrap();
    let (reader, row) = first_row(save(editor), 0);
    assert_eq!(
        values(&row),
        [
            Value::Number(1.5),
            Value::Bool(true),
            Value::Error(ErrorValue::Na),
            Value::Number(-8.0),
        ]
    );
    let style = reader.style(row.get(0).unwrap().style()).unwrap();
    assert_eq!(style.font.bold, Some(true));
}

fn values(row: &Row) -> Vec<Value<'_>> {
    row.cells().map(|(_, cell)| cell.value()).collect()
}

// Spec §9.6 (user decision, D8): a date takes the default Number Format of
// its type only where the one of the Cell does not show it.
#[test]
fn a_date_takes_the_default_format_of_its_type_where_the_cell_shows_none() {
    let formats = [
        "General",
        "0.00",
        "yyyy-mm-dd",
        "h:mm",
        "yyyy-mm-dd",
        "[h]:mm",
        "yyyy-mm-dd hh:mm",
    ];
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let styles: Vec<_> = formats
        .iter()
        .map(|format| {
            let mut style = Style::default();
            style.font.italic = Some(true);
            style.number_format = Some((*format).to_owned());
            writer.add_style(style).unwrap()
        })
        .collect();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = styles
        .iter()
        .zip(0..)
        .map(|(&style, column)| (column, CellInput::new(1.0).with_style(style)));
    writer.add_row(0, cells, None).unwrap();
    let file = writer.finish().unwrap();

    let date = Date::new(2026, 12, 28).unwrap();
    let time = DateTime::new(date, 6, 30, 0, 0).unwrap();
    let span = Duration::from_micros(90_000_000_000);
    let mut editor = open(file);
    for (column, value) in [
        (0, Value::Date(date)),
        (1, Value::DateTime(time)),
        (2, Value::Date(date)),
        (3, Value::Date(date)),
        (4, Value::Duration(span)),
        (5, Value::Duration(span)),
        (6, Value::Date(date)),
    ] {
        editor.set_cell(0, column, CellInput::new(value)).unwrap();
    }
    let (reader, row) = first_row(save(editor), 0);
    assert_eq!(
        values(&row),
        [
            Value::Date(date),
            Value::DateTime(time),
            Value::Date(date),
            Value::Date(date),
            Value::Duration(span),
            Value::Duration(span),
            // Under a format kept with a time, the Reader gives midnight.
            Value::DateTime(DateTime::new(date, 0, 0, 0, 0).unwrap()),
        ]
    );
    let shown: Vec<_> = row
        .cells()
        .map(|(_, cell)| {
            let style = reader.style(cell.style()).unwrap();
            assert_eq!(style.font.italic, Some(true));
            style.number_format.clone().unwrap()
        })
        .collect();
    assert_eq!(
        shown,
        [
            "m/d/yyyy",
            "m/d/yyyy h:mm",
            "yyyy-mm-dd",
            "m/d/yyyy",
            "[h]:mm:ss",
            "[h]:mm",
            "yyyy-mm-dd hh:mm",
        ]
    );
}

// Spec §9.6: in the Date System of the file, also the 1904 one and that of an
// xlsx Strict.
#[test]
fn a_date_is_written_in_the_date_system_of_the_workbook() {
    for name in ["dates-1904.xlsx", "editing/strict.xlsx"] {
        let file = std::fs::read(fixture(name)).unwrap();
        let (_, before) = first_row(file.clone(), 0);
        let column = before.cells().next().unwrap().0;
        for date in [(1904, 1, 1), (2026, 12, 28)] {
            let date = Date::new(date.0, date.1, date.2).unwrap();
            let mut editor = open(file.clone());
            editor
                .set_cell(before.index(), column, CellInput::new(date))
                .unwrap();
            let (_, row) = first_row(save(editor), 0);
            assert_eq!(
                row.get(column).unwrap().value(),
                Value::Date(date),
                "{name}"
            );
        }
    }
    let mut editor = open(std::fs::read(fixture("dates-1904.xlsx")).unwrap());
    let date = Date::new(1903, 12, 31).unwrap();
    let error = editor.set_cell(0, 0, CellInput::new(date)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
}

// Spec §9.6 (user decision, Q15): the current Sheet is the first visible
// worksheet, and changes come in any order.
#[test]
fn the_changes_go_to_the_current_sheet() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    for (name, visibility) in [
        ("Hidden", SheetVisibility::Hidden),
        ("Shown", SheetVisibility::Visible),
    ] {
        let options = SheetOptions::default().visibility(visibility);
        writer.start_sheet(name, options).unwrap();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }
    let mut editor = open(writer.finish().unwrap());
    editor.set_cell(0, 0, CellInput::new(2.0)).unwrap();
    assert_eq!(editor.select_sheet("hidden").unwrap(), 0);
    editor.set_cell(0, 0, CellInput::new(3.0)).unwrap();
    assert_eq!(editor.select_sheet(1).unwrap(), 1);
    editor.set_cell(0, 0, CellInput::new(4.0)).unwrap();
    for missing in [SheetSelector::Index(2), SheetSelector::Name("None")] {
        let error = editor.select_sheet(missing).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
    let saved = save(editor);
    assert_eq!(
        first_row(saved.clone(), 0).1.get(0).unwrap().value(),
        Value::Number(3.0)
    );
    assert_eq!(
        first_row(saved, 1).1.get(0).unwrap().value(),
        Value::Number(4.0)
    );

    let mut editor = edit_path(fixture("sheet-kinds.xlsx"), EditOptions::default()).unwrap();
    let chart = editor
        .sheets()
        .iter()
        .position(|sheet| sheet.kind() != SheetKind::Worksheet)
        .unwrap();
    let error = editor.select_sheet(chart).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.6: errors on the value given come at once, and change nothing.
#[test]
fn what_cannot_be_written_is_refused_at_once() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let foreign = writer.add_style(Style::default()).unwrap();
    let file = numbers();
    let mut editor = open(file.clone());
    let early = Date::new(1899, 12, 31).unwrap();
    let refused = [
        (0, 0, CellInput::new(f64::NAN), ErrorKind::InvalidValue),
        (0, 0, CellInput::new(5e-324), ErrorKind::InvalidValue),
        (0, 0, CellInput::new(early), ErrorKind::InvalidValue),
        (
            0,
            0,
            CellInput::new(ErrorValue::Spill),
            ErrorKind::InvalidValue,
        ),
        (1_048_576, 0, CellInput::new(1.0), ErrorKind::LimitExceeded),
        (0, 16_384, CellInput::new(1.0), ErrorKind::LimitExceeded),
        (
            0,
            0,
            CellInput::new(1.0).with_style(foreign),
            ErrorKind::Usage,
        ),
        (
            0,
            0,
            CellInput::new(1.0)
                .with_formula("=1")
                .with_array_kind(ArrayKind::Classic),
            ErrorKind::UnsupportedFormat,
        ),
    ];
    for (row, column, cell, kind) in refused {
        let error = editor.set_cell(row, column, cell).unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.location().row(), Some(row));
    }
    assert!(same(&save(editor), &file));
}

/// A Worksheet part with `data` as the content of its `sheetData`, with a
/// prefix of its own and attributes that cellstream does not read.
fn sheet_xml(data: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <x:worksheet xmlns:x=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
         <x:sheetData>{data}</x:sheetData></x:worksheet>"
    )
}

// Spec §9.6: in a part that changes, only what has to; `cm` and `vm` are of
// the Value that goes.
#[test]
fn only_the_changed_cells_of_a_sheet_change() {
    let part = "xl/worksheets/sheet1.xml";
    let before = sheet_xml(
        "<x:row r=\"1\" odd='a \"b\"'>\
         <x:c r=\"A1\" t=\"str\" cm=\"1\" vm=\"2\" ph=\"1\">\n<x:v>old</x:v> \
         <x:extLst><x:ext uri=\"u\"/></x:extLst></x:c>\
         <x:c r=\"B1\" s=\"0\" t=\"inlineStr\"><x:is><x:r><x:t>old</x:t></x:r></x:is></x:c>\
         <x:c r=\"C1\"/><x:c><x:v>4</x:v></x:c></x:row>",
    );
    let mut editor = open(with_part(part, |_| before.clone()));
    editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
    editor.set_cell(0, 1, CellInput::new(false)).unwrap();
    editor.set_cell(0, 2, CellInput::new(3.0)).unwrap();
    editor.set_cell(0, 3, CellInput::new(5.0)).unwrap();
    let saved = save(editor);
    let after = sheet_xml(
        "<x:row r=\"1\" odd='a \"b\"'>\
         <x:c r=\"A1\" ph=\"1\"><x:v>1</x:v>\
         <x:extLst><x:ext uri=\"u\"/></x:extLst></x:c>\
         <x:c r=\"B1\" s=\"0\" t=\"b\"><x:v>0</x:v></x:c>\
         <x:c r=\"C1\"><x:v>3</x:v></x:c><x:c><x:v>5</x:v></x:c></x:row>",
    );
    assert_eq!(text(&saved, part), after);
    let old = with_part(part, |_| before.clone());
    let changed: Vec<_> = raw(&saved)
        .into_iter()
        .zip(raw(&old))
        .filter(|(one, other)| one != other)
        .map(|(one, _)| String::from_utf8(one.0).unwrap())
        .collect();
    assert_eq!(changed, [part]);
}

fn text(file: &[u8], part: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut text = String::new();
    zip.by_name(part)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

// Spec §9.6: what depends on the content of the file comes from `save`; the
// array Formulas are a box to come.
#[test]
fn a_cell_that_cannot_be_changed_yet_fails_the_saving() {
    let formula =
        sheet_xml("<x:row><x:c><x:f t=\"array\" ref=\"A1\">1+1</x:f><x:v>2</x:v></x:c></x:row>");
    let mut editor = open(with_part("xl/worksheets/sheet1.xml", |_| formula.clone()));
    editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat, "{error}");
    assert_eq!(error.location().sheet(), Some("Data"));
}

// Spec §9.6: missing rows and Cells are made in their place; an emptied Cell
// keeps its Style and one that is not there is not made; `dimension` and
// `spans` stay true.
#[test]
fn missing_rows_and_cells_are_made_in_their_place() {
    let part = "xl/worksheets/sheet1.xml";
    let sheet = |dimension: &str, data: &str| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <x:worksheet xmlns:x=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <x:dimension ref=\"{dimension}\"/>\
             <x:cols><x:col min=\"4\" max=\"4\" style=\"1\"/></x:cols>\
             <x:sheetData>{data}</x:sheetData></x:worksheet>"
        )
    };
    let before = sheet(
        "B2:C4",
        "<x:row r=\"2\" spans=\"2:3\"><x:c r=\"B2\"><x:v>1</x:v></x:c>\
         <x:c r=\"C2\" s=\"1\"><x:v>2</x:v></x:c><x:extLst/></x:row>\
         <x:row r=\"4\" spans=\"1:4\" s=\"1\" customFormat=\"1\"/>",
    );
    let mut editor = open(with_part(part, |_| before.clone()));
    for (row, column, number) in [
        (5, 1, 15.0),
        (0, 0, 10.0),
        (1, 3, 13.0),
        (1, 0, 11.0),
        (2, 3, 12.0),
        (3, 0, 14.0),
    ] {
        editor
            .set_cell(row, column, CellInput::new(number))
            .unwrap();
    }
    for (row, column) in [(1, 1), (1, 2), (8, 4), (3, 1)] {
        editor
            .set_cell(row, column, CellInput::new(Value::Empty))
            .unwrap();
    }
    let after = sheet(
        "A1:D6",
        "<x:row r=\"1\"><x:c r=\"A1\"><x:v>10</x:v></x:c></x:row>\
         <x:row r=\"2\"><x:c r=\"A2\"><x:v>11</x:v></x:c><x:c r=\"B2\"></x:c>\
         <x:c r=\"C2\" s=\"1\"></x:c><x:c r=\"D2\" s=\"1\"><x:v>13</x:v></x:c><x:extLst/></x:row>\
         <x:row r=\"3\"><x:c r=\"D3\" s=\"1\"><x:v>12</x:v></x:c></x:row>\
         <x:row r=\"4\" spans=\"1:4\" s=\"1\" customFormat=\"1\">\
         <x:c r=\"A4\" s=\"1\"><x:v>14</x:v></x:c></x:row>\
         <x:row r=\"6\"><x:c r=\"B6\"><x:v>15</x:v></x:c></x:row>",
    );
    assert_eq!(text(&save(editor), part), after);
}

// Spec §9.6: an empty `sheetData` takes the rows.
#[test]
fn a_sheet_without_rows_takes_new_cells() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let mut editor = open(writer.finish().unwrap());
    editor.set_cell(2, 1, CellInput::new(7.0)).unwrap();
    let (_, row) = first_row(save(editor), 0);
    assert_eq!(row.index(), 2);
    assert_eq!(row.get(1).unwrap().value(), Value::Number(7.0));
}

// Spec §9.6 (user decision, D9): a new Cell takes the Style of its row if the
// row has one, else that of its column.
#[test]
fn a_new_cell_takes_the_style_of_its_row_or_column() {
    let file = std::fs::read(fixture("editing/columns.xlsx")).unwrap();
    let date = Date::new(2026, 12, 28).unwrap();
    let mut editor = open(file);
    editor.set_cell(1, 1, CellInput::new(5.0)).unwrap();
    editor.set_cell(2, 2, CellInput::new(7.0)).unwrap();
    editor.set_cell(4, 1, CellInput::new(date)).unwrap();
    let mut reader = Reader::open(Cursor::new(save(editor)), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let row = row.to_row();
        for (column, cell) in row.cells() {
            cells.push((row.index(), column, cell.style()));
        }
    }
    let style = |row, column| {
        let at = |c: &&(u32, u16, _)| c.0 == row && c.1 == column;
        reader.style(cells.iter().find(at).unwrap().2).unwrap()
    };
    let (column, row, both) = (style(1, 1), style(2, 2), style(2, 1));
    assert_eq!(column.number_format.as_deref(), Some("0.00"));
    assert_ne!(column.fill, both.fill);
    assert_eq!(row.fill, both.fill);
    assert_ne!(row.number_format.as_deref(), Some("0.00"));
    let dated = style(4, 1);
    assert_eq!(dated.number_format.as_deref(), Some("m/d/yyyy"));
    assert_eq!(dated.fill, column.fill);
}

// Spec §10: the changes are in the Memory Budget; a Cell changed again does
// not count twice.
#[test]
fn the_changes_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1 << 20);
    let mut editor = Editor::open(Cursor::new(numbers()), options).unwrap();
    for _ in 0..100_000 {
        editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
    }
    let error = (0..100_000)
        .find_map(|row| editor.set_cell(row, 0, CellInput::new(1.0)).err())
        .unwrap();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
}
