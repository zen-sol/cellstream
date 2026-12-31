//! The merges, the array Formulas and the data tables of an xlsx once the
//! Editor inserts and deletes rows and columns (spec §9.6; #889 12.9d).
//! `move-blocks-excel.xlsx` is what Excel makes of `move-blocks.xlsx` with the
//! same changes.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{ArrayKind, CellInput, Error, ErrorKind, Result, Value};

use crate::editor::changed_part;
use crate::editor_links::between;
use crate::editor_moves::{applied, body, followed, sheet, with_rows};
use crate::editor_rename::{Edited, formula, read, refused, save, text};
use crate::helpers::{place, text_range};

const SHEET: &str = "xl/worksheets/sheet1.xml";

type Change = fn(&mut Edited) -> Result<()>;

/// The `<mergeCells>` of `ranges`.
fn merged(ranges: &[&str]) -> String {
    let ranges = ranges.iter().map(|r| format!("<mergeCell ref=\"{r}\"/>"));
    format!("<mergeCells>{}</mergeCells>", ranges.collect::<String>())
}

/// Checks that `error` refuses a change for the Cell `at` of the Sheet `Data`.
fn check(error: &Error, at: (u32, u16), what: &str) {
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{what}");
    let at = (Some("Data"), Some(at.0), Some(at.1));
    assert_eq!(place(error), at, "{what}: {error}");
}

// Spec §9.6 (F5): a merge widens and shrinks with its Cells, as in Excel; one
// left with a single Cell is none, and the list goes with the last one.
#[test]
fn a_merge_follows_its_cells() {
    let cases: [(&str, Change, &[&str]); 14] = [
        ("B2:C4", |e| e.insert_rows(1, 1), &["B3:C5"]),
        ("B2:C4", |e| e.insert_rows(2, 2), &["B2:C6"]),
        ("B2:C4", |e| e.insert_rows(4, 1), &["B2:C4"]),
        ("B2:C4", |e| e.insert_columns(3, 1), &["B2:C4"]),
        ("B2:C4", |e| e.insert_columns(2, 1), &["B2:D4"]),
        ("B2:C4", |e| e.delete_rows(3, 1), &["B2:C3"]),
        ("B2:C4", |e| e.delete_rows(2, 2), &["B2:C2"]),
        ("B2:C4", |e| e.delete_columns(2, 1), &["B2:B4"]),
        ("B2:C4", |e| e.delete_rows(1, 3), &[]),
        ("B2:B3", |e| e.delete_rows(2, 1), &[]),
        // Its first Cell, without a Value.
        ("B2:C4", |e| e.delete_rows(1, 1), &["B2:C3"]),
        ("B:C", |e| e.delete_rows(5, 1), &["B:C"]),
        // A single Cell, which Excel accepts.
        ("B9", |e| e.insert_rows(1, 1), &["B10"]),
        ("B9", |e| e.delete_rows(8, 1), &[]),
    ];
    for (old, change, new) in cases {
        let found = followed(&merged(&[old]), change);
        let expected = if new.is_empty() {
            String::new()
        } else {
            merged(new)
        };
        assert_eq!(found, expected, "{old} {new:?}");
    }
    let found = followed(&merged(&["B2:C4", "E2:E3", "F9:G9"]), |editor| {
        editor.delete_rows(2, 1)
    });
    assert_eq!(found, merged(&["B2:C3", "F8:G8"]));
}

// Spec §9.6 (F5): the Value of a merge is not lost with its first Cell, unless
// the Cell is emptied before or the merge goes whole.
#[test]
fn the_value_of_a_merge_is_not_lost() {
    let file = || {
        let rows = "<row r=\"2\"><c r=\"B2\"><v>7</v></c></row>";
        let merges = merged(&["B2:C4"]);
        sheet(&format!("<sheetData>{rows}</sheetData>{merges}"))
    };
    let after = |change: Change| {
        let body = body(&save(file(), change));
        let end = body.find("<mergeCells").unwrap_or(body.len());
        body[end..].to_owned()
    };
    let lost: [(Change, (u32, u16)); 5] = [
        (|e| e.delete_rows(1, 1), (1, 1)),
        (|e| e.delete_columns(0, 2), (1, 1)),
        (
            |e| {
                e.insert_rows(0, 1)?;
                e.delete_rows(2, 1)
            },
            (2, 1),
        ),
        (
            |e| {
                e.set_cell(1, 1, CellInput::new(Value::Empty))?;
                e.set_cell(1, 1, CellInput::new("new"))?;
                e.delete_rows(1, 1)
            },
            (1, 1),
        ),
        // A merge given before.
        (
            |e| {
                e.unmerge_cells(text_range("B2:B4"))?;
                e.merge_cells(text_range("B2:B3"))?;
                e.delete_rows(1, 1)
            },
            (1, 1),
        ),
    ];
    for (n, (change, at)) in lost.into_iter().enumerate() {
        check(&refused(file(), change), at, &n.to_string());
    }

    let emptied: Change = |e| {
        e.set_cell(1, 1, CellInput::new(Value::Empty))?;
        e.delete_rows(1, 1)
    };
    assert_eq!(after(emptied), merged(&["B2:C3"]));
    assert_eq!(after(|e| e.delete_rows(1, 3)), "");
    // Split before: the Value is of a Cell like the others.
    let split: Change = |e| {
        e.unmerge_cells(text_range("B2:B3"))?;
        e.delete_rows(1, 2)
    };
    assert_eq!(after(split), "");
    // Split after, in the new place.
    let split: Change = |e| {
        e.insert_rows(0, 5)?;
        e.unmerge_cells(text_range("C9:D9"))
    };
    assert_eq!(after(split), "");
    // The new first Cell, inserted, has nothing to lose.
    let twice: Change = |e| {
        e.insert_rows(2, 1)?;
        e.set_cell(1, 1, CellInput::new(Value::Empty))?;
        e.delete_rows(1, 1)?;
        e.delete_rows(1, 1)
    };
    assert_eq!(after(twice), merged(&["B2:C3"]));
    // One given over Cells without a Value.
    let given: Change = |e| {
        e.merge_cells(text_range("E2:E4"))?;
        e.set_cell(1, 1, CellInput::new(Value::Empty))?;
        e.delete_rows(1, 1)
    };
    assert_eq!(after(given), merged(&["B2:C3", "E2:E3"]));
}

// Spec §9.6 (F8): as in Excel, a merge is not pushed off the end of the grid,
// not even one of whole columns.
#[test]
fn a_merge_does_not_fall_off_the_grid() {
    for (range, first) in [("B1048575:B1048576", 1_048_574), ("B1:C1048576", 0)] {
        let error = refused(applied(&merged(&[range])), |e| e.insert_rows(4, 1));
        check(&error, (first, 1), range);
        let error = refused(applied(""), |e| {
            e.merge_cells(text_range(range))?;
            e.insert_rows(4, 1)
        });
        check(&error, (first, 1), range);
    }
}

/// The `rows`, from the second, with the Cells from B on.
fn grid(rows: &[&[&str]]) -> String {
    let rows = (2..).zip(rows).map(|(row, cells)| {
        let cells = ('B'..).zip(*cells);
        let cells = cells.map(|(column, inner)| format!("<c r=\"{column}{row}\">{inner}</c>"));
        format!("<row r=\"{row}\">{}</row>", cells.collect::<String>())
    });
    rows.collect()
}

/// The `<f>` of the only Cell of `file` that has one with attributes, with its
/// reference, and the Cells with a Value.
fn block(file: &[u8]) -> (String, Vec<String>) {
    let body = body(file);
    let (mut block, mut values) = (String::new(), Vec::new());
    for cell in body.split("<c ").skip(1) {
        let at = cell
            .split_once("r=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        if let Some((_, rest)) = cell.split_once("<f ") {
            let end = rest.find("</f>").or_else(|| rest.find("/>")).unwrap();
            block = format!("{at} {}", &rest[..end]);
        }
        if cell.contains("<v>") {
            values.push(at.to_owned());
        }
    }
    (block, values)
}

/// [`block`] without the `t` of an array.
fn array(file: &[u8]) -> (String, Vec<String>) {
    let (block, values) = block(file);
    let words = block.split(' ').filter(|word| *word != "t=\"array\"");
    (words.collect::<Vec<_>>().join(" "), values)
}

// Spec §9.6 (F6): a classic array moves whole or not at all, as in Excel
// (`generation-log-move-blocks.json`).
#[test]
fn a_classic_array_moves_whole() {
    let first = "<f t=\"array\" ref=\"B2:B4\">A2:A4*2</f><v>1</v>";
    let file = || {
        with_rows(&grid(&[
            &[first],
            &["<v>2</v>"],
            &["<v>3</v>"],
            &["<v>9</v>"],
        ]))
    };
    let cases: [(Change, &str, &str); 6] = [
        (|e| e.insert_rows(1, 1), "B3 ref=\"B3:B5\">A3:A5*2", "B6"),
        (|e| e.insert_rows(4, 1), "B2 ref=\"B2:B4\">A2:A4*2", "B6"),
        (|e| e.insert_columns(1, 1), "C2 ref=\"C2:C4\">A2:A4*2", "C5"),
        (|e| e.delete_rows(0, 1), "B1 ref=\"B1:B3\">A1:A3*2", "B4"),
        (|e| e.delete_rows(1, 3), "", "B2"),
        // Replaced before: it is no more there.
        (
            |e| {
                e.set_cell(1, 1, CellInput::new(5.0))?;
                e.insert_rows(2, 1)?;
                e.delete_rows(1, 1)
            },
            "",
            "B5",
        ),
    ];
    for (n, (change, expected, value)) in cases.into_iter().enumerate() {
        let (found, values) = array(&save(file(), change));
        assert_eq!(found, expected, "{n}");
        assert_eq!(values, [value], "{n}");
    }
    let cases: [(Change, (u32, u16)); 5] = [
        (|e| e.insert_rows(2, 1), (1, 1)),
        (|e| e.delete_rows(3, 1), (1, 1)),
        (|e| e.delete_rows(0, 2), (1, 1)),
        // Replaced after.
        (
            |e| {
                e.insert_rows(2, 1)?;
                e.set_cell(1, 1, CellInput::new(5.0))
            },
            (1, 1),
        ),
        (
            |e| {
                e.insert_rows(0, 1)?;
                e.insert_rows(3, 1)?;
                e.delete_rows(2, 1)
            },
            (2, 1),
        ),
    ];
    for (n, (change, at)) in cases.into_iter().enumerate() {
        check(&refused(file(), change), at, &n.to_string());
    }
}

// The same for one given to the Editor before.
#[test]
fn an_array_given_before_moves() {
    fn give(e: &mut Edited, kind: ArrayKind) -> Result<()> {
        let array = formula("A2:A4*2").with_array_range(text_range("B2:B4"));
        e.set_cell(1, 1, array.with_array_kind(kind))
    }
    let under = || with_rows(&grid(&[&["<v>1</v>"], &["<v>2</v>"], &["<v>3</v>"]]));
    let saved = save(under(), |e| {
        give(e, ArrayKind::Classic)?;
        e.insert_rows(0, 1)?;
        e.insert_rows(5, 1)
    });
    let (found, values) = array(&saved);
    assert_eq!(found, "B3 ref=\"B3:B5\">A3:A5*2");
    assert_eq!(values, ["B3"]);
    for change in [
        |e: &mut Edited| e.insert_rows(2, 1),
        |e: &mut Edited| e.delete_rows(1, 1),
    ] {
        let error = refused(under(), |e| {
            give(e, ArrayKind::Classic)?;
            change(e)
        });
        check(&error, (1, 1), "given");
    }

    let saved = save(under(), |e| {
        give(e, ArrayKind::Dynamic)?;
        e.insert_rows(2, 1)
    });
    let (found, values) = array(&saved);
    assert_eq!(found, "B2 ref=\"B2:B5\">A2:A5*2");
    assert_eq!(values, ["B2"]);
    // What was under it does not come back when it goes.
    let saved = save(under(), |e| {
        give(e, ArrayKind::Dynamic)?;
        e.delete_rows(1, 1)
    });
    assert_eq!(array(&saved), (String::new(), vec![]));
}

// Spec §9.6 (F6): the Cells where a dynamic array spills move like the others,
// and go with its Formula, as in Excel.
#[test]
fn a_dynamic_array_spills_over_the_new_cells() {
    let file = || {
        let file = save(with_rows(""), |e| {
            let array = formula("A2:A4*2").with_array_range(text_range("B2:B4"));
            e.set_cell(1, 1, array.with_array_kind(ArrayKind::Dynamic))
        });
        let spill = "<row r=\"3\"><c r=\"B3\"><v>2</v></c></row><row r=\"4\"><c r=\"B4\" \
                     t=\"str\"><v>x</v></c></row><row r=\"5\"><c r=\"B5\"><v>9</v></c></row>";
        changed_part(file, SHEET, |xml| {
            xml.replace("</sheetData>", &format!("{spill}</sheetData>"))
        })
    };
    let cases: [(Change, &str, &str); 5] = [
        (|e| e.insert_rows(2, 1), "B2 ref=\"B2:B5\">A2:A5*2", "B6"),
        (|e| e.insert_rows(1, 1), "B3 ref=\"B3:B5\">A3:A5*2", "B6"),
        (|e| e.delete_rows(2, 1), "B2 ref=\"B2:B3\">A2:A3*2", "B4"),
        (|e| e.delete_rows(1, 1), "", "B4"),
        (|e| e.delete_rows(1, 3), "", "B2"),
    ];
    for (n, (change, expected, left)) in cases.into_iter().enumerate() {
        let (found, values) = array(&save(file(), change));
        assert_eq!(found, expected, "{n}");
        assert_eq!(values, [left], "{n}");
    }
}

// Spec §9.6 (F6): a data table has the row above it and the column to its left
// too, as in Excel; it goes whole, and it cites its input Cells.
#[test]
fn a_data_table_moves_whole() {
    let table =
        "<f t=\"dataTable\" ref=\"C3:D4\" dt2D=\"1\" dtr=\"1\" r1=\"A9\" r2=\"F1\"/><v>1</v>";
    let value = "<v>1</v>";
    let file = || with_rows(&grid(&[&[value; 3], &[value, table, value], &[value; 3]]));
    let of = |at: &str, cells: &str, r1: &str, r2: &str| {
        format!("{at} t=\"dataTable\" ref=\"{cells}\" dt2D=\"1\" dtr=\"1\" r1=\"{r1}\" r2=\"{r2}\"")
    };
    let cases: [(Change, String); 8] = [
        (|e| e.insert_rows(1, 1), of("C4", "C4:D5", "A10", "F1")),
        (|e| e.insert_rows(4, 1), of("C3", "C3:D4", "A10", "F1")),
        (|e| e.insert_columns(1, 1), of("D3", "D3:E4", "A9", "G1")),
        (|e| e.insert_columns(4, 1), of("C3", "C3:D4", "A9", "G1")),
        (|e| e.delete_rows(5, 1), of("C3", "C3:D4", "A8", "F1")),
        (|e| e.delete_rows(2, 2), String::new()),
        (|e| e.delete_columns(1, 3), String::new()),
        (|e| e.delete_rows(0, 9), String::new()),
    ];
    // The attributes that change go last.
    let words = |text: &str| {
        let mut words: Vec<_> = text.split(' ').map(str::to_owned).collect();
        words.sort_unstable();
        words
    };
    for (n, (change, expected)) in cases.into_iter().enumerate() {
        let (found, _) = block(&save(file(), change));
        assert_eq!(words(&found), words(&expected), "{n}");
    }
    let cases: [(Change, (u32, u16)); 8] = [
        (|e| e.insert_rows(2, 1), (2, 2)),
        (|e| e.insert_rows(3, 1), (2, 2)),
        (|e| e.insert_columns(2, 1), (2, 2)),
        (|e| e.delete_rows(1, 1), (2, 2)),
        (|e| e.delete_columns(1, 1), (2, 2)),
        (|e| e.delete_columns(3, 1), (2, 2)),
        // An input Cell: the place is that after the changes.
        (|e| e.delete_rows(8, 1), (2, 2)),
        (|e| e.delete_rows(0, 1), (1, 2)),
    ];
    for (n, (change, at)) in cases.into_iter().enumerate() {
        check(&refused(file(), change), at, &n.to_string());
    }
    // One that Excel left without its input Cells, and one replaced before.
    let lost = changed_part(file(), SHEET, |xml| {
        xml.replace("dt2D", "del1=\"1\" del2=\"1\" dt2D")
    });
    let (found, _) = block(&save(lost, |e| e.delete_rows(8, 1)));
    assert!(found.contains("r1=\"A9\""), "{found}");
    let saved = save(file(), |e| {
        e.set_cell(2, 2, CellInput::new(5.0))?;
        e.insert_rows(3, 1)?;
        e.delete_rows(9, 1)
    });
    assert_eq!(block(&saved).0, "");
}

/// The merges, the arrays and the data tables of the worksheet `part`.
fn blocks(file: &[u8], part: &str) -> Vec<String> {
    let xml = text(file, part);
    let mut found: Vec<_> = between(&xml, "<mergeCell ref=\"", "\"")
        .map(str::to_owned)
        .collect();
    for formula in between(&xml, "<f ", "<") {
        let (attributes, text) = formula.split_once('>').unwrap();
        let mut words: Vec<_> = attributes.trim_end_matches('/').split(' ').collect();
        words.sort_unstable();
        found.push(format!("{} {text}", words.join(" ")));
    }
    found.sort_unstable();
    found
}

// Spec §9.6: what Excel makes of them with the same changes, `Build-MoveBlocks`
// of `make-fixtures.ps1`.
#[test]
fn the_blocks_follow_as_in_excel() {
    let saved = save(read("move-blocks.xlsx"), |editor| {
        editor.select_sheet("merges")?;
        editor.insert_rows(2, 1)?;
        editor.delete_rows(7, 2)?;
        editor.insert_columns(9, 1)?;
        editor.insert_rows(0, 1)?;
        editor.select_sheet("arrays")?;
        editor.insert_rows(7, 1)?;
        editor.insert_rows(1, 1)?;
        editor.insert_columns(0, 1)?;
        editor.delete_rows(13, 1)?;
        editor.select_sheet("gone")?;
        editor.delete_rows(1, 3)?;
        editor.delete_rows(3, 1)?;
        editor.select_sheet("table")?;
        editor.insert_rows(0, 1)?;
        editor.insert_rows(6, 1)?;
        editor.insert_columns(1, 1)?;
        editor.select_sheet("two")?;
        editor.insert_rows(4, 1)?;
        editor.insert_columns(1, 1)?;
        editor.delete_rows(6, 2)?;
        editor.select_sheet("gone table")?;
        editor.delete_rows(2, 3)
    });
    let excel = read("move-blocks-excel.xlsx");
    let mut counts = Vec::new();
    for sheet in 2..=7 {
        let part = format!("xl/worksheets/sheet{sheet}.xml");
        let ours = blocks(&saved, &part);
        assert_eq!(ours, blocks(&excel, &part), "{part}");
        counts.push(ours.len());
    }
    assert_eq!(counts, [4, 3, 0, 1, 1, 0]);
}
