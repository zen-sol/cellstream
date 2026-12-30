//! The Sheets that the Editor renames in an xlsx (spec §9.6; #889 12.8f),
//! over the fixtures that Excel saved before and after the same renames.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Read};

use cellstream::{
    CellInput, EditOptions, Editor, Error, ErrorKind, Format, Result, SaveOptions, SheetOptions,
    Value, WriteOptions, Writer,
};

use crate::editor::changed_part;
use crate::editor::files::{files, fixture};
use crate::helpers::{open, place};

pub(crate) type Edited = Editor<Cursor<Vec<u8>>>;

pub(crate) fn read(name: &str) -> Vec<u8> {
    fs::read(fixture(name)).unwrap()
}

pub(crate) fn edit(file: Vec<u8>) -> Edited {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

/// `file` after `change`.
pub(crate) fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Vec<u8> {
    let mut editor = edit(file);
    change(&mut editor).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// `file` with the Sheet `old` renamed `new`.
fn renamed(file: Vec<u8>, old: &str, new: &str) -> Vec<u8> {
    save(file, |editor| editor.rename_sheet(old, new))
}

/// The error of saving `file` after `change`.
pub(crate) fn refused(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Error {
    let mut editor = edit(file);
    change(&mut editor).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap_err()
}

/// The parts of `file` that are texts, in the order of the archive.
pub(crate) fn texts(file: &[u8]) -> Vec<(String, String)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut texts = Vec::new();
    for at in 0..zip.len() {
        let mut entry = zip.by_index(at).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if let Ok(text) = String::from_utf8(bytes) {
            texts.push((entry.name().unwrap().into_owned(), text));
        }
    }
    texts
}

/// The text of the part `name` of `file`.
pub(crate) fn text(file: &[u8], name: &str) -> String {
    let mut texts = texts(file).into_iter();
    texts.find(|(part, _)| part == name).unwrap().1
}

/// The names of the Sheets of `file`, for the Reader.
pub(crate) fn names(file: &[u8]) -> Vec<String> {
    let mut reader = open(file.to_vec());
    let sheets = reader.sheets().unwrap();
    sheets.iter().map(|sheet| sheet.name().into()).collect()
}

/// The Formulas of the Sheet `sheet` of `file`, without `=`, each with its
/// Value.
pub(crate) fn formulas(file: &[u8], sheet: &str) -> Vec<String> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(sheet).unwrap();
    let mut formulas = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (_, cell) in row.cells() {
            if let Some(formula) = cell.formula() {
                let formula = formula.strip_prefix('=').unwrap();
                formulas.push(format!("{formula} {:?}", cell.value()));
            }
        }
    }
    formulas
}

/// The Formula `text`, given without `=`, whose Cached Result is 1.
pub(crate) fn formula(text: &str) -> CellInput<'static> {
    CellInput::new(1.0).with_formula(format!("={text}").leak())
}

/// An xlsx of cellstream with a Sheet for each of `names`, and the Formulas
/// `cited` in the first column of the last one.
pub(crate) fn xlsx(names: &[&str], cited: &[&str]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    for name in names {
        writer.start_sheet(name, &[]).unwrap();
    }
    for (row, text) in (0..).zip(cited) {
        writer.add_row(row, [(0, formula(text))], None).unwrap();
    }
    writer.finish().unwrap()
}

/// The texts and the attributes of `text`, a part, with one of `names`.
fn citations(text: &str, names: &[&str]) -> Vec<String> {
    let pieces = text.split(['<', '>', '"']);
    let pieces = pieces.filter(|piece| names.iter().any(|name| piece.contains(name)));
    pieces.map(str::to_owned).collect()
}

const RENAMES: [(&str, &str); 4] = [
    ("data", "Dati 2027"),
    ("end", "Fine"),
    ("pivots", "it's"),
    ("graph", "Graph 1"),
];

// Spec §9.6, "Rinominare uno Sheet": the name changes wherever the file cites
// the Sheet, as Excel changes it by hand; Excel leaves the links at the old
// name, and there they follow.
#[test]
fn the_new_name_is_wherever_excel_writes_it() {
    let saved = save(read("rename-sheets.xlsx"), |editor| {
        for (old, new) in RENAMES {
            editor.rename_sheet(old, new)?;
        }
        Ok(())
    });
    let excel = read("rename-sheets-excel.xlsx");
    assert_eq!(names(&saved), names(&excel));
    let new = ["Dati 2027", "Fine", "it's", "it''s", "Graph 1", "data!"];
    let mut cited = 0;
    for (name, expected) in texts(&excel) {
        if name == "xl/calcChain.xml" {
            continue;
        }
        // A Cached Result, which goes.
        let expected = expected.replace("<v>16 data!B2</v>", "");
        let expected = citations(&expected, &new);
        let found = text(&saved, &name)
            // Excel writes there the name of the file.
            .replace("[rename-sheets.xlsx]", "[rename-sheets-excel.xlsx]");
        let found = citations(&found, &new);
        let links = |piece: &String| match piece.as_str() {
            "data!A1" | "#data!A1" => piece.replace("data", "'Dati 2027'"),
            _ => piece.clone(),
        };
        let expected: Vec<String> = expected.iter().map(links).collect();
        assert_eq!(found, expected, "{name}");
        cited += found.len();
    }
    assert!(cited > 60, "{cited}");
}

// Spec §9.6: the name is the one of `sheets()` at once, for a Sheet of any
// kind, and the Formulas after it cite it.
#[test]
fn the_new_name_is_valid_at_once() {
    let mut editor = edit(xlsx(&["Data", "Use"], &[]));
    editor.rename_sheet(0, "Dati").unwrap();
    assert_eq!(editor.sheets()[0].name(), "Dati");
    editor.select_sheet("dati").unwrap();
    let error = editor.set_cell(0, 0, formula("Data!B1")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(place(&error), (Some("Dati"), Some(0), Some(0)));
    editor.set_cell(0, 0, formula("Dati!B1")).unwrap();
    // The old name is free.
    editor.rename_sheet("Use", "data").unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved), ["Dati", "data"]);
    assert_eq!(formulas(&saved, "Dati"), ["Dati!B1 Number(1.0)"]);
}

// Spec §9.6: the same name changes nothing, and another case is a new name.
#[test]
fn a_name_can_stay_or_change_its_case() {
    let file = xlsx(&["Data", "Use"], &["Data!A1"]);
    let same = renamed(file.clone(), "Data", "Data");
    assert!(crate::editor::same(&same, &file));
    let saved = renamed(file, "Data", "DATA");
    assert_eq!(names(&saved), ["DATA", "Use"]);
    assert_eq!(formulas(&saved, "Use"), ["DATA!A1 Empty"]);
}

#[test]
fn a_refused_name_changes_nothing() {
    let file = xlsx(&["Data", "Use"], &["Data!A1"]);
    let mut editor = edit(file.clone());
    let long = "x".repeat(32);
    let names = [
        ("", ErrorKind::InvalidValue),
        ("uSE", ErrorKind::InvalidValue),
        ("a/b", ErrorKind::InvalidValue),
        ("'a", ErrorKind::InvalidValue),
        ("a\u{1}", ErrorKind::InvalidValue),
        (&long, ErrorKind::LimitExceeded),
    ];
    for (name, kind) in names {
        let error = editor.rename_sheet("Data", name).unwrap_err();
        assert_eq!(error.kind(), kind, "{name:?}");
    }
    for missing in [editor.rename_sheet("No", "A"), editor.rename_sheet(2, "A")] {
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
    }
    assert_eq!(editor.sheets()[0].name(), "Data");
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(crate::editor::same(&saved, &file));
}

// Spec §9.6: each name follows its own Sheet, also when two of them swap.
#[test]
fn two_sheets_can_swap_their_names() {
    let file = xlsx(&["A", "B", "Use"], &["A!A1+B!A1", "SUM(A:B!A1)"]);
    let saved = save(file, |editor| {
        editor.set_cell(5, 0, formula("A!A1-B!A1"))?;
        editor.rename_sheet("A", "x y")?;
        editor.rename_sheet("B", "A")?;
        editor.select_sheet("Use")?;
        editor.set_cell(5, 0, formula("'x y'!A1-A!A1"))?;
        editor.rename_sheet("x y", "B")?;
        editor.set_cell(6, 0, formula("B!A1-A!A1"))
    });
    assert_eq!(names(&saved), ["B", "A", "Use"]);
    assert_eq!(formulas(&saved, "B"), ["B!A1-A!A1 Number(1.0)"]);
    let expected = [
        "B!A1+A!A1 Empty",
        "SUM(B:A!A1) Empty",
        "B!A1-A!A1 Number(1.0)",
        "B!A1-A!A1 Number(1.0)",
    ];
    assert_eq!(formulas(&saved, "Use"), expected);
}

// Spec §9.6 (user decision, #889 12.8f): the Formulas given before follow the
// new name, those of the added rows too, and a new Sheet can take one.
#[test]
fn the_formulas_given_before_follow_the_new_name() {
    let saved = save(xlsx(&["Data", "Use"], &["Data!A1"]), |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.append_row([(0, formula("Data!A1+New!A1"))])?;
        editor.select_sheet("Use")?;
        editor.set_cell(3, 0, formula("New!A1&\"New!A1\""))?;
        editor.append_row([(0, formula("New!B1"))])?;
        editor.rename_sheet("New", "it's")?;
        editor.rename_sheet("Data", "Dati")?;
        editor.append_row([(0, formula("'it''s'!B1"))])
    });
    assert_eq!(names(&saved), ["Dati", "Use", "it's"]);
    assert_eq!(formulas(&saved, "it's"), ["Dati!A1+'it''s'!A1 Number(1.0)"]);
    let expected = [
        "Dati!A1 Empty",
        "'it''s'!A1&\"New!A1\" Number(1.0)",
        "'it''s'!B1 Number(1.0)",
        "'it''s'!B1 Number(1.0)",
    ];
    assert_eq!(formulas(&saved, "Use"), expected);
}

// Spec §9.6, "Cached Result": renaming a Sheet counts as changing a Value.
#[test]
fn a_new_name_takes_the_cached_results_away() {
    let file = read("editing/recalc.xlsx");
    let sheet = names(&file).remove(0);
    let left = |file: &[u8], sheet: &str| {
        let formulas = formulas(file, sheet);
        assert_ne!(formulas, [""; 0]);
        formulas.iter().any(|text| !text.ends_with(" Empty"))
    };
    assert!(left(&file, &sheet));
    let saved = renamed(file, &sheet, "New");
    assert!(!left(&saved, "New"));
    assert!(text(&saved, "xl/workbook.xml").contains("fullCalcOnLoad=\"1\""));
    let mut parts = texts(&saved).into_iter();
    assert!(!parts.any(|(name, _)| name.ends_with("calcChain.xml")));
}

/// `file` with `xml` before the end of the root of its part `part`.
pub(crate) fn with_xml(file: Vec<u8>, part: &str, xml: &str) -> Vec<u8> {
    changed_part(file, part, |text| {
        let end = text.rfind("</").unwrap();
        format!("{}{xml}{}", &text[..end], &text[end..])
    })
}

const SHEET: &str = "xl/worksheets/sheet2.xml";

// Spec §9.6: what cannot be written again is refused, never left at the old
// name.
#[test]
fn a_citation_that_cannot_change_is_refused() {
    let rename = |editor: &mut Edited| editor.rename_sheet("Data", "Dati 2027");
    let file = || xlsx(&["Data", "Use"], &["Data!A1"]);
    let with_formula = |text: &str| {
        changed_part(file(), SHEET, |xml| {
            xml.replace("Data!A1", &text.replace('"', "&quot;"))
        })
    };
    let at = (Some("Use"), Some(0), Some(0));
    let error = refused(with_formula("Data!A1+\"open"), rename);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), at);
    // It does not cite the Sheet.
    let saved = save(with_formula("Dat!A1+\"open"), rename);
    let xml = text(&saved, SHEET);
    assert!(xml.contains("<f>Dat!A1+&quot;open</f>"), "{xml}");

    // 8,192 characters are the most of Excel.
    let long = |len: usize| format!("{}Data!A1", "1+".repeat((len - 7) / 2));
    let error = refused(with_formula(&long(8_191)), rename);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), at);
    let given = long(8_191);
    let error = refused(file(), |editor| {
        editor.set_cell(4, 2, formula(&given))?;
        rename(editor)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("Dati 2027"), Some(4), Some(2)));
    let error = refused(file(), |editor| {
        editor.select_sheet("Use")?;
        editor.append_row([(3, formula(&given))])?;
        rename(editor)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("Use"), Some(1), Some(3)));

    // Outside the Cells, the part or the Sheet.
    let names = "<definedNames><definedName name=\"n\">Data!A1&amp;'x</definedName></definedNames>";
    let error = refused(with_xml(file(), "xl/workbook.xml", names), rename);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().part(), Some("xl/workbook.xml"));
    let rule = "<conditionalFormatting sqref=\"A1\"><cfRule type=\"expression\" priority=\"1\">\
                <formula>Data!A1&amp;'x</formula></cfRule></conditionalFormatting>";
    let error = refused(with_xml(file(), SHEET, rule), rename);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("Use"), None, None));
    assert_eq!(error.location().part(), Some(SHEET));
}

// Spec §9.6: what other programs write, and what cites another Workbook.
#[test]
fn the_places_that_excel_does_not_write_change_too() {
    let xml = "<conditionalFormatting sqref=\"A1\"><cfRule type=\"iconSet\" priority=\"1\"><iconSet>\
               <cfvo type=\"formula\" val=\"Data!$A$1\"/></iconSet></cfRule></conditionalFormatting>\
               <hyperlinks><hyperlink ref=\"A1\" location=\"Data!A1\"/>\
               <hyperlink ref=\"A2\" r:id=\"rId9\" location=\"Data!A1\" \
               xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"/>\
               <hyperlink ref=\"A3\" location=\"'Data'!A1\" display=\"Data!A1\"/>\
               <hyperlink ref=\"A4\" location=\"[Data.xlsx]Data!A1\"/></hyperlinks>";
    let file = with_xml(xlsx(&["Data", "Use"], &["Data!A1"]), SHEET, xml);
    let saved = text(&renamed(file, "Data", "a \"b\" & c"), SHEET);
    let name = "'a &quot;b&quot; &amp; c'";
    assert!(saved.contains(&format!("val=\"{name}!$A$1\"")), "{saved}");
    let link = |rest: &str| saved.contains(&format!("<hyperlink {rest}/>"));
    assert!(
        link(&format!("ref=\"A1\" location=\"{name}!A1\"")),
        "{saved}"
    );
    assert!(
        link(&format!(
            "ref=\"A3\" display=\"Data!A1\" location=\"{name}!A1\""
        )),
        "{saved}"
    );
    assert!(
        link("ref=\"A4\" location=\"[Data.xlsx]Data!A1\""),
        "{saved}"
    );
    assert!(
        saved.contains("r:id=\"rId9\" location=\"Data!A1\""),
        "{saved}"
    );

    // The links of the shapes, one with percent-encoding.
    let part = "xl/drawings/_rels/drawing1.xml.rels";
    let relationships = "<Relationship Id=\"rId8\" Type=\"t\" Target=\"#'Dati%202027'!A1\"/>\
                         <Relationship Id=\"rId9\" Type=\"t\" Target=\"data!A1\"/>";
    let file = with_xml(read("rename-sheets-excel.xlsx"), part, relationships);
    let saved = text(&renamed(file, "Dati 2027", "New"), part);
    assert!(saved.contains("Target=\"#New!A1\""), "{saved}");
    assert!(saved.contains("Target=\"data!A1\""), "{saved}");
}

// Spec §9.6: the VML of old notes is not always well-formed.
#[test]
fn a_broken_vml_is_copied_if_it_has_no_control() {
    let part = "xl/drawings/vmlDrawing1.vml";
    let rename = |editor: &mut Edited| editor.rename_sheet("data", "New");
    let broken = |notes: bool| {
        changed_part(read("rename-sheets.xlsx"), part, |text| {
            let text = text.replacen("<v:shape ", "<br><v:shape ", 1);
            if notes {
                text.replace("Fmla", "Text")
            } else {
                text
            }
        })
    };
    let file = broken(true);
    assert_eq!(text(&save(file.clone(), rename), part), text(&file, part));
    let error = refused(broken(false), rename);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().part(), Some(part));
}

// Spec §9.6: in `app.xml` a defined name can be called as a Sheet.
#[test]
fn app_xml_has_the_new_name_of_the_sheet_only() {
    let part = "docProps/app.xml";
    let file = changed_part(read("rename-sheets.xlsx"), part, |text| {
        text.replace(">total<", ">data<")
    });
    let expected = text(&file, part)
        .replacen(">data<", ">New &amp; 1<", 1)
        .replace(">data!", ">'New &amp; 1'!");
    assert_eq!(text(&renamed(file, "data", "New & 1"), part), expected);
}

#[test]
fn a_strict_workbook_takes_a_new_name() {
    let file = read("editing/strict.xlsx");
    let saved = renamed(file, "recalc", "new one");
    assert_eq!(names(&saved), ["new one"]);
    for (name, text) in texts(&saved) {
        assert!(!text.contains("recalc!"), "{name}");
    }
}

// Spec §9.6, "Fedeltà": in every xlsx that Excel saved, a Sheet renamed and
// then renamed back is cited in the same places.
#[test]
fn every_workbook_takes_its_names_back() {
    let mut compared = 0;
    for path in files(&fixture(""), &["xlsx", "xlsm"]) {
        let file = fs::read(&path).unwrap();
        // One with the password of Excel is not a package.
        if !file.starts_with(b"PK") {
            continue;
        }
        let shown = path.display();
        let Ok(editor) = Editor::open(Cursor::new(file.clone()), EditOptions::default()) else {
            continue;
        };
        let old = editor.sheets()[0].name().to_owned();
        drop(editor);
        let mut editor = edit(file.clone());
        editor.rename_sheet(0, "Zz 9").unwrap();
        // A few are broken on purpose, and the Reader refuses them too.
        let Ok(saved) = editor.save(Vec::new(), SaveOptions::default()) else {
            continue;
        };
        let back = renamed(saved, "Zz 9", &old);
        // The same without a change of name.
        let expected = save(file, |editor| {
            editor.rename_sheet(0, "Zz 9")?;
            editor.rename_sheet(0, &old)
        });
        // Excel writes some apostrophes that are not needed.
        let plain = |file: &[u8]| {
            let mut texts = texts(file);
            for (_, text) in &mut texts {
                *text = text.replace(['\'', '"'], "").replace("&quot;", "");
            }
            texts
        };
        for (found, expected) in plain(&back).iter().zip(&plain(&expected)) {
            assert_eq!(found.0, expected.0, "{shown}");
            assert!(
                found.1 == expected.1 || same_words(&found.1, &expected.1),
                "{shown} {}\n{}\n{}",
                found.0,
                found.1,
                expected.1
            );
        }
        compared += 1;
    }
    assert!(compared > 100, "{compared}");
}

/// Whether two texts have the same words in another order, as a changed
/// attribute goes after the others.
fn same_words(one: &str, other: &str) -> bool {
    let words = |text: &str| {
        let mut words: Vec<String> = text
            .split([' ', '<', '>', '/'])
            .map(str::to_owned)
            .collect();
        words.sort();
        words
    };
    words(one) == words(other)
}

// Spec §9.6, "Operazioni": the other File Formats do not have it yet.
#[test]
fn ods_and_xls_are_unsupported() {
    for format in [Format::Ods, Format::Xls] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        let mut editor = edit(writer.finish().unwrap());
        let error = editor.rename_sheet("Data", "New").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
        assert_eq!(editor.sheets()[0].name(), "Data");
    }
}

// Spec §10.1: the new names count in the Memory Budget.
#[test]
fn the_new_names_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let mut editor = Editor::open(Cursor::new(xlsx(&["A"], &[])), options).unwrap();
    let mut names = ["B", "A"].into_iter().cycle().take(20_000);
    let error = names.find_map(|name| editor.rename_sheet(0, name).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}

// A Value given to a Cell stays as it is, also one that looks like a Formula.
#[test]
fn a_text_with_the_old_name_stays() {
    let saved = save(xlsx(&["Data"], &["INDIRECT(\"Data!A1\")"]), |editor| {
        editor.set_cell(1, 0, CellInput::new(Value::String("Data!A1")))?;
        editor.rename_sheet("Data", "New")
    });
    assert_eq!(formulas(&saved, "New"), ["INDIRECT(\"Data!A1\") Empty"]);
    let strings = text(&saved, "xl/sharedStrings.xml");
    assert!(strings.contains("Data!A1"), "{strings}");
}
