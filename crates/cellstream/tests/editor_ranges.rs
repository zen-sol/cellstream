//! Array Formulas, data tables, merged ranges and pivot tables under the
//! Editor (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, EditOptions, Editor, ErrorKind, ReadOptions, Reader, SaveOptions, Style, Value,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, with_part};

fn open(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

fn editing(name: &str) -> Vec<u8> {
    std::fs::read(fixture("editing").join(name)).unwrap()
}

/// The Formula and the Value of the Cell at `row` and `column` of the Sheet
/// `sheet` of `file`; none and Empty for a Cell that is not there.
fn cell(file: &[u8], sheet: usize, (row, column): (u32, u16)) -> (Option<String>, String) {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    while let Some(next) = reader.next_row().unwrap() {
        let next = next.to_row();
        if next.index() == row
            && let Some(cell) = next.get(column)
        {
            let formula = cell.formula().map(str::to_owned);
            return (formula, format!("{:?}", cell.value()));
        }
    }
    (None, format!("{:?}", Value::Empty))
}

fn value(value: impl Into<Value<'static>>) -> (Option<String>, String) {
    (None, format!("{:?}", value.into()))
}

/// Sets each of `cells` of the Sheet `sheet` of `file` and saves, which must
/// be refused at the Cell `at`, with `shown` in the message.
fn refused(file: &[u8], sheet: usize, at: (u32, u16), shown: &str) {
    for given in [Value::Number(1.0), Value::Empty] {
        let mut editor = open(file.to_vec());
        editor.select_sheet(sheet).unwrap();
        let name = editor.sheets()[sheet].name().to_owned();
        editor.set_cell(at.0, at.1, CellInput::new(given)).unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{at:?}");
        assert_eq!(error.location().sheet(), Some(name.as_str()));
        assert_eq!(error.location().row(), Some(at.0));
        assert_eq!(error.location().column(), Some(at.1));
        assert!(error.to_string().contains(shown), "{error}");
    }
}

// Spec §9.6: its first Cell replaces an array Formula, classic or dynamic, or
// a data table whole, and empties its other Cells.
#[test]
fn the_first_cell_replaces_the_whole_array() {
    let file = editing("arrays.xlsx");
    let mut editor = open(file.clone());
    editor.set_cell(0, 2, CellInput::new(7.0)).unwrap();
    editor.set_cell(0, 4, CellInput::new(Value::Empty)).unwrap();
    editor.set_cell(1, 7, CellInput::new(8.0)).unwrap();
    let saved = save(editor);
    assert_eq!(cell(&saved, 0, (0, 2)), value(7.0));
    assert_eq!(cell(&saved, 0, (1, 7)), value(8.0));
    for at in [(1, 2), (2, 2), (0, 4), (1, 4), (2, 4), (2, 7), (3, 7)] {
        assert_eq!(cell(&saved, 0, at), value(Value::Empty), "{at:?}");
    }
    for at in [(1, 0), (2, 0), (1, 6), (3, 6)] {
        assert_eq!(cell(&saved, 0, at), cell(&file, 0, at), "{at:?}");
    }
    // The Formula stays, without its Cached Result.
    let kept = (Some("=J1*5".to_owned()), format!("{:?}", Value::Empty));
    assert_eq!(cell(&saved, 0, (0, 7)), kept);
}

// Spec §9.6: another Cell of an array or of a data table is an error, also to
// empty it.
#[test]
fn another_cell_of_an_array_is_refused() {
    let file = editing("arrays.xlsx");
    refused(&file, 0, (1, 2), "C1:C3");
    refused(&file, 0, (2, 4), "E1:E3");
    refused(&file, 0, (3, 7), "H2:H4");
    // Also a Cell of the range that the file does not have, in its row or in
    // a row of its own.
    let file = sheet(
        "<row r=\"1\"><c r=\"A1\"><f t=\"array\" ref=\"A1:B2\">1</f><v>1</v></c></row>",
        "",
    );
    refused(&file, 0, (0, 1), "A1:B2");
    refused(&file, 0, (1, 1), "A1:B2");
    // With its first Cell changed too, the array is gone and they are Cells
    // like the others.
    let mut editor = open(file);
    editor.set_cell(1, 1, CellInput::new(5.0)).unwrap();
    editor.set_cell(0, 0, CellInput::new(4.0)).unwrap();
    let saved = save(editor);
    assert_eq!(cell(&saved, 0, (0, 0)), value(4.0));
    assert_eq!(cell(&saved, 0, (1, 1)), value(5.0));
}

// The arrays of a row and those of the rows after them, over the same columns.
#[test]
fn an_array_ends_with_its_last_row() {
    let file = sheet(
        "<row r=\"1\"><c r=\"B1\"><f t=\"array\" ref=\"B1:B1\">1</f></c></row>\
         <row r=\"2\"><c r=\"A2\"><f t=\"array\" ref=\"A2:C3\">1</f></c></row>\
         <row r=\"3\"><c r=\"C3\"><v>2</v></c></row>",
        "",
    );
    refused(&file, 0, (2, 2), "A2:C3");
}

/// Whether `file` takes `input` at `at`, with `shown` in the error if not.
fn takes(file: &[u8], at: (u32, u16), input: CellInput<'_>, shown: Option<&str>) {
    let mut editor = open(file.to_vec());
    editor.set_cell(at.0, at.1, input).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default());
    match shown {
        None => drop(saved.unwrap()),
        Some(shown) => {
            let error = saved.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
            assert_eq!(error.location().row(), Some(at.0));
            assert_eq!(error.location().column(), Some(at.1));
            assert!(error.to_string().contains(shown), "{error}");
        }
    }
}

// Spec §9.6: the header of a table says the names of its columns, which its
// Cells keep; its Style can change.
#[test]
fn the_header_of_a_table_is_kept() {
    let file = editing("table.xlsx");
    let header = Some("\"Totale\"");
    takes(&file, (0, 1), CellInput::new("Somma"), header);
    takes(&file, (0, 1), CellInput::new("totale"), header);
    takes(&file, (0, 1), CellInput::new(1.0), header);
    takes(&file, (0, 1), CellInput::new(Value::Empty), header);
    takes(
        &file,
        (0, 1),
        CellInput::new("Totale").with_formula("=A2"),
        header,
    );
    takes(&file, (0, 1), CellInput::new("Totale"), None);
    takes(&file, (0, 2), CellInput::new("Somma"), None);
    takes(&file, (1, 1), CellInput::new("Somma"), None);
    let mut editor = open(file);
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    editor.set_style("A1:B1".parse().unwrap(), &bold).unwrap();
    save(editor);
}

// Spec §9.6 (user decision, D20): the totals row takes what Excel opens.
#[test]
fn the_totals_row_of_a_table_takes_what_excel_opens() {
    // `Totale` in A3, and in B3 a sum.
    let file = editing("table-totals.xlsx");
    let label = Some("\"Totale\"");
    takes(&file, (2, 0), CellInput::new("Somma"), label);
    takes(&file, (2, 0), CellInput::new(1.0), label);
    takes(
        &file,
        (2, 0),
        CellInput::new("x").with_formula("=A2"),
        label,
    );
    takes(&file, (2, 0), CellInput::new("Totale"), None);
    takes(&file, (2, 0), CellInput::new(Value::Empty), None);
    takes(&file, (2, 1), CellInput::new(42.0), None);
    takes(&file, (2, 1), CellInput::new(true), None);
    takes(&file, (2, 1), CellInput::new("x"), None);
    takes(&file, (2, 1), CellInput::new(Value::Empty), None);
    let formula = CellInput::new(Value::Empty).with_formula("=B2");
    takes(&file, (2, 1), formula, Some("total"));
    let bare = changed_part(file.clone(), "xl/tables/table1.xml", |part| {
        part.replace(" totalsRowLabel=\"Totale\"", "")
    });
    takes(&bare, (2, 0), CellInput::new("Somma"), None);
    takes(&bare, (2, 0), CellInput::new(1.0), Some("text only"));
    takes(&bare, (2, 0), CellInput::new(true), Some("text only"));
    let custom = changed_part(file, "xl/tables/table1.xml", |part| {
        part.replace(
            "totalsRowFunction=\"sum\"/>",
            "totalsRowFunction=\"custom\"><totalsRowFormula>SUM(B2)*2</totalsRowFormula>\
             </tableColumn>",
        )
    });
    let same = CellInput::new(Value::Empty).with_formula("=SUM(B2)*2");
    takes(&custom, (2, 1), same, None);
    let other = CellInput::new(Value::Empty).with_formula("=SUM(B2)");
    takes(&custom, (2, 1), other, Some("total"));
}

/// An xlsx whose only Sheet has `rows` as its `<sheetData>`, then `after`.
fn sheet(rows: &str, after: &str) -> Vec<u8> {
    with_part("xl/worksheets/sheet1.xml", |_| {
        format!(
            "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData>{rows}</sheetData>{after}</worksheet>"
        )
    })
}

// Spec §9.6: a Cell covered by a merge is an error that names the one that
// shows, also to empty it; its Style can change.
#[test]
fn a_covered_cell_is_refused() {
    let file = sheet(
        "<row r=\"2\"><c r=\"B2\"><v>1</v></c><c r=\"C2\"/></row>",
        "<mergeCells count=\"2\"><mergeCell ref=\"E1\"/><mergeCell ref=\"B2:C3\"/></mergeCells>",
    );
    for at in [(1, 2), (2, 1), (2, 2)] {
        refused(&file, 0, at, "change B2");
    }
    let mut editor = open(file);
    editor.set_cell(1, 1, CellInput::new(2.0)).unwrap();
    editor.set_cell(0, 4, CellInput::new(3.0)).unwrap();
    editor.set_cell(1, 3, CellInput::new(4.0)).unwrap();
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    editor.set_style("B2:C3".parse().unwrap(), &bold).unwrap();
    assert_eq!(cell(&save(editor), 0, (1, 1)), value(2.0));
}

// Spec §9.6 (user decision, D15): a Cell of a pivot table, its filters
// included, is an error.
#[test]
fn a_cell_of_a_pivot_table_is_refused() {
    let file = editing("parts.xlsx");
    for at in [(0, 0), (1, 1), (3, 1)] {
        refused(&file, 1, at, "A1:B4");
    }
    let mut editor = open(file.clone());
    editor.select_sheet(1).unwrap();
    editor.set_cell(4, 0, CellInput::new(1.0)).unwrap();
    editor.set_cell(0, 2, CellInput::new(1.0)).unwrap();
    save(editor);
    // The same pivot lower, with two filters side by side ([ECMA-376-1]
    // §18.10.1.49; [MS-XLS] 2.2.5.4.10.1.3): they take A8:B8 and D8:E8.
    let moved = changed_part(file, "xl/pivotTables/pivotTable1.xml", |part| {
        part.replace(
            "<location ref=\"A1:B4\"",
            "<location ref=\"A10:B13\" rowPageCount=\"1\" colPageCount=\"2\"",
        )
    });
    for at in [(7, 0), (7, 1), (7, 3), (7, 4), (9, 0)] {
        refused(&moved, 1, at, "A10:B13");
    }
    let mut editor = open(moved);
    editor.select_sheet(1).unwrap();
    for (row, column) in [(6, 0), (8, 0), (7, 2), (7, 5)] {
        editor.set_cell(row, column, CellInput::new(1.0)).unwrap();
    }
    save(editor);
}
