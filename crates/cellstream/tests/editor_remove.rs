//! The Sheets that the Editor removes from an xlsx (spec §9.6; #889 12.8g).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    ArrayKind, CellInput, EditOptions, Editor, Error, ErrorKind, Format, SaveOptions, SheetInfo,
    SheetOptions, SheetVisibility, Value, WriteOptions, Writer,
};

use crate::editor::changed_part;
use crate::editor::files::{files, fixture};
use crate::editor_rename::{
    Edited, edit, formula, formulas, names, read, refused, save, text, texts, with_xml, xlsx,
};
use crate::helpers::place;

const WORKBOOK: &str = "xl/workbook.xml";
const APP: &str = "docProps/app.xml";

/// `file` without the Sheet `sheet`.
fn removed(file: Vec<u8>, sheet: &str) -> Vec<u8> {
    save(file, |editor| editor.remove_sheet(sheet))
}

/// The error of removing the Sheet `sheet` from `file`.
fn kept(file: Vec<u8>, sheet: &str) -> Error {
    let error = refused(file, |editor| editor.remove_sheet(sheet));
    assert_eq!(error.kind(), ErrorKind::EditRefused, "{error}");
    error
}

/// The names of the parts of `file`.
fn parts(file: &[u8]) -> Vec<String> {
    let zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    zip.file_names()
        .map(|name| name.unwrap().into_owned())
        .collect()
}

/// `file` with `xml`, elements of its Workbook part, before `<calcPr`.
fn with_names(file: Vec<u8>, xml: &str) -> Vec<u8> {
    changed_part(file, WORKBOOK, |text| {
        let at = text.find("<calcPr").unwrap_or(text.rfind("</").unwrap());
        format!("{}{xml}{}", &text[..at], &text[at..])
    })
}

/// An xlsx with a Sheet for each of `names`, the last of which has the Formula
/// `cited` in A2, whatever it is.
fn citing(names: &[&str], cited: &str) -> Vec<u8> {
    let part = format!("xl/worksheets/sheet{}.xml", names.len());
    let cited = cited.replace('"', "&quot;");
    changed_part(xlsx(names, &["1+1", "1+2"]), &part, |text| {
        text.replace("<f>1+2</f>", &format!("<f>{cited}</f>"))
    })
}

fn defined(names: &str) -> String {
    format!("<definedNames>{names}</definedNames>")
}

// Spec §9.6, "Regole comuni": a removed Sheet is not there from the call on.
#[test]
fn a_sheet_goes_at_once() {
    let mut editor = edit(xlsx(&["A", "B", "C"], &["1+1"]));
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
    let error = editor.set_cell(0, 0, formula("B!A1")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(place(&error), (Some("C"), Some(0), Some(0)));
    // The name is free.
    editor.rename_sheet("A", "B").unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved), ["B", "C"]);
    let rows = |sheet: &str| {
        let mut reader = crate::helpers::open(saved.clone());
        reader.select_sheet(sheet).unwrap();
        let mut rows = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            for (_, cell) in row.cells() {
                if let Value::String(text) = cell.value() {
                    rows.push((row.index(), (*text).to_owned()));
                }
            }
        }
        rows
    };
    assert_eq!(rows("B"), [(0, "in A".to_owned())]);
    let expected = [(4, "in C"), (5, "more"), (6, "last")];
    assert_eq!(
        rows("C"),
        expected.map(|(row, text)| (row, text.to_owned()))
    );
}

// Spec §9.6: without the current one, the first visible worksheet is.
#[test]
fn the_first_visible_worksheet_becomes_the_current_one() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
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
    let mut editor = edit(xlsx(&["A"], &[]));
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
}

// Spec §9.6, "Togliere uno Sheet": never a `#REF!` left behind.
#[test]
fn a_cited_sheet_stays() {
    let file = |text: &str| citing(&["A", "B", "Use"], text);
    let cited = [
        "A!B2",
        "SUM(A!B2:B4)",
        "SUM(A:A!B2)",
        "'A'!$A$1+B!A1",
        "[0]A!A1",
    ];
    for text in cited {
        let error = kept(file(text), "A");
        assert_eq!(place(&error), (Some("Use"), Some(1), Some(0)), "{text}");
    }
    // Texts, other Workbooks and what cannot cite it.
    for cited in ["INDIRECT(\"A!B2\")", "B!A1", "A1", "[1]A!A1"] {
        let saved = text(&removed(file(cited), "A"), "xl/worksheets/sheet3.xml");
        let formula = format!("<f>{}</f>", cited.replace('"', "&quot;"));
        assert!(saved.contains(&formula), "{saved}");
    }
    // It may cite itself.
    let own = xlsx(&["A", "Use"], &["Use!A1", "A!A1"]);
    assert_eq!(names(&removed(own, "Use")), ["A"]);
}

// Spec §9.6: a range of Sheets has those left, as in Excel.
#[test]
fn a_range_of_sheets_gets_shorter() {
    let sheets = ["Use", "One", "Two", "Three", "End"];
    let cited = [
        "SUM(One:Three!A1)",
        "SUM(One:Two!A1)",
        "SUM(One:End!A1)",
        "SUM(Three:One!A1)",
    ];
    let file = || xlsx(&sheets, &cited);
    let saved = removed(file(), "One");
    let expected = [
        "SUM(Two:Three!A1) Empty",
        "SUM(Two!A1) Empty",
        "SUM(Two:End!A1) Empty",
        "SUM(Three:Two!A1) Empty",
    ];
    assert_eq!(formulas(&saved, "End"), expected);
    // One in the middle is not named.
    let saved = removed(file(), "Two");
    assert_eq!(formulas(&saved, "End")[0], "SUM(One:Three!A1) Empty");
    let error = refused(file(), |editor| {
        editor.remove_sheet("One")?;
        editor.remove_sheet("Two")
    });
    assert_eq!(place(&error), (Some("End"), Some(1), Some(0)));
}

// Spec §9.6 (user decision, #889 12.8g): the Workbook with all its changes
// counts, in whatever order they come.
#[test]
fn a_formula_replaced_in_the_same_edit_does_not_count() {
    let file = || xlsx(&["A", "Use"], &["A!A1", "A!A2"]);
    let replace = |editor: &mut Edited| {
        editor.select_sheet("Use")?;
        editor.set_cell(0, 0, CellInput::new(Value::Empty))?;
        editor.set_cell(1, 0, formula("1+1"))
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
        assert_eq!(formulas(&saved, "Use"), ["1+1 Number(1.0)"]);
    }
    // Emptied by a new array over it.
    let saved = save(file(), |editor| {
        editor.remove_sheet("A")?;
        let array = formula("B1:B2").with_array_kind(ArrayKind::Classic);
        editor.set_cell(0, 0, array.with_array_range("A1:A2".parse().unwrap()))
    });
    assert_eq!(formulas(&saved, "Use"), ["B1:B2 Number(1.0)"]);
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
    let file = || xlsx(&["A", "Use"], &["1+1"]);
    let error = refused(file(), |editor| {
        editor.select_sheet("Use")?;
        editor.set_cell(3, 2, formula("A!A1"))?;
        editor.remove_sheet("A")
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("Use"), Some(3), Some(2)));
    let error = refused(file(), |editor| {
        editor.select_sheet("Use")?;
        editor.append_row([(1, formula("A!A1"))])?;
        editor.remove_sheet("A")
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("Use"), Some(1), Some(1)));
    // Another Sheet takes the name after it: the Formula is still of the old.
    let error = refused(file(), |editor| {
        editor.select_sheet("Use")?;
        editor.set_cell(3, 2, formula("A!A1"))?;
        editor.remove_sheet("A")?;
        editor.add_sheet("A", SheetOptions::default()).map(drop)
    });
    assert_eq!(place(&error), (Some("Use"), Some(3), Some(2)));
    let saved = save(file(), |editor| {
        editor.remove_sheet("A")?;
        editor.add_sheet("A", SheetOptions::default())?;
        editor.select_sheet("Use")?;
        editor.set_cell(3, 2, formula("A!A1"))
    });
    assert_eq!(names(&saved), ["Use", "A"]);
    assert_eq!(formulas(&saved, "Use")[1], "A!A1 Number(1.0)");
}

const SHEET: &str = "xl/worksheets/sheet2.xml";

// [ECMA-376-1] §18.3.1.40: the other Cells of a shared Formula have no text.
#[test]
fn a_shared_formula_goes_with_all_its_cells() {
    let file = || {
        changed_part(xlsx(&["A", "Use"], &["1+1", "1+1"]), SHEET, |text| {
            let text = text.replacen(
                "<f>1+1</f>",
                "<f t=\"shared\" ref=\"A1:A2\" si=\"0\">A!B1</f>",
                1,
            );
            text.replace("<f>1+1</f>", "<f t=\"shared\" si=\"0\"/>")
        })
    };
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
    assert_eq!(formulas(&saved, "Use"), [""; 0]);
    let error = refused(file(), change(&[0]));
    assert_eq!(place(&error), (Some("Use"), Some(1), Some(0)));
    let error = refused(file(), change(&[1]));
    assert_eq!(place(&error), (Some("Use"), Some(0), Some(0)));
}

// Spec §9.6: what is not a Formula of a Cell says its Sheet and its part.
#[test]
fn the_rest_of_a_sheet_can_cite_another() {
    let elements = [
        "<conditionalFormatting sqref=\"A1\"><cfRule type=\"expression\" priority=\"1\">\
         <formula>A!A1</formula></cfRule></conditionalFormatting>",
        "<dataValidations count=\"1\"><dataValidation type=\"list\" sqref=\"A1\">\
         <formula1>A!$A$1:$A$3</formula1></dataValidation></dataValidations>",
        "<conditionalFormatting sqref=\"A1\"><cfRule type=\"iconSet\" priority=\"1\"><iconSet>\
         <cfvo type=\"formula\" val=\"A!$A$1\"/></iconSet></cfRule></conditionalFormatting>",
    ];
    for xml in elements {
        let file = with_xml(xlsx(&["A", "Use"], &["1+1"]), SHEET, xml);
        // Also over a Cell that changes.
        let error = refused(file, |editor| {
            editor.remove_sheet("A")?;
            editor.set_cell(0, 0, CellInput::new(1.0))
        });
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        assert_eq!(place(&error), (Some("Use"), None, None));
        assert_eq!(error.location().part(), Some(SHEET));
    }
    // A link leads nowhere, as in Excel.
    let links = "<hyperlinks><hyperlink ref=\"A1\" location=\"A!A1\"/></hyperlinks>";
    let file = with_xml(xlsx(&["A", "Use"], &["1+1"]), SHEET, links);
    assert!(text(&removed(file, "A"), SHEET).contains(links));
}

// Spec §9.6: a defined name goes with the only Sheet that it cites.
#[test]
fn the_defined_names_of_a_sheet_go() {
    let names = defined(
        "<definedName name=\"both\">A:B!$A$1</definedName>\
         <definedName name=\"gone\">A!$A$1</definedName>\
         <definedName name=\"local\" localSheetId=\"0\">B!$A$1</definedName>\
         <definedName name=\"local\" localSheetId=\"1\">B!$A$2</definedName>\
         <definedName name=\"gone\" localSheetId=\"2\">A!$A$2</definedName>\
         <definedName name=\"one\">1</definedName>",
    );
    let file = |cited: &str| with_names(citing(&["A", "B", "Use"], cited), &names);
    let saved = text(&removed(file("local+one"), "A"), WORKBOOK);
    let expected = defined(
        "<definedName name=\"both\">B!$A$1</definedName>\
         <definedName name=\"local\" localSheetId=\"0\">B!$A$2</definedName>\
         <definedName name=\"one\">1</definedName>",
    );
    assert!(saved.contains(&expected), "{saved}");

    // Something uses them.
    for cited in ["GONE", "SUM(gone)*2", "Use!gone", "[0]!gone"] {
        let error = kept(file(cited), "A");
        assert_eq!(place(&error), (Some("Use"), Some(1), Some(0)), "{cited}");
    }
    let error = refused(file("1"), |editor| {
        editor.remove_sheet("A")?;
        editor.select_sheet("B")?;
        editor.set_cell(0, 0, formula("gone"))
    });
    assert_eq!(place(&error), (Some("B"), Some(0), Some(0)));

    // One that cites something else too says its name.
    let mixed = defined("<definedName name=\"mixed\">A!$A$1,B!$A$1</definedName>");
    let error = kept(with_names(xlsx(&["A", "B"], &[]), &mixed), "A");
    assert_eq!(error.location().part(), Some(WORKBOOK));
    assert!(error.to_string().contains("mixed"), "{error}");

    // The last one takes the list with it.
    let only = defined("<definedName name=\"gone\">A!$A$1</definedName>");
    let saved = removed(with_names(xlsx(&["A", "B"], &[]), &only), "A");
    let saved = text(&saved, WORKBOOK);
    assert!(!saved.contains("definedName"), "{saved}");
}

// A name of a Sheet hides the one of the Workbook that goes.
#[test]
fn a_name_of_the_sheet_is_not_the_one_that_goes() {
    let names = defined(
        "<definedName name=\"n\">A!$A$1</definedName>\
         <definedName name=\"n\" localSheetId=\"1\">Use!$B$1</definedName>",
    );
    let saved = removed(with_names(xlsx(&["A", "Use"], &["n"]), &names), "A");
    assert_eq!(formulas(&saved, "Use"), ["n Empty"]);
    let saved = text(&saved, WORKBOOK);
    assert!(
        saved.contains("<definedName name=\"n\" localSheetId=\"0\">Use!$B$1</definedName>"),
        "{saved}"
    );
}

/// `file` with the `workbookView` `views`.
fn with_views(file: Vec<u8>, views: &str) -> Vec<u8> {
    changed_part(file, WORKBOOK, |text| {
        let from = text.find("<bookViews>");
        let to = text
            .find("</bookViews>")
            .map(|at| at + "</bookViews>".len());
        let text = match from.zip(to) {
            Some((from, to)) => format!("{}{}", &text[..from], &text[to..]),
            None => text.to_owned(),
        };
        text.replace(
            "<sheets>",
            &format!("<bookViews>{views}</bookViews><sheets>"),
        )
    })
}

/// The `bookViews` of `file`.
fn views(file: &[u8]) -> String {
    let text = text(file, WORKBOOK);
    let from = text.find("<bookViews>").map(|at| at + "<bookViews>".len());
    from.map_or(String::new(), |from| {
        text[from..text.find("</bookViews>").unwrap()].to_owned()
    })
}

// Spec §9.6 (user decision, #889 12.8g): the Workbook opens where it did, or
// on the first visible Sheet.
#[test]
fn the_workbook_opens_on_a_sheet_that_is_there() {
    let file = |views| with_views(xlsx(&["A", "B", "C", "D"], &[]), views);
    let two = "<workbookView firstSheet=\"2\" activeTab=\"2\"/><workbookView activeTab=\"1\"/>";
    let expected =
        "<workbookView activeTab=\"1\" firstSheet=\"1\"/><workbookView activeTab=\"0\"/>";
    assert_eq!(views(&removed(file(two), "A")), expected);
    let expected =
        "<workbookView firstSheet=\"2\" activeTab=\"0\"/><workbookView activeTab=\"1\"/>";
    assert_eq!(views(&removed(file(two), "C")), expected);
    assert_eq!(views(&removed(file(two), "D")), two);
    // Without `activeTab` it opens on the first one.
    let none = "<workbookView/>";
    assert_eq!(views(&removed(file(none), "A")), none);
    let hidden = |text: &str| text.replace("name=\"B\"", "name=\"B\" state=\"hidden\"");
    let with_hidden = changed_part(file(none), WORKBOOK, hidden);
    let saved = views(&removed(with_hidden, "A"));
    assert_eq!(saved, "<workbookView activeTab=\"1\"/>");
    // A new one that is active, and one that was.
    let active = SheetOptions::default().active(true);
    let saved = save(file(two), |editor| {
        editor.add_sheet("New", active)?;
        editor.remove_sheet("A").map(drop)
    });
    assert!(
        views(&saved).starts_with("<workbookView activeTab=\"3\" "),
        "{}",
        views(&saved)
    );
    let saved = save(file(two), |editor| {
        editor.add_sheet("New", active)?;
        editor.remove_sheet("New")
    });
    assert_eq!(views(&saved), two);
    let saved = save(file(two), |editor| {
        editor.add_sheet("New", active)?;
        editor.remove_sheet("New")?;
        editor.add_sheet("Newer", active).map(drop)
    });
    assert_eq!(names(&saved), ["A", "B", "C", "D", "Newer"]);
    assert!(
        views(&saved).contains("activeTab=\"4\""),
        "{}",
        views(&saved)
    );
}

// Spec §9.6: the texts of the Sheet that no other uses are not left in the
// file, and nothing else is.
#[test]
fn nothing_of_the_sheet_is_left() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    for (name, texts) in [("A", ["secret", "shared"]), ("B", ["own", "shared"])] {
        writer.start_sheet(name, &[]).unwrap();
        let cells = (0..).zip(texts.map(CellInput::new));
        writer.add_row(0, cells, None).unwrap();
    }
    let saved = removed(writer.finish().unwrap(), "A");
    for (name, text) in texts(&saved) {
        assert!(!text.contains("secret"), "{name}");
        assert!(!text.contains("sheet1.xml"), "{name}");
    }
    assert!(!parts(&saved).contains(&"xl/worksheets/sheet1.xml".to_owned()));
    let strings = text(&saved, "xl/sharedStrings.xml");
    assert!(
        strings.contains("own") && strings.contains("shared"),
        "{strings}"
    );
}

/// The parts of `file` that a relationship, or a content type, names and that
/// are not there.
fn dangling(file: &[u8]) -> Vec<String> {
    let parts = parts(file);
    let mut missing = Vec::new();
    for (name, text) in texts(file) {
        let targets = |attribute: &str| {
            let pieces = text.split(attribute).skip(1);
            let pieces = pieces.map(|piece| piece.split('"').next().unwrap().to_owned());
            pieces.collect::<Vec<_>>()
        };
        if name == "[Content_Types].xml" {
            let gone = targets("PartName=\"/").into_iter();
            missing.extend(gone.filter(|part| !parts.contains(part)));
        }
        let Some((folder, _)) = name.split_once("_rels/") else {
            continue;
        };
        if text.contains("TargetMode=\"External\"") {
            continue;
        }
        for target in targets("Target=\"") {
            if target.starts_with('#') {
                continue;
            }
            let mut path: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
            if target.starts_with('/') {
                path.clear();
            }
            for part in target.split('/').filter(|part| !part.is_empty()) {
                if part == ".." {
                    path.pop();
                } else {
                    path.push(part);
                }
            }
            let path = path.join("/");
            if !parts.contains(&path) {
                missing.push(format!("{name}: {target}"));
            }
        }
    }
    missing
}

// Spec §9.6: the parts that only the Sheet leads to go, those of its charts,
// pivot tables, tables and controls too.
#[test]
fn the_parts_of_the_sheet_go() {
    let file = read("rename-sheets.xlsx");
    // `use` cites every other one, and nothing cites it.
    let saved = removed(file.clone(), "use");
    assert_eq!(dangling(&saved), [""; 0]);
    let left = parts(&saved);
    for gone in [
        "worksheets/sheet2.xml",
        "ctrlProps/ctrlProp1.xml",
        "drawings/vmlDrawing1.vml",
        "tables/table1.xml",
    ] {
        assert!(!left.contains(&format!("xl/{gone}")), "{gone}");
    }
    assert!(left.contains(&"xl/pivotTables/pivotTable1.xml".to_owned()));

    // Without what cites it, the pivot table goes with its cache.
    let saved = save(file, |editor| {
        editor.remove_sheet("use")?;
        editor.remove_sheet("pivots")
    });
    assert_eq!(names(&saved), ["data", "end", "graph"]);
    assert_eq!(dangling(&saved), [""; 0]);
    let left = parts(&saved);
    assert!(!left.iter().any(|part| part.contains("pivot")), "{left:?}");
    let workbook = text(&saved, WORKBOOK);
    assert!(!workbook.contains("pivotCache"), "{workbook}");
    // The first one takes `total`, `own` and the names of the printing.
    let app = text(&saved, APP);
    let titles: Vec<_> = app.split("<vt:lpstr>").skip(4).collect();
    let titles: Vec<_> = titles.iter().filter_map(|t| t.split('<').next()).collect();
    let expected = [
        "data",
        "end",
        "graph",
        "data!Area_stampa",
        "data!own",
        "data!Titoli_stampa",
        "total",
    ];
    assert_eq!(titles, expected);
    assert!(app.contains("<vt:i4>2</vt:i4>"), "{app}");
    assert!(
        app.contains("<vt:vector size=\"7\" baseType=\"lpstr\">"),
        "{app}"
    );
}

// Spec §9.6: a chart, a pivot table, a sparkline or a control of another Sheet
// that cites it keeps it.
#[test]
fn what_excel_draws_from_a_sheet_keeps_it() {
    let file = read("rename-sheets.xlsx");
    let error = refused(file.clone(), |editor| {
        editor.remove_sheet("use")?;
        editor.remove_sheet("data")
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    let part = error.location().part().map(str::to_owned);
    assert!(part.is_some_and(|part| part.starts_with("xl/")), "{error}");
    // The pivot table alone.
    let error = refused(file.clone(), |editor| {
        for sheet in ["use", "graph", "data"] {
            editor.remove_sheet(sheet)?;
        }
        Ok(())
    });
    let part = Some("xl/pivotCache/pivotCacheDefinition1.xml");
    assert_eq!(error.location().part(), part);
    // Nothing is left that cites it.
    let saved = save(file, |editor| {
        for sheet in ["use", "graph", "pivots", "data"] {
            editor.remove_sheet(sheet)?;
        }
        Ok(())
    });
    assert_eq!(names(&saved), ["end"]);
    assert_eq!(dangling(&saved), [""; 0]);
    let workbook = text(&saved, WORKBOOK);
    assert!(!workbook.contains("definedName"), "{workbook}");
    for (name, text) in texts(&saved) {
        assert!(
            !text.contains("data!") && !text.contains(">data<"),
            "{name}"
        );
    }
}

// [ECMA-376-1] §18.5.1.2: a table is cited by its name, without its Sheet.
#[test]
fn a_table_used_elsewhere_keeps_its_sheet() {
    let file = read("rename-sheets.xlsx");
    let table = text(&file, "xl/tables/table1.xml");
    let name = table.split("displayName=\"").nth(1).unwrap();
    let name = name.split('"').next().unwrap().to_owned();
    // `end`, without a Formula of its own.
    let part = "xl/worksheets/sheet3.xml";
    let with = |cited: &str| {
        changed_part(file.clone(), part, |text| {
            let row = format!("<row r=\"9\"><c r=\"A9\"><f>{cited}</f></c></row></sheetData>");
            text.replace("</sheetData>", &row)
        })
    };
    for cited in [format!("ROWS({name})"), format!("SUM({name}[n])")] {
        let error = kept(with(&cited), "use");
        assert_eq!(place(&error), (Some("end"), Some(8), Some(0)), "{cited}");
    }
    let saved = removed(
        with(&format!("LEN(\"{name}\")").replace('"', "&quot;")),
        "use",
    );
    assert_eq!(names(&saved), ["data", "end", "graph", "pivots"]);
}

// Spec §9.6, "Cached Result".
#[test]
fn the_cached_results_go() {
    let file = read("rename-sheets.xlsx");
    let saved = removed(file, "use");
    assert!(
        !parts(&saved)
            .iter()
            .any(|part| part.ends_with("calcChain.xml"))
    );
    let other = xlsx(&["A", "Use"], &["INDIRECT(\"A!A1\")"]);
    let saved = removed(other, "A");
    assert_eq!(formulas(&saved, "Use"), ["INDIRECT(\"A!A1\") Empty"]);
    assert!(text(&saved, WORKBOOK).contains("fullCalcOnLoad=\"1\""));
}

// Spec §9.6: a Sheet added or renamed in the same edit can go.
#[test]
fn a_new_or_renamed_sheet_can_go() {
    let saved = save(xlsx(&["A", "Use"], &["1+1"]), |editor| {
        let sheet = editor.add_sheet("New", SheetOptions::default())?;
        editor.append_row([(0, formula("New!B1"))])?;
        editor.add_sheet("Last", SheetOptions::default())?;
        editor.set_cell(0, 0, formula("Use!A1"))?;
        editor.remove_sheet(sheet)?;
        editor.rename_sheet("A", "B")?;
        editor.remove_sheet("B")
    });
    assert_eq!(names(&saved), ["Use", "Last"]);
    assert_eq!(formulas(&saved, "Last"), ["Use!A1 Number(1.0)"]);
    assert_eq!(dangling(&saved), [""; 0]);
    let error = refused(xlsx(&["A", "Use"], &["A!A1"]), |editor| {
        editor.rename_sheet("A", "B")?;
        editor.remove_sheet("B")?;
        editor.rename_sheet("Use", "A")
    });
    assert_eq!(place(&error), (Some("A"), Some(0), Some(0)));
}

// [MS-XLSX] 2.4.48, 2.6.73: slicers are not removed, neither those of the
// Sheet nor those of another one on its table or on its pivot table.
#[test]
fn slicers_keep_the_sheet() {
    let file = read("rename-sheets.xlsx");
    let slicer = "<Relationship Id=\"rId99\" Target=\"../slicers/slicer1.xml\" \
                  Type=\"http://schemas.microsoft.com/office/2007/relationships/slicer\"/>";
    let own = with_xml(file.clone(), "xl/worksheets/_rels/sheet2.xml.rels", slicer);
    let error = kept(own, "use");
    assert!(error.to_string().contains("slicers"), "{error}");

    // Any part: the root says what it is.
    let part = "docProps/core.xml";
    let with_cache = |of: &str| {
        let main = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
        let x15 = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";
        let cache = format!(
            "<x:slicerCacheDefinition xmlns:x=\"{main}\" xmlns:y=\"{x15}\">{of}\
             </x:slicerCacheDefinition>"
        );
        changed_part(file.clone(), part, |_| cache.clone())
    };
    let between = |text: String, from: &str| {
        let value = text.split(from).nth(1).unwrap().to_owned();
        value.split('"').next().unwrap().to_owned()
    };
    let table = between(text(&file, "xl/tables/table1.xml"), " id=\"");
    let of_table = |id: &str| with_cache(&format!("<y:tableSlicerCache tableId=\"{id}\"/>"));
    assert_eq!(kept(of_table(&table), "use").location().part(), Some(part));
    removed(of_table("99"), "use");
    let sheet = between(text(&file, WORKBOOK), "name=\"pivots\" sheetId=\"");
    let of_pivot = |id: &str| with_cache(&format!("<x:pivotTable tabId=\"{id}\" name=\"p\"/>"));
    // `use` cites it.
    let both = |editor: &mut Edited| {
        editor.remove_sheet("use")?;
        editor.remove_sheet("pivots")
    };
    let error = refused(of_pivot(&sheet), both);
    assert_eq!(error.location().part(), Some(part), "{error}");
    save(of_pivot("99"), both);
}

// Spec §9.6 (user decision, #889 12.8 E5): the VBA project has a module for
// each Sheet of the file, but not for a new one.
#[test]
fn a_workbook_with_macros_keeps_its_sheets() {
    let file = read("sheet-kinds.xlsm");
    let rels = "xl/_rels/workbook.xml.rels";
    let macros = "<Relationship Id=\"rId99\" Target=\"vbaProject.bin\" \
                  Type=\"http://schemas.microsoft.com/office/2006/relationships/vbaProject\"/>";
    let file = with_xml(file, rels, macros);
    let first = names(&file).remove(0);
    let error = kept(file.clone(), &first);
    assert!(error.to_string().contains("macros"), "{error}");
    let saved = save(file.clone(), |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.remove_sheet("New")
    });
    assert_eq!(names(&saved), names(&file));
}

// The history of a shared Workbook ([ECMA-376-1] §18.11) cites its Sheets by
// their id.
#[test]
fn a_shared_workbook_keeps_its_sheets() {
    let rels = "xl/_rels/workbook.xml.rels";
    let revisions = "<Relationship Id=\"rId99\" Target=\"revisions/revisionHeaders.xml\" \
                     Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/\
                     revisionHeaders\"/>";
    let error = kept(with_xml(xlsx(&["A", "B"], &[]), rels, revisions), "A");
    assert!(error.to_string().contains("shared"), "{error}");
}

// Spec §9.6: a protected structure stays protected.
#[test]
fn a_protected_structure_loses_the_sheet() {
    let lock = "<workbookProtection lockStructure=\"1\"/>";
    let file = changed_part(xlsx(&["A", "B"], &[]), WORKBOOK, |text| {
        let at = text.find("<bookViews>").or(text.find("<sheets>")).unwrap();
        format!("{}{lock}{}", &text[..at], &text[at..])
    });
    let saved = removed(file, "A");
    assert_eq!(names(&saved), ["B"]);
    assert!(text(&saved, WORKBOOK).contains(lock));
}

#[test]
fn a_strict_workbook_loses_a_sheet() {
    let saved = save(read("editing/strict.xlsx"), |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.remove_sheet(0)
    });
    assert_eq!(names(&saved), ["New"]);
    assert_eq!(dangling(&saved), [""; 0]);
}

// Spec §9.6, "Fedeltà": every xlsx that Excel saved loses its first Sheet, or
// says what cites it.
#[test]
fn every_workbook_loses_a_sheet() {
    let (mut saved, mut refused) = (0, 0);
    for path in files(&fixture(""), &["xlsx", "xlsm"]) {
        let file = fs::read(&path).unwrap();
        // One with the password of Excel is not a package.
        if !file.starts_with(b"PK") {
            continue;
        }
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
                    let kinds = [ErrorKind::EditRefused, ErrorKind::Corrupt];
                    assert!(kinds.contains(&error.kind()), "{shown} {name}: {error}");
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
    assert!(saved > 200 && refused > 10, "{saved} {refused}");
}

// Spec §9.6, "Operazioni": the other File Formats do not have it yet.
#[test]
fn ods_and_xls_are_unsupported() {
    for format in [Format::Ods, Format::Xls] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        for name in ["A", "B"] {
            writer.start_sheet(name, &[]).unwrap();
        }
        let mut editor = edit(writer.finish().unwrap());
        let error = editor.remove_sheet("A").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
        assert_eq!(editor.sheets().len(), 2);
    }
}

// Spec §10.1: the removed Sheets count in the Memory Budget, and give back
// what was given for them.
#[test]
fn the_removed_sheets_count_in_the_memory_budget() {
    let open = || {
        let options = EditOptions::default().memory_budget(1024 * 1024);
        Editor::open(Cursor::new(xlsx(&["A"], &[])), options).unwrap()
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
