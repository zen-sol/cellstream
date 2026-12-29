//! Formulas, Cached Results, array Formulas, merged ranges and pivot tables of
//! an ods under the Editor (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    ArrayKind, CellInput, Date, EditOptions, Editor, ErrorKind, Format, ReadOptions, Reader,
    SaveOptions, Style, Value, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor_ods_cells::{ONE, content, ods, ods_table, open, rows, try_save};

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
    let array = formula("=A1").with_array_kind(ArrayKind::Classic);
    let refused = [
        (formula("=Nope!A1"), ErrorKind::InvalidValue),
        (formula("=1+"), ErrorKind::InvalidValue),
        (formula("=Table1[Column]"), ErrorKind::InvalidValue),
        (formula("=[1]Data!A1"), ErrorKind::InvalidValue),
        (array, ErrorKind::UnsupportedFormat),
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
