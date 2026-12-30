//! The Sheets that the Editor removes from an ods (spec §9.6; #889 12.8n),
//! over the fixtures that LibreOffice saved before and after the same removal.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Write};

use cellstream::{
    ArrayKind, CellInput, EditOptions, Editor, Error, ErrorKind, Format, SaveOptions, SheetInfo,
    SheetOptions, SheetVisibility, Value, WriteOptions, Writer,
};

use crate::editor::changed_part;
use crate::editor::files::{files, fixture};
use crate::editor_ods_rename::{
    CONTENT, OBJECT, citations, ods, text_of, with_content, with_object, with_row,
};
use crate::editor_rename::{
    Edited, edit, formula, formulas, names, read, refused, save, text, texts,
};
use crate::helpers::{open, place};

const MANIFEST: &str = "META-INF/manifest.xml";
const SETTINGS: &str = "settings.xml";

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

/// The parts and the folders of `file` that its manifest, or a link in the
/// package, names and that are not there.
fn dangling(file: &[u8]) -> Vec<String> {
    let parts = parts(file);
    let mut missing = Vec::new();
    for (name, text) in texts(file) {
        let attribute = match &*name {
            MANIFEST => "manifest:full-path=\"",
            CONTENT => "xlink:href=\"./",
            _ => continue,
        };
        let paths = text.split(attribute).skip(1);
        for path in paths.map(|rest| rest.split('"').next().unwrap()) {
            let path = path.replace("&apos;", "'").replace("&amp;", "&");
            let path = path.trim_end_matches('/');
            let is_in = |part: &String| {
                let rest = part.strip_prefix(path);
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            };
            if !path.is_empty() && !parts.iter().any(is_in) {
                missing.push(format!("{name}: {path}"));
            }
        }
    }
    missing
}

/// `name`, a defined name that cites `to`.
fn range(name: &str, to: &str) -> String {
    format!(
        "<table:named-range table:name=\"{name}\" table:base-cell-address=\"$A.$A$1\" \
         table:cell-range-address=\"{to}\"/>"
    )
}

/// `file` with the defined names `names` of the Workbook.
fn with_names(file: Vec<u8>, names: &str) -> Vec<u8> {
    let names = format!("<table:named-expressions>{names}</table:named-expressions>");
    with_content(file, "</office:spreadsheet>", &names)
}

// Spec §9.6, "Togliere uno Sheet in ods": what is left is what LibreOffice
// leaves, but for what §9.6 says otherwise.
#[test]
fn the_rest_is_as_libreoffice_leaves_it() {
    let saved = save(read("../libreoffice/remove-sheets/before.ods"), |editor| {
        editor.remove_sheet("tre")?;
        editor.remove_sheet("uno")
    });
    let expected = read("../libreoffice/remove-sheets/after.ods");
    assert_eq!(names(&saved), ["due", "quattro", "grafico", "cinque"]);
    assert_eq!(names(&saved), names(&expected));
    let sorted = |file: &[u8]| {
        let mut parts = parts(file);
        parts.sort();
        parts
    };
    assert_eq!(sorted(&saved), sorted(&expected));
    assert_eq!(dangling(&saved), [""; 0]);
    let sheets = ["uno", "due", "tre", "quattro", "grafico", "cinque"];
    let mut cited = 0;
    for (name, expected) in texts(&expected) {
        let of = |text: &str| citations(text, &sheets);
        let (mut found, mut expected) = (of(&text(&saved, &name)), of(&expected));
        if name == CONTENT {
            for piece in &mut expected {
                // LibreOffice loses the relative address of a condition whose
                // base was on the Sheet.
                *piece = piece.replace("[#REF!]", "[.F6]");
            }
            // A name of the Sheet alone goes, instead of citing nothing.
            expected.retain(|piece| !piece.contains("#REF!"));
            let base = "table:base-cell-address=\"$due.$A$1";
            let solo = expected.iter().position(|piece| piece == base).unwrap();
            expected.remove(solo);
            // The style of the table stays, which nothing uses.
            let unused =
                ["tre", "uno"].map(|name| format!("style:master-page-name=\"PageStyle_5f_{name}"));
            found.retain(|piece| !unused.contains(piece));
        }
        if name == SETTINGS {
            // LibreOffice adds the names of the Sheets for the macros, and opens
            // on the one that took the place of `tre`.
            for pieces in [&mut expected, &mut found] {
                pieces.retain(|piece| piece.starts_with("config:name="));
                pieces.dedup();
            }
            assert_eq!(open(saved.clone()).active_sheet().unwrap(), 0);
        }
        assert_eq!(found, expected, "{name}");
        cited += found.len();
    }
    assert!(cited > 30, "{cited}");
    assert!(!text_of(&saved).contains("\"solo\""));
}

// Spec §9.6, "Regole comuni": a removed Sheet is not there from the call on.
#[test]
fn a_sheet_goes_at_once() {
    let mut editor = edit(ods(&["A", "B", "C"], &["1+1"]));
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
        let mut reader = open(saved.clone());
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

// Spec §9.6: without the current one, the first visible worksheet is; the last
// visible Sheet stays (user decision, #889 12.8 E5).
#[test]
fn the_last_visible_sheet_stays() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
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
    let error = editor.set_cell(u32::MAX, 0, CellInput::new(1.0));
    assert_eq!(error.unwrap_err().location().sheet(), Some("A"));
    for missing in [editor.remove_sheet("No"), editor.remove_sheet(2)] {
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
    }
    let error = editor.remove_sheet("A").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(editor.sheets().len(), 2);
    editor.add_sheet("C", SheetOptions::default()).unwrap();
    editor.remove_sheet("A").unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved), ["Hidden", "C"]);
}

// Spec §9.6, "Togliere uno Sheet": never a `#REF!` left behind.
#[test]
fn a_cited_sheet_stays() {
    let sheets = ["A", "B", "Use"];
    for text in ["A!B2", "SUM(A!B2:B4)", "'A'!$A$1+B!A1", "B!A1&A!A1"] {
        let error = kept(ods(&sheets, &["1+1", text]), "A");
        assert_eq!(place(&error), (Some("Use"), Some(1), Some(0)), "{text}");
    }
    // Texts, and what cannot cite it.
    for text in ["INDIRECT(\"A!B2\")", "B!A1", "A1"] {
        let saved = removed(ods(&sheets, &[text]), "A");
        assert_eq!(formulas(&saved, "Use"), [format!("{text} Empty")]);
    }
    // It may cite itself.
    let own = with_content(
        ods(&["A", "Use"], &["A!A1", "Use!A1"]),
        "</office:spreadsheet>",
        "",
    );
    assert_eq!(names(&removed(own, "Use")), ["A"]);
    // The syntax of xlsx, and what cannot be read.
    let with = |text: &str| {
        changed_part(ods(&["A", "Use"], &["A!A1"]), CONTENT, |xml| {
            xml.replace("of:=[$A.A1]", text)
        })
    };
    for text in ["msoxl:=A!A1", "of:=[$A.A1", "gnumeric:=A!A1"] {
        let error = kept(with(text), "A");
        assert_eq!(place(&error), (Some("Use"), Some(0), Some(0)), "{text}");
    }
}

// Spec §9.6: a range of Sheets has those left, as in LibreOffice.
#[test]
fn a_range_of_sheets_gets_shorter() {
    let sheets = ["Use", "One", "Two", "Three", "End"];
    let cited = ["SUM(One:Three!A1)", "SUM(One:Two!A1)", "SUM(One:End!A1)"];
    let file = || ods(&sheets, &cited);
    let saved = removed(file(), "One");
    let expected = [
        "SUM(Two:Three!A1) Empty",
        "SUM(Two!A1) Empty",
        "SUM(Two:End!A1) Empty",
    ];
    let found = formulas(&saved, "End");
    assert_eq!(found[0], expected[0]);
    assert_eq!(found[2], expected[2]);
    let one = "of:=SUM([$Two.A1:$Two.A1])";
    assert!(text_of(&saved).contains(one), "{}", text_of(&saved));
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
    let file = || ods(&["A", "Use"], &["A!A1", "A!A2"]);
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

// ODF 1.4 Part 3 §19.679, §19.681: one element is many Cells, all of them with
// the Formula.
#[test]
fn a_repeated_formula_goes_with_all_its_cells() {
    let file = || {
        let row = "<table:table-row><table:table-cell table:number-columns-repeated=\"2\" \
                   table:formula=\"of:=[$A.B1]\"/></table:table-row>";
        let row = row.replacen("table-row", "table-row table:number-rows-repeated=\"2\"", 1);
        let table = format!("<table:table table:name=\"Use\">{row}</table:table>");
        with_content(ods(&["A"], &[]), "</office:spreadsheet>", &table)
    };
    let change = |cells: &'static [(u32, u16)]| {
        move |editor: &mut Edited| {
            editor.remove_sheet("A")?;
            for &(row, column) in cells {
                editor.set_cell(row, column, CellInput::new(7.0))?;
            }
            Ok(())
        }
    };
    let saved = save(file(), change(&[(0, 0), (0, 1), (1, 0), (1, 1)]));
    assert_eq!(formulas(&saved, "Use"), [""; 0]);
    let error = refused(file(), change(&[(0, 0), (0, 1), (1, 0)]));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().sheet(), Some("Use"));
}

// Spec §9.6 (user decision, #889 12.8g): neither do the new Formulas break.
#[test]
fn a_formula_given_before_keeps_the_sheet() {
    let file = || ods(&["A", "Use"], &["1+1"]);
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

const CALCEXT: &str = "xmlns:calcext=\"urn:org:documentfoundation:names:experimental:calc:xmlns:\
                       calcext:1.0\"";

// Spec §9.6: what is not a Formula of a Cell says its Sheet.
#[test]
fn the_rest_of_a_sheet_can_cite_another() {
    let elements = [
        format!(
            "<calcext:conditional-formats {CALCEXT}><calcext:conditional-format \
             calcext:target-range-address=\"Use.A1:Use.A3\"><calcext:condition \
             calcext:apply-style-name=\"Default\" calcext:value=\"formula-is([$A.A1])\" \
             calcext:base-cell-address=\"Use.A1\"/></calcext:conditional-format>\
             </calcext:conditional-formats>"
        ),
        format!(
            "<calcext:sparkline-groups {CALCEXT}><calcext:sparkline-group>\
             <calcext:sparklines><calcext:sparkline calcext:cell-address=\"Use.A1\" \
             calcext:data-range=\"A.A1:A.A3\"/></calcext:sparklines>\
             </calcext:sparkline-group></calcext:sparkline-groups>"
        ),
        "<table:shapes><form:x xmlns:form=\"urn:oasis:names:tc:opendocument:xmlns:form:1.0\" \
         form:linked-cell=\"A.A1\"/></table:shapes>"
            .to_owned(),
    ];
    for xml in elements {
        let table = format!("<table:table table:name=\"Use\">{xml}</table:table>");
        let file = with_content(ods(&["A"], &[]), "</office:spreadsheet>", &table);
        // Also over a Cell that changes.
        let error = refused(file, |editor| {
            editor.remove_sheet("A")?;
            editor.set_cell(0, 0, CellInput::new(1.0))
        });
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        assert_eq!(place(&error), (Some("Use"), None, None), "{xml}");
    }
    // A link leads nowhere, as in LibreOffice.
    let link = "<text:p><text:a xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
                xlink:href=\"#Data.A1\">x</text:a></text:p>";
    let saved = text_of(&removed(with_row(link, ""), "Data"));
    assert!(saved.contains(link), "{saved}");
}

/// An ods with the Sheets `A` and `Use`, the data validations `rules` and a
/// Cell of `Use` with the one named `v`.
fn with_rules(rules: &str) -> Vec<u8> {
    let rules = format!("<table:content-validations>{rules}</table:content-validations>");
    let table = "<table:table table:name=\"Use\"><table:table-row><table:table-cell \
                 table:content-validation-name=\"v\"/></table:table-row></table:table>";
    let file = with_content(ods(&["A"], &[]), "</office:spreadsheet>", table);
    with_content(file, "<table:table ", &rules)
}

// ODF 1.4 Part 3 §9.4.5: a rule is of the Cells that name it, on any Sheet.
#[test]
fn a_validation_counts_if_a_sheet_left_uses_it() {
    let rule = |name: &str, base: &str, cited: &str| {
        format!(
            "<table:content-validation table:name=\"{name}\" \
             table:condition=\"of:cell-content-is-in-list([${cited}.$A$1:.$A$3])\" \
             table:base-cell-address=\"{base}.B2\"/>"
        )
    };
    let error = kept(with_rules(&rule("v", "Use", "A")), "A");
    assert_eq!(error.location().part(), Some(CONTENT));
    // The place of the addresses goes to the Sheet that takes its place.
    let rules = rule("v", "A", "Use") + &rule("w", "A", "A");
    let saved = text_of(&removed(with_rules(&rules), "A"));
    assert!(saved.contains(&rule("v", "Use", "Use")), "{saved}");
    assert!(!saved.contains("\"w\""), "{saved}");
    // The last one takes the list with it.
    let saved = save(with_rules(&rule("v", "Use", "A")), |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.remove_sheet("A")?;
        editor.remove_sheet("Use")
    });
    assert!(!text_of(&saved).contains("content-validation"));
}

// ODF 1.4 Part 3 §16.3: the condition of a style counts if a Cell left has the
// style.
#[test]
fn a_conditional_style_counts_if_a_sheet_left_uses_it() {
    let map = |to: &str| {
        format!(
            "<style:map style:condition=\"is-true-formula([${to}.$A$1]&gt;0)\" \
             style:apply-style-name=\"Default\" style:base-cell-address=\"A.A1\"/>"
        )
    };
    let file = |used: &str, map: &str| {
        let style = format!(
            "<style:style style:name=\"mapped\" style:family=\"table-cell\">{map}</style:style>"
        );
        let table = format!(
            "<table:table table:name=\"Use\"><table:table-row>\
             <table:table-cell table:style-name=\"{used}\"/></table:table-row></table:table>"
        );
        let file = with_content(ods(&["A"], &[]), "</office:spreadsheet>", &table);
        with_content(file, "</office:automatic-styles>", &style)
    };
    let error = kept(file("mapped", &map("A")), "A");
    assert_eq!(error.location().part(), Some(CONTENT));
    let saved = text_of(&removed(file("other", &map("A")), "A"));
    assert!(saved.contains("\"mapped\""), "{saved}");
    assert!(!saved.contains("style:map"), "{saved}");
    let saved = text_of(&removed(file("mapped", &map("Use")), "A"));
    let expected = map("Use").replace("\"A.A1\"", "\"Use.A1\"");
    assert!(saved.contains(&expected), "{saved}");
}

// Spec §9.6: a defined name goes with the only Sheet that it cites.
#[test]
fn the_defined_names_of_a_sheet_go() {
    let list = range("both", "$A.$A$1:$B.$A$1")
        + &range("gone", "$A.$A$1")
        + &range("one", "$B.$A$2")
        + "<table:named-expression table:name=\"sum\" table:base-cell-address=\"$A.$A$1\" \
           table:expression=\"SUM([$A.$A$1:.$A$3])\"/>";
    let file = |cited: &str| with_names(ods(&["A", "B", "Use"], &["1+1", cited]), &list);
    let saved = removed(file("one+both"), "A");
    let saved = text_of(&saved);
    let left = saved.split("<table:named-").skip(2);
    let left: Vec<_> = left
        .map(|name| citations(name, &["$", "both", "one"]))
        .collect();
    let base = "table:base-cell-address=\"$B.$A$1";
    let both = "table:cell-range-address=\"$B.$A$1:$B.$A$1";
    let one = "table:cell-range-address=\"$B.$A$2";
    let expected = [
        [base, both, "table:name=\"both"],
        [base, one, "table:name=\"one"],
    ];
    assert_eq!(left, expected);
    // Something uses them.
    for cited in ["GONE", "SUM(gone)*2", "sum+1"] {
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
    let mixed = "<table:named-expression table:name=\"mixed\" \
                 table:expression=\"[$A.$A$1]+[$B.$A$1]\"/>";
    let error = kept(with_names(ods(&["A", "B"], &[]), mixed), "A");
    assert_eq!(error.location().part(), Some(CONTENT));
    assert!(error.to_string().contains("mixed"), "{error}");
}

// A name of a Sheet hides the one of the Workbook that goes, and goes with its
// Sheet.
#[test]
fn a_name_of_the_sheet_is_not_the_one_that_goes() {
    let of_sheet = |sheet: &str, list: &str| {
        format!(
            "<table:table table:name=\"{sheet}\"><table:table-row><table:table-cell \
             table:formula=\"of:=n\"/></table:table-row><table:named-expressions>{list}\
             </table:named-expressions></table:table>"
        )
    };
    let tables = of_sheet("Use", &range("n", "$Use.$B$1")) + &of_sheet("Gone", "");
    let file = with_content(ods(&["A"], &[]), "</office:spreadsheet>", &tables);
    let file = with_names(file, &range("n", "$A.$A$1"));
    // `Gone` uses the one of the Workbook.
    let error = kept(file.clone(), "A");
    assert_eq!(place(&error), (Some("Gone"), Some(0), Some(0)));
    let saved = save(file, |editor| {
        editor.remove_sheet("A")?;
        editor.remove_sheet("Gone")
    });
    assert_eq!(formulas(&saved, "Use"), ["n Empty"]);
    assert_eq!(text_of(&saved).matches("table:name=\"n\"").count(), 1);
}

// ODF 1.4 Part 3 §9.4.15, §9.6.3: a range and a pivot table on the Sheet go
// with it, and one elsewhere on its data keeps it.
#[test]
fn the_ranges_and_the_pivot_tables_go_with_the_sheet() {
    let pivot = |target: &str, source: &str| {
        format!(
            "<table:data-pilot-tables><table:data-pilot-table table:name=\"p\" \
             table:target-range-address=\"{target}.A1:{target}.B9\">\
             <table:source-cell-range table:cell-range-address=\"{source}.A1:{source}.B9\"/>\
             </table:data-pilot-table></table:data-pilot-tables>"
        )
    };
    let data = |on: &str| {
        format!(
            "<table:database-ranges><table:database-range table:name=\"d\" \
             table:target-range-address=\"{on}.A1:{on}.B9\"/></table:database-ranges>"
        )
    };
    let file = |xml: &str| with_content(ods(&["A", "B"], &[]), "</office:spreadsheet>", xml);
    let saved = text_of(&removed(file(&(data("A") + &pivot("A", "B"))), "A"));
    for gone in ["data-pilot-table ", "database-range ", "source-cell-range"] {
        assert!(!saved.contains(gone), "{gone}: {saved}");
    }
    let xml = data("B") + &pivot("B", "B");
    assert!(text_of(&removed(file(&xml), "A")).contains(&xml));
    let error = kept(file(&pivot("B", "A")), "A");
    assert_eq!(error.location().part(), Some(CONTENT));
}

/// `file` with the parts `more`.
fn with_parts(file: Vec<u8>, more: &[(&str, &str)]) -> Vec<u8> {
    let mut entries = String::new();
    for (name, _) in more {
        entries += "<manifest:file-entry manifest:media-type=\"\" manifest:full-path=\"";
        entries += name;
        entries += "\"/>";
    }
    let file = changed_part(file, MANIFEST, |text| {
        text.replace(
            "</manifest:manifest>",
            &format!("{entries}</manifest:manifest>"),
        )
    });
    let mut zip = zip::ZipWriter::new_append(Cursor::new(file)).unwrap();
    for (name, text) in more {
        zip.start_file(*name, zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

// Spec §9.6: the parts that only the Sheet leads to go, from the manifest too.
#[test]
fn the_parts_of_the_sheet_go() {
    let frame = |path: &str| {
        format!(
            "<draw:frame xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\">\
             <draw:image xmlns:xlink=\"http://www.w3.org/1999/xlink\" xlink:href=\"{path}\"/>\
             </draw:frame>"
        )
    };
    let table = |name: &str, frames: String| {
        format!(
            "<table:table table:name=\"{name}\"><table:shapes>{frames}</table:shapes></table:table>"
        )
    };
    let tables = table(
        "Gone",
        frame("Pictures/own.svg") + &frame("./Pictures/both.svg"),
    ) + &table("Use", frame("Pictures/both.svg"));
    let file = with_content(ods(&["A"], &[]), "</office:spreadsheet>", &tables);
    let more = [
        ("Pictures/own.svg", "<own/>"),
        ("Pictures/both.svg", "<both/>"),
        ("Pictures/none.svg", "<none/>"),
    ];
    let file = with_parts(file, &more);
    let saved = removed(file.clone(), "Gone");
    let mut left = parts(&file);
    left.retain(|part| part != "Pictures/own.svg");
    left.sort();
    let mut found = parts(&saved);
    found.sort();
    assert_eq!(found, left);
    assert_eq!(dangling(&saved), [""; 0]);
    let manifest = text(&saved, MANIFEST);
    assert!(!manifest.contains("own.svg"), "{manifest}");
    assert!(manifest.contains("both.svg") && manifest.contains("none.svg"));

    // And if it is encrypted again.
    let mut editor = edit(file);
    editor.remove_sheet("Gone").unwrap();
    let options = SaveOptions::default().password("secret");
    let saved = editor.save(Vec::new(), options).unwrap();
    let options = EditOptions::default().password("secret");
    let editor = Editor::open(Cursor::new(saved), options).unwrap();
    let options = SaveOptions::default().remove_password(true);
    let saved = editor.save(Vec::new(), options).unwrap();
    assert!(!parts(&saved).contains(&"Pictures/own.svg".to_owned()));
    assert_eq!(names(&saved), ["A", "Use"]);
}

// Spec §9.6: a chart of another Sheet keeps it, an embedded Workbook does not.
#[test]
fn an_object_keeps_the_sheet_that_it_cites() {
    let error = kept(with_object("chart"), "Data");
    assert_eq!(error.location().part(), Some(OBJECT));
    let file = with_object("spreadsheet");
    let saved = removed(file.clone(), "Data");
    assert_eq!(text(&saved, OBJECT), text(&file, OBJECT));
    // Its own goes with it, whatever it cites.
    let saved = removed(with_object("chart"), "Use");
    assert!(!parts(&saved).contains(&OBJECT.to_owned()));
}

// Spec §9.6: the Workbook opens where it did, or on the first visible Sheet,
// and the views of the others stay.
#[test]
fn the_workbook_opens_on_a_sheet_that_is_there() {
    let file = |active: usize| {
        let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
        let hidden = SheetOptions::default().visibility(SheetVisibility::Hidden);
        let options = [hidden, SheetOptions::default(), SheetOptions::default()];
        for (at, (name, options)) in ["H", "B", "C"].into_iter().zip(options).enumerate() {
            let rows = u32::try_from(at).unwrap() + 1;
            let options = options.frozen_panes(rows, 0).active(at == active);
            writer.start_sheet(name, options).unwrap();
        }
        writer.finish().unwrap()
    };
    let view = |file: &[u8]| {
        let mut reader = open(file.to_vec());
        let mut panes = Vec::new();
        for at in 0..reader.sheets().unwrap().len() {
            reader.select_sheet(at).unwrap();
            while reader.next_row().unwrap().is_some() {}
            panes.push(reader.frozen_panes().unwrap().0);
        }
        (reader.active_sheet().unwrap(), panes)
    };
    assert_eq!(view(&removed(file(2), "C")), (1, vec![1, 2]));
    assert_eq!(view(&removed(file(2), "B")), (1, vec![1, 3]));
    assert_eq!(view(&removed(file(2), "H")), (1, vec![2, 3]));
    // Without `ActiveTable` it opened on the first one, which goes.
    let silent = |file: Vec<u8>| {
        changed_part(file, SETTINGS, |xml| {
            xml.replace("\"ActiveTable\"", "\"Other\"")
        })
    };
    let saved = save(silent(file(2)), |editor| {
        let hidden = SheetOptions::default().visibility(SheetVisibility::Hidden);
        editor.add_sheet("D", hidden).map(drop)
    });
    assert_eq!(view(&saved), (0, vec![1, 2, 3, 0]));
    let hidden = changed_part(silent(file(2)), CONTENT, |xml| {
        // The first Sheet has its place after the hidden one.
        let xml = xml.replace("table:name=\"H\"", "table:name=\"h\"");
        xml.replacen(
            "<table:table table:name=\"h\"",
            "<table:table table:name=\"First\"></table:table><table:table table:name=\"h\"",
            1,
        )
    });
    assert_eq!(names(&hidden), ["First", "h", "B", "C"]);
    assert_eq!(view(&removed(hidden.clone(), "First")).0, 1);
    let with_new = save(hidden, |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.remove_sheet("First")
    });
    assert_eq!(view(&with_new).0, 1);
    let saved = removed(file(2), "C");
    assert!(!text(&saved, SETTINGS).contains("\"C\""));
    // What it said does not reach a new one of the same name.
    let saved = save(file(1), |editor| {
        editor.remove_sheet("C")?;
        editor.add_sheet("C", SheetOptions::default()).map(drop)
    });
    assert_eq!(view(&saved), (1, vec![1, 2, 0]));
    let saved = save(file(2), |editor| {
        editor.remove_sheet("C")?;
        let options = SheetOptions::default().active(true);
        editor.add_sheet("C", options.frozen_panes(7, 0)).map(drop)
    });
    assert_eq!(view(&saved), (2, vec![1, 2, 7]));
    let saved = save(file(2), |editor| {
        let options = SheetOptions::default().active(true);
        editor.add_sheet("New", options)?;
        editor.remove_sheet("New")
    });
    assert_eq!(view(&saved), (2, vec![1, 2, 3]));
}

// Spec §9.6: a Sheet added or renamed in the same edit can go.
#[test]
fn a_new_or_renamed_sheet_can_go() {
    let saved = save(ods(&["A", "Use"], &["1+1"]), |editor| {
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
    let error = refused(ods(&["A", "Use"], &["A!A1"]), |editor| {
        editor.rename_sheet("A", "B")?;
        editor.remove_sheet("B")?;
        editor.rename_sheet("Use", "A")
    });
    assert_eq!(place(&error), (Some("A"), Some(0), Some(0)));
    // Every Sheet of the file.
    let saved = save(ods(&["A", "Use"], &["A!A1"]), |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.set_cell(0, 0, CellInput::new(5.0))?;
        editor.remove_sheet("A")?;
        editor.remove_sheet("Use")
    });
    assert_eq!(names(&saved), ["New"]);
}

// Spec §9.6, "Cached Result".
#[test]
fn the_cached_results_go() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    for name in ["A", "Use"] {
        writer.start_sheet(name, &[]).unwrap();
        writer.add_row(0, [(0, formula("1+1"))], None).unwrap();
    }
    let saved = removed(writer.finish().unwrap(), "A");
    assert_eq!(formulas(&saved, "Use"), ["1+1 Empty"]);
}

// Spec §9.6: a protected structure stays protected.
#[test]
fn a_protected_structure_loses_the_sheet() {
    let file = changed_part(ods(&["A", "B"], &[]), CONTENT, |xml| {
        let lock = "<office:spreadsheet table:structure-protected=\"true\"";
        xml.replacen("<office:spreadsheet", lock, 1)
    });
    let saved = removed(file, "A");
    assert_eq!(names(&saved), ["B"]);
    assert!(text_of(&saved).contains("table:structure-protected=\"true\""));
}

// ODF 1.4 Part 3 §9.9.2: a tracked change cites its Sheet by the place.
#[test]
fn tracked_changes_keep_the_sheets() {
    let file = |changes: &str| {
        let xml = format!(
            "<table:tracked-changes table:track-changes=\"false\">{changes}\
             </table:tracked-changes>"
        );
        with_content(ods(&["A", "B"], &[]), "<table:table ", &xml)
    };
    let change = "<table:insertion table:id=\"ct1\" table:type=\"row\" table:position=\"0\" \
                  table:table=\"1\"/>";
    let error = kept(file(change), "A");
    assert!(error.to_string().contains("tracked changes"), "{error}");
    assert_eq!(names(&removed(file(""), "A")), ["B"]);
    // A new one is not in them.
    let saved = save(file(change), |editor| {
        editor.add_sheet("New", SheetOptions::default())?;
        editor.remove_sheet("New")
    });
    assert_eq!(names(&saved), ["A", "B"]);
}

// Spec §9.6, "Fedeltà": every ods that Excel and LibreOffice saved loses each
// of its Sheets, or says what cites it.
#[test]
fn every_workbook_loses_a_sheet() {
    let (mut saved, mut refused) = (0, 0);
    for path in [fixture(""), fixture("../libreoffice")]
        .iter()
        .flat_map(|dir| files(dir, &["ods"]))
    {
        let file = fs::read(&path).unwrap();
        let shown = path.display();
        let open = || Editor::open(Cursor::new(file.clone()), EditOptions::default());
        // One that is refused or encrypted does not open so.
        let Ok(editor) = open() else {
            continue;
        };
        let sheets: Vec<_> = editor
            .sheets()
            .iter()
            .map(|sheet| sheet.name().to_owned())
            .collect();
        drop(editor);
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
            assert_eq!(dangling(&after), dangling(&file), "{shown} {name}");
            saved += 1;
        }
    }
    assert!(saved > 200 && refused > 5, "{saved} {refused}");
}

// Spec §10.1: the removed Sheets count in the Memory Budget, and give back
// what was given for them.
#[test]
fn the_removed_sheets_count_in_the_memory_budget() {
    let open = || {
        let options = EditOptions::default().memory_budget(1024 * 1024);
        Editor::open(Cursor::new(ods(&["A"], &[])), options).unwrap()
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
