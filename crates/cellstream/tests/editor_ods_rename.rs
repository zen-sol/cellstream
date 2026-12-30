//! The Sheets that the Editor renames in an ods (spec §9.6; #889 12.8m), over
//! the fixtures that LibreOffice saved before and after the same renames.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Write};

use cellstream::{
    CellInput, EditOptions, Editor, ErrorKind, Format, SaveOptions, SheetOptions, Value,
    WriteOptions, Writer,
};

use crate::editor::files::{files, fixture};
use crate::editor::{changed_part, same};
use crate::editor_rename::{
    Edited, edit, formula, formulas, names, read, refused, same_words, save, text, texts,
};
use crate::helpers::{open, place};

/// `file` with the Sheet `old` renamed `new`.
fn renamed(file: Vec<u8>, old: &str, new: &str) -> Vec<u8> {
    save(file, |editor| editor.rename_sheet(old, new))
}

/// An ods of cellstream with a Sheet for each of `names`, and the Formulas
/// `cited` in the first column of the last one.
pub(crate) fn ods(names: &[&str], cited: &[&str]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    for name in names {
        writer.start_sheet(name, &[]).unwrap();
    }
    for (row, text) in (0..).zip(cited) {
        writer.add_row(row, [(0, formula(text))], None).unwrap();
    }
    writer.finish().unwrap()
}

/// `file` with `xml` before the first `mark` of its `content.xml`.
pub(crate) fn with_content(file: Vec<u8>, mark: &str, xml: &str) -> Vec<u8> {
    changed_part(file, CONTENT, |text| {
        assert!(text.contains(mark), "{text}");
        text.replacen(mark, &format!("{xml}{mark}"), 1)
    })
}

pub(crate) const CONTENT: &str = "content.xml";

/// The attributes, with their names, and the texts of `text`, a part, with one
/// of `names`, sorted.
pub(crate) fn citations(text: &str, names: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for tag in text.split('<') {
        let (tag, text) = tag.split_once('>').unwrap_or((tag, ""));
        let attributes = tag.split("\" ");
        let attributes = attributes.map(|attribute| attribute.trim_end_matches(['"', '/']));
        for piece in attributes.chain([text]) {
            let piece = piece.replace("&apos;", "'").replace("&quot;", "\"");
            if names.iter().any(|name| piece.contains(name)) {
                let words = piece.split(' ').skip_while(|word| !word.contains('='));
                let attribute = words.collect::<Vec<_>>().join(" ");
                found.push(if attribute.is_empty() {
                    piece
                } else {
                    attribute
                });
            }
        }
    }
    found.sort();
    found
}

// Spec §9.6, "Rinominare uno Sheet in ods": the name changes wherever the file
// cites the Sheet, as LibreOffice changes it; LibreOffice leaves the links at
// the old name, and there they follow.
#[test]
fn the_new_name_is_wherever_libreoffice_writes_it() {
    let saved = save(read("../libreoffice/rename-sheets/before.ods"), |editor| {
        for (old, new) in [
            ("data", "Dati 2027"),
            ("end", "Fine"),
            ("pivots", "it's"),
            ("graph", "Graph 1"),
        ] {
            editor.rename_sheet(old, new)?;
        }
        Ok(())
    });
    let expected = read("../libreoffice/rename-sheets/after.ods");
    assert_eq!(names(&saved), names(&expected));
    let new = [
        "Dati 2027",
        "Fine",
        "it's",
        "it''s",
        "Graph 1",
        "#data",
        "#$'data'",
        "data.",
    ];
    let mut cited = 0;
    for (name, expected) in texts(&expected) {
        let mut expected = citations(&expected, &new);
        for piece in &mut expected {
            if piece.starts_with("xlink:href=") {
                // LibreOffice writes a Sheet alone without apostrophes.
                *piece = piece
                    .replace("$'data'", "$data")
                    .replace("data.", "'Dati 2027'.")
                    .replace("data", "Dati 2027");
            }
        }
        // LibreOffice loses the ranges of the chart of the renamed `graph`, and
        // the second conditional format.
        let lost: &[&str] = match &*name {
            "Object 1/content.xml" => &[
                "'Dati 2027'.A2:'Dati 2027'.A4",
                "'Dati 2027'.B2:'Dati 2027'.B4",
                "chart:values-cell-range-address=\"'Dati 2027'.B2:'Dati 2027'.B4",
                "table:cell-range-address=\"'Dati 2027'.A2:'Dati 2027'.A4",
            ],
            CONTENT => &[
                "draw:notify-on-update-of-ranges=\"'Dati 2027'.A2:'Dati 2027'.A4  \
                 'Dati 2027'.B2:'Dati 2027'.B4",
                "style:condition=\"is-true-formula([$'Dati 2027'.$B$2]&gt;1)",
            ],
            _ => &[],
        };
        expected.extend(lost.iter().map(|&piece| piece.to_owned()));
        expected.sort();
        if name == "settings.xml" {
            // LibreOffice adds the names of the Sheets for the macros.
            expected.dedup();
        }
        let found = citations(&text(&saved, &name), &new);
        assert_eq!(found, expected, "{name}");
        cited += found.len();
    }
    assert!(cited > 60, "{cited}");

    // Those names follow too.
    let named = |file: &[u8], name: &str| {
        let entry = format!("config:config-item-map-entry config:name=\"{name}\"");
        text(file, "settings.xml").matches(&entry).count()
    };
    assert_eq!(named(&expected, "Dati 2027"), 2);
    let saved = renamed(expected, "Dati 2027", "data");
    assert_eq!([named(&saved, "Dati 2027"), named(&saved, "data")], [0, 2]);
}

// Spec §9.6: the name is the one of `sheets()` at once, and the Formulas after
// it cite it.
#[test]
fn the_new_name_is_valid_at_once() {
    let mut editor = edit(ods(&["Data", "Use"], &[]));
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
    let file = ods(&["Data", "Use"], &["Data!A1"]);
    assert!(same(&renamed(file.clone(), "Data", "Data"), &file));
    let saved = renamed(file, "Data", "DATA");
    assert_eq!(names(&saved), ["DATA", "Use"]);
    assert_eq!(formulas(&saved, "Use"), ["DATA!A1 Empty"]);
}

// Spec §9.3: the names are those that the Writer takes.
#[test]
fn a_refused_name_changes_nothing() {
    let file = ods(&["Data", "Use"], &["Data!A1"]);
    let mut editor = edit(file.clone());
    for name in ["", "uSE", "a\u{1}"] {
        let error = editor.rename_sheet("Data", name).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{name:?}");
    }
    for missing in [editor.rename_sheet("No", "A"), editor.rename_sheet(2, "A")] {
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
    }
    assert_eq!(editor.sheets()[0].name(), "Data");
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(same(&saved, &file));
    let long = "a/b ".repeat(20);
    assert_eq!(names(&renamed(file, "Data", &long))[0], long);
}

// Spec §9.6: each name follows its own Sheet, also when two of them swap.
#[test]
fn two_sheets_can_swap_their_names() {
    let file = ods(&["A", "B", "Use"], &["A!A1+B!A1", "SUM(A:B!A1)"]);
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
    let saved = save(ods(&["Data", "Use"], &["Data!A1"]), |editor| {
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
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [
        (0, CellInput::new("Data!A1")),
        (1, formula("INDIRECT(\"Data!A1\")")),
    ];
    writer.add_row(0, cells, None).unwrap();
    let saved = renamed(writer.finish().unwrap(), "Data", "New");
    assert_eq!(formulas(&saved, "New"), ["INDIRECT(\"Data!A1\") Empty"]);
    // A text stays.
    let mut reader = open(saved);
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap().to_row();
    assert_eq!(row.get(0).unwrap().value(), Value::String("Data!A1"));
}

// Spec §9.6: what cannot be written again is refused, never left at the old
// name.
#[test]
fn a_citation_that_cannot_change_is_refused() {
    let rename = |editor: &mut Edited| editor.rename_sheet("Data", "Dati 2027");
    let file = || ods(&["Data", "Use"], &["1", "Data!A1"]);
    let with_formula = |text: &str| {
        changed_part(file(), CONTENT, |xml| {
            let old = "of:=[$Data.A1]";
            assert!(xml.contains(old), "{xml}");
            xml.replace(old, &text.replace('"', "&quot;"))
        })
    };
    let at = (Some("Use"), Some(1), Some(0));
    for text in [
        "of:=[$Data.A1]+\"open",
        "gnumeric:=Data!A1",
        "of:=[$Data.A1",
    ] {
        let error = refused(with_formula(text), rename);
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{text}");
        assert_eq!(place(&error), at, "{text}");
    }
    // They do not cite the Sheet.
    for text in ["of:=[$Dat.A1]+\"open", "gnumeric:=Dat!A1"] {
        let saved = text_of(&save(with_formula(text), rename));
        assert!(saved.contains(&text.replace('"', "&quot;")), "{saved}");
    }
    // [MS-OODF14] 2.1.836: the syntax of xlsx.
    let saved = text_of(&save(with_formula("msoxl:=Data!A1+1"), rename));
    assert!(
        saved.contains("\"msoxl:='Dati 2027'!A1+1\"")
            || saved.contains("msoxl:=&apos;Dati 2027&apos;!A1+1"),
        "{saved}"
    );

    // 8,191 characters are the most of Excel in an ods.
    let given = format!("{}Data!A1", "1+".repeat((8_191 - 8) / 2));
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
    assert_eq!(place(&error), (Some("Use"), Some(2), Some(3)));

    // Outside the Cells, the Sheet or the part.
    let ranges = "table:print-ranges=\"'Data.A1\"table:name=\"Use\"";
    let broken = changed_part(file(), CONTENT, |xml| {
        xml.replace("table:name=\"Use\"", ranges)
    });
    let error = refused(broken, rename);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("Use"), None, None));
    let name = "<table:named-expressions><table:named-expression table:name=\"n\" \
                table:expression=\"[$Data.A1]&amp;&quot;x\"/></table:named-expressions>";
    let error = refused(with_content(file(), "</office:spreadsheet>", name), rename);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (None, None, None));
    assert_eq!(error.location().part(), Some(CONTENT));
}

pub(crate) fn text_of(file: &[u8]) -> String {
    text(file, CONTENT)
}

/// An ods with the Sheets `Data` and `Use`, and `xml` as the row 0 of `Use`,
/// before `end`, which goes after the tables.
pub(crate) fn with_row(xml: &str, end: &str) -> Vec<u8> {
    let file = ods(&["Data", "Use"], &[]);
    let row = "<table:table-row><table:table-cell>";
    let row = format!(
        "<table:table table:name=\"Use\">{row}{xml}</table:table-cell></table:table-row></table:table>"
    );
    changed_part(file, CONTENT, |text| {
        let from = text.find("<table:table table:name=\"Use\"").unwrap();
        let to = from + text[from..].find("</table:table>").unwrap() + "</table:table>".len();
        format!("{}{row}{end}{}", &text[..from], &text[to..])
    })
}

// Spec §9.6: the links that LibreOffice follows to a Sheet, or into one,
// follow its name, unless a defined name comes first.
#[test]
fn the_links_to_the_sheet_follow() {
    let link = |to: &str| {
        let to = to.replace('\'', "&apos;");
        format!(
            "<text:p><text:a xmlns:xlink=\"http://www.w3.org/1999/xlink\" xlink:href=\"{to}\">\
             Data.A1</text:a></text:p>"
        )
    };
    let links = |file: Vec<u8>, new: &str| {
        let saved = text_of(&renamed(file, "Data", new)).replace("&apos;", "'");
        assert_eq!(saved.matches(">Data.A1</text:a>").count(), 1, "{saved}");
        let (_, rest) = saved.split_once("xlink:href=\"").unwrap();
        rest.split_once('"').unwrap().0.to_owned()
    };
    for (old, new) in [
        ("#Data", "#New one"),
        ("#data.B2", "#'New one'.B2"),
        ("#$'Data'.B2:C3", "#$'New one'.B2:C3"),
        ("#Data!B2", "#'New one'!B2"),
        ("#Da%74a.B2", "#'New one'.B2"),
        ("#Dat.B2", "#Dat.B2"),
        ("#Data 2.B2", "#Data 2.B2"),
        ("other.ods#Data.B2", "other.ods#Data.B2"),
        ("https://example.com/#Data", "https://example.com/#Data"),
    ] {
        assert_eq!(links(with_row(&link(old), ""), "New one"), new, "{old}");
    }
    let name = "<table:named-expressions><table:named-range table:name=\"DATA\" \
                table:cell-range-address=\"$Use.$A$1\"/></table:named-expressions>";
    let file = with_row(&link("#Data"), name);
    assert_eq!(links(file, "New one"), "#Data");
    let file = with_row(&link("#Data.B2"), name);
    assert_eq!(links(file, "New one"), "#'New one'.B2");
}

// The field that shows the name of the Sheet, and one that does not.
#[test]
fn the_field_with_the_name_follows() {
    let xml = "<text:p><text:sheet-name>Data</text:sheet-name> Data \
               <text:title>Data</text:title></text:p>";
    let saved = text_of(&renamed(with_row(xml, ""), "Data", "a & b"));
    let expected = xml.replacen(">Data<", ">a &amp; b<", 1);
    assert!(saved.contains(&expected), "{saved}");
}

pub(crate) const OBJECT: &str = "Object 1/content.xml";

/// An ods with the Sheets `Data` and `Use`, and an object in a Cell of `Use`
/// whose body is `body`.
pub(crate) fn with_object(body: &str) -> Vec<u8> {
    let link = "<text:p><draw:frame \
                xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\">\
                <draw:object xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
                xlink:href=\"./Object 1\"/></draw:frame></text:p>";
    let table = "<table:table table:name=\"Data\"><table:table-row><table:table-cell \
                 table:formula=\"of:=[$Data.A1]\"/></table:table-row></table:table>";
    let object = format!(
        "<office:document-content \
         xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
         xmlns:of=\"urn:oasis:names:tc:opendocument:xmlns:of:1.2\"><office:body>\
         <office:{body}>{table}</office:{body}></office:body></office:document-content>"
    );
    let file = Cursor::new(with_row(link, ""));
    let mut zip = zip::ZipWriter::new_append(file).unwrap();
    zip.start_file(OBJECT, zip::write::SimpleFileOptions::DEFAULT)
        .unwrap();
    zip.write_all(object.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

// Spec §9.6: a Workbook in the Workbook has Sheets of its own.
#[test]
fn an_embedded_workbook_keeps_its_names() {
    let file = with_object("spreadsheet");
    let saved = renamed(file.clone(), "Data", "New");
    assert_eq!(text(&saved, OBJECT), text(&file, OBJECT));
    assert_eq!(names(&saved), ["New", "Use"]);
    let saved = text(&renamed(with_object("chart"), "Data", "New"), OBJECT);
    assert!(saved.contains("of:=[$New.A1]"), "{saved}");
}

// Spec §9.6: the frozen panes and the active Sheet follow the name, and what
// the settings say of a Sheet that is no more does not reach the renamed one.
#[test]
fn the_settings_follow_the_new_name() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    let options = SheetOptions::default();
    writer.start_sheet("A", options.frozen_panes(1, 0)).unwrap();
    let options = options.frozen_panes(0, 2).active(true);
    writer.start_sheet("B", options).unwrap();
    let file = writer.finish().unwrap();
    let view = |file: &[u8]| {
        let mut reader = open(file.to_vec());
        let mut panes = Vec::new();
        for at in 0..2 {
            reader.select_sheet(at).unwrap();
            while reader.next_row().unwrap().is_some() {}
            panes.push(reader.frozen_panes().unwrap());
        }
        (reader.active_sheet().unwrap(), panes)
    };
    let saved = save(file.clone(), |editor| {
        editor.rename_sheet("A", "C")?;
        editor.rename_sheet("B", "A")
    });
    assert_eq!(names(&saved), ["C", "A"]);
    assert_eq!(view(&saved), (1, vec![(1, 0), (0, 2)]));

    let gone = changed_part(file, CONTENT, |xml| {
        xml.replace("table:name=\"B\"", "table:name=\"Was\"")
    });
    let saved = renamed(gone, "Was", "b");
    assert_eq!(view(&saved), (0, vec![(1, 0), (0, 0)]));
}

#[test]
fn an_encrypted_workbook_takes_a_new_name() {
    let options = WriteOptions::default().password("secret");
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, [(0, formula("Data!B1"))], None).unwrap();
    let file = writer.finish().unwrap();
    let options = EditOptions::default().password("secret");
    let mut editor = Editor::open(Cursor::new(file), options).unwrap();
    editor.rename_sheet("Data", "New").unwrap();
    let options = SaveOptions::default().remove_password(true);
    let saved = editor.save(Vec::new(), options).unwrap();
    assert_eq!(names(&saved), ["New"]);
    assert_eq!(formulas(&saved, "New"), ["New!B1 Empty"]);
}

// Spec §10.1: the new names count in the Memory Budget.
#[test]
fn the_new_names_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let mut editor = Editor::open(Cursor::new(ods(&["A"], &[])), options).unwrap();
    let mut names = ["B", "A"].into_iter().cycle().take(20_000);
    let error = names.find_map(|name| editor.rename_sheet(0, name).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}

// Spec §9.6, "Fedeltà": in every ods that Excel and LibreOffice saved, a Sheet
// renamed and then renamed back is cited in the same places.
#[test]
fn every_workbook_takes_its_names_back() {
    let mut compared = 0;
    for path in [fixture(""), fixture("../libreoffice")]
        .iter()
        .flat_map(|dir| files(dir, &["ods"]))
    {
        let file = fs::read(&path).unwrap();
        let shown = path.display();
        // One that is refused or encrypted does not open so.
        let Ok(editor) = Editor::open(Cursor::new(file.clone()), EditOptions::default()) else {
            continue;
        };
        let old = editor.sheets()[0].name().to_owned();
        drop(editor);
        let saved = save(file.clone(), |editor| editor.rename_sheet(0, "Zz 9"));
        assert_eq!(names(&saved)[0], "Zz 9", "{shown}");
        let back = renamed(saved, "Zz 9", &old);
        // The same without a change of name.
        let expected = save(file, |editor| {
            editor.rename_sheet(0, "Zz 9")?;
            editor.rename_sheet(0, &old)
        });
        // Excel and LibreOffice write some apostrophes that are not needed.
        let plain = |file: &[u8]| {
            let mut texts = texts(file);
            for (_, text) in &mut texts {
                *text = text.replace("&apos;", "").replace('\'', "");
            }
            texts
        };
        for (found, expected) in plain(&back).iter().zip(&plain(&expected)) {
            assert_eq!(found.0, expected.0, "{shown}");
            assert!(
                found.1 == expected.1 || same_words(&found.1, &expected.1),
                "{shown} {}",
                found.0,
            );
        }
        compared += 1;
    }
    assert!(compared > 100, "{compared}");
}
