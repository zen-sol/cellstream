//! Rows added at the end of a Sheet of an ods with the Editor (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, Color, Date, EditOptions, Editor, ErrorKind, Format, ReadOptions, Reader, Style,
    Value, WriteOptions, Writer,
};

use crate::editor::changed_part;
use crate::editor::files::fixture;
use crate::editor_ods_cells::{cells, content, ods, ods_table, open, try_save};

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    try_save(editor).unwrap()
}

/// A Cell of column A with a Number.
fn number(value: f64) -> [(u16, CellInput<'static>); 1] {
    [(0, CellInput::new(value))]
}

/// The rows and columns with a Value of the first Sheet of `file`.
fn filled(file: &[u8]) -> Vec<(u32, u16)> {
    let empty = format!("{:?}", Value::Empty);
    let found = cells(file, 0).into_iter();
    let found = found.filter(|(.., value, _)| *value != empty);
    found.map(|(row, column, ..)| (row, column)).collect()
}

/// The row, from 1, where a row added to `file` after `change` goes.
fn lands(file: Vec<u8>, change: impl Fn(&mut Editor<Cursor<Vec<u8>>>)) -> u32 {
    let mut editor = open(file);
    editor
        .append_row([(0, CellInput::new("added here"))])
        .unwrap();
    change(&mut editor);
    let saved = save(editor);
    let added = format!("{:?}", Value::String("added here"));
    let found = cells(&saved, 0)
        .into_iter()
        .find(|(.., value, _)| *value == added);
    found.unwrap().0 + 1
}

/// A table row with a Number in column A.
const ONE: &str = "<table:table-row><table:table-cell office:value-type=\"float\" \
                   office:value=\"1\"/></table:table-row>";

// Spec §9.6: the rows go after the last one with a Value or a Formula, one
// without Cells stays blank, and those of each Sheet go on where they were.
#[test]
fn rows_go_after_the_last_one() {
    let file = ods(&format!("{ONE}{ONE}"));
    let mut editor = open(file);
    editor.append_row(number(2.0)).unwrap();
    editor.select_sheet("Other").unwrap();
    editor.append_row(number(3.0)).unwrap();
    editor.select_sheet("Data").unwrap();
    editor.append_row([]).unwrap();
    editor
        .append_row([(1, CellInput::new(4.0).with_formula("=1+3"))])
        .unwrap();
    let saved = save(editor);
    assert_eq!(filled(&saved), [(0, 0), (1, 0), (2, 0), (4, 1)]);
    let other: Vec<_> = cells(&saved, 1).iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(other, [(0, 0), (1, 0)]);
}

// Spec §9.6: the rows that fill the grid, repeated, are divided, and a Sheet
// without rows takes them from the first.
#[test]
fn rows_go_into_the_repeated_ones_at_the_end() {
    let empty = "<table:table-row table:number-rows-repeated=\"1048575\">\
                 <table:table-cell table:number-columns-repeated=\"16384\"/></table:table-row>";
    let file = ods(&format!("{ONE}{empty}"));
    let mut editor = open(file);
    editor.append_row(number(2.0)).unwrap();
    editor.append_row(number(3.0)).unwrap();
    let saved = save(editor);
    assert_eq!(filled(&saved), [(0, 0), (1, 0), (2, 0)]);
    assert!(content(&saved).contains("table:number-rows-repeated=\"1048573\""));
    let file = ods("");
    assert_eq!(lands(file, |_| {}), 1);
}

// Spec §9.6 (user decision, D18): the rows start once every other change is
// made, in whatever order the calls come.
#[test]
fn the_other_changes_count_for_the_last_row() {
    let file = ods(&format!("{ONE}{ONE}"));
    let set = |editor: &mut Editor<Cursor<Vec<u8>>>| {
        editor.set_cell(99, 3, CellInput::new(1.0)).unwrap();
    };
    assert_eq!(lands(file.clone(), set), 101);
    let emptied = |editor: &mut Editor<Cursor<Vec<u8>>>| {
        editor.set_cell(1, 0, CellInput::new(Value::Empty)).unwrap();
    };
    assert_eq!(lands(file.clone(), emptied), 2);
    // A repeated row is emptied only where every copy and column is.
    let repeated = "<table:table-row table:number-rows-repeated=\"3\">\
                    <table:table-cell office:value-type=\"float\" office:value=\"1\" \
                    table:number-columns-repeated=\"2\"/></table:table-row>";
    let some = |editor: &mut Editor<Cursor<Vec<u8>>>| {
        for (row, column) in [(2, 0), (2, 1), (1, 0)] {
            let empty = CellInput::new(Value::Empty);
            editor.set_cell(row, column, empty).unwrap();
        }
    };
    assert_eq!(lands(ods(repeated), some), 3);
}

// Spec §9.6 (user decision, D18): a merge, an array Formula and a pivot table
// that start in the last row take their rows to the end.
#[test]
fn a_range_takes_its_rows_to_the_end() {
    let merged = "<table:table-row><table:table-cell table:number-rows-spanned=\"3\" \
                  office:value-type=\"float\" office:value=\"1\"/></table:table-row>";
    assert_eq!(lands(ods(merged), |_| {}), 4);
    // One that starts in an empty row above the last and ends below it too.
    let across = "<table:table-row><table:table-cell table:number-rows-spanned=\"4\"/>\
                  </table:table-row><table:table-row><table:covered-table-cell/>\
                  <table:table-cell office:value-type=\"float\" office:value=\"1\"/>\
                  </table:table-row>";
    assert_eq!(lands(ods(across), |_| {}), 5);
    let array = "<table:table-row><table:table-cell table:formula=\"of:=[.B1:.B3]\" \
                 table:number-matrix-columns-spanned=\"1\" \
                 table:number-matrix-rows-spanned=\"3\"/></table:table-row>";
    assert_eq!(lands(ods(array), |_| {}), 4);
    // Replaced, it is gone.
    let replaced = |editor: &mut Editor<Cursor<Vec<u8>>>| {
        editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
    };
    assert_eq!(lands(ods(array), replaced), 2);
    let pivot = |from: u32| {
        format!(
            "<table:table-column/>{ONE}</table:table><table:data-pilot-tables>\
             <table:data-pilot-table table:name=\"P\" \
             table:target-range-address=\"Data.C{from}:Data.D6\"/></table:data-pilot-tables>\
             <table:table table:name=\"Unused\">"
        )
    };
    assert_eq!(lands(ods_table(&pivot(1)), |_| {}), 7);
    // Further down, the added Cells that meet it are refused.
    let mut editor = open(ods_table(&pivot(4)));
    for _ in 0..3 {
        editor.append_row([(2, CellInput::new(1.0))]).unwrap();
    }
    let error = try_save(editor).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().row(), Some(3));
}

// Spec §9.6: a Cell that a merge covers is refused, where the rows meet one
// further down.
#[test]
fn an_added_cell_is_refused_like_a_changed_one() {
    let below = format!(
        "{ONE}<table:table-row><table:table-cell/></table:table-row>\
         <table:table-row table:number-rows-repeated=\"2\"><table:table-cell/></table:table-row>\
         <table:table-row><table:table-cell table:number-columns-spanned=\"2\"/>\
         <table:covered-table-cell/></table:table-row>"
    );
    let mut editor = open(ods(&below));
    for _ in 0..3 {
        editor.append_row(number(1.0)).unwrap();
    }
    editor.append_row([(1, CellInput::new(1.0))]).unwrap();
    let error = try_save(editor).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().row(), Some(4));
}

// Spec §9.6: an added Cell is as one that `set_cell` makes in its place, with
// its Style over what `set_style` gives it, and a formatted row is filled.
#[test]
fn an_added_cell_is_the_one_that_set_cell_makes() {
    let formatted = "<table:table-row><table:table-cell/>\
                     <table:table-cell table:style-name=\"bold\"/></table:table-row>";
    let file = ods(&format!("{ONE}{formatted}"));
    let mut red = Style::default();
    red.font.color = Some(Color::rgb(0xFF, 0, 0));
    let day = Date::new(2026, 1, 2).unwrap();
    let save_with = |append: bool| {
        let mut editor = open(file.clone());
        let style = editor.add_style(&red).unwrap();
        let mut blue = Style::default();
        blue.font.color = Some(Color::rgb(0, 0, 0xFF));
        editor.set_style("A2:C3".parse().unwrap(), &blue).unwrap();
        for row in [1, 2] {
            let cells = [
                (0, CellInput::new(day)),
                (1, CellInput::new("text\nlines").with_style(style)),
                (2, CellInput::new(5.0).with_formula("=2+3")),
            ];
            if append {
                editor.append_row(cells).unwrap();
            } else {
                for (column, cell) in cells {
                    editor.set_cell(row, column, cell).unwrap();
                }
            }
        }
        save(editor)
    };
    assert_eq!(cells(&save_with(true), 0), cells(&save_with(false), 0));
}

// Spec §9.6: what is wrong with a row fails at once, and nothing of it is
// added.
#[test]
fn a_row_that_cannot_be_added_leaves_nothing() {
    let mut editor = open(ods(ONE));
    let cells = [(1, CellInput::new(1.0)), (0, CellInput::new(2.0))];
    let error = editor.append_row(cells).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(error.location().column(), Some(0));
    assert_eq!(error.location().row(), None);
    let cells = [
        (0, CellInput::new(1.0)),
        (1, CellInput::new(1.0).with_formula("=Missing!A1")),
    ];
    let error = editor.append_row(cells).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    let saved = save(editor);
    assert_eq!(filled(&saved), [(0, 0)]);
}

// Spec §9.6: whether the grid has the rows is known only in `save`.
#[test]
fn rows_past_the_grid_are_an_error() {
    let mut editor = open(ods(ONE));
    editor.set_cell(1_048_575, 0, CellInput::new(1.0)).unwrap();
    editor.append_row([]).unwrap();
    let error = try_save(editor).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    assert_eq!(error.location().sheet(), Some("Data"));
}

// Spec §8.2, §9.6: a temporary file that fails loses the rows, and nothing can
// be saved without them.
#[test]
fn a_failed_temporary_file_closes_the_editor() {
    let options = EditOptions::default().temp_dir("missing-directory");
    let mut editor = Editor::open(Cursor::new(ods(ONE)), options).unwrap();
    let error = editor.append_row(number(1.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    let error = editor.set_cell(0, 0, CellInput::new(1.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let error = try_save(editor).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.6, §10: the rows do not have to fit in the Memory Budget.
#[test]
fn the_rows_can_be_more_than_the_memory_budget() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let options = EditOptions::default().memory_budget(1 << 20);
    let mut editor = Editor::open(Cursor::new(writer.finish().unwrap()), options).unwrap();
    let text = |row: u32| format!("{row} {}", "long ".repeat(20));
    let rows = 20_000;
    for row in 0..rows {
        let text = text(row);
        editor.append_row([(0, CellInput::new(&*text))]).unwrap();
    }
    let saved = save(editor);
    let mut reader = Reader::open(Cursor::new(saved), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    for row in 0..rows {
        let next = reader.next_row().unwrap().unwrap().to_row();
        assert_eq!(next.index(), row);
        assert_eq!(next.get(0).unwrap().value(), Value::String(&text(row)));
    }
    assert!(reader.next_row().unwrap().is_none());
}

/// The file `editing/<name>`, whose database range `Tabella1` is `A1:B2` and
/// whose Sheet is `table`, without what it has below row 2.
fn table(name: &str) -> Vec<u8> {
    let file = std::fs::read(fixture("editing").join(name)).unwrap();
    let mut editor = open(file);
    for column in [0, 1] {
        let empty = CellInput::new(Value::Empty);
        editor.set_cell(2, column, empty).unwrap();
    }
    save(editor)
}

/// The address of the database range of `file` after adding `rows`, each with
/// a Number in the column given or no Cell.
fn grown(file: Vec<u8>, rows: &[Option<u16>]) -> String {
    let mut editor = open(file);
    for column in rows {
        let cells = column.map(|column| (column, CellInput::new(1.0)));
        editor.append_row(cells).unwrap();
    }
    address(&save(editor))
}

fn address(file: &[u8]) -> String {
    let xml = content(file);
    let rest = xml.split("table:target-range-address=\"").nth(1).unwrap();
    rest.split('"').next().unwrap().to_owned()
}

// Spec §9.6 (user decisions, D19 and D22): the rows right below a named
// database range grow it, down to the last one with a Cell in its columns.
#[test]
fn rows_right_below_a_database_range_grow_it() {
    for name in ["table.ods", "table-libreoffice.ods"] {
        let file = table(name);
        assert_eq!(
            grown(file.clone(), &[Some(0)]),
            "table.A1:table.B3",
            "{name}"
        );
        let rows = [Some(2), None, Some(1), Some(2), None];
        assert_eq!(grown(file.clone(), &rows), "table.A1:table.B5", "{name}");
        assert_eq!(grown(file.clone(), &[Some(2), None]), "table.A1:table.B2");
        // Not by a set_cell, nor when what is below is taken.
        let mut editor = open(file.clone());
        editor.set_cell(2, 0, CellInput::new(1.0)).unwrap();
        editor.append_row(number(1.0)).unwrap();
        assert_eq!(address(&save(editor)), "table.A1:table.B2", "{name}");
        // One without a name is a filter.
        let filter = changed_part(file, "content.xml", |xml| {
            xml.replace(
                "table:name=\"Tabella1\"",
                "table:name=\"__Anonymous_Sheet_DB__0\"",
            )
        });
        assert_eq!(grown(filter, &[Some(0)]), "table.A1:table.B2", "{name}");
    }
}

// Spec §9.6 (user decision, D22): the totals row of LibreOffice stops the
// growth, also once it is emptied.
#[test]
fn a_database_range_with_totals_does_not_grow() {
    let name = "table-totals-libreoffice.ods";
    let file = std::fs::read(fixture("editing").join(name)).unwrap();
    assert_eq!(grown(file, &[Some(0)]), "table.A1:table.B3");
}

// Spec §9.6: a database range does not grow over a merge.
#[test]
fn a_database_range_does_not_grow_over_a_merge() {
    let range = |name: &str, address: &str| {
        format!(
            "<table:database-range table:name=\"{name}\" \
             table:target-range-address=\"{address}\"/>"
        )
    };
    let inner = format!(
        "<table:table-column/>{ONE}<table:table-row><table:table-cell/></table:table-row>\
         <table:table-row><table:table-cell/></table:table-row>\
         <table:table-row><table:table-cell table:number-columns-spanned=\"2\"/>\
         <table:covered-table-cell/></table:table-row></table:table>\
         <table:database-ranges>{}</table:database-ranges><table:table table:name=\"Unused\">",
        range("T", "Data.A1:Data.A1")
    );
    let file = ods_table(&inner);
    let rows = [Some(0); 2];
    assert_eq!(grown(file.clone(), &rows), "Data.A1:Data.A3");
    let mut editor = open(file);
    for _ in 0..3 {
        editor.append_row(number(1.0)).unwrap();
    }
    let error = try_save(editor).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().row(), Some(3));
    assert!(error.to_string().contains('T'), "{error}");
}

// Spec §9.6 (user decision, D22): in ods the names of the columns are only in
// the Cells, so the header can change.
#[test]
fn the_header_of_a_database_range_can_change() {
    let file = std::fs::read(fixture("editing").join("table.ods")).unwrap();
    let mut editor = open(file);
    editor.set_cell(0, 1, CellInput::new("Somma")).unwrap();
    let saved = save(editor);
    let found = cells(&saved, 0);
    let header = format!("{:?}", Value::String("Somma"));
    assert!(found.iter().any(|c| (c.0, c.1) == (0, 1) && c.2 == header));
}
