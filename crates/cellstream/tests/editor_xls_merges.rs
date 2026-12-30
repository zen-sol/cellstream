//! The merges that the Editor makes and splits in an xls (spec §5.5, §9.6;
//! #889 12.8q): the `MergeCells` records of [MS-XLS] 2.4.168.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Write};

use cellstream::{
    ArrayKind, CellInput, EditOptions, Editor, ErrorKind, Format, Result, SaveOptions, Style,
    Value, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor_xls::records;
use crate::helpers::{open, place, text_range};

const MERGE_CELLS: u16 = 0x00E5;
const DX_GCOL: u16 = 0x0099;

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

/// An xls of one Sheet with `merges` and, after them, the Cells of `rows`.
fn written(merges: &[&str], rows: &[&[(u16, f64)]]) -> Vec<u8> {
    let options = WriteOptions::default();
    let mut writer = Writer::create(Cursor::new(Vec::new()), Format::Xls, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for merge in merges {
        writer.merge_cells(text_range(merge)).unwrap();
    }
    for (row, cells) in (0..).zip(rows) {
        let cells = cells.iter().map(|&(c, v)| (c, CellInput::new(v)));
        writer.add_row(row, cells, None).unwrap();
    }
    writer.finish().unwrap().into_inner()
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

/// The merges of the first Sheet of `file`.
fn merged(file: &[u8]) -> Vec<String> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(0).unwrap();
    while reader.next_row().unwrap().is_some() {}
    let ranges = reader.merged_ranges().unwrap();
    ranges.iter().map(ToString::to_string).collect()
}

/// The number of ranges of each `MergeCells` of `file`.
fn counts(file: &[u8]) -> Vec<usize> {
    let records = records(file).into_iter();
    let merges = records.filter(|record| record.1 == MERGE_CELLS);
    merges
        .map(|(_, _, data)| {
            let count = usize::from(u16::from_le_bytes([data[0], data[1]]));
            assert_eq!(data.len(), 2 + 8 * count);
            count
        })
        .collect()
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
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    assert_eq!(
        (place(&error).1, place(&error).2),
        (Some(row), Some(column))
    );
    assert!(error.to_string().contains(shown), "{error}");
}

/// The Workbook of `file` with the ranges of its first `MergeCells` as
/// `ranges`, as (first row, last row, first column, last column), which is
/// how [MS-XLS] 2.5.208 `Ref8` holds them.
fn with_ranges(file: &[u8], ranges: &[[u16; 4]]) -> Vec<u8> {
    let mut stream = Vec::new();
    for (_, kind, mut data) in records(file) {
        if kind == MERGE_CELLS {
            let len = data.len();
            data.truncate(2);
            data.extend(ranges.iter().flatten().flat_map(|v| v.to_le_bytes()));
            assert_eq!(data.len(), len, "the positions of the Sheets would move");
        }
        stream.extend(kind.to_le_bytes());
        stream.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
        stream.extend(data);
    }
    let mut compound = cfb::CompoundFile::open(Cursor::new(file.to_vec())).unwrap();
    let mut workbook = compound.create_stream("/Workbook").unwrap();
    workbook.write_all(&stream).unwrap();
    drop(workbook);
    compound.flush().unwrap();
    compound.into_inner().into_inner()
}

fn number(value: f64) -> CellInput<'static> {
    CellInput::new(value)
}

fn empty() -> CellInput<'static> {
    CellInput::new(Value::Empty)
}

// Spec §9.6 (E7, E8): new merges are made, and every merge that shares a Cell
// with a range goes, in the order given; a record left without ranges goes.
#[test]
fn merges_are_made_and_split() {
    let file = written(&["A1:B2", "C1:D2", "F1:G2"], &[]);
    let after = |changes: &[&str]| save(file.clone(), |e| apply(e, changes)).unwrap();
    assert_eq!(merged(&after(&["-B2:C2"])), ["F1:G2"]);
    assert_eq!(merged(&after(&["-G2:G2"])), ["A1:B2", "C1:D2"]);
    assert_eq!(counts(&after(&["-A1:IV65536"])), [0; 0]);
    let all = after(&["A3:B3", "-A1:A1", "A1:A2", "H1:H2", "-H2:H2"]);
    assert_eq!(merged(&all), ["C1:D2", "F1:G2", "A3:B3", "A1:A2"]);
    assert_eq!(counts(&all), [2, 2]);
    // Nothing to change leaves every record as it was.
    assert_eq!(records(&after(&["-A9:B9"])), records(&file));
    // A Sheet without merges takes them, after `DxGCol`.
    let saved = save(written(&[], &[&[(0, 1.0)]]), |editor| {
        editor.set_default_column_width(Some(20.0))?;
        apply(editor, &["C1:D1"])
    });
    let saved = saved.unwrap();
    assert_eq!(merged(&saved), ["C1:D1"]);
    let kinds: Vec<_> = records(&saved).iter().map(|r| r.1).collect();
    let at = |kind| kinds.iter().position(|&k| k == kind).unwrap();
    assert!(at(DX_GCOL) < at(MERGE_CELLS));
}

// [MS-XLS] 2.4.168: at most 1026 ranges in a record.
#[test]
fn many_new_merges_take_more_records() {
    let saved = save(written(&[], &[]), |editor| {
        (0..1500).try_for_each(|row| apply(editor, &[&format!("A{0}:B{0}", row + 1)]))
    });
    let saved = saved.unwrap();
    assert_eq!(counts(&saved), [1026, 474]);
    assert_eq!(merged(&saved).len(), 1500);
}

// Spec §9.6 (E7): a covered Cell with a Value is refused until it is emptied,
// the first one in the order of the rows.
#[test]
fn a_covered_value_is_refused_until_it_is_emptied() {
    let file = written(&["F1:G1"], &[&[(0, 1.0), (2, 3.0)], &[(0, 2.0), (1, 4.0)]]);
    refused(&file, (0, 2), "A1:C3", |e| apply(e, &["A1:C3"]));
    refused(&file, (1, 0), "A1:B3", |e| apply(e, &["A1:B3"]));
    // A changed Cell that has a Value, and one that the file does not have.
    refused(&file, (0, 1), "A1:C3", |editor| {
        apply(editor, &["A1:C3"])?;
        editor.set_cell(0, 1, number(1.0))
    });
    refused(&file, (4, 0), "A4:A5", |editor| {
        apply(editor, &["A4:A5"])?;
        editor.set_cell(4, 0, CellInput::new("x"))
    });
    refused(&file, (4, 0), "A4:A5", |editor| {
        apply(editor, &["A4:A5"])?;
        editor.set_cell(4, 0, empty().with_formula("=1"))
    });
    for first in [true, false] {
        let saved = save(file.clone(), |editor| {
            if first {
                editor.set_cell(1, 0, empty())?;
            }
            apply(editor, &["A1:A2"])?;
            if !first {
                editor.set_cell(1, 0, empty())?;
            }
            editor.set_style(text_range("A1:A2"), &Style::default())
        });
        assert_eq!(merged(&saved.unwrap()), ["F1:G1", "A1:A2"]);
    }
}

// Spec §9.6: once its merge is split a Cell takes a Value, in any order, and
// no new merge shares a Cell with one that stays.
#[test]
fn the_merges_of_the_file_and_the_other_changes() {
    let file = written(&["A1:B2"], &[&[(0, 1.0)]]);
    refused(&file, (0, 1), "A1:B2", |e| e.set_cell(0, 1, number(2.0)));
    refused(&file, (0, 1), "A1:B2", |e| apply(e, &["B1:C1", "-A1:C2"]));
    refused(&file, (4, 0), "B5:B6", |e| apply(e, &["B5:B6", "A5:C5"]));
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
        assert_eq!(merged(&saved.unwrap()), [""; 0]);
    }
}

// Spec §9.6: a range of one Cell merges nothing and stays; a backward one is
// read as in the Reader.
#[test]
fn the_odd_ranges_of_a_file_are_read_as_the_reader_reads_them() {
    let file = written(&["A1:B1", "C1:D1"], &[]);
    let odd = with_ranges(&file, &[[2, 2, 2, 2], [1, 0, 1, 0]]);
    assert_eq!(merged(&odd), ["A1:B2"]);
    let saved = save(odd.clone(), |e| apply(e, &["C3:D4"])).unwrap();
    assert_eq!(merged(&saved), ["A1:B2", "C3:D4"]);
    assert_eq!(counts(&saved), [2, 1]);
    refused(&odd, (1, 1), "A1:B2", |e| apply(e, &["B2:B3"]));
    refused(&odd, (0, 1), "A1:B2", |e| e.set_cell(0, 1, number(1.0)));
    let past = with_ranges(&file, &[[0, 0, 0, 256], [1, 1, 0, 1]]);
    let error = save(past, |e| apply(e, &["E1:F1"])).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
}

// Spec §9.6 (E8): a new merge shares no Cell with an array Formula, a data
// table, a table or a pivot table.
#[test]
fn a_merge_over_an_array_or_a_table_is_refused() {
    let new = |range: &str| {
        let cell = empty()
            .with_formula("=1")
            .with_array_kind(ArrayKind::Classic);
        cell.with_array_range(text_range(range))
    };
    let plain = written(&[], &[]);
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
            .with_array_kind(ArrayKind::Classic);
        editor.append_row([(0, cell)])
    });
    // The same array, now of the file: whole, replaced or emptied.
    let array = save(plain, |e| e.set_cell(1, 1, new("B2:B3"))).unwrap();
    refused(&array, (2, 1), "B2:B3", |e| apply(e, &["B3:C3"]));
    refused(&array, (0, 0), "B2:B3", |e| apply(e, &["A1:B2"]));
    let saved = save(array, |editor| {
        editor.set_cell(1, 1, empty())?;
        apply(editor, &["B2:C3"])
    });
    assert_eq!(merged(&saved.unwrap()), ["B2:C3"]);
    // The table of the fixture is at A1, and the body of its pivot table F3:G8.
    let table = fs::read(fixture("editing/table.xls")).unwrap();
    refused(&table, (0, 0), "the table", |e| apply(e, &["A1:B1"]));
    let file = fs::read(fixture("unread-contents.xls")).unwrap();
    let mut refusals = 0;
    for sheet in 0..edit(file.clone()).sheets().len() {
        let mut editor = edit(file.clone());
        if editor.select_sheet(sheet).is_err() {
            continue;
        }
        apply(&mut editor, &["G8:H9"]).unwrap();
        if let Err(error) = editor.save(Vec::new(), SaveOptions::default()) {
            assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
            assert_eq!(error.location().row(), Some(7));
            assert!(error.to_string().contains("pivot table in F3:G8"));
            refusals += 1;
        }
    }
    assert_eq!(refusals, 1);
}

// Spec §9.6 (D18): the added rows start below a new merge as below one of the
// file, and where a split one no longer holds them.
#[test]
fn the_added_rows_see_the_changed_merges() {
    let lands = |merges: &[&str], changes: &[&str]| {
        let file = written(merges, &[&[(0, 1.0)]]);
        let saved = save(file, |editor| {
            editor.append_row([(0, number(7.0))])?;
            apply(editor, changes)
        });
        let mut reader = open(saved.unwrap());
        reader.select_sheet(0).unwrap();
        let mut last = 0;
        while let Some(row) = reader.next_row().unwrap() {
            last = row.index() + 1;
        }
        last
    };
    assert_eq!(lands(&[], &["A1:A3"]), 4);
    assert_eq!(lands(&[], &["A2:A3"]), 2);
    assert_eq!(lands(&["A1:A3"], &["-A2:A2"]), 2);
    let file = written(&[], &[]);
    refused(&file, (0, 1), "A1:B1", |editor| {
        editor.append_row([(0, number(1.0)), (1, number(1.0))])?;
        apply(editor, &["A1:B1"])
    });
    let saved = save(file, |editor| {
        editor.append_row([(0, number(1.0)), (1, empty())])?;
        apply(editor, &["A1:B1"])
    });
    assert_eq!(merged(&saved.unwrap()), ["A1:B1"]);
}

// Spec §5.5, §9.6 (E8): the errors of the Writer, at once, with nothing changed.
#[test]
fn a_wrong_range_is_refused_at_once() {
    let file = written(&["A1:B1"], &[]);
    let mut editor = edit(file.clone());
    for change in ["C1:C1", "A1:A65537", "A1:IW1", "-A1:A65537", "-A1:IW1"] {
        let error = apply(&mut editor, &[change]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{change}");
        assert_eq!(place(&error), (Some("Data"), None, None));
    }
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(records(&saved), records(&file));
}

// Spec §10.1: the merges count in the Memory Budget.
#[test]
fn the_merges_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let mut editor = Editor::open(Cursor::new(written(&[], &[])), options).unwrap();
    let error = (0..100_000).find_map(|_| apply(&mut editor, &["-A1:B1"]).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}
