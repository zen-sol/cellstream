//! The rows that the Editor adds at the end of a Sheet of an xls (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;
use std::path::Path;

use cellstream::{
    ArrayKind, CellInput, Date, EditOptions, Editor, ErrorKind, ReadOptions, RichText, SaveOptions,
    Style, TextRun, Value, WriteOptions,
};

use crate::editor_xls::{assert_cell_tables, records};

#[path = "common/files.rs"]
#[expect(dead_code, reason = "only `fixture`")]
mod files;

use files::fixture;

type Xls = Editor<Cursor<Vec<u8>>>;

/// [MS-XLS] 2.4.114 and 2.4.115: the records of a table.
const FEATURES: [u16; 2] = [0x0872, 0x0878];

fn open(file: &[u8]) -> Xls {
    Editor::open(Cursor::new(file.to_vec()), EditOptions::default()).unwrap()
}

fn saved(editor: Xls) -> Vec<u8> {
    let file = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_cell_tables(&file);
    file
}

fn editing(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/excel/editing");
    fs::read(dir.join(name)).unwrap()
}

fn one<'a>(column: u16, value: impl Into<Value<'a>>) -> [(u16, CellInput<'a>); 1] {
    [(column, CellInput::new(value))]
}

/// Each Cell of the first Sheet that has a Value or a Formula, as `A1=…`.
fn cells(file: &[u8]) -> Vec<String> {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(0).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            let at = cellstream::CellRange::new(row.index(), column, row.index(), column);
            let at = at.unwrap().to_string();
            let at = at.split(':').next().unwrap();
            let value = cell.value();
            match cell.formula() {
                Some(formula) => cells.push(format!("{at}={value:?} {formula}")),
                None if value != Value::Empty => cells.push(format!("{at}={value:?}")),
                None => {}
            }
        }
    }
    cells
}

/// The Style of the Cell at `row` and `column` of the first Sheet of `file`.
fn style(file: &[u8], row: u32, column: u16) -> Style {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(0).unwrap();
    loop {
        let next = reader.next_row().unwrap().unwrap().to_row();
        if next.index() == row {
            let style = next.get(column).unwrap().style();
            return reader.style(style).unwrap().clone();
        }
    }
}

fn bold() -> Style {
    let mut style = Style::default();
    style.font.bold = Some(true);
    style
}

fn italic() -> Style {
    let mut style = Style::default();
    style.font.italic = Some(true);
    style
}

/// An xls with 1 in A1 and 2 in A3, and what `more` adds.
fn written(more: impl FnOnce(&mut cellstream::xls::Writer<Vec<u8>>)) -> Vec<u8> {
    let options = WriteOptions::default();
    let mut writer = cellstream::xls::Writer::create(Vec::new(), options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, one(0, 1.0), None).unwrap();
    writer.add_row(2, one(0, 2.0), None).unwrap();
    more(&mut writer);
    writer.finish().unwrap()
}

#[test]
fn rows_go_after_the_last_one() {
    let file = written(|_| {});
    let mut editor = open(&file);
    editor
        .append_row([(0, CellInput::new("one")), (2, CellInput::new(3.0))])
        .unwrap();
    editor.append_row([]).unwrap();
    editor.append_row(one(1, true)).unwrap();
    assert_eq!(
        cells(&saved(editor)),
        [
            "A1=Number(1.0)",
            "A3=Number(2.0)",
            "A4=String(\"one\")",
            "C4=Number(3.0)",
            "B6=Bool(true)",
        ]
    );
}

// Spec §9.6 (12.0c, D18): the last row is that of the file with the other
// changes, in any order.
#[test]
fn the_other_changes_count_for_the_last_row() {
    let file = written(|_| {});
    let mut editor = open(&file);
    editor.append_row(one(0, 7.0)).unwrap();
    editor.set_cell(99, 0, CellInput::new(5.0)).unwrap();
    assert_eq!(cells(&saved(editor))[3], "A101=Number(7.0)");

    // The last row is emptied, and the added Cell goes where it was.
    let mut editor = open(&file);
    editor.append_row(one(0, 7.0)).unwrap();
    editor.set_cell(2, 0, CellInput::new(Value::Empty)).unwrap();
    assert_eq!(cells(&saved(editor)), ["A1=Number(1.0)", "A2=Number(7.0)"]);
}

// Spec §9.6: the rows with only Styles are filled and keep them; the Style of
// an added Cell goes over that of `set_style`, also given after.
#[test]
fn a_formatted_row_keeps_its_styles() {
    let file = written(|_| {});
    let mut editor = open(&file);
    editor.set_style("A4:C4".parse().unwrap(), &bold()).unwrap();
    let file = saved(editor);

    let mut editor = open(&file);
    let italic_id = editor.add_style(&italic()).unwrap();
    let cells_of_row = [
        (0, CellInput::new(1.0)),
        (1, CellInput::new("two").with_style(italic_id)),
        (3, CellInput::new(Value::Empty).with_style(italic_id)),
    ];
    editor.append_row(cells_of_row).unwrap();
    editor.set_style("A4".parse().unwrap(), &italic()).unwrap();
    let file = saved(editor);
    assert_eq!(cells(&file)[2..], ["A4=Number(1.0)", "B4=String(\"two\")"]);
    for column in [0, 1] {
        let font = style(&file, 3, column).font;
        assert_eq!((font.bold, font.italic), (Some(true), Some(true)));
    }
    assert_eq!(style(&file, 3, 2).font.bold, Some(true));
    assert_eq!(style(&file, 3, 3).font.italic, Some(true));
}

#[test]
fn an_added_cell_is_the_one_that_set_cell_makes() {
    let date = Date::new(2026, 12, 29).unwrap();
    let rich = RichText::new([TextRun::new("a "), TextRun::new("b")]);
    let row = || {
        [
            (0, CellInput::new(date)),
            (1, CellInput::new(Value::RichText(&rich))),
            (2, CellInput::new(2.0).with_formula("=1+1")),
            (
                3,
                CellInput::new(1.0)
                    .with_formula("=A1:A2")
                    .with_array_kind(ArrayKind::Dynamic),
            ),
            (4, CellInput::new("same")),
            (5, CellInput::new("same")),
        ]
    };
    let file = written(|_| {});
    let mut editor = open(&file);
    for (column, cell) in row() {
        editor.set_cell(3, column, cell).unwrap();
    }
    let changed = saved(editor);
    let mut editor = open(&file);
    editor.append_row(row()).unwrap();
    let added = saved(editor);
    assert_eq!(cells(&added), cells(&changed));
    assert_eq!(style(&added, 3, 0), style(&changed, 3, 0));
}

// Spec §9.6: a Cell that a merge further down covers is refused, the first one
// of the merge is not.
#[test]
fn a_covered_cell_is_refused() {
    let file = written(|writer| writer.merge_cells("B5:C6".parse().unwrap()).unwrap());
    let refused = |rows: &[u16]| {
        let mut editor = open(&file);
        for &column in rows {
            editor.append_row(one(column, 1.0)).unwrap();
        }
        let error = editor.save(Vec::new(), SaveOptions::default()).err()?;
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        Some((error.location().row(), error.location().column()))
    };
    assert_eq!(refused(&[0, 1]), None);
    assert_eq!(refused(&[0, 2]), Some((Some(4), Some(2))));
    assert_eq!(refused(&[0, 0, 1]), Some((Some(5), Some(1))));
}

// Spec §9.6: a merge that starts in an occupied row takes its rows.
#[test]
fn a_range_takes_its_rows_to_the_end() {
    let options = WriteOptions::default();
    let mut writer = cellstream::xls::Writer::create(Vec::new(), options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.merge_cells("A1:A3".parse().unwrap()).unwrap();
    writer.add_row(0, one(0, 1.0), None).unwrap();
    let file = writer.finish().unwrap();
    let mut editor = open(&file);
    editor.append_row(one(0, 7.0)).unwrap();
    assert_eq!(cells(&saved(editor))[1], "A4=Number(7.0)");
}

// Spec §9.6 (12.0c, D26): in xls a table is copied as it is, it does not grow
// and its Cells are Cells like the others.
#[test]
fn a_table_does_not_grow() {
    let features = |file: &[u8]| {
        let records = records(file).into_iter();
        records
            .filter(|r| FEATURES.contains(&r.1))
            .map(|r| r.2)
            .collect::<Vec<_>>()
    };
    let file = editing("table.xls");
    assert_ne!(features(&file).len(), 0);
    let before = cells(&file);
    let mut editor = open(&file);
    editor.append_row(one(0, 7.0)).unwrap();
    editor.set_cell(0, 0, CellInput::new("renamed")).unwrap();
    let added = saved(editor);
    assert_eq!(features(&added), features(&file));
    let after = cells(&added);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after[0], "A1=String(\"renamed\")");
    assert_eq!(after.last().unwrap(), "A4=Number(7.0)");

    // Excel opens a header that only the Cell changes.
    assert_eq!(features(&editing("x1-header.xls")), features(&file));
}

#[test]
fn a_row_that_cannot_be_added_leaves_nothing() {
    let file = written(|_| {});
    let mut editor = open(&file);
    let kind = |editor: &mut Xls, cells: [(u16, CellInput<'_>); 2]| {
        let error = editor.append_row(cells).unwrap_err();
        assert_eq!(error.location().row(), None);
        (error.kind(), error.location().column())
    };
    let number = || CellInput::new(1.0);
    let out = kind(&mut editor, [(1, number()), (1, number())]);
    assert_eq!(out, (ErrorKind::Usage, Some(1)));
    let out = kind(&mut editor, [(1, number()), (256, number())]);
    assert_eq!(out, (ErrorKind::LimitExceeded, Some(256)));
    let ranged = number()
        .with_formula("=A1:A2")
        .with_array_kind(ArrayKind::Classic)
        .with_array_range("B4:B5".parse().unwrap());
    let out = kind(&mut editor, [(0, number()), (1, ranged)]);
    assert_eq!(out, (ErrorKind::Usage, Some(1)));
    assert_eq!(cells(&saved(editor)), cells(&file));
}

// Spec §9.6: whether the grid has the rows is known only in `save`.
#[test]
fn rows_past_the_grid_are_an_error() {
    let file = written(|writer| writer.add_row(65_534, one(0, 3.0), None).unwrap());
    let mut editor = open(&file);
    editor.append_row(one(0, 1.0)).unwrap();
    assert_eq!(cells(&saved(editor))[3], "A65536=Number(1.0)");
    let mut editor = open(&file);
    editor.append_row(one(0, 1.0)).unwrap();
    editor.append_row([]).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    assert_eq!(error.location().sheet(), Some("Data"));
}

#[test]
fn a_failed_temporary_file_closes_the_editor() {
    let options = EditOptions::default().temp_dir("missing-directory");
    let file = fs::read(fixture("merged.xls")).unwrap();
    let mut editor = Editor::open(Cursor::new(file), options).unwrap();
    let error = editor.append_row(one(0, 1.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    let error = editor.set_cell(0, 0, CellInput::new(1.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.6, §10: the rows and their texts do not have to fit in the Memory
// Budget.
#[test]
fn the_rows_can_be_more_than_the_memory_budget() {
    let file = written(|_| {});
    let options = EditOptions::default().memory_budget(8 << 20);
    let mut editor = Editor::open(Cursor::new(file), options).unwrap();
    let text = |row: u32| format!("{row} {}", "long ".repeat(20));
    let rows = 20_000;
    for row in 3..3 + rows {
        let text = text(row);
        let mut cells = vec![(0, CellInput::new(&*text))];
        cells.extend((1..10).map(|column| (column, CellInput::new(f64::from(column) + 0.5))));
        editor.append_row(cells).unwrap();
    }
    let saved = saved(editor);
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(saved), options).unwrap();
    reader.select_sheet(0).unwrap();
    let mut last = 0;
    while let Some(row) = reader.next_row().unwrap() {
        last = row.index();
        if last >= 3 {
            let row = row.to_row();
            assert_eq!(row.get(0).unwrap().value(), Value::String(&text(last)));
            assert_eq!(row.get(9).unwrap().value(), Value::Number(9.5));
        }
    }
    assert_eq!(last, rows + 2);
}
