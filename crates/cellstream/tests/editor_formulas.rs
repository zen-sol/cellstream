//! Formulas and shared Formulas changed with the Editor (spec §5.2, §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, Date, EditOptions, Editor, ErrorKind, ErrorValue, Format, FormulaErrorReason,
    ReadOptions, Reader, Row, SaveOptions, Value, WriteOptions, Writer,
};

use crate::editor::with_part;

/// An xlsx with the Sheets `Data`, whose A1 to D1 are 1 to 4, and `Other`.
fn numbers() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = (0..4_u16).map(|c| (c, CellInput::new(f64::from(c) + 1.0)));
    writer.add_row(0, cells, None).unwrap();
    writer.start_sheet("Other", &[]).unwrap();
    writer.finish().unwrap()
}

fn open(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// The rows of the first Sheet of `file`.
fn rows(file: Vec<u8>) -> Vec<Row> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        rows.push(row.to_row());
    }
    rows
}

/// The Formula and the Value of every Cell of `row`.
fn cells(row: &Row) -> Vec<(Option<&str>, Value<'_>)> {
    row.cells()
        .map(|(_, cell)| (cell.formula(), cell.value()))
        .collect()
}

// Spec §5.2, §9.6: a new Formula takes its text and, if given, its Cached
// Result, in a Cell that is there or not.
#[test]
fn a_new_formula_is_written_with_its_cached_result() {
    let date = Date::new(2026, 12, 29).unwrap();
    let mut editor = open(numbers());
    let formulas = [
        (0, "=sum(B1:D1)", Value::Number(9.0)),
        (1, "=A2&\"\"", Value::String("")),
        (2, "=IFERROR(A1,\"<_x0041_>\")", Value::String("a & <b>")),
        (3, "=A1>0", Value::Bool(true)),
        (4, "=NA()", Value::Error(ErrorValue::Na)),
        (5, "=TODAY()", Value::Date(date)),
        (6, "=Other!A1+'Other'!B1+DATA!A1", Value::Empty),
    ];
    for (column, formula, value) in &formulas {
        editor
            .set_cell(
                0,
                *column,
                CellInput::new(value.clone()).with_formula(formula),
            )
            .unwrap();
    }
    editor
        .set_cell(
            2,
            0,
            CellInput::new(Value::Empty).with_formula("=LET(x,1,x)"),
        )
        .unwrap();
    let rows = rows(save(editor));
    assert_eq!(
        cells(&rows[0]),
        [
            (Some("=SUM(B1:D1)"), Value::Number(9.0)),
            (Some("=A2&\"\""), Value::String("")),
            (Some("=IFERROR(A1,\"<_x0041_>\")"), Value::String("a & <b>")),
            (Some("=A1>0"), Value::Bool(true)),
            (Some("=NA()"), Value::Error(ErrorValue::Na)),
            (Some("=TODAY()"), Value::Date(date)),
            (Some("=Other!A1+'Other'!B1+DATA!A1"), Value::Empty),
        ]
    );
    assert_eq!(cells(&rows[1]), [(Some("=LET(x,1,x)"), Value::Empty)]);
}

// Spec §9.6: what depends on the given value fails at once, also a Sheet
// that the Workbook does not have.
#[test]
fn a_formula_that_cannot_be_written_fails_at_once() {
    let mut editor = open(numbers());
    for (formula, reason) in [
        ("=SUM(", FormulaErrorReason::Syntax),
        ("=A1+Missing!A1", FormulaErrorReason::MissingSheet),
        ("=Data:Missing!A1", FormulaErrorReason::MissingSheet),
    ] {
        let cell = CellInput::new(Value::Empty).with_formula(formula);
        let error = editor.set_cell(3, 1, cell).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{formula}");
        assert_eq!(error.formula().unwrap().reason(), reason, "{formula}");
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), Some(3));
        assert_eq!(error.location().column(), Some(1));
    }
    // Nothing was changed.
    assert_eq!(rows(save(editor)).len(), 1);
}

/// An xlsx whose only Sheet has `rows` as its `<sheetData>`.
fn sheet(rows: &str) -> Vec<u8> {
    with_part("xl/worksheets/sheet1.xml", |_| {
        format!(
            "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData>{rows}</sheetData></worksheet>"
        )
    })
}

/// A shared Formula in A1:C2, with its master in A1, and another `si`.
fn shared() -> Vec<u8> {
    sheet(
        "<row r=\"1\">\
         <c r=\"A1\"><f t=\"shared\" ref=\"A1:C2\" si=\"0\">_xlfn.XLOOKUP(D1,$D$1,\"&lt;\")</f><v>1</v></c>\
         <c r=\"B1\"><f t=\"shared\" si=\"0\"/><v>2</v></c>\
         <c r=\"C1\" t=\"str\"><f t=\"shared\" si=\"0\" ca=\"1\"></f><v>x</v></c>\
         <c r=\"D1\"><f t=\"shared\" ref=\"D1:D2\" si=\"1\">A9</f></c></row>\
         <row r=\"2\"><c r=\"A2\"><f t=\"shared\" si=\"0\"/></c>\
         <c r=\"D2\"><f t=\"shared\" si=\"1\"/></c></row>",
    )
}

fn formulas(file: Vec<u8>) -> Vec<Vec<Option<String>>> {
    rows(file)
        .iter()
        .map(|row| {
            row.cells()
                .map(|(_, cell)| cell.formula().map(str::to_owned))
                .collect()
        })
        .collect()
}

// Spec §9.6: changing a Cell of a shared Formula, also its master, leaves the
// others right.
#[test]
fn the_others_of_a_shared_formula_keep_theirs() {
    let before = formulas(shared());
    assert_eq!(before[0][1].as_deref(), Some("=XLOOKUP(E1,$D$1,\"<\")"));
    for (row, column) in [(0, 0), (0, 1), (1, 0)] {
        let cell_of = |rows: &[Vec<Option<String>>]| {
            let mut rows = rows.to_vec();
            rows[row as usize][usize::from(column)] = None;
            rows
        };
        let mut editor = open(shared());
        editor.set_cell(row, column, CellInput::new(7.0)).unwrap();
        let after = formulas(save(editor));
        assert_eq!(after[row as usize][usize::from(column)], None);
        assert_eq!(cell_of(&after), cell_of(&before), "{row} {column}");
    }
    // A new Formula over the master.
    let mut editor = open(shared());
    let cell = CellInput::new(Value::Empty).with_formula("=1");
    editor.set_cell(0, 0, cell).unwrap();
    let after = formulas(save(editor));
    assert_eq!(after[0][0].as_deref(), Some("=1"));
    assert_eq!(after[0][1..], before[0][1..]);
    assert_eq!(after[1], before[1]);
    // Emptying it takes the Formula away.
    let mut editor = open(shared());
    editor.set_cell(0, 0, CellInput::new(Value::Empty)).unwrap();
    let after = rows(save(editor));
    assert_eq!(cells(&after[0])[0].1, Value::Number(2.0));
}

// Spec §9.6: what cannot be set right is refused, with the Cell and why.
#[test]
fn a_shared_formula_that_cannot_be_moved_is_refused() {
    for master in ["A1048576", "SUM("] {
        let file = sheet(&format!(
            "<row r=\"1\"><c r=\"A1\"><f t=\"shared\" ref=\"A1:A2\" si=\"0\">{master}</f></c></row>\
             <row r=\"2\"><c r=\"A2\"><f t=\"shared\" si=\"0\"/></c></row>"
        ));
        let mut editor = open(file);
        editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{master}");
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), Some(1));
        assert_eq!(error.location().column(), Some(0));
    }
}
