//! The Formulas that the Editor writes to an xls and what a change does to
//! those of the file (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use cellstream::{
    ArrayKind, CellInput, Date, EditOptions, Editor, ErrorKind, ReadOptions, SaveOptions, Style,
    Value, WriteOptions,
};

use crate::editor_xls::{assert_cell_tables, records};

#[path = "common/files.rs"]
#[expect(dead_code, reason = "only `fixture`")]
mod files;

use files::fixture;

const CALC_MODE: u16 = 0x000D;
const RECALC_ID: u16 = 0x01C1;

type Xls = Editor<Cursor<Vec<u8>>>;

/// The Formula and the Value of each Cell that has one of them.
type Cells = BTreeMap<(u32, u16), (Option<String>, String)>;

fn open(file: &[u8]) -> Xls {
    Editor::open(Cursor::new(file.to_vec()), EditOptions::default()).unwrap()
}

fn saved(editor: Xls) -> Vec<u8> {
    let file = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_cell_tables(&file);
    file
}

fn formula<'a>(text: &'a str, result: impl Into<Value<'a>>) -> CellInput<'a> {
    CellInput::new(result).with_formula(text)
}

/// An xls with a Sheet for each of `names`, the first with 1 in A1 and B1.
fn written(names: &[&str]) -> Vec<u8> {
    let options = WriteOptions::default();
    let mut writer = cellstream::xls::Writer::create(Vec::new(), options).unwrap();
    for (i, name) in names.iter().enumerate() {
        writer.start_sheet(name, &[]).unwrap();
        if i == 0 {
            let cells = [(0, Value::Number(1.0)), (1, Value::Number(1.0))];
            writer
                .add_row(0, cells.map(|(c, v)| (c, CellInput::new(v))), None)
                .unwrap();
        }
    }
    writer.finish().unwrap()
}

fn cells(file: &[u8], sheet: usize) -> Cells {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut cells = Cells::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            let formula = cell.formula().map(std::borrow::Cow::into_owned);
            let value = format!("{:?}", cell.value());
            cells.insert((row.index(), column), (formula, value));
        }
    }
    cells
}

/// The Formula and the Value of a Cell, as [`cells`] gives them.
fn of<'a>(formula: &str, value: impl Into<Value<'a>>) -> (Option<String>, String) {
    (Some(formula.to_owned()), format!("{:?}", value.into()))
}

/// The data of each record of kind `kind`.
fn all(file: &[u8], kind: u16) -> Vec<Vec<u8>> {
    let records = records(file).into_iter();
    records.filter(|r| r.1 == kind).map(|r| r.2).collect()
}

/// An xls of the fixtures of Editing.
fn editing(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/excel/editing");
    fs::read(dir.join(name)).unwrap()
}

// Spec §9.6: a new Formula keeps the Value given as its Cached Result, in a
// Cell that is there and in one that is not.
#[test]
fn a_new_formula_keeps_the_value_given() {
    let mut editor = open(&written(&["Data"]));
    editor.set_cell(0, 0, formula("=1+1", 2.0)).unwrap();
    editor
        .set_cell(1, 0, formula("=\"a\"&\"b\"", "ab"))
        .unwrap();
    editor.set_cell(1, 1, formula("=1>0", true)).unwrap();
    editor
        .set_cell(1, 2, formula("=NOW()", Value::Empty))
        .unwrap();
    let file = saved(editor);
    let found = cells(&file, 0);
    assert_eq!(found[&(0, 0)], of("=1+1", 2.0));
    assert_eq!(found[&(1, 0)], of("=\"a\"&\"b\"", "ab"));
    assert_eq!(found[&(1, 1)], of("=1>0", true));
    assert_eq!(found[&(1, 2)], of("=NOW()", ""));
}

// Spec §9.6 (12.0c, D8): a date as the Cached Result takes its Number Format,
// also in a Formula, and a Formula keeps the Style given.
#[test]
fn a_formula_with_a_date_and_a_style() {
    let date = Date::new(2026, 12, 29).unwrap();
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    let mut editor = open(&written(&["Data"]));
    let bold = editor.add_style(&bold).unwrap();
    let cell = formula("=TODAY()", date).with_style(bold);
    editor.set_cell(5, 2, cell).unwrap();
    let found = cells(&saved(editor), 0);
    assert_eq!(found[&(5, 2)], of("=TODAY()", date));
}

const SUP_BOOK: u16 = 0x01AE;
const EXTERN_SHEET: u16 = 0x0017;

/// The names of the Sheets of the tests of the links.
const SHEETS: [&str; 3] = ["Data", "Due parole", "Terzo"];

// Spec §9.2 and §9.6: a new Formula that cites a Sheet gets its `SupBook` and
// its `ExternSheet` in a file without them, and new entries in one that has
// them; the Formulas of the file keep their Sheets.
#[test]
fn a_new_formula_links_to_the_sheets() {
    let file = written(&SHEETS);
    assert_eq!(all(&file, SUP_BOOK).len(), 0);
    let mut editor = open(&file);
    editor.set_cell(1, 0, formula("=Terzo!A1", 1.0)).unwrap();
    editor
        .set_cell(1, 1, formula("=SUM('Due parole:Terzo'!A1)", 2.0))
        .unwrap();
    let first = saved(editor);
    assert_eq!(all(&first, SUP_BOOK).len(), 1);
    let found = cells(&first, 0);
    assert_eq!(found[&(1, 0)], of("=Terzo!A1", 1.0));
    assert_eq!(found[&(1, 1)], of("=SUM('Due parole:Terzo'!A1)", 2.0));

    // On another Sheet, one link that is there and a new one.
    let mut editor = open(&first);
    editor.select_sheet("Terzo").unwrap();
    editor.set_cell(0, 0, formula("=terzo!B1", 3.0)).unwrap();
    editor.set_cell(0, 1, formula("=Data!A1", 4.0)).unwrap();
    let second = saved(editor);
    assert_eq!(all(&second, SUP_BOOK).len(), 1);
    let entries = all(&second, EXTERN_SHEET);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0][..2], [3, 0]);
    let found = cells(&second, 2);
    assert_eq!(found[&(0, 0)], of("=Terzo!B1", 3.0));
    assert_eq!(found[&(0, 1)], of("=Data!A1", 4.0));
    let before = cells(&second, 0);
    assert_eq!(before[&(1, 1)], of("=SUM('Due parole:Terzo'!A1)", 2.0));
}

// Spec §9.6 (12.3a): a Sheet that the Workbook does not have is refused at once.
#[test]
fn a_formula_of_a_missing_sheet_is_refused_at_once() {
    let mut editor = open(&written(&["Data"]));
    let error = editor.set_cell(0, 0, formula("=Mai!A1", 0.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    let file = saved(editor);
    assert_eq!(all(&file, EXTERN_SHEET).len(), 0);
    assert_eq!(cells(&file, 0)[&(0, 0)].0, None);
}

/// The error of saving `file` after `change`, with its Location.
fn refused(file: &[u8], change: impl FnOnce(&mut Xls)) -> (ErrorKind, Option<(u32, u16)>, String) {
    let mut editor = open(file);
    change(&mut editor);
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    let at = error.location();
    let at = at.row().zip(at.column());
    (error.kind(), at, error.to_string())
}

// Spec §9.6 (12.0c, D14): writing in a covered Cell is refused, naming the one
// that shows, and so is emptying it; its Style changes.
#[test]
fn a_covered_cell_is_not_written() {
    let file = fs::read(fixture("merged.xls")).unwrap();
    // A1:C1 is merged.
    for value in [Value::Number(1.0), Value::Empty] {
        let (kind, at, why) = refused(&file, |editor| {
            editor.set_cell(0, 1, CellInput::new(value)).unwrap();
        });
        assert_eq!(kind, ErrorKind::EditRefused);
        assert_eq!(at, Some((0, 1)));
        assert!(why.contains("change A1"), "{why}");
    }
    let mut editor = open(&file);
    editor.set_cell(0, 0, formula("=1+1", 2.0)).unwrap();
    editor.clear_style("B1".parse().unwrap()).unwrap();
    assert_eq!(cells(&saved(editor), 0)[&(0, 0)], of("=1+1", 2.0));
}

/// The Cells of `file` after `change` on its Sheet `sheet`.
fn changed(file: &[u8], sheet: usize, change: impl FnOnce(&mut Xls)) -> Cells {
    let mut editor = open(file);
    editor.select_sheet(sheet).unwrap();
    change(&mut editor);
    cells(&saved(editor), sheet)
}

// Spec §9.6: when the first Cell of a shared Formula changes, each other one of
// the group gets its own, the one it had.
#[test]
fn the_cells_of_a_shared_formula_keep_it_when_the_first_changes() {
    for name in [
        "shared-formulas.xls",
        "shared-formulas-resaved.xls",
        "excel-12-formulas.xls",
    ] {
        let file = fs::read(fixture(name)).unwrap();
        // [MS-XLS] 2.4.260 ShrFmla follows the Formula of the first Cell.
        let mut masters = Vec::new();
        let (mut formula, mut bofs) = (None, 0_usize);
        for (_, kind, data) in records(&file) {
            let word = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
            match kind {
                0x0809 => bofs += 1,
                0x0006 => formula = Some((u32::from(word(0)), word(2))),
                0x04BC => masters.push((bofs - 2, formula.unwrap())),
                _ => {}
            }
        }
        assert!(!masters.is_empty(), "{name}");
        for (sheet, (row, column)) in masters {
            let mut expected = cells(&file, sheet);
            expected.insert((row, column), (None, format!("{:?}", Value::Number(7.0))));
            let found = changed(&file, sheet, |editor| {
                editor.set_cell(row, column, CellInput::new(7.0)).unwrap();
            });
            assert_eq!(found, expected, "{name} {row} {column}");
        }
    }
}

// Spec §9.6 (12.0c, D14): the first Cell of an array Formula or of a data table
// replaces it whole and empties the others; another one is refused, unless the
// first changes too.
#[test]
fn the_first_cell_of_an_array_or_a_table_replaces_it_whole() {
    let file = fs::read(fixture("array-formulas.xls")).unwrap();
    // K1:L3 is an array, G3:G7 a data table.
    for (first, other, rows, columns) in [
        ((0, 10), (2, 11), 0..3, 10..12),
        ((2, 6), (4, 6), 2..6, 6..7),
    ] {
        for value in [Value::Number(5.0), Value::Empty] {
            let (kind, at, _) = refused(&file, |editor| {
                let cell = CellInput::new(value);
                editor.set_cell(other.0, other.1, cell).unwrap();
            });
            assert_eq!((kind, at), (ErrorKind::EditRefused, Some(other)));
        }
        let mut expected = cells(&file, 0);
        for row in rows {
            for column in columns.clone() {
                expected.remove(&(row, column));
            }
        }
        expected.insert(first, (None, format!("{:?}", Value::Number(5.0))));
        let found = changed(&file, 0, |editor| {
            editor
                .set_cell(first.0, first.1, CellInput::new(5.0))
                .unwrap();
        });
        assert_eq!(found, expected);

        expected.insert(other, (None, format!("{:?}", Value::Number(6.0))));
        let found = changed(&file, 0, |editor| {
            editor
                .set_cell(other.0, other.1, CellInput::new(6.0))
                .unwrap();
            editor
                .set_cell(first.0, first.1, CellInput::new(5.0))
                .unwrap();
        });
        assert_eq!(found, expected);
    }
}

// Spec §9.6 (12.0c, D15): a Cell of a pivot table is not written.
#[test]
fn a_cell_of_a_pivot_table_is_not_written() {
    let file = fs::read(fixture("unread-contents.xls")).unwrap();
    // The bodies of the two tables are A3:B8 and F3:G8 of the Sheet of the
    // fifth substream.
    let sheets = open(&file).sheets().len();
    let refused_sheets: Vec<usize> = (0..sheets)
        .filter(|&sheet| {
            let mut editor = open(&file);
            if editor.select_sheet(sheet).is_err() {
                return false;
            }
            editor.set_cell(3, 6, CellInput::new(Value::Empty)).unwrap();
            match editor.save(Vec::new(), SaveOptions::default()) {
                Ok(_) => false,
                Err(error) => {
                    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
                    assert!(error.to_string().contains("pivot table"), "{error}");
                    true
                }
            }
        })
        .collect();
    assert_eq!(refused_sheets.len(), 1);
    let found = changed(&file, refused_sheets[0], |editor| {
        editor.set_cell(1, 0, CellInput::new(1.0)).unwrap();
        editor.set_cell(2, 2, CellInput::new(1.0)).unwrap();
    });
    assert_eq!(found[&(2, 2)].1, format!("{:?}", Value::Number(1.0)));
}

// Spec §9.6 (12.0c, D16): a change of a Value or a Formula makes the calculation
// automatic and sets `RecalcId` to 0; a change of Styles does not, and a file
// without `RecalcId` gets none.
#[test]
fn a_change_of_a_value_asks_for_a_recalculation() {
    let file = editing("manual.xls");
    assert!(all(&file, CALC_MODE).iter().all(|d| d[..] == [0, 0]));

    let mut editor = open(&file);
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    editor.set_style("A1".parse().unwrap(), &bold).unwrap();
    let styled = saved(editor);
    assert_eq!(all(&styled, CALC_MODE), all(&file, CALC_MODE));
    assert_eq!(all(&styled, RECALC_ID), all(&file, RECALC_ID));

    let mut editor = open(&file);
    editor.set_cell(0, 0, CellInput::new(5.0)).unwrap();
    let changed = saved(editor);
    assert!(all(&changed, CALC_MODE).iter().all(|d| d[..] == [1, 0]));
    assert!(all(&changed, RECALC_ID).iter().all(|d| d[4..] == [0; 4]));

    let mut editor = open(&editing("norecalcid.xls"));
    editor.set_cell(0, 0, CellInput::new(5.0)).unwrap();
    assert_eq!(all(&saved(editor), RECALC_ID).len(), 0);
}

/// A new array Formula over `range`, with 1 as its result.
fn array(kind: ArrayKind, range: &str) -> CellInput<'static> {
    formula("=A1:A3*5", 1.0)
        .with_array_kind(kind)
        .with_array_range(range.parse().unwrap())
}

/// The kind and the range of every array of the first Sheet of `file`.
fn arrays(file: &[u8]) -> Vec<(ArrayKind, String)> {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(0).unwrap();
    let mut found = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        found.extend(row.cells().filter_map(|(_, cell)| {
            let range = cell.array_range()?.to_string();
            Some((cell.array_kind()?, range))
        }));
    }
    found
}

/// The Cells whose Formula is a lone [MS-XLS] 2.5.198.58 `PtgExp` to `first`.
fn parts(file: &[u8], first: (u16, u16)) -> Vec<(u16, u16)> {
    let mut exp = vec![5, 0, 0x01];
    exp.extend(first.0.to_le_bytes());
    exp.extend(first.1.to_le_bytes());
    let word = |data: &[u8], at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
    let formulas = all(file, 0x0006).into_iter();
    formulas
        .filter(|data| data[20..] == exp)
        .map(|data| (word(&data, 0), word(&data, 2)))
        .collect()
}

// Spec §9.6 (12.0c, D13) and [MS-XLS] 2.4.4 Array: a new array Formula,
// classic also if given as dynamic, has a `Formula` in each Cell of its range,
// which loses its Value and keeps its Style; a Cell that is not there is made.
#[test]
fn a_new_array_takes_its_range() {
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    for kind in [ArrayKind::Classic, ArrayKind::Dynamic] {
        let mut editor = open(&written(&["Data"]));
        editor.set_style("B1".parse().unwrap(), &bold).unwrap();
        let mut editor = open(&saved(editor));
        editor.set_cell(0, 0, array(kind, "A1:B2")).unwrap();
        editor.set_cell(40, 3, array(kind, "D41:D42")).unwrap();
        let alone = formula("=SUM(A1:A3*2)", 4.0).with_array_kind(kind);
        editor.set_cell(3, 0, alone).unwrap();
        let file = saved(editor);
        let ranges = ["A1:B2", "A4:A4", "D41:D42"];
        let ranges = ranges.map(|range| (ArrayKind::Classic, range.to_owned()));
        assert_eq!(arrays(&file), ranges);
        assert_eq!(parts(&file, (0, 0)), [(0, 0), (0, 1), (1, 0), (1, 1)]);
        assert_eq!(parts(&file, (3, 0)), [(3, 0)]);
        assert_eq!(parts(&file, (40, 3)), [(40, 3), (41, 3)]);
        let found = cells(&file, 0);
        assert_eq!(found[&(0, 0)], of("=A1:A3*5", 1.0));
        assert_eq!(found[&(0, 1)], (None, format!("{:?}", Value::String(""))));
        assert_eq!(found[&(3, 0)], of("=SUM(A1:A3*2)", 4.0));

        let options = ReadOptions::default();
        let mut reader = cellstream::xls::Reader::open(Cursor::new(&file), options).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        let style = row.cells().nth(1).unwrap().1.style();
        assert_eq!(reader.style(style).unwrap().font.bold, Some(true));
    }
}

/// A change that gives `cells` to an Editor.
fn give(cells: &[(u32, u16, CellInput<'static>)]) -> impl Fn(&mut Xls) {
    move |editor| {
        for (row, column, cell) in cells {
            editor.set_cell(*row, *column, cell.clone()).unwrap();
        }
    }
}

fn classic(range: &str) -> CellInput<'static> {
    array(ArrayKind::Classic, range)
}

// Spec §9.6 (12.3f): a new array takes another one, or a data table, whole or
// not at all; one whose first Cell is changed does not count.
#[test]
fn a_new_array_takes_another_whole_or_not_at_all() {
    // K1:L3 is an array, G3:G6 a data table.
    let file = fs::read(fixture("array-formulas.xls")).unwrap();
    for (at, range, other) in [
        ((1, 11), "L2:M2", "K1:L3"),
        ((0, 9), "J1:K2", "K1:L3"),
        ((2, 11), "L3:L4", "K1:L3"),
        ((1, 6), "G2:G4", "G3:G6"),
    ] {
        let (kind, found, why) = refused(&file, give(&[(at.0, at.1, classic(range))]));
        assert_eq!((kind, found), (ErrorKind::EditRefused, Some(at)), "{range}");
        assert!(why.contains(other), "{why}");
    }
    let before = arrays(&file);
    assert_eq!(before[0].1, "K1:L3");
    let mut expected = before.clone();
    expected[0].1 = "J1:M4".to_owned();
    let mut editor = open(&file);
    give(&[(0, 9, classic("J1:M4"))])(&mut editor);
    let whole = saved(editor);
    assert_eq!(arrays(&whole), expected);
    assert_eq!(parts(&whole, (0, 9)).len(), 16);
    assert_eq!(parts(&whole, (0, 10)), []);

    expected[0].1 = "L2:M2".to_owned();
    let mut editor = open(&file);
    give(&[(1, 11, classic("L2:M2")), (0, 10, CellInput::new(5.0))])(&mut editor);
    assert_eq!(arrays(&saved(editor)), expected);
}

// Spec §9.6 (12.3f): a Cell given to the range of a new array, also empty and
// in any order, is refused, and so are two new arrays that share a Cell.
#[test]
fn a_cell_given_to_a_new_array_is_refused() {
    let file = written(&["Data"]);
    let empty = CellInput::new(Value::Empty);
    for (one, other, at, shown) in [
        (
            (0, 0, classic("A1:B2")),
            (1, 1, CellInput::new(5.0)),
            (1, 1),
            "A1:B2",
        ),
        ((0, 0, classic("A1:B2")), (0, 1, empty), (0, 1), "A1:B2"),
        (
            (0, 0, classic("A1:B3")),
            (1, 1, classic("B2:C2")),
            (1, 1),
            "A1:B3",
        ),
        (
            (0, 1, classic("B1:B3")),
            (1, 0, classic("A2:C2")),
            (1, 0),
            "B1:B3",
        ),
    ] {
        for given in [[one.clone(), other.clone()], [other, one]] {
            let (kind, found, why) = refused(&file, give(&given));
            assert_eq!((kind, found), (ErrorKind::EditRefused, Some(at)));
            assert!(why.contains(shown), "{why}");
        }
    }
}

// Spec §9.6 (12.0c, D13): a table refuses it, also in one Cell, and takes the
// other Formulas; over more Cells Excel would drop the table.
#[test]
fn a_new_array_over_a_table_is_refused() {
    let file = fs::read(fixture("unread-contents.xls")).unwrap();
    // [MS-XLS] 2.4.114 Feature11: its `ref8`, which ends in A5.
    let tables = all(&file, 0x0872);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0][6..10], [4, 0, 0, 0]);
    let save = |sheet: usize, row: u32, cell: &CellInput<'static>| {
        let mut editor = open(&file);
        editor.select_sheet(sheet).ok()?;
        editor.set_cell(row, 0, cell.clone()).unwrap();
        Some(editor.save(Vec::new(), SaveOptions::default()))
    };
    let sheets = open(&file).sheets().len();
    for range in ["A5:A6", "A5"] {
        let cell = classic(range);
        let refusals: Vec<_> = (0..sheets)
            .filter_map(|sheet| Some((sheet, save(sheet, 4, &cell)?.err()?)))
            .filter(|(_, error)| error.to_string().contains("with the table in"))
            .collect();
        assert_eq!(refusals.len(), 1, "{range}");
        let (sheet, error) = &refusals[0];
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        let at = error.location();
        assert_eq!((at.row(), at.column()), (Some(4), Some(0)));
        save(*sheet, 4, &formula("=1", 1.0)).unwrap().unwrap();
        save(*sheet, 5, &classic("A6:A7")).unwrap().unwrap();
    }
}

// Spec §9.6 (12.0c, D13): a merge and a pivot table refuse it, at the Cell of
// the Formula.
#[test]
fn a_new_array_over_a_merge_or_a_pivot_table_is_refused() {
    // A1:C1 is merged.
    let file = fs::read(fixture("merged.xls")).unwrap();
    for (at, range) in [((0, 0), "A1:A2"), ((0, 2), "C1:D2"), ((0, 0), "A1")] {
        let (kind, found, why) = refused(&file, give(&[(at.0, at.1, classic(range))]));
        assert_eq!((kind, found), (ErrorKind::EditRefused, Some(at)), "{range}");
        assert!(why.contains("merge of A1:C1"), "{why}");
    }
    // The body of a pivot table of one Sheet is F3:G8.
    let file = fs::read(fixture("unread-contents.xls")).unwrap();
    let mut refusals = 0;
    for sheet in 0..open(&file).sheets().len() {
        let mut editor = open(&file);
        if editor.select_sheet(sheet).is_err() {
            continue;
        }
        give(&[(7, 6, classic("G8:H9"))])(&mut editor);
        if let Err(error) = editor.save(Vec::new(), SaveOptions::default()) {
            assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
            assert_eq!(error.location().row(), Some(7));
            assert!(error.to_string().contains("pivot table in F3:G8"));
            refusals += 1;
        }
    }
    assert_eq!(refusals, 1);
}

// Spec §5.2 and §9.6: what does not depend on the file is an error at once.
#[test]
fn a_wrong_array_is_refused_at_once() {
    let without_formula = CellInput::new(1.0).with_array_kind(ArrayKind::Classic);
    let without_kind = formula("=1", 1.0).with_array_range("A1:A2".parse().unwrap());
    for (cell, kind) in [
        (without_formula, ErrorKind::Usage),
        (without_kind, ErrorKind::Usage),
        (classic("A2:A3"), ErrorKind::InvalidValue),
        (classic("A1:A65537"), ErrorKind::LimitExceeded),
        (classic("A1:IW1"), ErrorKind::LimitExceeded),
    ] {
        let mut editor = open(&written(&["Data"]));
        let error = editor.set_cell(0, 0, cell).unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert_eq!(cells(&saved(editor), 0)[&(0, 0)].0, None);
    }
}

// Spec §10.1: the Cells of the range count in the Memory Budget.
#[test]
fn the_range_of_a_new_array_is_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(2 << 20);
    let mut editor = Editor::open(Cursor::new(written(&["Data"])), options).unwrap();
    give(&[(0, 0, classic("A1:IV65536"))])(&mut editor);
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
}
