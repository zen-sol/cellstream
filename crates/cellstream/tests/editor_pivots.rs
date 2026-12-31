//! The pivot tables of an xlsx, and their sources, once the Editor inserts and
//! deletes rows and columns (spec §9.6; #889 12.9d2). `move-pivots-excel.xlsx`
//! is what Excel makes of `move-pivots.xlsx` with the same changes.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{CellInput, ErrorKind, Result, SaveOptions};

use crate::editor::changed_part;
use crate::editor_links::between;
use crate::editor_rename::{Edited, edit, read, refused, save, text, texts};
use crate::helpers::place;

type Change = fn(&mut Edited) -> Result<()>;

/// The parts of `file` whose name starts with `start`, each with its text.
fn parts(file: &[u8], start: &str) -> Vec<(String, String)> {
    let mut parts = texts(file);
    parts.retain(|(name, _)| name.starts_with(start));
    parts
}

/// The `ref` of the pivot table `xml`.
fn place_of(xml: &str) -> String {
    let tag = between(xml, "<location ", ">").next().unwrap();
    between(tag, "ref=\"", "\"").next().unwrap().to_owned()
}

/// The places of the pivot tables of `file`, in order.
fn places(file: &[u8]) -> Vec<String> {
    let parts = parts(file, "xl/pivotTables/pivotTable");
    let mut found: Vec<_> = parts.iter().map(|(_, xml)| place_of(xml)).collect();
    found.sort_unstable();
    found
}

/// The sources of the pivot tables of `file`, in order: `data!B2:E8`.
fn sources(file: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    for (_, xml) in parts(file, "xl/pivotCache/pivotCacheDefinition") {
        for name in ["<worksheetSource ", "<rangeSet "] {
            for tag in between(&xml, name, ">") {
                let [sheet, range, name] = ["sheet=\"", "ref=\"", "name=\""]
                    .map(|name| between(tag, name, "\"").next().unwrap_or(""));
                found.push(format!("{sheet}!{range}{name}"));
            }
        }
    }
    found.sort_unstable();
    found
}

/// The name of the only part of `file`, among those that start with `start`,
/// that has the text `with`.
fn part_with(file: &[u8], start: &str, with: &str) -> String {
    let mut found = parts(file, start);
    found.retain(|(_, xml)| xml.contains(with));
    assert_eq!(found.len(), 1, "{with}");
    found.remove(0).0
}

/// Where `change` leaves the body, C6:D10, of the pivot table of the Sheet
/// `filters` once its rows and columns of filters are `pages`.
fn moved(pages: &str, change: Change) -> Result<String> {
    let file = read("move-pivots.xlsx");
    let part = part_with(&file, "xl/pivotTables/", "ref=\"C6:D10\"");
    let file = changed_part(file, &part, |xml| {
        xml.replace(" rowPageCount=\"1\" colPageCount=\"2\"", pages)
    });
    let mut editor = edit(file);
    editor.select_sheet("filters").unwrap();
    change(&mut editor).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default())?;
    Ok(place_of(&text(&saved, &part)))
}

const ONE: &str = " rowPageCount=\"1\" colPageCount=\"1\"";
const DOWN: &str = " rowPageCount=\"2\" colPageCount=\"1\"";
const OVER: &str = " rowPageCount=\"1\" colPageCount=\"2\"";

// Spec §9.6 (F6): a pivot table moves whole with its filters, as in Excel
// (`generation-log-move-pivots.json`).
#[test]
fn a_pivot_table_moves_whole() {
    let cases: [(&str, Change, &str); 9] = [
        (ONE, |e| e.insert_rows(3, 1), "C7:D11"),
        (ONE, |e| e.insert_rows(10, 1), "C6:D10"),
        (ONE, |e| e.insert_columns(2, 1), "D6:E10"),
        (ONE, |e| e.insert_columns(4, 1), "C6:D10"),
        (ONE, |e| e.delete_rows(0, 3), "C3:D7"),
        (ONE, |e| e.delete_columns(0, 1), "B6:C10"),
        (DOWN, |e| e.insert_rows(2, 1), "C7:D11"),
        (OVER, |e| e.insert_columns(7, 1), "C6:D10"),
        (OVER, |e| e.delete_columns(7, 1), "C6:D10"),
    ];
    for (n, (pages, change, expected)) in cases.into_iter().enumerate() {
        assert_eq!(moved(pages, change).unwrap(), expected, "{n}");
    }
}

// Spec §9.6 (F6): nothing is inserted or deleted inside it, nor between the
// filters and the body, and, unlike in Excel, it is not deleted whole.
#[test]
fn a_pivot_table_is_not_divided() {
    let cases: [(&str, Change, (u32, u16)); 15] = [
        (ONE, |e| e.insert_rows(4, 1), (3, 2)),
        (ONE, |e| e.insert_rows(5, 1), (3, 2)),
        (ONE, |e| e.insert_rows(9, 1), (3, 2)),
        (ONE, |e| e.insert_columns(3, 1), (3, 2)),
        (ONE, |e| e.delete_rows(4, 1), (3, 2)),
        (ONE, |e| e.delete_rows(3, 2), (3, 2)),
        (ONE, |e| e.delete_rows(5, 5), (3, 2)),
        (ONE, |e| e.delete_rows(2, 2), (3, 2)),
        (ONE, |e| e.delete_columns(3, 1), (3, 2)),
        // Whole.
        (ONE, |e| e.delete_rows(3, 7), (3, 2)),
        (ONE, |e| e.delete_columns(1, 5), (3, 2)),
        (DOWN, |e| e.insert_rows(3, 1), (2, 2)),
        // The filters are wider than the body.
        (OVER, |e| e.insert_columns(5, 1), (3, 2)),
        (OVER, |e| e.delete_columns(6, 1), (3, 2)),
        // The place is that before the change that divides it.
        (
            ONE,
            |e| {
                e.insert_rows(0, 1)?;
                e.insert_rows(5, 1)?;
                e.delete_rows(0, 1)
            },
            (4, 2),
        ),
    ];
    for (n, (pages, change, (row, column))) in cases.into_iter().enumerate() {
        let error = moved(pages, change).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{n}");
        let at = (Some("filters"), Some(row), Some(column));
        assert_eq!(place(&error), at, "{n}");
        assert!(error.to_string().contains("pivot table"), "{n}: {error}");
    }
}

/// `change` in the Sheet of the sources of `move-pivots.xlsx`.
fn in_data(change: Change) -> impl FnOnce(&mut Edited) -> Result<()> {
    move |editor| {
        editor.select_sheet("data")?;
        change(editor)
    }
}

/// `move-pivots.xlsx` where the source of the Sheet `filters` is the ranges
/// B2:C5 and B6:C8, with the attributes `sheet`.
fn with_ranges(sheet: &str) -> Vec<u8> {
    let source = "<cacheSource type=\"worksheet\"><worksheetSource ref=\"B2:E8\" \
                  sheet=\"data\"/></cacheSource>";
    let sets = ["B2:C5", "B6:C8"].map(|range| format!("<rangeSet ref=\"{range}\"{sheet}/>"));
    let ranges = format!(
        "<cacheSource type=\"consolidation\"><consolidation><rangeSets>{}</rangeSets>\
         </consolidation></cacheSource>",
        sets.concat()
    );
    let part = "xl/pivotCache/pivotCacheDefinition1.xml";
    changed_part(read("move-pivots.xlsx"), part, |xml| {
        assert!(xml.contains(source), "{xml}");
        xml.replace(source, &ranges)
    })
}

const OF_DATA: &str = " sheet=\"data\"";

// Spec §9.6 (F6): the source of a pivot table widens and shrinks like a
// reference, also one of more ranges, and as in Excel can lose its header
// (`generation-log-move-pivots.json`).
#[test]
fn the_source_of_a_pivot_table_follows() {
    let cases: [(Change, [&str; 3]); 9] = [
        (|e| e.insert_rows(1, 1), ["B3:E9", "B3:C6", "B7:C9"]),
        (|e| e.insert_rows(3, 1), ["B2:E9", "B2:C6", "B7:C9"]),
        (|e| e.insert_rows(8, 1), ["B2:E8", "B2:C5", "B6:C8"]),
        (|e| e.insert_columns(2, 1), ["B2:F8", "B2:D5", "B6:D8"]),
        (|e| e.insert_columns(5, 1), ["B2:E8", "B2:C5", "B6:C8"]),
        (|e| e.delete_rows(3, 2), ["B2:E6", "B2:C3", "B4:C6"]),
        (|e| e.delete_rows(1, 1), ["B2:E7", "B2:C4", "B5:C7"]),
        (|e| e.delete_columns(2, 1), ["B2:D8", "B2:B5", "B6:B8"]),
        (|e| e.delete_columns(0, 1), ["A2:D8", "A2:B5", "A6:B8"]),
    ];
    for (n, (change, [whole, one, two])) in cases.into_iter().enumerate() {
        let saved = save(with_ranges(OF_DATA), in_data(change));
        // `whole` is that of the two tables of `two`.
        let mut expected = [whole, one, two]
            .map(|range| format!("data!{range}"))
            .to_vec();
        expected.push("!total".to_owned());
        expected.sort_unstable();
        assert_eq!(sources(&saved), expected, "{n}");
        assert_eq!(places(&saved), places(&read("move-pivots.xlsx")), "{n}");
    }
}

// Spec §9.6 (F3, F6): a source is not deleted whole, not even one of more
// ranges, nor the defined name that is one.
#[test]
fn the_source_of_a_pivot_table_is_not_deleted() {
    let cases: [Change; 3] = [
        |e| e.delete_rows(5, 3),
        |e| e.delete_rows(0, 20),
        |e| e.delete_columns(1, 4),
    ];
    for change in cases {
        let error = refused(with_ranges(OF_DATA), in_data(change));
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
        let part = error.location().part().unwrap_or_default();
        assert!(part.contains("pivotCacheDefinition"), "{error}");
    }
    // The defined name alone.
    let mut file = read("move-pivots.xlsx");
    for (name, _) in parts(&file, "xl/pivotCache/pivotCacheDefinition") {
        file = changed_part(file, &name, |xml| {
            xml.replace("sheet=\"data\"", "sheet=\"two\"")
        });
    }
    let error = refused(file, in_data(|e| e.delete_rows(0, 20)));
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
}

// A source in another Sheet, or in one that is not there, cites no Cell that
// moves. One without its Sheet may, and so may one in another Workbook: without
// the personal information Excel links the ranges to the path of their own file
// (user question 12.9d2).
#[test]
fn a_source_elsewhere_stays() {
    let linked = " sheet=\"data\" r:id=\"rId9\"";
    let change = || in_data(|e| e.insert_rows(1, 1));
    for sheet in [" sheet=\"two\"", " sheet=\"lost\""] {
        let sources = sources(&save(with_ranges(sheet), change()));
        let stays = sources.iter().any(|source| source.ends_with("!B2:C5"));
        assert!(stays, "{sheet}: {sources:?}");
    }
    for sheet in ["", linked] {
        let error = refused(with_ranges(sheet), change());
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    }
    // Rows below it, or of another Sheet, move no Cell of it.
    save(with_ranges(linked), in_data(|e| e.insert_rows(8, 1)));
    save(with_ranges(linked), |e| {
        e.select_sheet("named")?;
        e.insert_rows(0, 1)
    });
}

// A Cell given in the new places is checked against the table there.
#[test]
fn a_cell_of_a_moved_pivot_table_is_refused() {
    let change = |row: u32| {
        move |editor: &mut Edited| {
            editor.select_sheet("named")?;
            editor.insert_rows(0, 10)?;
            editor.set_cell(row, 2, CellInput::new(1.0))
        }
    };
    // C4:D8 is now C14:D18.
    save(read("move-pivots.xlsx"), change(3));
    let error = refused(read("move-pivots.xlsx"), change(13));
    let at = (Some("named"), Some(13), Some(2));
    assert_eq!(place(&error), at, "{error}");
}

// Spec §9.6: what Excel makes of them with the same changes,
// `Build-MovePivots` of `make-fixtures.ps1`.
#[test]
fn the_pivot_tables_follow_as_in_excel() {
    let file = read("move-pivots.xlsx");
    let saved = save(file.clone(), |editor| {
        editor.select_sheet("data")?;
        editor.insert_rows(3, 1)?;
        editor.delete_rows(6, 1)?;
        editor.insert_columns(2, 1)?;
        editor.insert_rows(0, 1)?;
        editor.insert_columns(0, 1)?;
        editor.select_sheet("filters")?;
        editor.insert_rows(3, 1)?;
        editor.insert_columns(7, 1)?;
        editor.delete_rows(0, 2)?;
        editor.insert_columns(2, 1)?;
        editor.select_sheet("two")?;
        editor.insert_columns(6, 1)?;
        editor.insert_rows(8, 1)?;
        editor.delete_rows(1, 1)?;
        editor.insert_columns(0, 1)?;
        editor.select_sheet("named")?;
        editor.insert_columns(2, 1)?;
        editor.delete_rows(0, 1)
    });
    let excel = read("move-pivots-excel.xlsx");
    assert_eq!(places(&saved), places(&excel));
    assert_eq!(places(&saved).len(), 4);
    assert_eq!(sources(&saved), sources(&excel));
    assert_eq!(sources(&saved).len(), 3);
    // The selection of a pivot table goes when its Sheet moves.
    let selected = |file: &[u8]| {
        let mut sheets = parts(file, "xl/worksheets/sheet");
        sheets.retain(|(_, xml)| xml.contains("pivotSelection"));
        sheets.len()
    };
    assert_eq!(selected(&file), 1);
    assert_eq!((selected(&saved), selected(&excel)), (0, 0));
}
