//! The tables of Excel of an xlsx once the Editor inserts and deletes rows and
//! columns (spec §9.6; #889 12.9e). `move-tables-excel.xlsx` is what Excel
//! makes of `move-tables.xlsx` with the same changes.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{CellInput, ErrorKind, Result, Value};

use crate::editor::changed_part;
use crate::editor_links::between;
use crate::editor_rename::{Edited, edit, formulas, read, refused, save, text, texts};
use crate::helpers::{open, place};

type Change = fn(&mut Edited) -> Result<()>;

/// `change` in the Sheet `sheet`.
fn of(sheet: &'static str, change: Change) -> impl FnOnce(&mut Edited) -> Result<()> {
    move |editor| {
        editor.select_sheet(sheet)?;
        change(editor)
    }
}

/// `move-tables.xlsx` after `change` in the Sheet `sheet`.
fn moved(sheet: &'static str, change: Change) -> Vec<u8> {
    save(read("move-tables.xlsx"), of(sheet, change))
}

/// The name and the text of the part of the table `name` of `file`, if it is
/// there.
fn part_of(file: &[u8], name: &str) -> Option<(String, String)> {
    let name = format!("displayName=\"{name}\"");
    let mut parts = texts(file).into_iter();
    parts.find(|(part, xml)| part.starts_with("xl/tables/") && xml.contains(&name))
}

fn table(file: &[u8], name: &str) -> String {
    part_of(file, name).unwrap().1
}

/// The places that the table `name` of `file` says, in order: its own, that of
/// its filter and those of its order.
fn places(file: &[u8], name: &str) -> String {
    let xml = table(file, name);
    let places: Vec<_> = between(&xml, " ref=\"", "\"").collect();
    places.join(" ")
}

/// The Cells of the Sheet `sheet` of `file` with a text or a number.
fn cells(file: &[u8], sheet: &str) -> Vec<(u32, u16, String)> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(sheet).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            let text = match cell.value() {
                Value::String(text) => text.to_owned(),
                Value::Number(number) => number.to_string(),
                _ => continue,
            };
            cells.push((row.index(), column, text));
        }
    }
    cells
}

/// The text between each `<name>` and `</name>` of `xml`.
fn inside<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let (from, to) = (format!("<{name}>"), format!("</{name}>"));
    let found = xml.split(from.as_str()).skip(1);
    found.map(|rest| rest.split(&to).next().unwrap()).collect()
}

// Spec §9.6 (F7), as in Excel (`generation-log-move-tables.json`). The tables
// are in C4:F9, the header first: that of `totals` has a totals row after them,
// and that of `bare` has no header and starts one row below.
#[test]
fn a_table_follows_its_rows() {
    let plain: [(Change, &str); 12] = [
        (|e| e.insert_rows(3, 1), "C5:F10 C5:F10"),
        (|e| e.insert_rows(4, 1), "C4:F10 C4:F10"),
        (|e| e.insert_rows(6, 3), "C4:F12 C4:F12"),
        (|e| e.insert_rows(8, 1), "C4:F10 C4:F10"),
        (|e| e.insert_rows(9, 1), "C4:F9 C4:F9"),
        (|e| e.delete_rows(5, 1), "C4:F8 C4:F8"),
        (|e| e.delete_rows(4, 4), "C4:F5 C4:F5"),
        (|e| e.delete_rows(7, 3), "C4:F7 C4:F7"),
        (|e| e.delete_rows(0, 3), "C1:F6 C1:F6"),
        (|e| e.insert_columns(2, 1), "D4:G9 D4:G9"),
        (|e| e.insert_columns(6, 1), "C4:F9 C4:F9"),
        (|e| e.delete_columns(0, 2), "A4:D9 A4:D9"),
    ];
    let totals: [(Change, &str); 5] = [
        (|e| e.insert_rows(9, 1), "C4:F11 C4:F10"),
        (|e| e.insert_rows(10, 1), "C4:F10 C4:F9"),
        (|e| e.delete_rows(9, 1), "C4:F9 C4:F9"),
        (|e| e.delete_rows(8, 2), "C4:F8 C4:F8"),
        (|e| e.insert_rows(6, 1), "C4:F11 C4:F10"),
    ];
    let bare: [(Change, &str); 4] = [
        (|e| e.insert_rows(4, 1), "C6:F10"),
        (|e| e.insert_rows(5, 1), "C5:F10"),
        (|e| e.insert_rows(9, 1), "C5:F9"),
        (|e| e.delete_rows(4, 1), "C5:F8"),
    ];
    let cases = plain.map(|case| ("empty", "Empty", case)).into_iter();
    let cases = cases
        .chain(totals.map(|case| ("totals", "Sums", case)))
        .chain(bare.map(|case| ("bare", "Bare", case)));
    for (n, (sheet, name, (change, expected))) in cases.enumerate() {
        assert_eq!(places(&moved(sheet, change), name), expected, "{n}");
    }
}

// With the totals row goes what the table says of it, and the row can come back
// as one of data.
#[test]
fn a_totals_row_goes() {
    let saved = moved("data", |e| {
        e.delete_rows(9, 1)?;
        e.insert_rows(8, 1)
    });
    let xml = table(&saved, "Tab");
    for gone in ["totalsRowCount", "Function", "Label", "totalsRowFormula"] {
        assert!(!xml.contains(gone), "{gone}: {xml}");
    }
    assert_eq!(places(&saved, "Tab"), "C4:G10 C4:G10 C5:G10 D5:D10");
}

/// `move-tables.xlsx` with a link in C5 and one in H5 of the Sheet `empty`.
fn with_links() -> Vec<u8> {
    changed_part(
        read("move-tables.xlsx"),
        "xl/worksheets/sheet2.xml",
        |xml| {
            let links =
                ["C5", "H5"].map(|cell| format!("<hyperlink ref=\"{cell}\" location=\"A1\"/>"));
            let links = format!("<hyperlinks>{}</hyperlinks><pageMargins", links.concat());
            xml.replace("<pageMargins", &links)
        },
    )
}

// Spec §9.6 (F7): without its rows of data a table keeps the first one, empty,
// so that the rows below go up by one less, and what is beside it stays. The
// calls after it see that row.
#[test]
fn an_empty_row_of_data_stays() {
    for count in [5, 6] {
        let saved = save(with_links(), |editor| {
            editor.select_sheet("empty")?;
            editor.set_cell(4, 2, CellInput::new("given before"))?;
            editor.delete_rows(4, count)?;
            editor.set_cell(5, 0, CellInput::new("given after"))
        });
        assert_eq!(places(&saved, "Empty"), "C4:F5 C4:F5", "{count}");
        let expected = [
            (4, 7, "beside".to_owned()),
            (5, 0, "given after".to_owned()),
            (11 - count, 2, "below".to_owned()),
        ];
        // After the header.
        assert_eq!(
            cells(&saved, "empty").get(4..),
            Some(&expected[..]),
            "{count}"
        );
        let sheet = text(&saved, "xl/worksheets/sheet2.xml");
        let links: Vec<_> = between(&sheet, "<hyperlink ref=\"", "\"").collect();
        assert_eq!(links, ["H5"], "{count}");
    }
}

// Also with a totals row, that stays or goes, and when there is one row only:
// a row added at the end then fills it.
#[test]
fn a_table_is_never_without_a_row() {
    let cases: [(&str, &str, Change, &str); 5] = [
        ("totals", "Sums", |e| e.delete_rows(4, 5), "C4:F6 C4:F5"),
        ("totals", "Sums", |e| e.delete_rows(4, 6), "C4:F5 C4:F5"),
        (
            "empty",
            "Empty",
            |e| {
                e.delete_rows(4, 4)?;
                e.delete_rows(4, 1)
            },
            "C4:F5 C4:F5",
        ),
        (
            "empty",
            "Empty",
            |e| {
                e.delete_rows(4, 5)?;
                e.delete_rows(4, 1)?;
                e.insert_rows(4, 2)
            },
            "C4:F7 C4:F7",
        ),
        (
            "empty",
            "Empty",
            |e| {
                e.set_cell(10, 2, CellInput::new(Value::Empty))?;
                e.delete_rows(4, 5)?;
                e.set_cell(4, 7, CellInput::new(Value::Empty))?;
                e.append_row([(2, CellInput::new("one"))])?;
                e.append_row([(2, CellInput::new("two"))])
            },
            "C4:F6 C4:F6",
        ),
    ];
    for (n, (sheet, name, change, expected)) in cases.into_iter().enumerate() {
        assert_eq!(places(&moved(sheet, change), name), expected, "{n}");
    }
}

// What Excel refuses, with the first Cell of the table: its header, or only
// what comes before its totals row.
#[test]
fn a_header_is_not_deleted_alone() {
    let cases: [(&str, Change, (u32, u16)); 5] = [
        ("empty", |e| e.delete_rows(3, 1), (3, 2)),
        ("empty", |e| e.delete_rows(3, 5), (3, 2)),
        ("empty", |e| e.delete_rows(2, 2), (3, 2)),
        ("totals", |e| e.delete_rows(3, 6), (3, 2)),
        (
            "empty",
            |e| {
                e.insert_rows(0, 1)?;
                e.delete_rows(4, 1)?;
                e.insert_rows(0, 1)
            },
            (4, 2),
        ),
    ];
    for (n, (sheet, change, (row, column))) in cases.into_iter().enumerate() {
        let error = refused(read("move-tables.xlsx"), of(sheet, change));
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{n}");
        assert_eq!(place(&error), (Some(sheet), Some(row), Some(column)), "{n}");
        assert!(error.to_string().contains("header"), "{n}: {error}");
    }
    // A table without a header, but with totals.
    let (part, _) = part_of(&read("move-tables.xlsx"), "Bare").unwrap();
    let file = changed_part(read("move-tables.xlsx"), &part, |xml| {
        xml.replace("totalsRowShown=\"0\"", "totalsRowCount=\"1\"")
    });
    let error = refused(file.clone(), of("bare", |e| e.delete_rows(3, 5)));
    assert_eq!(place(&error), (Some("bare"), Some(4), Some(2)), "{error}");
    let saved = save(file, of("bare", |e| e.delete_rows(4, 4)));
    assert_eq!(places(&saved, "Bare"), "C5:F6");
}

// As in Excel: the rows of two tables side by side are not changed together.
// The table `Left` of `gone`, in C14:D19, takes the place H6:I8.
#[test]
fn two_tables_are_not_changed_together() {
    let (part, _) = part_of(&read("move-tables.xlsx"), "Left").unwrap();
    let file = changed_part(read("move-tables.xlsx"), &part, |xml| {
        xml.replace("C14:D19", "H6:I8")
    });
    let followed: [(Change, [&str; 2]); 6] = [
        (|e| e.insert_rows(3, 1), ["C5:F10", "H7:I9"]),
        (|e| e.insert_rows(4, 1), ["C4:F10", "H7:I9"]),
        (|e| e.insert_rows(8, 1), ["C4:F10", "H6:I8"]),
        (|e| e.delete_rows(4, 1), ["C4:F8", "H5:I7"]),
        (|e| e.delete_rows(8, 1), ["C4:F8", "H6:I8"]),
        (|e| e.insert_columns(6, 1), ["C4:F9", "I6:J8"]),
    ];
    for (n, (change, expected)) in followed.into_iter().enumerate() {
        let saved = save(file.clone(), of("gone", change));
        let expected = expected.map(|place| format!("{place} {place}"));
        let found = ["Gone", "Left"].map(|name| places(&saved, name));
        assert_eq!(found, expected, "{n}");
    }
    let changes: [Change; 6] = [
        |e| e.insert_rows(5, 1),
        |e| e.insert_rows(6, 1),
        |e| e.delete_rows(6, 1),
        |e| e.delete_rows(5, 3),
        |e| e.delete_rows(4, 5),
        |e| e.delete_rows(3, 5),
    ];
    for (n, change) in changes.into_iter().enumerate() {
        let error = refused(file.clone(), of("gone", change));
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{n}");
        assert!(error.to_string().contains("table"), "{n}: {error}");
        assert_eq!(error.location().sheet(), Some("gone"), "{n}");
    }
}

// Until 12.9e2 of #889.
#[test]
fn a_column_inside_a_table_is_refused_for_now() {
    let changes: [Change; 3] = [
        |e| e.insert_columns(3, 1),
        |e| e.delete_columns(3, 1),
        |e| e.delete_columns(0, 3),
    ];
    for change in changes {
        let error = refused(read("move-tables.xlsx"), of("empty", change));
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        assert_eq!(place(&error), (Some("empty"), Some(3), Some(2)), "{error}");
    }
}

#[test]
fn a_table_does_not_fall_off_the_grid() {
    let error = refused(
        read("move-tables.xlsx"),
        of("empty", |e| e.insert_rows(1, 1_048_568)),
    );
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
}

// Spec §9.6 (F7): a table deleted whole goes with its part, and the one that
// is left keeps its own.
#[test]
fn a_table_goes_whole() {
    let file = read("move-tables.xlsx");
    let (part, _) = part_of(&file, "Gone").unwrap();
    let changes: [Change; 3] = [
        |e| e.delete_rows(3, 6),
        |e| e.delete_rows(1, 9),
        |e| {
            e.delete_rows(3, 6)?;
            e.insert_rows(3, 6)
        },
    ];
    for (n, change) in changes.into_iter().enumerate() {
        let saved = moved("gone", change);
        assert!(part_of(&saved, "Gone").is_none(), "{n}");
        assert!(part_of(&saved, "Left").is_some(), "{n}");
        let sheet = text(&saved, "xl/worksheets/sheet3.xml");
        assert_eq!(sheet.matches("<tablePart ").count(), 1, "{n}");
        for (name, xml) in texts(&saved) {
            assert!(
                !xml.contains(part.trim_start_matches("xl/")),
                "{n}: {name} has {part}"
            );
        }
    }
    // The last one of its Sheet, by columns.
    let saved = save(without_use(), of("empty", |e| e.delete_columns(2, 4)));
    assert!(part_of(&saved, "Empty").is_none());
    assert!(!text(&saved, "xl/worksheets/sheet2.xml").contains("tablePart"));
}

/// `move-tables.xlsx` without the Sheet whose Formulas cite the tables.
fn without_use() -> Vec<u8> {
    save(read("move-tables.xlsx"), |editor| {
        editor.remove_sheet("use")
    })
}

// Spec §9.6 (F3, F7): not if a Formula, a pivot table or a defined name cites
// it.
#[test]
fn a_cited_table_is_not_deleted() {
    let file = || read("move-tables.xlsx");
    let error = refused(file(), of("empty", |e| e.delete_rows(3, 6)));
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    assert_eq!(place(&error), (Some("use"), Some(3), Some(0)), "{error}");
    // The source of the pivot table.
    let error = refused(file(), of("gone", |e| e.delete_rows(13, 6)));
    let part = error.location().part().unwrap_or_default();
    assert!(part.contains("pivotCacheDefinition"), "{error}");
    let named = changed_part(without_use(), "xl/workbook.xml", |xml| {
        let name = "<definedNames><definedName name=\"all\">Empty[]</definedName></definedNames>";
        assert!(!xml.contains("<definedNames>"), "{xml}");
        xml.replace("<calcPr", &format!("{name}<calcPr"))
    });
    let error = refused(named, of("empty", |e| e.delete_rows(3, 6)));
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
}

// The Formulas that the table itself has follow the Cells of every Sheet, and
// the new names of the Sheets.
#[test]
fn the_formulas_of_a_table_follow() {
    let formulas_of = |file: &[u8]| {
        let xml = table(file, "Tab");
        ["calculatedColumnFormula", "totalsRowFormula"]
            .map(|name| inside(&xml, name).join(" "))
            .join(" ")
    };
    let cases: [(Change, &str); 6] = [
        (|e| e.insert_rows(0, 1), "$A$2 N(G5)+D6 MAX(D6:D10)*$A$2"),
        // The first row, and one in the middle, whose Cells cite others.
        (|e| e.insert_rows(4, 1), "$A$1 N(G4)+D5 MAX(D6:D10)*$A$1"),
        (|e| e.insert_rows(6, 1), "$A$1 N(G4)+D5 MAX(D5:D10)*$A$1"),
        (|e| e.delete_rows(8, 1), "$A$1 N(G4)+D5 MAX(D5:D8)*$A$1"),
        (|e| e.insert_columns(1, 1), "$A$1 N(H4)+E5 MAX(E5:E9)*$A$1"),
        (|e| e.insert_columns(0, 1), "$B$1 N(H4)+E5 MAX(E5:E9)*$B$1"),
    ];
    for (n, (change, expected)) in cases.into_iter().enumerate() {
        let saved = moved("data", change);
        let expected = format!("Tab[[#This Row],[key]]*{expected}");
        assert_eq!(formulas_of(&saved), expected, "{n}");
    }
    // Of a table in a Sheet that does not move.
    let (part, _) = part_of(&read("move-tables.xlsx"), "Tab").unwrap();
    let file = changed_part(read("move-tables.xlsx"), &part, |xml| {
        xml.replace("N(G4)+D5", "use!B5+use!$B$2+D5")
    });
    let saved = save(file.clone(), |editor| {
        editor.select_sheet("use")?;
        editor.insert_rows(1, 1)?;
        editor.rename_sheet("use", "my use")
    });
    let found = formulas_of(&saved);
    assert!(found.contains(" 'my use'!B6+'my use'!$B$3+D5 "), "{found}");
    assert_eq!(places(&saved, "Tab"), places(&file, "Tab"));
    let error = refused(file, |editor| {
        editor.select_sheet("use")?;
        editor.delete_rows(1, 1)
    });
    assert_eq!(error.location().part(), Some(&*part), "{error}");
}

// A Cell given in the new places is checked against the table there.
#[test]
fn the_header_of_a_moved_table_is_kept() {
    let change = |row: u32| {
        move |editor: &mut Edited| {
            editor.select_sheet("empty")?;
            editor.insert_rows(0, 10)?;
            editor.set_cell(row, 2, CellInput::new("other"))
        }
    };
    save(read("move-tables.xlsx"), change(3));
    let error = refused(read("move-tables.xlsx"), change(13));
    assert_eq!(place(&error), (Some("empty"), Some(13), Some(2)), "{error}");
}

// A place that is not known is refused, never left behind.
#[test]
fn an_unknown_place_in_a_table_is_refused() {
    let (part, _) = part_of(&read("move-tables.xlsx"), "Empty").unwrap();
    let file = changed_part(read("move-tables.xlsx"), &part, |xml| {
        let ext = "<extLst><ext uri=\"{0}\"><x:new xmlns:x=\"urn:new\" ref=\"C4\"/></ext></extLst>";
        xml.replace("</table>", &format!("{ext}</table>"))
    });
    save(file.clone(), of("bare", |e| e.insert_rows(0, 1)));
    let error = refused(file, of("empty", |e| e.insert_rows(0, 1)));
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    assert_eq!(error.location().part(), Some(&*part), "{error}");
}

/// The tables of `file`, without what Excel writes anew: the ids for the
/// changes and that the only row is still to fill.
fn whole_tables(file: &[u8]) -> Vec<String> {
    let mut tables = Vec::new();
    for (name, xml) in texts(file) {
        if !name.starts_with("xl/tables/table") {
            continue;
        }
        let (_, xml) = xml.split_once(" id=\"").unwrap();
        let mut xml = xml.replace(" insertRow=\"1\"", "");
        xml = xml.replace(" totalsRowShown=\"0\"", "");
        while let Some((before, after)) = xml.split_once(":uid=\"") {
            let before = before.rsplit_once(' ').unwrap().0;
            xml = format!("{before}{}", after.split_once('"').unwrap().1);
        }
        // The attributes come in any order.
        let tags = xml.split('>').map(|tag| {
            let mut words: Vec<_> = tag.trim_end_matches('/').split(' ').collect();
            words.sort_unstable();
            words.join(" ")
        });
        tables.push(tags.collect::<Vec<_>>().join(">"));
    }
    tables.sort_unstable();
    tables
}

// Spec §9.6: what Excel makes of them with the same changes,
// `Build-MoveTables` of `make-fixtures.ps1`.
#[test]
fn the_tables_follow_as_in_excel() {
    let saved = save(read("move-tables.xlsx"), |editor| {
        editor.select_sheet("data")?;
        editor.insert_rows(6, 1)?;
        editor.delete_rows(9, 1)?;
        editor.insert_rows(1, 1)?;
        editor.insert_columns(1, 1)?;
        editor.insert_rows(12, 1)?;
        editor.select_sheet("empty")?;
        editor.delete_rows(4, 5)?;
        editor.select_sheet("gone")?;
        editor.delete_rows(2, 8)?;
        editor.insert_rows(6, 1)?;
        editor.select_sheet("totals")?;
        editor.insert_rows(9, 1)?;
        editor.delete_rows(8, 3)?;
        editor.select_sheet("bare")?;
        editor.insert_rows(4, 1)?;
        editor.insert_rows(6, 1)?;
        editor.delete_rows(5, 1)?;
        editor.delete_columns(0, 1)
    });
    let excel = read("move-tables-excel.xlsx");
    assert_eq!(whole_tables(&saved), whole_tables(&excel));
    assert_eq!(whole_tables(&saved).len(), 5);
    let texts = |file: &[u8], sheet| {
        // Without the Cached Results.
        let texts = formulas(file, sheet).into_iter();
        let texts = texts.map(|formula| formula.rsplit_once(' ').unwrap().0.to_owned());
        texts.collect::<Vec<_>>()
    };
    assert_eq!(texts(&saved, "use"), texts(&excel, "use"));
    // Only the new row has none, as it is not filled.
    assert_eq!(texts(&excel, "data").len(), 12);
    assert_eq!(texts(&saved, "data").len(), 10);
    for sheet in ["empty", "gone", "totals", "bare"] {
        assert_eq!(cells(&saved, sheet), cells(&excel, sheet), "{sheet}");
    }
    // The Editor still opens it.
    edit(saved);
}
