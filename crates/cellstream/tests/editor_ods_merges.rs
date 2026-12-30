//! The merges that the Editor makes and splits in an ods (spec §5.5, §9.6;
//! #889 12.8j): in ods they are in the rows, which are divided around them.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    ArrayKind, CellInput, Color, EditOptions, Editor, ErrorKind, Result, Style, Value,
};

use crate::editor::changed_part;
use crate::editor::files::fixture;
use crate::editor::{raw, same};
use crate::editor_ods_cells::{ONE, content, ods, ods_table, open, rows, try_save};
use crate::helpers::{open as read, place, text_range};

type Edited = Editor<Cursor<Vec<u8>>>;

/// `file` after `change`.
fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Result<Vec<u8>> {
    let mut editor = open(file);
    change(&mut editor)?;
    try_save(editor)
}

/// Merges the ranges of `changes`, or unmerges those after a `-`.
fn apply(editor: &mut Edited, changes: &[&str]) -> Result<()> {
    changes
        .iter()
        .try_for_each(|change| match change.strip_prefix('-') {
            Some(range) => editor.unmerge_cells(text_range(range)),
            None => editor.merge_cells(text_range(change)),
        })
}

/// What `changes` make of `old`, the rows of a table.
fn changed(old: &str, changes: &[&str]) -> String {
    rows(&save(ods(old), |editor| apply(editor, changes)).unwrap())
}

/// The merges of the first Sheet of `file`.
fn merged(file: &[u8]) -> Vec<String> {
    let mut reader = read(file.to_vec());
    reader.select_sheet(0).unwrap();
    while reader.next_row().unwrap().is_some() {}
    let ranges = reader.merged_ranges().unwrap();
    ranges.iter().map(ToString::to_string).collect()
}

/// Checks that `change` of `file` is refused in `save` at `row` and `column`,
/// with `shown` in the message.
fn refused(
    file: &[u8],
    (row, column): (u32, u16),
    shown: &str,
    change: impl FnOnce(&mut Edited) -> Result<()>,
) {
    let mut editor = open(file.to_vec());
    change(&mut editor).unwrap();
    let error = try_save(editor).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    let at = (Some("Data"), Some(row), Some(column));
    assert_eq!(place(&error), at, "{error}");
    assert!(error.to_string().contains(shown), "{error}");
}

/// A row of `cells`, `more` among its attributes.
fn row(more: &str, cells: &str) -> String {
    format!("<table:table-row{more}>{cells}</table:table-row>")
}

/// `<table:NAME ATTRIBUTES/>`.
fn cell(name: &str, attributes: &str) -> String {
    format!("<table:{name}{attributes}/>")
}

/// The first Cell of a merge, empty.
fn first(columns: u16, rows: u32) -> String {
    cell("table-cell", &spans(columns, rows))
}

fn spans(columns: u16, rows: u32) -> String {
    format!(" table:number-columns-spanned=\"{columns}\" table:number-rows-spanned=\"{rows}\"")
}

/// `count` covered Cells in one element.
fn covered(count: u16) -> String {
    cell("covered-table-cell", &repeated("columns", count.into()))
}

/// `count` empty Cells in one element.
fn empty(count: u16) -> String {
    cell("table-cell", &repeated("columns", count.into()))
}

fn repeated(what: &str, count: u32) -> String {
    if count == 1 {
        return String::new();
    }
    format!(" table:number-{what}-repeated=\"{count}\"")
}

fn number(value: f64) -> CellInput<'static> {
    CellInput::new(value)
}

fn nothing() -> CellInput<'static> {
    CellInput::new(Value::Empty)
}

// Spec §9.6, §9.3; ODF 1.4 Part 3 §9.1.4, §9.1.5: the rows and Cells that are
// not there are made, the equal ones once.
#[test]
fn a_merge_makes_the_cells_that_are_missing() {
    assert_eq!(
        changed("", &["B2:D4"]),
        [
            row("", &empty(1)),
            row("", &(empty(1) + &first(3, 3) + &covered(2))),
            row(&repeated("rows", 2), &(empty(1) + &covered(3))),
        ]
        .concat()
    );
    // Beside each other, and to the end of the grid.
    let saved = save(ods(&row("", ONE)), |e| apply(e, &["A1:B1", "C1:C1048576"]));
    let saved = saved.unwrap();
    assert_eq!(merged(&saved), ["A1:B1", "C1:C1048576"]);
    let one = ONE.replace(
        "<table:table-cell",
        &format!("<table:table-cell{}", spans(2, 1)),
    );
    assert_eq!(
        rows(&saved),
        row("", &(one + &covered(1) + &first(1, 1_048_576)))
            + &row(&repeated("rows", 1_048_575), &(empty(2) + &covered(1)))
    );
}

// Spec §9.6: repeated rows and Cells are divided around the merge, and what the
// Cells have but a Value stays.
#[test]
fn repeated_rows_and_cells_are_divided_around_a_merge() {
    let bold = |name: &str, more: &str| cell(name, &format!(" table:style-name=\"bold\"{more}"));
    let five = repeated("columns", 5);
    let old = row(&repeated("rows", 6), &bold("table-cell", &five));
    let around = bold("table-cell", "");
    let last = bold("table-cell", &repeated("columns", 2));
    let two = repeated("columns", 2);
    let top = bold("table-cell", &spans(2, 3)) + &bold("covered-table-cell", "");
    assert_eq!(
        changed(&old, &["B2:C4"]),
        [
            row("", &bold("table-cell", &five)),
            row("", &(around.clone() + &top + &last)),
            row(
                &repeated("rows", 2),
                &(around + &bold("covered-table-cell", &two) + &last)
            ),
            row(&two.replace("columns", "rows"), &bold("table-cell", &five)),
        ]
        .concat()
    );
}

// Spec §9.6 (E8): every merge that touches the range goes, and its covered
// Cells are Cells again, with what they hold.
#[test]
fn unmerging_splits_every_merge_it_touches() {
    let hidden = ONE.replace("table-cell", "covered-table-cell");
    let old = [
        row("", &(first(2, 2) + &hidden + &first(1, 2))),
        row("", &covered(3)),
    ]
    .concat();
    // B2 touches the first alone. The table declares column A: its Cells are
    // apart from those of the others.
    let split = [
        row("", &(empty(1) + ONE + &first(1, 2))),
        row("", &(empty(1) + &empty(1) + &covered(1))),
    ]
    .concat();
    assert_eq!(changed(&old, &["-B2:B2"]), split);
    let both = [
        row("", &(empty(1) + ONE + &empty(1))),
        row("", &empty(1).repeat(3)),
    ]
    .concat();
    assert_eq!(changed(&old, &["-B2:C2"]), both);
    assert_eq!(changed(&old, &["-A1:XFD1048576"]), both);
    // A covered Cell that no merge covers stays as it is, until a new one does.
    let alone = row("", &(empty(1) + &covered(1)));
    assert_eq!(changed(&alone, &["-A1:C1"]), alone);
    let made = row("", &(first(2, 1) + &covered(1)));
    assert_eq!(changed(&alone, &["A1:B1"]), made);
}

// Spec §9.3, §9.6: a repeated row or Cell has a merge for each repetition, and
// each splits alone.
#[test]
fn the_merges_of_repeated_rows_and_cells_split_one_by_one() {
    let pair = first(2, 1) + &covered(1);
    let old = row(&repeated("rows", 5), &pair);
    assert_eq!(
        changed(&old, &["-A3:A3"]),
        [
            row(&repeated("rows", 2), &pair),
            row("", &empty(1).repeat(2)),
            row(&repeated("rows", 2), &pair),
        ]
        .concat()
    );
    // Three merges of a column and two rows.
    let three = cell("table-cell", &(spans(1, 2) + &repeated("columns", 3)));
    let old = row("", &three) + &row("", &covered(3));
    assert_eq!(
        changed(&old, &["-B2:B2"]),
        row("", &(first(1, 2) + &empty(1) + &first(1, 2)))
            + &row("", &(covered(1) + &empty(1) + &covered(1)))
    );
    let saved = save(ods(&old), |e| apply(e, &["-B1:B1"])).unwrap();
    assert_eq!(merged(&saved), ["A1:A2", "C1:C2"]);
}

// Spec §9.6 (E8): merging and unmerging count in the order given.
#[test]
fn the_changes_count_in_their_order() {
    let old = row("", &(first(2, 2) + &covered(1))) + &row("", &covered(2));
    let after = |changes: &[&str]| merged(&save(ods(&old), |e| apply(e, changes)).unwrap());
    assert_eq!(after(&["-A1:A1", "B1:C1"]), ["B1:C1"]);
    assert_eq!(after(&["-A1:A1", "A1:B2"]), ["A1:B2"]);
    assert_eq!(after(&["-A1:A1", "B2:C2", "A1:B1"]), ["A1:B1", "B2:C2"]);
    let changes = ["D1:E1", "G1:H1", "-E1:E1", "E1:F1"];
    assert_eq!(after(&changes), ["A1:B2", "E1:F1", "G1:H1"]);
    assert_eq!(after(&["D1:E1", "-E1:E1"]), ["A1:B2"]);
    let file = ods(&old);
    refused(&file, (0, 1), "A1:B2", |e| apply(e, &["B1:C1", "-A1:C2"]));
    refused(&file, (1, 0), "A1:B2", |e| apply(e, &["A2:A3"]));
    refused(&file, (0, 0), "A1:B2", |e| apply(e, &["A1:B2"]));
    refused(&file, (4, 0), "B5:B6", |e| apply(e, &["B5:B6", "A5:C5"]));
    // One of a repeated row.
    let file = ods(&row(&repeated("rows", 5), &(first(2, 1) + &covered(1))));
    refused(&file, (3, 1), "A4:B4", |e| apply(e, &["B4:C4"]));
}

// Spec §9.6 (E7): the first covered Cell with a Value, in the order of the rows,
// is the one of the error; emptying it, before or after, loses the Value.
#[test]
fn a_covered_value_is_refused_until_it_is_emptied() {
    let filled = |attributes: &str, inside: &str| {
        format!("<table:table-cell{attributes}>{inside}</table:table-cell>")
    };
    for value in [
        ONE.to_owned(),
        filled(" office:value-type=\"string\"", ""),
        filled("", "<text:p>x</text:p>"),
        filled(" table:formula=\"of:=1+1\"", ""),
        filled(" table:formula=\"msoxl:=1+1\"", ""),
    ] {
        let file = ods(&row("", &(ONE.to_owned() + &value)));
        refused(&file, (0, 1), "A1:C3", |e| apply(e, &["A1:C3"]));
        // A changed Cell after it is not the first.
        refused(&file, (0, 1), "A1:C3", |editor| {
            editor.set_cell(1, 0, number(1.0))?;
            apply(editor, &["A1:C3"])
        });
        for before in [true, false] {
            let saved = save(file.clone(), |editor| {
                if before {
                    editor.set_cell(0, 1, nothing())?;
                }
                apply(editor, &["A1:B1"])?;
                if before {
                    Ok(())
                } else {
                    editor.set_cell(0, 1, nothing())
                }
            });
            let text = rows(&saved.unwrap());
            assert!(
                text.ends_with(&(covered(1) + "</table:table-row>")),
                "{text}"
            );
        }
    }
    // The copies of a row and of a Cell count one by one.
    let four = ONE.replace(
        "<table:table-cell",
        "<table:table-cell table:number-columns-repeated=\"4\"",
    );
    let file = ods(&row(&repeated("rows", 4), &four));
    refused(&file, (2, 2), "B3:C3", |e| apply(e, &["B3:C3"]));
    let saved = save(file, |editor| {
        apply(editor, &["B3:C3"])?;
        editor.set_cell(2, 2, nothing())
    });
    assert_eq!(merged(&saved.unwrap()), ["B3:C3"]);
    // New Cells, also in rows that the table does not have.
    let file = ods(&row("", &empty(3)));
    for (at, value) in [
        ((0, 1), number(1.0)),
        ((2, 0), nothing().with_formula("=1")),
        ((1, 2), CellInput::new("x")),
    ] {
        refused(&file, at, "A1:C3", |editor| {
            editor.set_cell(at.0, at.1, value.clone())?;
            apply(editor, &["A1:C3"])
        });
    }
    // Neither an empty paragraph nor a Value outside the range counts.
    let blank = row("", &(empty(1) + &filled("", "<text:p/>") + ONE));
    let saved = save(ods(&blank), |e| apply(e, &["A1:B4"])).unwrap();
    assert_eq!(merged(&saved), ["A1:B4"]);
}

// Spec §9.6: once its merge is split a Cell takes a Value, in any order, also in
// a new merge that starts there.
#[test]
fn a_cell_of_a_split_merge_can_change() {
    let file = ods(&row("", &(first(3, 1) + &covered(2))));
    refused(&file, (0, 1), "A1:C1", |e| e.set_cell(0, 1, number(1.0)));
    for before in [true, false] {
        let saved = save(file.clone(), |editor| {
            if before {
                apply(editor, &["-A1:A1", "B1:C1"])?;
            }
            editor.set_cell(0, 1, number(1.0))?;
            if before {
                Ok(())
            } else {
                apply(editor, &["-A1:A1", "B1:C1"])
            }
        });
        let one = ONE.replace(
            "<table:table-cell",
            &format!("<table:table-cell{}", spans(2, 1)),
        );
        let one = one.replace("<text:p>1</text:p>", "<text:p/>");
        assert_eq!(
            rows(&saved.unwrap()),
            row("", &(empty(1) + &one + &covered(1)))
        );
    }
}

/// An array Formula over `range` in its first Cell.
fn array(range: &str) -> CellInput<'static> {
    let cell = nothing().with_formula("=1");
    let cell = cell.with_array_kind(ArrayKind::Classic);
    cell.with_array_range(text_range(range))
}

// Spec §9.6 (E8): a new merge shares no Cell with an array Formula, of the file
// or new, unless a change replaces it.
#[test]
fn a_merge_over_an_array_is_refused() {
    let matrix = |formula: &str| {
        let cells = format!(
            "{}<table:table-cell table:formula=\"{formula}\" \
             table:number-matrix-columns-spanned=\"1\" table:number-matrix-rows-spanned=\"2\" \
             office:value-type=\"float\" office:value=\"1\"/>",
            empty(1)
        );
        ods(&(row("", &empty(1)) + &row("", &cells) + &row("", &(empty(1) + ONE))))
    };
    for formula in ["of:={1|1}", "msoxl:={1;1}"] {
        let file = matrix(formula);
        refused(&file, (2, 1), "B2:B3", |e| apply(e, &["B3:C3"]));
        refused(&file, (0, 0), "B2:B3", |e| apply(e, &["A1:B2"]));
        // The other Cells of a replaced one are emptied.
        let saved = save(file, |editor| {
            editor.set_cell(1, 1, number(1.0))?;
            apply(editor, &["B2:C3"])
        });
        assert_eq!(merged(&saved.unwrap()), ["B2:C3"]);
    }
    let plain = ods("");
    refused(&plain, (0, 0), "A1:A1", |editor| {
        editor.set_cell(0, 0, array("A1:A1"))?;
        apply(editor, &["A1:B1"])
    });
    refused(&plain, (1, 0), "A1:B2", |editor| {
        apply(editor, &["A2:A3"])?;
        editor.set_cell(0, 0, array("A1:B2"))
    });
    refused(&plain, (0, 0), "A1:A1", |editor| {
        apply(editor, &["A1:B1"])?;
        let cell = nothing().with_formula("=1");
        editor.append_row([(0, cell.with_array_kind(ArrayKind::Classic))])
    });
    // Over a merge that is split it can.
    let file = ods(&row("", &(first(2, 1) + &covered(1))));
    let saved = save(file, |editor| {
        editor.set_cell(0, 0, array("A1:B1"))?;
        apply(editor, &["-A1:A1"])
    });
    assert_eq!(merged(&saved.unwrap()), [""; 0]);
}

// Spec §9.6 (E8, D22): nor with a table, a database range with a name, nor with
// a pivot table.
#[test]
fn a_merge_over_a_table_or_a_pivot_table_is_refused() {
    let inner = "<table:table-column/></table:table><table:database-ranges>\
                 <table:database-range table:name=\"T\" \
                 table:target-range-address=\"Data.A5:Data.B6\"/></table:database-ranges>\
                 <table:data-pilot-tables><table:data-pilot-table table:name=\"P\" \
                 table:target-range-address=\"Data.D5:Data.E6\"/></table:data-pilot-tables>\
                 <table:table table:name=\"Unused\">";
    let file = ods_table(inner);
    refused(&file, (3, 1), "table T", |e| apply(e, &["B4:B5"]));
    refused(&file, (5, 4), "pivot table in D5:E6", |e| {
        apply(e, &["E6:F6"])
    });
    let saved = save(file.clone(), |e| apply(e, &["C1:C9", "A4:B4"]));
    assert_eq!(merged(&saved.unwrap()), ["C1:C9", "A4:B4"]);
    // A filter is no table.
    let filter = changed_part(file, "content.xml", |xml| {
        xml.replace("\"T\"", "\"__Anonymous_Sheet_DB__0\"")
    });
    save(filter, |e| apply(e, &["B4:B5"])).unwrap();
}

// Spec §9.6 (D18, D19): the added rows start below a new merge as below one of
// the file, and where a split one no longer holds them.
#[test]
fn the_added_rows_see_the_changed_merges() {
    let lands = |old: &str, changes: &[&str]| {
        let saved = save(ods(old), |editor| {
            editor.append_row([(0, number(7.0))])?;
            apply(editor, changes)
        });
        let mut reader = read(saved.unwrap());
        reader.select_sheet(0).unwrap();
        let mut last = None;
        while let Some(row) = reader.next_row().unwrap() {
            let cell = row.get(0).map(|cell| cell.value() == Value::Number(7.0));
            last = last.max(cell.filter(|&found| found).map(|_| row.index() + 1));
        }
        last
    };
    let one = row("", ONE);
    assert_eq!(lands(&one, &["A1:A3"]), Some(4));
    assert_eq!(lands(&one, &["A2:A3"]), Some(2));
    let tall = ONE.replace(
        "<table:table-cell",
        &format!("<table:table-cell{}", spans(1, 3)),
    );
    let old = row("", &tall) + &row(&repeated("rows", 2), &covered(1));
    assert_eq!(lands(&old, &[]), Some(4));
    assert_eq!(lands(&old, &["-A2:A2"]), Some(2));
    // A new merge hides their Values, but not a Cell without one.
    let file = ods("");
    refused(&file, (0, 1), "A1:B1", |editor| {
        editor.append_row([(0, number(1.0)), (1, number(1.0))])?;
        apply(editor, &["A1:B1"])
    });
    let saved = save(file, |editor| {
        editor.append_row([(0, number(1.0)), (1, nothing())])?;
        apply(editor, &["A1:B1"])
    });
    assert_eq!(merged(&saved.unwrap()), ["A1:B1"]);
}

// Spec §9.6 (E8): the Styles do not change, and one given to the Cells of a
// merge goes to all of them.
#[test]
fn a_merge_and_a_style_go_together() {
    let mut red = Style::default();
    red.fill = Some(Color::rgb(0xFF, 0, 0));
    let saved = save(ods(&row("", &(first(2, 1) + &covered(1)))), |editor| {
        editor.set_style(text_range("A1:C2"), &red)?;
        apply(editor, &["-A1:A1", "B1:C2"])
    });
    let text = rows(&saved.unwrap());
    let red = |name: &str, more: &str| cell(name, &format!(" table:style-name=\"cs1-1\"{more}"));
    let hidden = red("covered-table-cell", "");
    assert_eq!(
        text,
        row(
            "",
            &(red("table-cell", "") + &red("table-cell", &spans(2, 2)) + &hidden)
        ) + &row("", &(red("table-cell", "") + &hidden + &hidden))
    );
}

// Spec §9.6 (D23): the comment and the shapes of a Cell stay when it is covered
// and when it is not any more, in the prefixes of the part.
#[test]
fn what_is_anchored_to_a_covered_cell_stays() {
    let inside = "<office:annotation><text:p>note</text:p></office:annotation>";
    let cell =
        |name: &str| format!("<t:{name} t:content-validation-name=\"v\">{inside}</t:{name}>");
    let row = |spans: &str, second: &str| {
        format!(
            "<t:table-row xmlns:t=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\">\
             <t:table-cell{spans}/>{second}</t:table-row>"
        )
    };
    let split = row("", &cell("table-cell"));
    let made = row(&spans(2, 1), &cell("covered-table-cell"));
    assert_eq!(changed(&split, &["A1:B1"]), made);
    let old = made.replace(" table:", " t:");
    assert_eq!(changed(&old, &["-A1:B1"]), split);
}

// Spec §9.6: no Value changes, so the Cached Results stay, and without a merge
// to split nothing does.
#[test]
fn nothing_else_changes() {
    let file = std::fs::read(fixture("editing/recalc.ods")).unwrap();
    let saved = save(file.clone(), |e| apply(e, &["X90:Y91"])).unwrap();
    let pairs = raw(&file).into_iter().zip(raw(&saved));
    let changed = pairs.filter(|(old, new)| old != new);
    let changed: Vec<_> = changed.map(|(old, _)| old.0).collect();
    assert_eq!(changed, [b"content.xml"]);
    let text = content(&saved);
    let results = |xml: &str| xml.matches("office:value=").count();
    assert_eq!(results(&text), results(&content(&file)));
    let saved = save(saved, |e| apply(e, &["-X91:X91"])).unwrap();
    assert_eq!(merged(&saved), [""; 0]);
    let saved = save(file.clone(), |e| apply(e, &["-A1:XFD1048576"])).unwrap();
    assert!(same(&saved, &file));
}

// Spec §5.5, §9.6 (E8): the errors of the Writer, at once, with nothing changed.
#[test]
fn a_wrong_range_is_refused_at_once() {
    let file = ods(&row("", &(first(2, 1) + &covered(1))));
    let mut editor = open(file.clone());
    for change in [
        "C1:C1",
        "A1:A1048577",
        "A1:XFE1",
        "-A1:A1048577",
        "-A1:XFE1",
    ] {
        let error = apply(&mut editor, &[change]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{change}");
        assert_eq!(place(&error), (Some("Data"), None, None));
    }
    assert!(same(&try_save(editor).unwrap(), &file));
}

// Spec §9.3, §9.6: a merge past the grid, and one split that shares a Cell with
// another that stays, are `Corrupt`: it cannot be told whose the Cell is.
#[test]
fn merges_that_cannot_be_told_are_corrupt() {
    let past = ods(&row("", &first(16_385, 1)));
    let shared = ods(&(row("", &(first(2, 2) + &covered(1))) + &row("", &first(3, 1))));
    for (file, change) in [(past, "D1:E1"), (shared.clone(), "-A1:A1")] {
        let error = save(file, |e| apply(e, &[change])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    }
    let saved = save(shared, |e| apply(e, &["-A2:A2"])).unwrap();
    assert_eq!(merged(&saved), [""; 0]);
}

// Spec §10.1: the merges count in the Memory Budget, those of the file too.
#[test]
fn the_merges_count_in_the_memory_budget() {
    let options = || EditOptions::default().memory_budget(1024 * 1024);
    let mut editor = Editor::open(Cursor::new(ods("")), options()).unwrap();
    let error = (0..100_000).find_map(|_| apply(&mut editor, &["-A1:B1"]).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
    let file = ods(&row(
        &repeated("rows", 1_000_000),
        &(first(2, 1) + &covered(1)),
    ));
    let mut editor = Editor::open(Cursor::new(file), options()).unwrap();
    apply(&mut editor, &["-A1:A1"]).unwrap();
    let error = try_save(editor).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
}
