//! Formulas, Cached Results, array Formulas, merged ranges and pivot tables of
//! an ods under the Editor (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    ArrayKind, CellInput, Date, EditOptions, Editor, ErrorKind, ErrorValue, Format, ReadOptions,
    Reader, SaveOptions, Style, Value, WriteOptions, Writer,
};

use crate::editor::changed_part;
use crate::editor::files::fixture;
use crate::editor_ods_cells::{ONE, cells, content, ods, ods_table, open, rows, try_save};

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

/// A Formula without its Cached Result.
fn bare(formula: &str) -> (Option<String>, String) {
    (Some(formula.to_owned()), format!("{:?}", Value::Empty))
}

fn with(formula: &str, value: impl Into<Value<'static>>) -> (Option<String>, String) {
    (Some(formula.to_owned()), format!("{:?}", value.into()))
}

/// An ods whose Sheets `Data` and `Other` hold a Formula each.
fn two_formulas() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    for (name, formula) in [("Data", "=1+1"), ("Other", "=Data!A1")] {
        writer.start_sheet(name, &[]).unwrap();
        let cells = [
            (0, CellInput::new(1.0)),
            (1, CellInput::new("two").with_formula(formula)),
        ];
        writer.add_row(0, cells, None).unwrap();
    }
    writer.finish().unwrap()
}

// Spec §9.6: a new Formula is written with the Cached Result given, in the
// Cell; the old ones go.
#[test]
fn a_new_formula_is_written_with_its_cached_result() {
    let mut editor = open(two_formulas());
    let number = CellInput::new(2.0).with_formula("=Other!A1*2");
    editor.set_cell(1, 0, number).unwrap();
    let text = CellInput::new("").with_formula("=\"\"");
    editor.set_cell(1, 1, text).unwrap();
    let date = Date::new(2026, 12, 29).unwrap();
    let date_cell = CellInput::new(date).with_formula("=TODAY()");
    editor.set_cell(1, 2, date_cell).unwrap();
    let empty = CellInput::new(Value::Empty).with_formula("=A1");
    editor.set_cell(1, 3, empty).unwrap();
    let saved = try_save(editor).unwrap();
    assert_eq!(cell(&saved, 0, (1, 0)), with("=Other!A1*2", 2.0));
    assert_eq!(cell(&saved, 0, (1, 1)), with("=\"\"", ""));
    assert_eq!(cell(&saved, 0, (1, 2)), with("=TODAY()", date));
    assert_eq!(cell(&saved, 0, (1, 3)), bare("=A1"));
    assert_eq!(cell(&saved, 0, (0, 1)), bare("=1+1"));
    assert_eq!(cell(&saved, 1, (0, 1)), bare("=Data!A1"));
}

// Spec §9.6: what a Formula gets wrong fails at once.
#[test]
fn a_formula_that_cannot_be_written_fails_at_once() {
    let mut editor = open(two_formulas());
    let formula = |text| CellInput::new(Value::Empty).with_formula(text);
    let kind = CellInput::new(1.0).with_array_kind(ArrayKind::Classic);
    let range = formula("=A1").with_array_range("C4:D5".parse().unwrap());
    let elsewhere = formula("=A1")
        .with_array_kind(ArrayKind::Classic)
        .with_array_range("A1:D5".parse().unwrap());
    let refused = [
        (formula("=Nope!A1"), ErrorKind::InvalidValue),
        (formula("=1+"), ErrorKind::InvalidValue),
        (formula("=Table1[Column]"), ErrorKind::InvalidValue),
        (formula("=[1]Data!A1"), ErrorKind::InvalidValue),
        (kind, ErrorKind::Usage),
        (range, ErrorKind::Usage),
        (elsewhere, ErrorKind::InvalidValue),
    ];
    for (input, kind) in refused {
        let error = editor.set_cell(3, 2, input).unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), Some(3));
        assert_eq!(error.location().column(), Some(2));
    }
}

// Spec §9.6: a change takes the Cached Result of every Formula away, also in
// repeated Cells and rows; what is around it stays.
#[test]
fn a_changed_value_takes_every_cached_result_away() {
    let annotation = "<office:annotation><text:p>note</text:p></office:annotation>";
    let formula = "of:=1+1";
    let kept = format!(
        "<table:table-row><table:table-cell table:style-name=\"bold\" \
         table:formula=\"{formula}\" office:value-type=\"string\">{annotation}<text:p>two</text:p>\
         </table:table-cell></table:table-row>"
    );
    let repeated = format!(
        "<table:table-row table:number-rows-repeated=\"3\"><table:table-cell \
         table:formula=\"{formula}\" table:number-columns-repeated=\"2\" \
         office:value-type=\"float\" office:value=\"2\"><text:p>2</text:p></table:table-cell>\
         {ONE}</table:table-row>"
    );
    let file = ods(&format!("{kept}{repeated}"));
    let mut editor = open(file);
    editor.set_cell(9, 0, CellInput::new(5.0)).unwrap();
    let saved = try_save(editor).unwrap();
    let expected = format!(
        "<table:table-row><table:table-cell table:style-name=\"bold\" \
         table:formula=\"{formula}\">{annotation}</table:table-cell></table:table-row>\
         <table:table-row table:number-rows-repeated=\"3\"><table:table-cell \
         table:formula=\"{formula}\" table:number-columns-repeated=\"2\"/>\
         {ONE}</table:table-row>"
    );
    assert!(rows(&saved).starts_with(&expected), "{}", rows(&saved));
}

// Spec §9.3: the formula of a constant Error Value is how ods writes a Value,
// which is not a Cached Result.
#[test]
fn a_constant_error_value_stays() {
    let error = "<table:table-cell table:formula=\"of:=[.#REF!]\" office:value-type=\"error\" \
                 office:string-value=\"#REF!\"><text:p>#REF!</text:p></table:table-cell>";
    let file = ods(&format!("<table:table-row>{error}</table:table-row>"));
    let mut editor = open(file);
    editor.set_cell(9, 0, CellInput::new(5.0)).unwrap();
    let saved = try_save(editor).unwrap();
    assert!(rows(&saved).contains(error), "{}", rows(&saved));
}

// Spec §9.3, §9.6: the same Formula with a Cached Result that is not the error
// is no constant, and loses it.
#[test]
fn a_formula_of_an_error_code_with_another_result_loses_it() {
    let empty = CellInput::new("").with_formula("=#N/A");
    let number = CellInput::new(5.0).with_formula("=#N/A");
    let other = CellInput::new(Value::Error(ErrorValue::Null)).with_formula("=#N/A");
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [(0, empty), (1, number), (2, other)];
    writer.add_row(0, cells, None).unwrap();
    let mut editor = open(writer.finish().unwrap());
    editor.set_cell(9, 0, CellInput::new(5.0)).unwrap();
    let saved = try_save(editor).unwrap();
    for column in 0..3 {
        assert_eq!(cell(&saved, 0, (0, column)), bare("=#N/A"));
    }
}

// Spec §9.6: a Style alone keeps them.
#[test]
fn a_style_keeps_the_cached_results() {
    let mut editor = open(two_formulas());
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    editor.set_style("A1:C1".parse().unwrap(), &bold).unwrap();
    let saved = try_save(editor).unwrap();
    assert_eq!(cell(&saved, 0, (0, 1)), with("=1+1", "two"));
    assert_eq!(cell(&saved, 1, (0, 1)), with("=Data!A1", "two"));
}

/// An ods with an array Formula in A1:B3, whose other Cells are partly
/// repeated past its range.
fn arrays() -> Vec<u8> {
    let number = |n: u32, more: &str| {
        format!(
            "<table:table-cell{more} office:value-type=\"float\" office:value=\"{n}\">\
             <text:p>{n}</text:p></table:table-cell>"
        )
    };
    let span = " table:number-matrix-columns-spanned=\"2\" \
                table:number-matrix-rows-spanned=\"3\" table:formula=\"of:=1\"";
    let first = number(1, span);
    let three = number(1, " table:number-columns-repeated=\"3\"");
    let two = number(1, " table:number-columns-repeated=\"2\"");
    ods_table(&format!(
        "<table:table-column table:number-columns-repeated=\"4\"/>\
         <table:table-row>{first}{three}</table:table-row>\
         <table:table-row table:number-rows-repeated=\"3\">{two}{two}</table:table-row>"
    ))
}

// Spec §9.6: the other Cells of an array are Cached Results too, up to the
// last of its range.
#[test]
fn the_other_cells_of_an_array_lose_their_results() {
    let mut editor = open(arrays());
    editor.set_cell(9, 0, CellInput::new(5.0)).unwrap();
    let saved = try_save(editor).unwrap();
    assert_eq!(cell(&saved, 0, (0, 0)), bare("=1"));
    for at in [(0, 1), (1, 0), (1, 1), (2, 0), (2, 1)] {
        assert_eq!(cell(&saved, 0, at), value(Value::Empty), "{at:?}");
    }
    for at in [(0, 2), (0, 3), (1, 2), (2, 3), (3, 0), (3, 1), (3, 3)] {
        assert_eq!(cell(&saved, 0, at), value(1.0), "{at:?}");
    }
}

/// Sets each of `cells` of the first Sheet of `file` and saves, which must be
/// refused at the Cell `at`, with `shown` in the message.
fn refused(file: &[u8], sheet: usize, at: (u32, u16), shown: &str) {
    for given in [Value::Number(1.0), Value::Empty] {
        let mut editor = Editor::open(Cursor::new(file.to_vec()), EditOptions::default()).unwrap();
        editor.select_sheet(sheet).unwrap();
        let name = editor.sheets()[sheet].name().to_owned();
        editor.set_cell(at.0, at.1, CellInput::new(given)).unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
        assert_eq!(error.location().sheet(), Some(name.as_str()));
        assert_eq!(error.location().row(), Some(at.0));
        assert_eq!(error.location().column(), Some(at.1));
        assert!(error.to_string().contains(shown), "{error}");
    }
}

// Spec §9.6: its first Cell replaces an array whole and empties the others;
// another Cell of it is an error.
#[test]
fn the_first_cell_replaces_the_whole_array() {
    let file = arrays();
    for at in [(0, 1), (1, 0), (2, 1)] {
        refused(&file, 0, at, "A1:B3");
    }
    let mut editor = open(file);
    editor.set_cell(1, 1, CellInput::new(5.0)).unwrap();
    editor.set_cell(0, 0, CellInput::new(4.0)).unwrap();
    let saved = try_save(editor).unwrap();
    assert_eq!(cell(&saved, 0, (0, 0)), value(4.0));
    assert_eq!(cell(&saved, 0, (1, 1)), value(5.0));
    assert_eq!(cell(&saved, 0, (2, 1)), value(Value::Empty));
    assert_eq!(cell(&saved, 0, (3, 1)), value(1.0));
}

/// The kind and the range of the array Formula of the Cell at `row` and
/// `column` of the first Sheet of `file`.
fn array_of(file: &[u8], (row, column): (u32, u16)) -> Option<(ArrayKind, String)> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    while let Some(next) = reader.next_row().unwrap() {
        let next = next.to_row();
        if next.index() == row
            && let Some(cell) = next.get(column)
        {
            let range = cell.array_range().map(|range| range.to_string());
            return cell.array_kind().zip(range);
        }
    }
    None
}

/// A new array Formula over `range`.
fn array(range: &str, kind: ArrayKind) -> CellInput<'static> {
    CellInput::new(9.0)
        .with_formula("=1")
        .with_array_kind(kind)
        .with_array_range(range.parse().unwrap())
}

/// A Number 1, `more` among its attributes.
fn one(more: &str) -> String {
    format!(
        "<table:table-cell{more} office:value-type=\"float\" office:value=\"1\">\
         <text:p>1</text:p></table:table-cell>"
    )
}

// Spec §9.6: a new array Formula empties the other Cells of its range, also in
// repeated Cells and rows, which keep their Styles; ods has no dynamic one
// (spec §5.2).
#[test]
fn a_new_array_formula_empties_its_range() {
    let four = one(" table:style-name=\"bold\" table:number-columns-repeated=\"4\"");
    let file = ods(&format!(
        "<table:table-row>{four}</table:table-row>\
         <table:table-row table:number-rows-repeated=\"4\">{four}</table:table-row>"
    ));
    for kind in [ArrayKind::Classic, ArrayKind::Dynamic] {
        let mut editor = open(file.clone());
        editor.set_cell(1, 1, array("B2:C4", kind)).unwrap();
        let saved = try_save(editor).unwrap();
        assert_eq!(cell(&saved, 0, (1, 1)), with("=1", 9.0));
        let classic = Some((ArrayKind::Classic, "B2:C4".to_owned()));
        assert_eq!(array_of(&saved, (1, 1)), classic);
        for row in 0..5 {
            for column in 0..4 {
                let inside = (1..4).contains(&row) && (1..3).contains(&column);
                if (row, column) == (1, 1) {
                    continue;
                }
                let expected = if inside {
                    value(Value::Empty)
                } else {
                    value(1.0)
                };
                let at = (row, column);
                assert_eq!(cell(&saved, 0, at), expected, "{at:?}");
            }
        }
        // Each emptied Cell keeps its Style.
        let found = cells(&saved, 0);
        assert!(found.iter().all(|cell| cell.3.font.bold == Some(true)));
        assert!(found.iter().any(|cell| (cell.0, cell.1) == (2, 2)));
    }
}

// Spec §9.6: without a range it is of its Cell alone, and the Cells of a range
// that the file does not have are not made.
#[test]
fn a_new_array_formula_makes_no_cell_of_its_range() {
    let mut editor = open(two_formulas());
    let alone = CellInput::new(1.0)
        .with_formula("=1")
        .with_array_kind(ArrayKind::Dynamic);
    editor.set_cell(3, 0, alone).unwrap();
    editor
        .set_cell(5, 0, array("A6:C9", ArrayKind::Classic))
        .unwrap();
    let saved = try_save(editor).unwrap();
    let classic = |range: &str| Some((ArrayKind::Classic, range.to_owned()));
    assert_eq!(array_of(&saved, (3, 0)), classic("A4:A4"));
    assert_eq!(array_of(&saved, (5, 0)), classic("A6:C9"));
    let mut reader = Reader::open(Cursor::new(&saved), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    while let Some(row) = reader.next_row().unwrap() {
        assert!(row.index() <= 5, "{}", row.index());
    }
}

/// Saves `editor`, which must be refused at the Cell `at`, with `shown` in the
/// message.
fn refused_at(editor: Editor<Cursor<Vec<u8>>>, at: (u32, u16), shown: &str) {
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    let found = (error.location().row(), error.location().column());
    assert_eq!(found, (Some(at.0), Some(at.1)), "{error}");
    assert!(error.to_string().contains(shown), "{error}");
}

/// The Editor of `file` with a new array Formula over `range`, at its first
/// Cell `at`.
fn with_array(file: &[u8], at: (u32, u16), range: &str) -> Editor<Cursor<Vec<u8>>> {
    let mut editor = open(file.to_vec());
    let cell = array(range, ArrayKind::Classic);
    editor.set_cell(at.0, at.1, cell).unwrap();
    editor
}

// Spec §9.6 (user decision, #889): a new array takes an old one whole or not
// at all, but one whose first Cell is changed does not count.
#[test]
fn a_new_array_takes_another_whole_or_not_at_all() {
    // Arrays in A2:B2 and C2:C3.
    let span = |columns: u32, rows: u32| {
        format!(
            " table:number-matrix-columns-spanned=\"{columns}\" \
             table:number-matrix-rows-spanned=\"{rows}\" table:formula=\"of:=1\""
        )
    };
    let empty = "<table:table-cell/>";
    let file = ods(&format!(
        "<table:table-row>{empty}</table:table-row>\
         <table:table-row>{}{}{}</table:table-row>\
         <table:table-row>{empty}{empty}{}</table:table-row>",
        one(&span(2, 1)),
        one(""),
        one(&span(1, 2)),
        one("")
    ));
    for (at, range, other) in [
        ((0, 1), "B1:B2", "A2:B2"),
        ((1, 1), "B2", "A2:B2"),
        ((0, 2), "C1:D2", "C2:C3"),
        ((2, 2), "C3:D3", "C2:C3"),
    ] {
        refused_at(with_array(&file, at, range), at, other);
    }
    let saved = try_save(with_array(&file, (0, 0), "A1:D3")).unwrap();
    assert_eq!(content(&saved).matches("number-matrix-rows").count(), 1);
    for at in [(1, 0), (1, 1), (1, 2), (2, 2)] {
        assert_eq!(cell(&saved, 0, at), value(Value::Empty), "{at:?}");
    }
    let mut editor = with_array(&file, (0, 1), "B1:B2");
    editor.set_cell(1, 0, CellInput::new(2.0)).unwrap();
    try_save(editor).unwrap();
}

// Spec §9.6 (user decision, #889): a Cell given to the range, also empty and
// in any order, is refused, and so is another new array over it.
#[test]
fn a_cell_given_to_a_new_array_is_refused() {
    let file = ods(ONE_ROW);
    for given in [CellInput::new(1.0), CellInput::new(Value::Empty)] {
        for first in [true, false] {
            let mut editor = open(file.clone());
            if first {
                editor.set_cell(1, 1, given.clone()).unwrap();
            }
            editor
                .set_cell(0, 0, array("A1:B3", ArrayKind::Classic))
                .unwrap();
            if !first {
                editor.set_cell(1, 1, given.clone()).unwrap();
            }
            refused_at(editor, (1, 1), "A1:B3");
        }
    }
    let mut editor = with_array(&file, (1, 0), "A2:C2");
    editor
        .set_cell(0, 1, array("B1:B3", ArrayKind::Classic))
        .unwrap();
    refused_at(editor, (1, 0), "B1:B3");
}

// Spec §9.6: a new array shares no Cell with a merge, also one of its Cell
// alone.
#[test]
fn a_new_array_shares_no_cell_with_a_merge() {
    let file = ods(
        "<table:table-row><table:table-cell table:number-columns-spanned=\"2\"/>\
         <table:covered-table-cell/></table:table-row>\
         <table:table-row><table:table-cell/></table:table-row>\
         <table:table-row><table:table-cell/><table:table-cell/>\
         <table:table-cell table:number-columns-spanned=\"2\"/>\
         <table:covered-table-cell/></table:table-row>",
    );
    refused_at(with_array(&file, (0, 0), "A1"), (0, 0), "merge of A1:B1");
    refused_at(with_array(&file, (1, 0), "A2:C4"), (1, 0), "merge of C3:D3");
    try_save(with_array(&file, (1, 0), "A2:B4")).unwrap();
}

// Spec §9.6: nor with a pivot table.
#[test]
fn a_new_array_shares_no_cell_with_a_pivot_table() {
    let file = std::fs::read(fixture("unread-contents.ods")).unwrap();
    let pivots = {
        let editor = open(file.clone());
        let found = editor.sheets().iter().position(|s| s.name() == "pivots");
        found.unwrap()
    };
    let over = |at: (u32, u16), range: &str| {
        let mut editor = open(file.clone());
        editor.select_sheet(pivots).unwrap();
        let cell = array(range, ArrayKind::Classic);
        editor.set_cell(at.0, at.1, cell).unwrap();
        editor
    };
    refused_at(over((1, 2), "C2:F3"), (1, 2), "pivot table");
    try_save(over((1, 2), "C2:E20")).unwrap();
}

// Spec §9.6: nor with a table, which in ods is a database range with a name; a
// filter is not one.
#[test]
fn a_new_array_shares_no_cell_with_a_table() {
    let inner = format!(
        "<table:table-column/>{ONE_ROW}</table:table><table:database-ranges>\
         <table:database-range table:name=\"T\" \
         table:target-range-address=\"Data.A5:Data.B6\"/></table:database-ranges>\
         <table:table table:name=\"Unused\">"
    );
    let file = ods_table(&inner);
    refused_at(with_array(&file, (0, 0), "A1:A5"), (0, 0), "table T");
    try_save(with_array(&file, (0, 0), "A1:A4")).unwrap();
    let filter = changed_part(file, "content.xml", |xml| {
        xml.replace("\"T\"", "\"__Anonymous_Sheet_DB__0\"")
    });
    try_save(with_array(&filter, (0, 0), "A1:A5")).unwrap();
}

// Spec §9.6: the rows added go below a new array; one of theirs is of its Cell
// alone, and is refused where a range of the Sheet is.
#[test]
fn an_added_row_takes_an_array_of_its_cell_alone() {
    let alone = || {
        let cell = CellInput::new(3.0).with_formula("=1+2");
        [(0, cell.with_array_kind(ArrayKind::Dynamic))]
    };
    let file = ods(ONE_ROW);
    let mut editor = with_array(&file, (0, 1), "B1:B4");
    editor.append_row(alone()).unwrap();
    let saved = try_save(editor).unwrap();
    assert_eq!(cell(&saved, 0, (4, 0)), with("=1+2", 3.0));
    let classic = Some((ArrayKind::Classic, "A5:A5".to_owned()));
    assert_eq!(array_of(&saved, (4, 0)), classic);
    let below = format!(
        "{ONE_ROW}<table:table-row table:number-rows-repeated=\"2\"><table:table-cell/>\
         </table:table-row><table:table-row>\
         <table:table-cell table:number-columns-spanned=\"2\"/><table:covered-table-cell/>\
         </table:table-row>"
    );
    let mut editor = open(ods(&below));
    for _ in 0..2 {
        editor.append_row([(1, CellInput::new(1.0))]).unwrap();
    }
    editor.append_row(alone()).unwrap();
    refused_at(editor, (3, 0), "merge");
    let inner = format!(
        "<table:table-column/>{ONE_ROW}</table:table><table:database-ranges>\
         <table:database-range table:name=\"T\" \
         table:target-range-address=\"Data.A1:Data.A1\"/></table:database-ranges>\
         <table:table table:name=\"Unused\">"
    );
    let mut editor = open(ods_table(&inner));
    editor.append_row(alone()).unwrap();
    refused_at(editor, (1, 0), "table T");
}

/// A row with a Number in A.
const ONE_ROW: &str = "<table:table-row><table:table-cell office:value-type=\"float\" \
                       office:value=\"1\"><text:p>1</text:p></table:table-cell></table:table-row>";

// Spec §9.6: a covered Cell is refused, naming the visible one; its Style
// changes.
#[test]
fn a_covered_cell_is_refused() {
    let row = "<table:table-row><table:table-cell table:number-columns-spanned=\"2\" \
               table:number-rows-spanned=\"2\"/><table:covered-table-cell/></table:table-row>\
               <table:table-row><table:covered-table-cell table:number-columns-repeated=\"2\"/>\
               </table:table-row>";
    let file = ods(row);
    for at in [(0, 1), (1, 0), (1, 1)] {
        refused(&file, 0, at, "change A1");
    }
    let mut editor = open(file.clone());
    editor.set_cell(0, 0, CellInput::new(5.0)).unwrap();
    assert_eq!(cell(&try_save(editor).unwrap(), 0, (0, 0)), value(5.0));
    let mut editor = open(file);
    editor.clear_style("B2".parse().unwrap()).unwrap();
    try_save(editor).unwrap();
}

// Spec §9.3, §9.6: a Formula that is only the code of its Error Value is a
// Value, so the other Cells of its matrix span keep theirs.
#[test]
fn a_constant_error_spanning_cells_is_no_array() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let error = CellInput::new(Value::Error(ErrorValue::Div0))
        .with_formula("=#DIV/0!")
        .with_array_kind(ArrayKind::Classic)
        .with_array_range("A1:A2".parse().unwrap());
    writer.add_row(0, [(0, error)], None).unwrap();
    writer.add_row(1, [(0, CellInput::new(5.0))], None).unwrap();
    let mut editor = open(writer.finish().unwrap());
    editor.set_cell(0, 2, CellInput::new(1.0)).unwrap();
    let saved = try_save(editor).unwrap();
    assert_eq!(cell(&saved, 0, (1, 0)), value(5.0));
}

// Spec §9.6: a Cell of a pivot table is refused.
#[test]
fn a_cell_of_a_pivot_table_is_refused() {
    let file = std::fs::read(fixture("unread-contents.ods")).unwrap();
    // The Sheet `pivots`, whose tables are in A3:B8 and F3:G8.
    let pivots = {
        let editor = open(file.clone());
        let found = editor.sheets().iter().position(|s| s.name() == "pivots");
        found.unwrap()
    };
    for at in [(2, 0), (7, 1), (3, 5)] {
        refused(&file, pivots, at, "pivot table");
    }
    let mut editor = open(file);
    editor.select_sheet(pivots).unwrap();
    editor.set_cell(1, 0, CellInput::new(1.0)).unwrap();
    editor.set_cell(8, 1, CellInput::new(1.0)).unwrap();
    editor.set_cell(3, 2, CellInput::new(1.0)).unwrap();
    let saved = try_save(editor).unwrap();
    assert!(content(&saved).contains("data-pilot-table"));
}
