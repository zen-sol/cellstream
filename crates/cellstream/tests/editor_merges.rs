//! The merges that the Editor makes and splits in an xlsx (spec §5.5, §9.6;
//! #889 12.8c). `merge-values.xlsx` has two Cells with a Value, not merged and
//! merged, and merges to split; `merge-values-excel.xlsx` is what Excel makes
//! of it by hand, and their log what it shows.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    ArrayKind, CellInput, EditOptions, Editor, Error, ErrorKind, Format, Result, SaveOptions,
    Style, Value, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, raw, same, with_part};
use crate::helpers::{open, part, place, text_range};

const SHEET: &str = "xl/worksheets/sheet1.xml";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
/// D1 and D2 with a Value.
const VALUES: &str = "<row r=\"1\"><c r=\"D1\"><v>1</v></c></row>\
                      <row r=\"2\"><c r=\"D2\"><v>2</v></c></row>";

type Edited = Editor<Cursor<Vec<u8>>>;

fn edit(file: Vec<u8>) -> Edited {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

/// `file` after `change`.
fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Result<Vec<u8>> {
    let mut editor = edit(file);
    change(&mut editor)?;
    editor.save(Vec::new(), SaveOptions::default())
}

/// The default xlsx with `rows`, then `after`.
fn sheet(rows: &str, after: &str) -> Vec<u8> {
    with_part(SHEET, |_| {
        format!("<worksheet xmlns=\"{MAIN}\"><sheetData>{rows}</sheetData>{after}</worksheet>")
    })
}

/// A `<mergeCells>` with `ranges`.
fn merges(ranges: &[&str]) -> String {
    let cells = ranges.iter().map(|r| format!("<mergeCell ref=\"{r}\"/>"));
    format!("<mergeCells>{}</mergeCells>", cells.collect::<String>())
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

/// What `changes` make of `after`, the elements after an empty `sheetData`.
fn changed(after: &str, changes: &[&str]) -> String {
    let file = save(sheet("", after), |editor| apply(editor, changes)).unwrap();
    let text = part(&file, SHEET);
    let (_, after) = text.split_once("</sheetData>").unwrap();
    after.strip_suffix("</worksheet>").unwrap().into()
}

/// The merges of the Sheet `sheet` of `file`.
fn merged(file: Vec<u8>, sheet: usize) -> Vec<String> {
    let mut reader = open(file);
    reader.select_sheet(sheet).unwrap();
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
    let mut editor = edit(file.to_vec());
    change(&mut editor).unwrap();
    let error: Error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    assert_eq!(place(&error).1, Some(row), "{error}");
    assert_eq!(place(&error).2, Some(column), "{error}");
    assert!(error.to_string().contains(shown), "{error}");
}

fn read(name: &str) -> Vec<u8> {
    fs::read(fixture(name)).unwrap()
}

fn number(value: f64) -> CellInput<'static> {
    CellInput::new(value)
}

fn empty() -> CellInput<'static> {
    CellInput::new(Value::Empty)
}

// Spec §9.6, [ECMA-376-1] §18.3.1.55, §18.3.1.99: the new merges go after
// those of the part, or in an element of their own at its place.
#[test]
fn new_merges_are_written_in_their_place() {
    let two = ["D1:E2", "A1:B1"];
    assert_eq!(changed("", &two), merges(&two));
    assert_eq!(
        changed(
            "<mergeCells count=\"1\">\n<mergeCell ref=\"G1:G2\"/>\n</mergeCells>",
            &two
        ),
        "<mergeCells><mergeCell ref=\"G1:G2\"/>\n<mergeCell ref=\"D1:E2\"/>\
         <mergeCell ref=\"A1:B1\"/></mergeCells>"
    );
    let before = "<sheetProtection sheet=\"1\"/><autoFilter ref=\"A5:B6\"/>";
    let after = "<phoneticPr fontId=\"0\"/><pageMargins left=\"1\" right=\"1\" top=\"1\" \
                 bottom=\"1\" header=\"1\" footer=\"1\"/>";
    assert_eq!(
        changed(&format!("{before}{after}"), &two),
        format!("{before}{}{after}", merges(&two))
    );
    assert_eq!(changed("<mergeCells/>", &two), merges(&two));
    // In the namespace of the part.
    let file = with_part(SHEET, |_| {
        format!("<x:worksheet xmlns:x=\"{MAIN}\"><x:sheetData/></x:worksheet>")
    });
    let text = part(&save(file, |e| apply(e, &["A1:B1"])).unwrap(), SHEET);
    let new = "<x:sheetData/><x:mergeCells><x:mergeCell ref=\"A1:B1\"/></x:mergeCells></x:work";
    assert!(text.contains(new), "{text}");
}

// Spec §9.6 (E8): every merge that shares a Cell with the range goes, also one
// that is not all in it; an empty `<mergeCells>`, which Excel refuses, too.
#[test]
fn unmerging_splits_every_merge_it_touches() {
    let old = merges(&["A1:B2", "C1:D2", "F1:G2"]);
    assert_eq!(changed(&old, &["-B2:C2"]), merges(&["F1:G2"]));
    assert_eq!(changed(&old, &["-A1:XFD1048576"]), "");
    // A single Cell, and a range without merges.
    assert_eq!(changed(&old, &["-G2:G2"]), merges(&["A1:B2", "C1:D2"]));
    assert_eq!(changed(&old, &["-A3:Z9", "-E1:E1"]), old);
    assert_eq!(changed("", &["-A1:B2"]), "");
    // One of a single Cell merges nothing: it does not refuse a new one, but
    // goes, as Excel refuses a file with both ("one cell in another" in
    // `generation-log-merge-values.json`).
    let cells = merges(&["A1", "C3:C3", "E5"]);
    assert_eq!(
        changed(&cells, &["A1:B2", "-C1:C9"]),
        merges(&["E5", "A1:B2"])
    );
}

// Spec §9.6 (E8): merging and unmerging count in the order given.
#[test]
fn the_changes_count_in_their_order() {
    let old = merges(&["A1:B2"]);
    assert_eq!(changed(&old, &["-A1:A1", "B1:C1"]), merges(&["B1:C1"]));
    assert_eq!(
        changed(&old, &["D1:E1", "G1:H1", "-E1:E1", "E1:F1"]),
        merges(&["A1:B2", "G1:H1", "E1:F1"])
    );
    assert_eq!(changed("", &["D1:E1", "-E1:E1"]), "");
    let file = sheet("", &old);
    refused(&file, (0, 1), "A1:B2", |e| apply(e, &["B1:C1", "-A1:C2"]));
    refused(&file, (1, 0), "A1:B2", |e| apply(e, &["A2:A3"]));
    refused(&file, (0, 0), "A1:B2", |e| apply(e, &["A1:B2"]));
    refused(&file, (4, 0), "B5:B6", |e| apply(e, &["B5:B6", "A5:C5"]));
}

// Spec §9.6 (E7), as Excel by hand: after emptying the Cell that it covers, the
// merge reads as the one that Excel makes; with the Value left there Excel
// still sums it ("kept" in `generation-log-merge-values.json`), so the merge
// alone is refused.
#[test]
fn a_covered_value_is_refused_until_it_is_emptied() {
    let source = read("merge-values.xlsx");
    let log = read("generation-log-merge-values.json");
    let log = String::from_utf8(log).unwrap();
    assert!(
        log.contains("merged D1:D2, SUM(D1:D2) = 1, D2 = []"),
        "{log}"
    );
    assert!(
        log.contains("merged D1:D2, SUM(D1:D2) = 3, D2 = [2]"),
        "{log}"
    );
    refused(&source, (1, 3), "D1:D2", |e| apply(e, &["D1:D2"]));
    let excel = read("merge-values-excel.xlsx");
    for first in [true, false] {
        let saved = save(source.clone(), |editor| {
            if first {
                editor.set_cell(1, 3, empty())?;
            }
            apply(editor, &["D1:D2"])?;
            if !first {
                editor.set_cell(1, 3, empty())?;
            }
            editor.select_sheet(2)?;
            apply(editor, &["-B2:C2"])
        });
        let saved = saved.unwrap();
        for sheet in 0..3 {
            assert_eq!(merged(saved.clone(), sheet), merged(excel.clone(), sheet));
        }
        assert!(!part(&saved, SHEET).contains("<v>2</v>"));
    }
    // The merge that the file already has over a Value is no change.
    let saved = save(source, |editor| {
        editor.select_sheet(1)?;
        apply(editor, &["F1:G1"])
    });
    assert_eq!(merged(saved.unwrap(), 1), ["D1:D2", "F1:G1"]);
}

// Spec §9.6 (E7): the first covered Cell with a Value, in the order of the rows,
// is the one of the error, whatever it holds and wherever it comes from.
#[test]
fn every_kind_of_value_is_refused() {
    let refused = |rows: &str, at, change: &dyn Fn(&mut Edited) -> Result<()>| {
        refused(&sheet(rows, ""), at, "A1:C3", |editor| {
            apply(editor, &["A1:C3"])?;
            change(editor)
        });
    };
    let none = |_: &mut Edited| Ok(());
    for value in [
        "<c r=\"B1\"><v>0</v></c>",
        "<c r=\"B1\"><f>1+1</f></c>",
        "<c r=\"B1\" t=\"str\"><f>\"\"</f><v></v></c>",
        "<c r=\"B1\" t=\"str\"><v></v></c>",
        "<c r=\"B1\" t=\"b\"><v>0</v></c>",
        "<c r=\"B1\" t=\"inlineStr\"><is><r><t> </t></r></is></c>",
    ] {
        let rows = format!("<row r=\"1\"><c r=\"A1\"><v>1</v></c>{value}</row>");
        refused(&rows, (0, 1), &none);
        // A changed Cell after it is not the first.
        refused(&rows, (0, 1), &|e| e.set_cell(1, 0, number(1.0)));
    }
    // New Cells, in a row of the part and in one of their own.
    let row = "<row r=\"2\"><c r=\"A2\" s=\"0\"/><c r=\"C2\" t=\"n\"><v> </v></c></row>";
    refused(row, (1, 1), &|e| e.set_cell(1, 1, number(1.0)));
    refused(row, (2, 0), &|e| {
        e.set_cell(2, 0, empty().with_formula("=1"))
    });
    refused(row, (1, 2), &|e| e.set_cell(1, 2, CellInput::new("x")));
    // Without them, and outside the range, nothing is hidden.
    let saved = save(sheet(row, ""), |editor| {
        apply(editor, &["A1:C3", "E1:E1048576"])?;
        editor.set_cell(0, 0, number(1.0))?;
        editor.set_cell(1, 0, empty())?;
        editor.set_cell(1, 3, number(1.0))?;
        editor.set_cell(3, 0, number(1.0))?;
        editor.set_style(text_range("A1:C3"), &Style::default())
    });
    assert_eq!(merged(saved.unwrap(), 0), ["A1:C3", "E1:E1048576"]);
}

// Spec §9.6: once its merge is split a Cell takes a Value, in any order.
#[test]
fn a_cell_of_a_split_merge_can_change() {
    let file = sheet(
        "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>",
        &merges(&["A1:B2"]),
    );
    refused(&file, (0, 1), "A1:B2", |e| e.set_cell(0, 1, number(2.0)));
    for first in [true, false] {
        let saved = save(file.clone(), |editor| {
            if first {
                apply(editor, &["-A1:A1"])?;
            }
            editor.set_cell(0, 1, number(2.0))?;
            if first {
                Ok(())
            } else {
                apply(editor, &["-A1:A1"])
            }
        });
        let text = part(&saved.unwrap(), SHEET);
        assert!(text.contains("<c r=\"B1\"><v>2</v></c>"), "{text}");
    }
}

// Spec §9.6 (E8): a new merge shares no Cell with an array Formula, a data
// table, a table or a pivot table.
#[test]
fn a_merge_over_an_array_or_a_table_is_refused() {
    let array = |kind: &str| {
        let formula = format!("<f t=\"{kind}\" ref=\"B2:B3\">1</f>");
        sheet(&format!("<row r=\"2\"><c r=\"B2\">{formula}</c></row>"), "")
    };
    for kind in ["array", "dataTable"] {
        let file = array(kind);
        refused(&file, (2, 1), "B2:B3", |e| apply(e, &["B3:C3"]));
        refused(&file, (0, 0), "B2:B3", |e| apply(e, &["A1:B2"]));
        // One replaced or emptied does not count.
        let saved = save(file, |editor| {
            editor.set_cell(1, 1, number(1.0))?;
            apply(editor, &["B2:C3"])
        });
        assert_eq!(merged(saved.unwrap(), 0), ["B2:C3"]);
    }
    // A new one, also of the first Cell alone or of an added row.
    let new = |range: &str| {
        let cell = empty()
            .with_formula("=1")
            .with_array_kind(ArrayKind::Classic);
        cell.with_array_range(text_range(range))
    };
    let plain = sheet("", "");
    refused(&plain, (0, 0), "A1:A1", |editor| {
        editor.set_cell(0, 0, new("A1:A1"))?;
        apply(editor, &["A1:B1"])
    });
    refused(&plain, (1, 0), "A1:B2", |editor| {
        apply(editor, &["A2:A3"])?;
        editor.set_cell(0, 0, new("A1:B2"))
    });
    refused(&plain, (0, 0), "A1:A1", |editor| {
        apply(editor, &["A1:B1"])?;
        let cell = empty()
            .with_formula("=1")
            .with_array_kind(ArrayKind::Dynamic);
        editor.append_row([(0, cell)])
    });
    // The table A1:B4 and the pivot table A1:B4 of the fixtures.
    let table = read("editing/table.xlsx");
    refused(&table, (0, 1), "the new merge", |e| apply(e, &["B1:C1"]));
    let pivot = read("editing/parts.xlsx");
    refused(&pivot, (3, 1), "A1:B4", |editor| {
        editor.select_sheet(1)?;
        apply(editor, &["B4:C5"])
    });
}

// Spec §9.6 (D18): the added rows start below a new merge as below one of the
// file, and where a split one no longer holds them.
#[test]
fn the_added_rows_see_the_changed_merges() {
    let lands = |after: &str, changes: &[&str]| {
        let row = "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>";
        let saved = save(sheet(row, after), |editor| {
            editor.append_row([(0, number(7.0))])?;
            apply(editor, changes)
        });
        let text = part(&saved.unwrap(), SHEET);
        let (before, _) = text.split_once("\"><v>7</v>").unwrap();
        before.rsplit_once("\"A").unwrap().1.to_owned()
    };
    assert_eq!(lands("", &["A1:A3"]), "4");
    assert_eq!(lands("", &["A2:A3"]), "2");
    assert_eq!(lands(&merges(&["A1:A3"]), &["-A2:A2"]), "2");
    // A new merge lower hides their Values, but not a Cell without one.
    let file = sheet("", "");
    refused(&file, (0, 1), "A1:B1", |editor| {
        editor.append_row([(0, number(1.0)), (1, number(1.0))])?;
        apply(editor, &["A1:B1"])
    });
    let saved = save(file, |editor| {
        editor.append_row([(0, number(1.0)), (1, empty())])?;
        apply(editor, &["A1:B1"])
    });
    assert_eq!(merged(saved.unwrap(), 0), ["A1:B1"]);
}

// Spec §9.6: only the merges change, in the part of the Sheet alone: no Value
// does, so the Cached Results stay.
#[test]
fn nothing_else_changes() {
    let file = read("editing/recalc.xlsx");
    let saved = save(file.clone(), |e| apply(e, &["X90:Y91"])).unwrap();
    let pairs = raw(&file).into_iter().zip(raw(&saved));
    let changed = pairs.filter(|(old, new)| old != new);
    let changed: Vec<_> = changed.map(|(old, _)| old.0).collect();
    assert_eq!(changed, [SHEET.as_bytes()]);
    let text = part(&saved, SHEET).replace(&merges(&["X90:Y91"]), "");
    assert_eq!(text, part(&file, SHEET));
}

// Spec §5.5, §9.6 (E8): the errors of the Writer, at once, with nothing changed.
#[test]
fn a_wrong_range_is_refused_at_once() {
    let file = sheet(VALUES, &merges(&["A1:B1"]));
    let mut editor = edit(file.clone());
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
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(same(&saved, &file));
}

// Spec §9.6, "Operazioni": the other File Formats do not have them yet.
#[test]
fn ods_and_xls_are_unsupported() {
    for format in [Format::Ods, Format::Xls] {
        let options = WriteOptions::default();
        let mut writer = Writer::create(Cursor::new(Vec::new()), format, options).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        let mut editor = edit(writer.finish().unwrap().into_inner());
        for change in ["A1:B1", "-A1:B1"] {
            let error = apply(&mut editor, &[change]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
        }
    }
}

// Spec §9.1: a part whose merges cannot be told, or without rows, is `Corrupt`.
#[test]
fn merges_that_cannot_be_read_are_corrupt() {
    let no_rows = changed_part(sheet("", ""), SHEET, |text| {
        text.replace("<sheetData></sheetData>", "")
    });
    for file in [sheet("", &merges(&["A1:?"])), no_rows] {
        let error = save(file, |e| apply(e, &["D1:E1"])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }
}

// Spec §10.1: the merges count in the Memory Budget.
#[test]
fn the_merges_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let mut editor = Editor::open(Cursor::new(sheet("", "")), options).unwrap();
    let error = (0..100_000).find_map(|_| apply(&mut editor, &["-A1:B1"]).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}

// Spec §9.6: an xlsx Strict stays Strict, and takes the merges.
#[test]
fn a_strict_workbook_takes_the_merges() {
    let saved = save(read("editing/strict.xlsx"), |e| apply(e, &["X90:Y91"])).unwrap();
    assert!(part(&saved, SHEET).contains("http://purl.oclc.org/ooxml/spreadsheetml/main"));
    assert!(merged(saved, 0).contains(&"X90:Y91".to_owned()));
}
