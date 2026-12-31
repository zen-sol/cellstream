//! The Sheets that the Editor removes from an xls (spec §9.6; #889 12.8u).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Write};

use cellstream::{
    ArrayKind, CellInput, EditOptions, Editor, Error, ErrorKind, Format, Result, SaveOptions,
    SheetInfo, SheetOptions, SheetVisibility, Value, WriteOptions, Writer,
};

use crate::editor::files::{files, fixture};
use crate::editor_xls_rename::{cites, formulas, of, records, with_records};
use crate::editor_xls_sheets::{
    Edited, cells, edit, names, parts, read, save, substreams, words, xls,
};
use crate::helpers::place;

/// [MS-XLS] 2.3: the record types that the tests look at.
const FORMULA: u16 = 0x0006;
const EXTERN_SHEET: u16 = 0x0017;
const LBL: u16 = 0x0018;
const CONTINUE: u16 = 0x003C;
const WINDOW1: u16 = 0x003D;
const OBJ: u16 = 0x005D;
const BOUND_SHEET8: u16 = 0x0085;
const SX_VIEW: u16 = 0x00B0;
const SX_STREAM_ID: u16 = 0x00D5;
const MSO_DRAWING_GROUP: u16 = 0x00EB;
const MSO_DRAWING: u16 = 0x00EC;
const RR_TAB_ID: u16 = 0x013D;
const USER_BVIEW: u16 = 0x01A9;
const SUP_BOOK: u16 = 0x01AE;
const WINDOW2: u16 = 0x023E;

/// `file` without the Sheet `sheet`.
fn removed(file: Vec<u8>, sheet: &str) -> Vec<u8> {
    save(file, |editor| editor.remove_sheet(sheet))
}

/// The error of saving `file` after `change`.
fn refused(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Error {
    let mut editor = edit(file);
    change(&mut editor).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default());
    let error = saved.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    error
}

/// The error of removing the Sheet `sheet` from `file`.
fn kept(file: Vec<u8>, sheet: &str) -> Error {
    refused(file, |editor| editor.remove_sheet(sheet))
}

/// An xls with a Sheet for each of `names`, the last of which has `texts`, its
/// Formulas, down its first column.
fn citing(names: &[&str], texts: &[&str]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    for name in names {
        writer.start_sheet(name, &[]).unwrap();
    }
    for (row, text) in (0..).zip(texts) {
        writer.add_row(row, [(0, cites(text))], None).unwrap();
    }
    writer.finish().unwrap()
}

/// What in `file` leads to nothing, or is not counted right.
fn dangling(file: &[u8]) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut check = |right: bool, what: String| {
        if !right {
            wrong.push(what);
        }
    };
    let all = records(file);
    let globals = substreams(file).remove(0);
    let sheets = substreams(file).len() - 1;
    let count = |kind| all.iter().filter(|record| record.0 == kind).count();
    check(count(BOUND_SHEET8) == sheets, "BoundSheet8".into());
    for (kind, data) in &globals {
        let words = words(data);
        match *kind {
            RR_TAB_ID => check(words.len() == sheets, format!("RRTabId {words:?}")),
            WINDOW1 => {
                let tabs = [words[5], words[6]].map(usize::from);
                check(tabs[0] < sheets && tabs[1] < sheets, format!("{tabs:?}"));
            }
            LBL => check(usize::from(words[4]) <= sheets, format!("Lbl {words:?}")),
            _ => {}
        }
    }
    // Only the XTI of a file with one SupBook, its own.
    if of(file, SUP_BOOK).len() == 1 {
        for data in of(file, EXTERN_SHEET) {
            for xti in words(&data)[1..].as_chunks::<3>().0 {
                let there = xti[1..]
                    .iter()
                    .all(|&at| at >= 0xFFFE || usize::from(at) < sheets);
                check(there, format!("XTI {xti:?}"));
            }
        }
    }
    let caches: Vec<u16> = of(file, SX_STREAM_ID)
        .iter()
        .map(|id| words(id)[0])
        .collect();
    for data in of(file, SX_VIEW) {
        let cache = usize::from(words(&data)[7]);
        check(cache < caches.len(), format!("iCache {cache}"));
    }
    let streams = streams(file);
    for id in &caches {
        let path = format!("/_SX_DB_CUR/{id:04X}");
        check(streams.contains(&path), path);
    }
    let of_caches = streams
        .iter()
        .filter(|path| path.starts_with("/_SX_DB_CUR/"));
    check(of_caches.count() == caches.len(), "the pivot caches".into());
    let group = drawing_group(file);
    if !group.is_empty() {
        let (drawings, blips) = drawings(&group);
        let mut own: Vec<u32> = all
            .iter()
            .filter(|(kind, data)| *kind == MSO_DRAWING && data.get(2..4) == Some(&[2, 0xF0]))
            .map(|(_, data)| u32::from(words(data)[4] >> 4))
            .collect();
        own.sort_unstable();
        check(drawings == own, format!("{drawings:?} {own:?}"));
        for (at, blip) in blips.iter().enumerate() {
            check(*blip > 0 || !uses(&all, at + 1), format!("blip {at}"));
        }
    }
    wrong
}

/// Whether a shape of `records` has the blip `index`, among the properties of
/// a picture alone ([MS-ODRAW] 2.3.23.5 `pib`).
fn uses(records: &[(u16, Vec<u8>)], index: usize) -> bool {
    let pib = [
        &[0x04, 0x41][..],
        &u32::try_from(index).unwrap().to_le_bytes(),
    ]
    .concat();
    let mut drawings = records.iter().filter(|record| record.0 == MSO_DRAWING);
    drawings.any(|(_, data)| data.windows(6).any(|window| window == pib))
}

fn streams(file: &[u8]) -> Vec<String> {
    let compound = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    let streams = compound.walk().filter(cfb::Entry::is_stream);
    let paths = streams.map(|entry| entry.path().to_string_lossy().replace('\\', "/"));
    paths.collect()
}

/// The drawing group of `file`, across its records.
fn drawing_group(file: &[u8]) -> Vec<u8> {
    let mut last = 0;
    let mut group = Vec::new();
    for (kind, data) in substreams(file).remove(0) {
        if kind != CONTINUE {
            last = kind;
        }
        if last == MSO_DRAWING_GROUP {
            group.extend(data);
        }
    }
    group
}

/// The drawings that `group` has the identifiers of, and the size of each of
/// its blips, 0 for an empty slot ([MS-ODRAW] 2.2.12, 2.2.48, 2.2.20).
fn drawings(group: &[u8]) -> (Vec<u32>, Vec<usize>) {
    let dword = |at: usize| u32::from_le_bytes(group[at..at + 4].try_into().unwrap());
    assert_eq!(dword(4) as usize, group.len() - 8);
    let (mut ids, mut blips) = (Vec::new(), Vec::new());
    let mut at = 8;
    while at < group.len() {
        let end = at + 8 + dword(at + 4) as usize;
        match u16::from_le_bytes([group[at + 2], group[at + 3]]) {
            0xF006 => {
                let clusters = (at + 24..end).step_by(8).map(dword);
                ids.extend(clusters.filter(|&id| id > 0));
                ids.sort_unstable();
                ids.dedup();
                assert_eq!(dword(at + 20) as usize, ids.len());
            }
            0xF001 => {
                let mut slot = at + 8;
                while slot < end {
                    // `size` of the blip.
                    blips.push(dword(slot + 28) as usize);
                    slot += 8 + dword(slot + 4) as usize;
                }
                assert_eq!(slot, end);
            }
            _ => {}
        }
        at = end;
    }
    assert_eq!(at, group.len());
    (ids, blips)
}

// Spec §9.6: what is left cites what Excel left, after it removed the same
// Sheet by hand.
#[test]
fn the_formulas_are_those_that_excel_leaves() {
    let excel = read("remove-sheets-excel");
    let saved = removed(read("remove-sheets"), "tre");
    assert_eq!(names(&saved), names(&excel));
    for sheet in 0..3 {
        assert_eq!(cells(&saved, sheet), cells(&excel, sheet), "{sheet}");
    }
    assert_eq!(formulas(&saved, 3), formulas(&excel, 3));
    assert_eq!(dangling(&saved), [""; 0]);
}

// Spec §9.6, "Regole comuni": a removed Sheet is not there from the call on.
#[test]
fn a_sheet_goes_at_once() {
    let mut editor = edit(citing(&["A", "B", "C"], &["=1+1"]));
    editor.select_sheet("A").unwrap();
    editor.set_cell(0, 0, CellInput::new("in A")).unwrap();
    editor.select_sheet("C").unwrap();
    editor.set_cell(4, 0, CellInput::new("in C")).unwrap();
    editor.append_row([(0, CellInput::new("last"))]).unwrap();
    editor.merge_cells("A9:B9".parse().unwrap()).unwrap();
    editor.remove_sheet("b").unwrap();
    let left: Vec<_> = editor.sheets().iter().map(SheetInfo::name).collect();
    assert_eq!(left, ["A", "C"]);
    // Still the current one, at its new index.
    editor.set_cell(5, 0, CellInput::new("more")).unwrap();
    let error = editor.set_cell(0, 0, cites("=B!A1")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(place(&error), (Some("C"), Some(0), Some(0)));
    // The name is free.
    editor.rename_sheet("A", "B").unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved), ["B", "C"]);
    let texts = |sheet| -> Vec<_> {
        let cells = cells(&saved, sheet).into_iter();
        cells.map(|(row, _, text)| (row, text)).collect()
    };
    let expected = |cells: &[(u32, &str)]| -> Vec<_> {
        let cells = cells.iter();
        cells.map(|&(row, text)| (row, text.to_owned())).collect()
    };
    assert_eq!(texts(0), expected(&[(0, "String(\"in A\")")]));
    let in_c = [
        (0, "=1+1 String(\"\")"),
        (4, "String(\"in C\")"),
        (5, "String(\"more\")"),
        (6, "String(\"last\")"),
    ];
    assert_eq!(texts(1), expected(&in_c));
    assert_eq!(dangling(&saved), [""; 0]);
}

// Spec §9.6: without the current one, the first visible worksheet is.
#[test]
fn the_first_visible_worksheet_becomes_the_current_one() {
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    let hidden = SheetOptions::default().visibility(SheetVisibility::Hidden);
    for (name, options) in [
        ("Hidden", hidden),
        ("A", SheetOptions::default()),
        ("B", SheetOptions::default()),
    ] {
        writer.start_sheet(name, options).unwrap();
    }
    let mut editor = edit(writer.finish().unwrap());
    editor.select_sheet("B").unwrap();
    editor.remove_sheet(2).unwrap();
    let far = u32::MAX;
    let error = editor.set_cell(far, 0, CellInput::new(1.0)).unwrap_err();
    assert_eq!(error.location().sheet(), Some("A"));
}

// Spec §9.6 (user decision, #889 12.8 E5).
#[test]
fn the_last_visible_sheet_stays() {
    let mut editor = edit(xls(&["A"]));
    let hidden = SheetOptions::default().visibility(SheetVisibility::Hidden);
    editor.add_sheet("Hidden", hidden).unwrap();
    for missing in [editor.remove_sheet("No"), editor.remove_sheet(2)] {
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
    }
    let error = editor.remove_sheet("A").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(editor.sheets().len(), 2);
    editor.remove_sheet("Hidden").unwrap();
    editor.remove_sheet("A").unwrap_err();
    editor.add_sheet("B", SheetOptions::default()).unwrap();
    editor.remove_sheet("A").unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved), ["B"]);
    assert_eq!(dangling(&saved), [""; 0]);
}

// Spec §9.6, "Togliere uno Sheet": never a `#REF!` left behind.
#[test]
fn a_cited_sheet_stays() {
    let file = |text: &str| citing(&["A", "B", "Use"], &["=1", text]);
    for text in ["=A!B2", "=SUM(A!B2:B4)", "='A'!$A$1+B!A1"] {
        let error = kept(file(text), "A");
        assert_eq!(place(&error), (Some("Use"), Some(1), Some(0)), "{text}");
    }
    // Texts, and what cites the Sheets after it.
    for text in ["=INDIRECT(\"A!B2\")", "=B!A1", "=A1", "=SUM(B:Use!C1)"] {
        let saved = removed(file(text), "A");
        assert_eq!(formulas(&saved, 1), ["=1", text]);
        assert_eq!(dangling(&saved), [""; 0]);
    }
    // It may cite itself.
    let own = citing(&["A", "Use"], &["=A!A1", "=Use!A1"]);
    assert_eq!(names(&removed(own, "Use")), ["A"]);
}

// Spec §9.6: a range of Sheets has those left, as in Excel.
#[test]
fn a_range_of_sheets_gets_shorter() {
    let sheets = ["Use", "One", "Two", "Three", "End"];
    let cited = ["=SUM(One:Three!A1)", "=SUM(One:Two!A1)", "=SUM(One:End!A1)"];
    let file = || citing(&sheets, &cited);
    let saved = removed(file(), "One");
    let expected = ["=SUM(Two:Three!A1)", "=SUM(Two!A1)", "=SUM(Two:End!A1)"];
    assert_eq!(formulas(&saved, 3), expected);
    // One in the middle is not named.
    let saved = removed(file(), "Two");
    let expected = ["=SUM(One:Three!A1)", "=SUM(One!A1)", "=SUM(One:End!A1)"];
    assert_eq!(formulas(&saved, 3), expected);
    let error = refused(file(), |editor| {
        editor.remove_sheet("One")?;
        editor.remove_sheet("Two")
    });
    assert_eq!(place(&error), (Some("End"), Some(1), Some(0)));
    // The same for the Formulas given before.
    let saved = save(citing(&sheets, &[]), |editor| {
        editor.select_sheet("End")?;
        editor.set_cell(0, 0, cites("=SUM(One:Three!A1)"))?;
        editor.append_row([(0, cites("=SUM(Three:Two!B1)"))])?;
        editor.append_row([(0, cites("=SUM(One:Two!B1)"))])?;
        editor.remove_sheet("One")?;
        editor.remove_sheet("Three")
    });
    let expected = ["=SUM(Two!A1)", "=SUM(Two!B1)", "=SUM(Two!B1)"];
    assert_eq!(formulas(&saved, 2), expected);
}

// Spec §9.6 (user decision, #889 12.8g): the Workbook with all its changes
// counts, in whatever order they come.
#[test]
fn a_formula_replaced_in_the_same_edit_does_not_count() {
    let file = || citing(&["A", "Use"], &["=A!A1", "=A!A2"]);
    let replace = |editor: &mut Edited| {
        editor.select_sheet("Use")?;
        editor.set_cell(0, 0, CellInput::new(Value::Empty))?;
        editor.set_cell(1, 0, cites("=1+1"))
    };
    let before = save(file(), |editor| {
        replace(editor)?;
        editor.remove_sheet("A")
    });
    let after = save(file(), |editor| {
        editor.remove_sheet("A")?;
        replace(editor)
    });
    for saved in [before, after] {
        assert_eq!(names(&saved), ["Use"]);
        assert_eq!(formulas(&saved, 0), ["=1+1"]);
    }
    // Emptied by a new array over it.
    let saved = save(file(), |editor| {
        editor.remove_sheet("A")?;
        let array = cites("=B1:B2").with_array_kind(ArrayKind::Classic);
        editor.set_cell(0, 0, array.with_array_range("A1:A2".parse().unwrap()))
    });
    assert_eq!(formulas(&saved, 0), ["=B1:B2"]);
    // One of the two is not enough.
    let error = refused(file(), |editor| {
        editor.remove_sheet("A")?;
        editor.set_cell(0, 0, CellInput::new(1.0))
    });
    assert_eq!(place(&error), (Some("Use"), Some(1), Some(0)));
}

// Spec §9.6 (user decision, #889 12.8g): neither do the new Formulas break.
#[test]
fn a_formula_given_before_keeps_the_sheet() {
    let file = || citing(&["A", "Use"], &["=1+1"]);
    let error = refused(file(), |editor| {
        editor.select_sheet("Use")?;
        editor.set_cell(3, 2, cites("=A!A1"))?;
        editor.remove_sheet("A")
    });
    assert_eq!(place(&error), (Some("Use"), Some(3), Some(2)));
    let error = refused(file(), |editor| {
        editor.select_sheet("Use")?;
        editor.append_row([(1, cites("=A!A1"))])?;
        editor.remove_sheet("A")
    });
    assert_eq!(place(&error), (Some("Use"), Some(1), Some(1)));
    // Another Sheet takes the name after it: the Formula is still of the old.
    let error = refused(file(), |editor| {
        editor.select_sheet("Use")?;
        editor.set_cell(3, 2, cites("=A!A1"))?;
        editor.remove_sheet("A")?;
        editor.add_sheet("A", SheetOptions::default()).map(drop)
    });
    assert_eq!(place(&error), (Some("Use"), Some(3), Some(2)));
    let saved = save(file(), |editor| {
        editor.remove_sheet("A")?;
        editor.add_sheet("A", SheetOptions::default())?;
        editor.select_sheet("Use")?;
        editor.set_cell(3, 2, cites("=A!A1"))
    });
    assert_eq!(names(&saved), ["Use", "A"]);
    assert_eq!(formulas(&saved, 0), ["=1+1", "=A!A1"]);
    assert_eq!(dangling(&saved), [""; 0]);
}

// Spec §9.6: a Sheet added or renamed in the same edit can go.
#[test]
fn a_new_or_renamed_sheet_can_go() {
    let saved = save(citing(&["A", "Use"], &["=1+1"]), |editor| {
        let sheet = editor.add_sheet("New", SheetOptions::default())?;
        editor.append_row([(0, cites("=New!B1"))])?;
        editor.add_sheet("Last", SheetOptions::default())?;
        editor.set_cell(0, 0, cites("=Use!A1"))?;
        editor.remove_sheet(sheet)?;
        editor.rename_sheet("A", "B")?;
        editor.remove_sheet("B")
    });
    assert_eq!(names(&saved), ["Use", "Last"]);
    assert_eq!(formulas(&saved, 1), ["=Use!A1"]);
    assert_eq!(dangling(&saved), [""; 0]);
    let error = refused(citing(&["A", "Use"], &["=A!A1"]), |editor| {
        editor.rename_sheet("A", "B")?;
        editor.remove_sheet("B")?;
        editor.rename_sheet("Use", "A")
    });
    assert_eq!(place(&error), (Some("A"), Some(0), Some(0)));
}

/// `itabCur`, `itabFirst` and `ctabSel` of `file`, and the Sheets selected.
fn window(file: &[u8]) -> ([u16; 3], Vec<bool>) {
    let window = words(&of(file, WINDOW1)[0]);
    let selected = |sheet: &Vec<(u16, Vec<u8>)>| {
        let window = sheet.iter().find(|record| record.0 == WINDOW2).unwrap();
        words(&window.1)[0] & 0x0600 == 0x0600
    };
    let sheets = substreams(file);
    let selected = sheets[1..].iter().map(selected).collect();
    ([window[5], window[6], window[7]], selected)
}

// Spec §9.6 (user decision, #889 12.8g): the Workbook opens where it did, or
// on the first visible Sheet, the only one selected.
#[test]
fn the_workbook_opens_on_a_sheet_that_is_there() {
    let file = |active: usize, hidden: &str| {
        let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
        for (at, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
            let options = SheetOptions::default().active(at == active);
            let hide = options.visibility(SheetVisibility::Hidden);
            let options = if name == hidden { hide } else { options };
            writer.start_sheet(name, options).unwrap();
        }
        writer.finish().unwrap()
    };
    let only = |at: usize| (0..3).map(|sheet| sheet == at).collect::<Vec<_>>();
    assert_eq!(window(&removed(file(2, ""), "A")), ([1, 0, 1], only(1)));
    assert_eq!(window(&removed(file(2, ""), "D")), ([2, 0, 1], only(2)));
    assert_eq!(window(&removed(file(2, ""), "C")), ([0, 0, 1], only(0)));
    assert_eq!(window(&removed(file(0, "B"), "A")), ([1, 0, 1], only(1)));
    // A new one that is active, and one that was.
    let active = SheetOptions::default().active(true);
    let saved = save(file(2, ""), |editor| {
        editor.add_sheet("New", active)?;
        editor.remove_sheet("A")
    });
    assert_eq!(window(&saved), ([3, 0, 1], vec![false, false, false, true]));
    let saved = save(file(2, ""), |editor| {
        editor.add_sheet("New", active)?;
        editor.remove_sheet("New")
    });
    assert_eq!(window(&saved), window(&file(2, "")));
    // The first visible one is new, and was not active.
    let saved = save(xls(&["A"]), |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.remove_sheet("A")
    });
    assert_eq!(window(&saved), ([0, 0, 1], vec![true]));
}

/// The records of a file whose `RRTabId` has `ids`, with a custom view of the
/// Sheet `of_view` ([MS-XLS] 2.4.333 `UserBView`: `tabId` at 4).
fn with_view(file: &[u8], of_view: u16) -> Vec<u8> {
    let mut all = records(file);
    let at = all.iter().position(|record| record.0 == BOUND_SHEET8);
    let mut view = vec![0; 60];
    view[4..6].copy_from_slice(&of_view.to_le_bytes());
    all.insert(at.unwrap(), (USER_BVIEW, view));
    with_records(file, &all)
}

#[test]
fn a_custom_view_opens_on_a_sheet_that_is_there() {
    // `RRTabId` of the Writer: 1, 2, 3.
    let file = xls(&["A", "B", "C"]);
    assert_eq!(words(&of(&file, RR_TAB_ID)[0]), [1, 2, 3]);
    for (view, expected) in [(1, 2), (2, 2), (3, 3)] {
        let saved = removed(with_view(&file, view), "A");
        assert_eq!(words(&of(&saved, RR_TAB_ID)[0]), [2, 3]);
        assert_eq!(words(&of(&saved, USER_BVIEW)[0])[2], expected);
    }
}

/// An [MS-XLS] 2.4.150 `Lbl`: a name of the `sheet`-th Sheet, or of the
/// Workbook with 0, of the Formula `rgce`.
fn name(name: &str, sheet: u8, rgce: &[u8]) -> (u16, Vec<u8>) {
    let count = |bytes: usize| u8::try_from(bytes).unwrap();
    let mut data = vec![0, 0, 0, count(name.len()), count(rgce.len()), 0, 0, 0];
    data.extend([sheet, 0, 0, 0, 0, 0, 0]);
    data.extend(name.as_bytes());
    data.extend(rgce);
    (LBL, data)
}

/// 2.5.198.85 `PtgRef3d` of A1 in the `XTI` `ixti`, and 2.5.198.76 `PtgName`.
fn sheet(ixti: u8) -> Vec<u8> {
    vec![0x3A, ixti, 0, 0, 0, 0, 0]
}

fn named(index: u8) -> Vec<u8> {
    vec![0x43, index, 0, 0, 0]
}

/// An xls of the Sheets A, B and Use with the defined names `lbls`; Use has
/// `=A!A1` in A1, `=B!A1` in A2 and in A3 the Formula `rgce`. The `XTI` 0 is
/// A and 1 is B.
fn with_names(lbls: &[(u16, Vec<u8>)], rgce: &[u8]) -> Vec<u8> {
    let file = citing(&["A", "B", "Use"], &["=A!A1", "=B!A1", "=1"]);
    let mut all = records(&file);
    let last = all.iter_mut().rfind(|record| record.0 == FORMULA).unwrap();
    // 2.4.127: `cce` at 20, then `rgce`.
    last.1.truncate(20);
    last.1
        .extend(u16::try_from(rgce.len()).unwrap().to_le_bytes());
    last.1.extend(rgce);
    let at = all.iter().position(|record| record.0 == EXTERN_SHEET);
    let at = at.unwrap() + 1;
    all.splice(at..at, lbls.iter().cloned());
    with_records(&file, &all)
}

/// `file` without A, and without the Formula of Use that cites it.
fn without_a(editor: &mut Edited) -> Result<()> {
    editor.remove_sheet("A")?;
    editor.select_sheet("Use")?;
    editor.set_cell(0, 0, CellInput::new(1.0))
}

// Spec §9.6: the names of the Sheet and those that cite only it go, and the
// others are cited by their new index.
#[test]
fn the_defined_names_of_a_sheet_go() {
    let names = [
        name("Own", 1, &sheet(1)),
        name("OfB", 2, &sheet(1)),
        name("OnlyA", 0, &sheet(0)),
        name("Kept", 0, &sheet(1)),
        name("OfUse", 3, &named(4)),
    ];
    let file = with_names(&names, &named(4));
    assert_eq!(formulas(&file, 2), ["=A!A1", "=B!A1", "=Kept"]);
    let saved = save(file, without_a);
    assert_eq!(formulas(&saved, 1), ["=B!A1", "=Kept"]);
    let left = [
        name("OfB", 1, &sheet(1)),
        name("Kept", 0, &sheet(1)),
        name("OfUse", 2, &named(2)),
    ];
    let left = left.map(|(_, data)| data);
    assert_eq!(of(&saved, LBL), left);
    // Used, or with something else in it.
    for used in [1, 3] {
        let error = refused(with_names(&names, &named(used)), without_a);
        assert_eq!(place(&error), (Some("Use"), Some(2), Some(0)));
    }
    let both = [&sheet(0)[..], &sheet(1), &[0x03]].concat();
    for (names, shown) in [
        (vec![name("Both", 0, &both)], "\"Both\""),
        (
            vec![name("X", 0, &sheet(0)), name("Y", 0, &named(1))],
            "\"Y\"",
        ),
    ] {
        let error = refused(with_names(&names, &[0x1E, 1, 0]), without_a);
        assert!(error.to_string().contains(shown), "{error}");
        assert_eq!(place(&error), (None, None, None));
    }
}

/// 2.5.198.50 to 2.5.198.103: a Ptg that is not known.
#[test]
fn a_formula_that_cannot_be_read_keeps_the_sheets() {
    let file = || with_names(&[], &[0x00]);
    let error = refused(file(), without_a);
    assert_eq!(place(&error), (Some("Use"), Some(2), Some(0)));
    let saved = save(file(), |editor| {
        without_a(editor)?;
        editor.set_cell(2, 0, CellInput::new(1.0))
    });
    assert_eq!(names(&saved), ["B", "Use"]);
}

// [MS-XLS] 2.4.260: the other Cells of a shared Formula point to the first.
#[test]
fn a_shared_formula_goes_with_all_its_cells() {
    let file = || {
        let file = citing(&["A", "Use"], &["=A!A1", "=1"]);
        let mut all = records(&file);
        let at = all.iter().rposition(|record| record.0 == FORMULA).unwrap();
        for record in [at - 1, at] {
            let data = &mut all[record].1;
            // `fShrFmla`, and a 2.5.198.58 `PtgExp` of A1.
            data[14] |= 0x08;
            data.truncate(20);
            data.extend([5, 0, 0x01, 0, 0, 0, 0]);
        }
        let shared = [&[0, 0, 1, 0, 0, 0, 0, 2, 7, 0][..], &sheet(0)].concat();
        all.insert(at, (0x04BC, shared));
        with_records(&file, &all)
    };
    assert_eq!(formulas(&file(), 1), ["=A!$A$1"; 2]);
    let change = |rows: &'static [u32]| {
        move |editor: &mut Edited| {
            editor.remove_sheet("A")?;
            for &row in rows {
                editor.set_cell(row, 0, CellInput::new(7.0))?;
            }
            Ok(())
        }
    };
    let saved = save(file(), change(&[0, 1]));
    assert_eq!(formulas(&saved, 0), [""; 0]);
    let error = refused(file(), change(&[0]));
    assert_eq!(place(&error), (Some("Use"), Some(1), Some(0)));
    let error = refused(file(), change(&[1]));
    assert_eq!(place(&error), (Some("Use"), Some(0), Some(0)));
}

// Spec §9.6: the texts of the Sheet that no other uses are not left in the
// file, and nothing else is.
#[test]
fn nothing_of_the_sheet_is_left() {
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    for (name, text) in [("Secret sheet", "only there"), ("Use", "also here")] {
        writer.start_sheet(name, &[]).unwrap();
        let cells = [(0, CellInput::new(text)), (1, CellInput::new("also here"))];
        writer.add_row(0, cells, None).unwrap();
    }
    let file = writer.finish().unwrap();
    let has = |file: &[u8], text: &str| {
        let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let found = |text: &[u8]| file.windows(text.len()).any(|window| window == text);
        found(text.as_bytes()) || found(&wide)
    };
    let saved = removed(file.clone(), "Secret sheet");
    for text in ["only there", "Secret sheet"] {
        assert!(has(&file, text) && !has(&saved, text), "{text}");
    }
    let left = "String(\"also here\")".to_owned();
    assert_eq!(cells(&saved, 0), [(0, 0, left.clone()), (0, 1, left)]);
}

// Spec §9.6: the images, the drawings, the pivot caches and the names of the
// Sheet go, and the rest stays as it was.
#[test]
fn the_rest_of_the_sheet_goes() {
    let file = read("unread-contents");
    assert_eq!(names(&file), ["one", "chart", "two", "pivots"]);
    let caches = |file: &[u8]| {
        let streams = streams(file).into_iter();
        streams.filter(|path| path.contains("_SX_DB_CUR")).count()
    };
    let images = |file: &[u8]| drawings(&drawing_group(file)).1;
    // The three pictures of `one` are one image.
    assert_eq!((caches(&file), images(&file)), (1, vec![149]));
    // A pivot table of `pivots` is of the Cells of `one`.
    assert_eq!(place(&kept(file.clone(), "one")), (None, None, None));

    let saved = removed(file.clone(), "two");
    assert_eq!((caches(&saved), images(&saved)), (1, vec![149]));
    let (titles, kinds) = parts(&saved);
    assert_eq!(titles, ["one", "pivots", "chart", "first_name"]);
    let counts: Vec<u32> = kinds.iter().map(|(_, count)| *count).collect();
    assert_eq!(counts, [2, 1, 1]);
    assert_eq!(dangling(&saved), [""; 0]);

    let saved = removed(file.clone(), "pivots");
    assert_eq!((caches(&saved), images(&saved)), (0, vec![149]));
    assert_eq!(dangling(&saved), [""; 0]);

    // The chart is of its Cells too.
    let without = |sheets: &'static [&str]| {
        move |editor: &mut Edited| {
            let mut sheets = sheets.iter();
            sheets.try_for_each(|&sheet| editor.remove_sheet(sheet))
        }
    };
    let error = refused(file.clone(), without(&["pivots", "one"]));
    assert_eq!(place(&error), (Some("chart"), None, None));
    let saved = save(file, without(&["pivots", "one", "chart"]));
    assert_eq!(names(&saved), ["two"]);
    assert_eq!((caches(&saved), images(&saved)), (0, vec![0]));
    assert_eq!(dangling(&saved), [""; 0]);
}

// [MS-XLS] 2.1.7.6: the data of an embedded object are in a storage of their
// own, which goes when no Sheet left has an object of it.
#[test]
fn the_data_of_an_embedded_object_go() {
    // 2.4.181 `Obj`: `FtCmo`, `FtPioGrbit`, a `FtPictFmla` whose formula is a
    // `PtgTbl`, then the number of the storage, and `FtEnd`.
    let object = |id: u32| {
        let mut data = vec![0x15, 0, 18, 0];
        data.extend([0; 18]);
        data.extend([0x08, 0, 2, 0, 0, 0]);
        data.extend([0x09, 0, 18, 0, 12, 0, 5, 0, 0, 0, 0, 0, 0x02, 0, 0, 0, 0, 0]);
        data.extend(id.to_le_bytes());
        data.extend([0; 4]);
        (OBJ, data)
    };
    let file = xls(&["A", "B"]);
    let mut all = records(&file);
    for (sheet, objects) in [(1, vec![0x0A, 0x0B]), (2, vec![0x0B])] {
        // After the `Window2` of the Sheet.
        let mut windows = (0..all.len()).filter(|&at| all[at].0 == WINDOW2);
        let at = windows.nth(sheet - 1).unwrap() + 1;
        all.splice(at..at, objects.into_iter().map(object));
    }
    let mut compound = cfb::CompoundFile::open(Cursor::new(with_records(&file, &all))).unwrap();
    for storage in ["MBD0000000A", "MBD0000000B"] {
        compound.create_storage(storage).unwrap();
        let mut stream = compound
            .create_stream(format!("{storage}/Workbook"))
            .unwrap();
        stream.write_all(storage.as_bytes()).unwrap();
    }
    compound.flush().unwrap();
    let file = compound.into_inner().into_inner();
    let objects = |file: &[u8]| {
        let mut left = streams(file);
        left.retain(|path| path.contains("MBD"));
        left
    };
    let [a, b] = ["/MBD0000000A/Workbook", "/MBD0000000B/Workbook"];
    assert_eq!(objects(&removed(file.clone(), "A")), [b]);
    assert_eq!(objects(&removed(file, "B")), [a, b]);
}

// Spec §9.6, "Fedeltà": every xls that Excel saved loses each of its Sheets, or
// says what cites it.
#[test]
fn every_workbook_loses_a_sheet() {
    let (mut saved, mut refused) = (0, 0);
    for path in files(&fixture(""), &["xls"]) {
        let file = fs::read(&path).unwrap();
        let shown = path.display();
        let open = || Editor::open(Cursor::new(file.clone()), EditOptions::default());
        let Ok(editor) = open() else {
            continue;
        };
        let sheets: Vec<_> = editor
            .sheets()
            .iter()
            .map(|s| s.name().to_owned())
            .collect();
        // A few are broken on purpose.
        let Ok(before) = editor.save(Vec::new(), SaveOptions::default()) else {
            continue;
        };
        for name in &sheets {
            let mut editor = open().unwrap();
            editor.add_sheet("Zz 9", SheetOptions::default()).unwrap();
            editor.remove_sheet(name.as_str()).unwrap();
            let after = match editor.save(Vec::new(), SaveOptions::default()) {
                Ok(after) => after,
                Err(error) => {
                    assert_eq!(
                        error.kind(),
                        ErrorKind::EditRefused,
                        "{shown} {name}: {error}"
                    );
                    refused += 1;
                    continue;
                }
            };
            let mut left = sheets.clone();
            left.retain(|other| other != name);
            left.push("Zz 9".to_owned());
            assert_eq!(names(&after), left, "{shown} {name}");
            assert_eq!(dangling(&after), dangling(&before), "{shown} {name}");
            saved += 1;
        }
    }
    assert!(saved > 100 && refused > 10, "{saved} {refused}");
}

// Spec §9.6 (user decision, #889 12.8 E5): the VBA project has a module for
// each Sheet of the file, but not for a new one; the history of a shared
// Workbook cites its Sheets.
#[test]
fn a_workbook_with_macros_or_shared_keeps_its_sheets() {
    type Compound = cfb::CompoundFile<Cursor<Vec<u8>>>;
    let with = |change: &dyn Fn(&mut Compound)| {
        let file = Cursor::new(xls(&["A", "B"]));
        let mut compound = cfb::CompoundFile::open(file).unwrap();
        change(&mut compound);
        compound.flush().unwrap();
        compound.into_inner().into_inner()
    };
    let macros = with(&|file| file.create_storage("_VBA_PROJECT_CUR").unwrap());
    let shared = with(&|file| {
        let mut stream = file.create_stream("Revision Log").unwrap();
        stream.write_all(&[0; 8]).unwrap();
    });
    for (file, why) in [(macros, "macros"), (shared, "shared")] {
        let error = kept(file.clone(), "A");
        assert!(error.to_string().contains(why), "{error}");
        let saved = save(file, |editor| {
            editor.add_sheet("New", SheetOptions::default())?;
            editor.remove_sheet("New")
        });
        assert_eq!(names(&saved), ["A", "B"]);
    }
}

// Spec §10.1: the removed Sheets count in the Memory Budget, and give back
// what was given for them.
#[test]
fn the_removed_sheets_count_in_the_memory_budget() {
    let open = || {
        let options = EditOptions::default().memory_budget(1024 * 1024);
        Editor::open(Cursor::new(xls(&["A"])), options).unwrap()
    };
    let mut editor = open();
    let error = (0..100_000).find_map(|_| {
        let added = editor.add_sheet("B", SheetOptions::default());
        added.and_then(|sheet| editor.remove_sheet(sheet)).err()
    });
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);

    let mut editor = open();
    let long = "x".repeat(30_000);
    for _ in 0..100 {
        editor.add_sheet("B", SheetOptions::default()).unwrap();
        for row in 0..10 {
            editor.set_cell(row, 0, CellInput::new(&*long)).unwrap();
        }
        editor.remove_sheet("B").unwrap();
    }
}
