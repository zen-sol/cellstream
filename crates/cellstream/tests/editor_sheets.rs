//! The Sheets that the Editor adds to an xlsx (spec §9.6; #889 12.8e), over
//! the fixtures that Excel saved.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    CellInput, EditOptions, Editor, ErrorKind, Format, PageOrientation, Result, SaveOptions,
    SheetInfo, SheetKind, SheetOptions, SheetVisibility, Value, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, raw};
use crate::helpers::{open, part, place, text_range};

type Edited = Editor<Cursor<Vec<u8>>>;

fn read(name: &str) -> Vec<u8> {
    fs::read(fixture(name)).unwrap()
}

fn edit(file: Vec<u8>) -> Edited {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

/// `file` after `change`.
fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Vec<u8> {
    let mut editor = edit(file);
    change(&mut editor).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// `file` with a Sheet `New` of `options`.
fn with_new(file: Vec<u8>, options: SheetOptions<'_>) -> Vec<u8> {
    save(file, |editor| editor.add_sheet("New", options).map(drop))
}

/// An xlsx of cellstream with one Sheet for each of `names`.
fn xlsx(names: &[&str]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    for name in names {
        writer.start_sheet(name, &[]).unwrap();
    }
    writer.finish().unwrap()
}

/// The names of the Sheets of `file`, for the Reader.
fn names(file: &[u8]) -> Vec<String> {
    let mut reader = open(file.to_vec());
    let sheets = reader.sheets().unwrap();
    sheets.iter().map(|sheet| sheet.name().into()).collect()
}

/// The Cells with something of the Sheet `sheet` of `file`.
fn cells(file: &[u8], sheet: usize) -> Vec<(u32, u16, String)> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(sheet).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            let text = match (cell.formula(), cell.value()) {
                (Some(formula), value) => format!("{formula} {value:?}"),
                (None, Value::Empty) => continue,
                (None, value) => format!("{value:?}"),
            };
            cells.push((row.index(), column, text));
        }
    }
    cells
}

// Spec §9.6: the new Sheet goes at the end and is the current one at once.
#[test]
fn a_new_sheet_goes_at_the_end_and_is_the_current_one() {
    let file = read("sheets.xlsx");
    let before = names(&file);
    let mut editor = edit(file);
    let at = editor.add_sheet("New", SheetOptions::default()).unwrap();
    assert_eq!(at, before.len());
    let info: &SheetInfo = &editor.sheets()[at];
    assert_eq!((info.name(), info.kind()), ("New", SheetKind::Worksheet));
    editor.set_cell(1, 1, CellInput::new("text")).unwrap();
    editor.append_row([(0, CellInput::new(1.5))]).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();

    let mut expected = before;
    expected.push("New".into());
    assert_eq!(names(&saved), expected);
    let expected = [
        (1, 1, "String(\"text\")".to_owned()),
        (2, 0, "Number(1.5)".to_owned()),
    ];
    assert_eq!(cells(&saved, at), expected);
}

/// What the Reader says of the Sheet `sheet` of `file`, besides its Cells.
fn view(file: &[u8], sheet: usize) -> impl PartialEq + std::fmt::Debug + use<> {
    let mut reader = open(file.to_vec());
    let visibility = reader.sheets().unwrap()[sheet].visibility();
    reader.select_sheet(sheet).unwrap();
    let widths = reader.column_widths().unwrap();
    let columns: Vec<_> = (0..6).map(|column| widths.get(column)).collect();
    let default = widths.default_width();
    while reader.next_row().unwrap().is_some() {}
    let frozen = reader.frozen_panes().unwrap();
    let orientation = reader.page_orientation().unwrap();
    (visibility, columns, default, frozen, orientation)
}

// Spec §9.6: the options are those of the Writer, and give the same Sheet.
#[test]
fn the_options_are_those_of_the_writer() {
    let widths = [(0, 20.0), (1, 0.0), (3, 8.43), (4, 12.0)];
    let plain = SheetOptions::default();
    for options in [
        plain,
        plain.column_widths(&widths),
        plain.column_widths(&widths).default_column_width(12.0),
        plain.default_column_width(0.0),
        plain.visibility(SheetVisibility::Hidden),
        plain.visibility(SheetVisibility::VeryHidden),
        plain.frozen_panes(1, 2),
        plain.page_orientation(PageOrientation::Landscape),
        plain
            .frozen_panes(3, 0)
            .default_column_width(20.0)
            .column_widths(&widths)
            .page_orientation(PageOrientation::Portrait),
    ] {
        let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
        writer.start_sheet("Old", &[]).unwrap();
        writer.start_sheet("New", options).unwrap();
        let written = writer.finish().unwrap();
        let added = with_new(xlsx(&["Old"]), options);
        assert_eq!(view(&added, 1), view(&written, 1), "{options:?}");
    }
}

// Spec §9.6: what else changes a Sheet of the file changes a new one too.
#[test]
fn a_new_sheet_takes_every_other_change() {
    let mut editor = edit(xlsx(&["Old"]));
    let widths = [(0, 20.0), (1, 30.0)];
    let options = SheetOptions::default().column_widths(&widths);
    editor.add_sheet("New", options).unwrap();
    editor
        .set_column_widths(&[(1, None), (2, Some(5.0))])
        .unwrap();
    editor.merge_cells(text_range("A1:B1")).unwrap();
    let bold = {
        let mut style = cellstream::Style::default();
        style.font.bold = Some(true);
        style
    };
    editor.set_style(text_range("A1:A2"), &bold).unwrap();
    editor.append_row([(0, CellInput::new("first"))]).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();

    let mut reader = open(saved.clone());
    reader.select_sheet(1).unwrap();
    let widths = reader.column_widths().unwrap();
    let widths = [0, 1, 2].map(|column| widths.get(column));
    assert_eq!(widths, [Some(20.0), None, Some(5.0)]);
    let row = reader.next_row().unwrap().unwrap();
    assert_eq!(row.index(), 0);
    let style = row.get(0).unwrap().style();
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(reader.merged_ranges().unwrap(), [text_range("A1:B1")]);
    assert_eq!(reader.style(style).unwrap().font.bold, Some(true));
}

// Spec §9.6, "Regole comuni": `sheets()` has it at once, so a Formula can cite
// it, also from another Sheet, and it can be chosen by name.
#[test]
fn a_formula_can_cite_the_new_sheet() {
    let mut editor = edit(xlsx(&["Old"]));
    let cites = || CellInput::new(Value::Empty).with_formula("=New!A1");
    let error = editor.set_cell(0, 0, cites()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    editor.add_sheet("New", SheetOptions::default()).unwrap();
    editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
    editor.select_sheet("Old").unwrap();
    editor.set_cell(0, 0, cites()).unwrap();
    assert_eq!(editor.select_sheet("new").unwrap(), 1);
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(cells(&saved, 0), [(0, 0, "=New!A1 Empty".to_owned())]);
    assert!(part(&saved, "xl/workbook.xml").contains("fullCalcOnLoad=\"1\""));
}

// Spec §9.6, "Cached Result": adding a Sheet counts as changing a Value.
#[test]
fn a_new_sheet_takes_the_cached_results_away() {
    let file = read("editing/recalc.xlsx");
    let with_result = |file: &[u8]| {
        let cells = cells(file, 0).into_iter();
        let formulas = cells.filter(|cell| cell.2.starts_with('='));
        formulas
            .map(|cell| cell.2.ends_with(" Empty"))
            .collect::<Vec<_>>()
    };
    assert!(with_result(&file).contains(&false));
    let saved = with_new(file, SheetOptions::default());
    assert!(!with_result(&saved).contains(&false));
    assert!(part(&saved, "xl/workbook.xml").contains("fullCalcOnLoad=\"1\""));
    let left = raw(&saved)
        .into_iter()
        .any(|entry| entry.0.ends_with(b"calcChain.xml"));
    assert!(!left);
    // Without a Formula there is nothing to compute.
    let saved = with_new(xlsx(&["Old"]), SheetOptions::default());
    assert!(!part(&saved, "xl/workbook.xml").contains("calcPr"));
}

/// The index of the Sheet that `file` opens on.
fn active(file: &[u8]) -> usize {
    open(file.to_vec()).active_sheet().unwrap()
}

// Spec §9.6: the Workbook opens on the new Sheet only if it is active, else
// where it opened, over every way to say it that Excel was tried with.
#[test]
fn the_workbook_opens_on_the_new_sheet_only_if_active() {
    let dir = fixture("active-sheet");
    for path in crate::editor::files::files(&dir, &["xlsx"]) {
        let file = fs::read(&path).unwrap();
        let count = names(&file).len();
        let kept = with_new(file.clone(), SheetOptions::default());
        assert_eq!(active(&kept), active(&file), "{}", path.display());
        let moved = with_new(file, SheetOptions::default().active(true));
        assert_eq!(active(&moved), count, "{}", path.display());
    }
    // An `activeTab` just past the end does not come to mean the new Sheet.
    let past = changed_part(read("active-sheet/a-1.xlsx"), "xl/workbook.xml", |text| {
        text.replace("activeTab=\"1\"", "activeTab=\"3\"")
    });
    assert_eq!(active(&with_new(past, SheetOptions::default())), 0);
}

// Spec §9.6: Excel opens the Sheets selected in the first window as a group,
// where what the user types goes to all of them.
#[test]
fn no_other_sheet_stays_selected_with_an_active_one() {
    let selected = |file: &[u8]| {
        let parts = crate::helpers::parts(file).into_iter();
        let parts = parts.filter(|(_, text)| text.contains("tabSelected"));
        parts.map(|(name, _)| name).collect::<Vec<_>>()
    };
    let active = SheetOptions::default().active(true);
    // Worksheets with and without Formulas, a chart and a macro sheet.
    let kinds = read("sheet-kinds.xlsm");
    let on = |part: &str| {
        let none = changed_part(kinds.clone(), "xl/worksheets/sheet1.xml", |text| {
            text.replace(" tabSelected=\"1\"", "")
        });
        changed_part(none, part, |text| {
            let new = text.replacen("<sheetView ", "<sheetView tabSelected=\"true\" ", 1);
            assert_ne!(new, text);
            new
        })
    };
    let chart = on("xl/chartsheets/sheet1.xml");
    let sheet = on("xl/macrosheets/sheet1.xml");
    for file in [read("editing/recalc.xlsx"), kinds.clone(), chart, sheet] {
        assert_eq!(selected(&file).len(), 1);
        assert_eq!(selected(&with_new(file.clone(), active)), [""; 0]);
        // Not active, the tabs stay as they are.
        let kept = with_new(file.clone(), SheetOptions::default());
        assert_eq!(selected(&kept), selected(&file));
    }
    // The other windows show what they showed.
    let two = changed_part(xlsx(&["Old"]), "xl/worksheets/sheet1.xml", |text| {
        let views = "<sheetViews><sheetView tabSelected=\"1\" workbookViewId=\"0\"/>\
                     <sheetView tabSelected=\"1\" workbookViewId=\"1\"/></sheetViews>";
        text.replace("<sheetData>", &format!("{views}<sheetData>"))
    });
    let text = part(&with_new(two, active), "xl/worksheets/sheet1.xml");
    let views = "<sheetViews><sheetView workbookViewId=\"0\"/>\
                 <sheetView tabSelected=\"1\" workbookViewId=\"1\"/></sheetViews>";
    assert!(text.contains(views), "{text}");
}

const APP: &str = "docProps/app.xml";

// Spec §9.6: `app.xml` lists the new Sheets after the other worksheets, and
// the rest of it stays, whatever the language of the program.
#[test]
fn app_xml_lists_the_new_sheets() {
    let file = read("sheet-kinds.xlsm");
    let add = |editor: &mut Edited| {
        editor.add_sheet("A & B", SheetOptions::default())?;
        editor.add_sheet("C", SheetOptions::default()).map(drop)
    };
    let expected = part(&file, APP)
        .replacen("<vt:i4>2</vt:i4>", "<vt:i4>4</vt:i4>", 1)
        .replace(
            "size=\"5\" baseType=\"lpstr\"",
            "baseType=\"lpstr\" size=\"7\"",
        )
        .replace(
            "<vt:lpstr>work2</vt:lpstr>",
            "<vt:lpstr>work2</vt:lpstr><vt:lpstr>A &amp; B</vt:lpstr><vt:lpstr>C</vt:lpstr>",
        );
    assert_eq!(part(&save(file.clone(), add), APP), expected);
    // With a Document Property of the same part.
    let company = |editor: &mut Edited| {
        let mut properties = cellstream::DocumentProperties::default();
        properties.company = Some("Zen".into());
        editor.set_properties(properties)?;
        add(editor)
    };
    let text = part(&save(file, company), APP);
    assert!(text.contains("<vt:lpstr>C</vt:lpstr>"), "{text}");
    assert!(text.contains(">Zen</Company>"), "{text}");
}

// Spec §9.6: a list that does not say which titles are the worksheets stays.
#[test]
fn an_app_xml_without_a_list_of_the_worksheets_stays() {
    type Change = fn(&str) -> String;
    let titles = |text: &str| {
        let from = text.find("<HeadingPairs>").unwrap();
        let to = text.find("</TitlesOfParts>").unwrap() + "</TitlesOfParts>".len();
        (from, to)
    };
    let changes: [Change; 4] = [
        |text| text.replace(">work2<", ">gone<"),
        |text| text.replace("size=\"5\"", "size=\"6\""),
        |text| text.replacen("<vt:i4>2</vt:i4>", "<vt:i4>x</vt:i4>", 1),
        |text| text.replacen("<vt:i4>2</vt:i4>", "<vt:i4>9</vt:i4>", 1),
    ];
    for change in changes {
        let file = changed_part(read("sheet-kinds.xlsm"), APP, change);
        let saved = with_new(file.clone(), SheetOptions::default());
        assert_eq!(part(&saved, APP), part(&file, APP));
    }
    let none = changed_part(read("sheet-kinds.xlsm"), APP, |text| {
        let (from, to) = titles(text);
        format!("{}{}", &text[..from], &text[to..])
    });
    let saved = with_new(none.clone(), SheetOptions::default());
    assert_eq!(part(&saved, APP), part(&none, APP));
    // One that is not XML is not written over.
    let broken = changed_part(read("sheet-kinds.xlsm"), APP, |text| {
        text.replace("</Company>", "")
    });
    let mut editor = edit(broken);
    editor.add_sheet("New", SheetOptions::default()).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt);
}

// Spec §9.6: the errors are those of the Writer, at once, and nothing is
// added.
#[test]
fn a_refused_sheet_is_not_added() {
    let plain = SheetOptions::default();
    let mut editor = edit(xlsx(&["Old"]));
    let long = "x".repeat(32);
    let cases = [
        ("", plain, ErrorKind::InvalidValue),
        ("a/b", plain, ErrorKind::InvalidValue),
        ("'a", plain, ErrorKind::InvalidValue),
        ("a\u{1}", plain, ErrorKind::InvalidValue),
        ("OLD", plain, ErrorKind::InvalidValue),
        (long.as_str(), plain, ErrorKind::LimitExceeded),
        (
            "New",
            plain.column_widths(&[(0, 256.0)]),
            ErrorKind::InvalidValue,
        ),
        (
            "New",
            plain.column_widths(&[(16_384, 1.0)]),
            ErrorKind::LimitExceeded,
        ),
        (
            "New",
            plain.column_widths(&[(0, 1.0), (0, 2.0)]),
            ErrorKind::Usage,
        ),
        (
            "New",
            plain.default_column_width(-1.0),
            ErrorKind::InvalidValue,
        ),
        (
            "New",
            plain.frozen_panes(1_048_576, 0),
            ErrorKind::LimitExceeded,
        ),
        (
            "New",
            plain.active(true).visibility(SheetVisibility::Hidden),
            ErrorKind::Usage,
        ),
    ];
    for (name, options, kind) in cases {
        let error = editor.add_sheet(name, options).unwrap_err();
        assert_eq!(error.kind(), kind, "{name:?} {options:?}");
        assert_eq!(editor.sheets().len(), 1);
    }
    // The current Sheet is still the first, and nothing changes.
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(raw(&saved), raw(&xlsx(&["Old"])));

    let mut editor = edit(xlsx(&["Old"]));
    editor.add_sheet("One", plain.active(true)).unwrap();
    let error = editor.add_sheet("Two", plain.active(true)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let error = editor.add_sheet("one", plain).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(editor.sheets().len(), 2);
}

// Spec §9.6, "Errori": what `save` refuses says the new Sheet.
#[test]
fn an_error_of_save_names_the_new_sheet() {
    let mut editor = edit(xlsx(&["Old"]));
    editor.add_sheet("New", SheetOptions::default()).unwrap();
    editor.set_cell(1, 1, CellInput::new(1.0)).unwrap();
    editor.merge_cells(text_range("A1:B2")).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("New"), Some(1), Some(1)));
}

// Spec §9.6: the names, the ids and the parts of the new Sheets are free ones.
#[test]
fn the_new_sheets_take_what_is_free() {
    const WORKBOOK: &str = "xl/workbook.xml";
    let file = changed_part(xlsx(&["One", "Two"]), WORKBOOK, |text| {
        // The prefix `r` means something else, and the last id is taken.
        text.replace("xmlns:r=", "xmlns:q=")
            .replace("r:id=", "q:id=")
            .replace("<workbook ", "<workbook xmlns:r=\"urn:other\" ")
            .replace("sheetId=\"2\"", "sheetId=\"65534\"")
    });
    let rels = "xl/_rels/workbook.xml.rels";
    let file = changed_part(file, rels, |text| {
        text.replace("rId2\"", "rId9\"").replace("rId3\"", "rId5\"")
    });
    let file = changed_part(file, WORKBOOK, |text| text.replace("rId2\"", "rId9\""));
    // An orphan Relationships part, which the new Sheet would take.
    let mut zip = zip::ZipWriter::new_append(Cursor::new(file)).unwrap();
    let options = zip::write::SimpleFileOptions::DEFAULT;
    zip.start_file("xl/worksheets/_rels/sheet3.xml.rels", options)
        .unwrap();
    let file = zip.finish().unwrap().into_inner();
    let saved = save(file, |editor| {
        editor.add_sheet("Three", SheetOptions::default())?;
        editor.set_cell(0, 0, CellInput::new("a text"))?;
        editor.add_sheet("Four", SheetOptions::default())?;
        editor.set_cell(0, 0, CellInput::new(4.0))
    });
    assert_eq!(names(&saved), ["One", "Two", "Three", "Four"]);
    assert_eq!(cells(&saved, 2), [(0, 0, "String(\"a text\")".to_owned())]);
    assert_eq!(cells(&saved, 3), [(0, 0, "Number(4.0)".to_owned())]);
    let entries: Vec<_> = raw(&saved).into_iter().map(|entry| entry.0).collect();
    assert!(!entries.contains(&b"xl/worksheets/sheet3.xml".to_vec()));
    let ids = |text: &str, attribute: &str| {
        let pieces = text.split(attribute).skip(1);
        let ids: Vec<String> = pieces
            .map(|piece| piece.split('"').next().unwrap().to_owned())
            .collect();
        ids
    };
    assert_eq!(
        ids(&part(&saved, WORKBOOK), "sheetId=\""),
        ["1", "65534", "2", "3"]
    );
    let mut found = ids(&part(&saved, rels), " Id=\"");
    let count = found.len();
    found.sort();
    found.dedup();
    assert_eq!(found.len(), count, "{found:?}");
}

// Spec §9.6: an xlsx Strict stays Strict.
#[test]
fn a_strict_workbook_takes_a_strict_sheet() {
    let options = SheetOptions::default().active(true);
    let saved = with_new(read("editing/strict.xlsx"), options);
    assert_eq!(names(&saved), ["recalc", "New"]);
    for (name, text) in crate::helpers::parts(&saved) {
        let transitional = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        assert!(!text.contains(transitional), "{name}");
        let relationships = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
        assert!(
            !text.contains(&format!("{relationships}worksheet")),
            "{name}"
        );
    }
    assert!(part(&saved, APP).contains("<vt:lpstr>New</vt:lpstr>"));
}

// Spec §9.6, "Fedeltà": in every xlsx that Excel saved, the other Sheets keep
// their Cells and every part that says nothing of the Sheets stays.
#[test]
fn the_rest_of_every_workbook_stays() {
    let mut saved_files = 0;
    for path in crate::editor::files::files(&fixture(""), &["xlsx", "xlsm"]) {
        let file = fs::read(&path).unwrap();
        let options = EditOptions::default();
        let Ok(mut editor) = Editor::open(Cursor::new(file.clone()), options) else {
            continue;
        };
        // One with the password of Excel is not a package.
        if !file.starts_with(b"PK") {
            continue;
        }
        let at = editor.sheets().len();
        editor
            .add_sheet("New one", SheetOptions::default())
            .unwrap();
        editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
        // A few are broken on purpose, and the Reader refuses them too.
        let Ok(saved) = editor.save(Vec::new(), SaveOptions::default()) else {
            continue;
        };
        saved_files += 1;
        let shown = path.display();
        assert_eq!(names(&saved)[..at], names(&file), "{shown}");
        assert_eq!(
            cells(&saved, at),
            [(0, 0, "Number(1.0)".to_owned())],
            "{shown}"
        );
        let after = raw(&saved);
        for entry in raw(&file) {
            let name = String::from_utf8_lossy(&entry.0).into_owned();
            let changes = [
                "sheet",
                "workbook.xml",
                "Content_Types",
                "app.xml",
                "calcChain",
            ];
            if !changes.iter().any(|part| name.contains(part)) {
                assert!(after.contains(&entry), "{shown} {name}");
            }
        }
    }
    assert!(saved_files > 100, "{saved_files}");
}

// Spec §9.6, "Operazioni": the other File Formats do not have it yet.
#[test]
fn ods_and_xls_are_unsupported() {
    for format in [Format::Ods, Format::Xls] {
        let options = WriteOptions::default();
        let mut writer = Writer::create(Vec::new(), format, options).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        let mut editor = edit(writer.finish().unwrap());
        let error = editor
            .add_sheet("New", SheetOptions::default())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
        assert_eq!(editor.sheets().len(), 1);
    }
}

// Spec §10.1: the new Sheets count in the Memory Budget.
#[test]
fn the_new_sheets_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let mut editor = Editor::open(Cursor::new(xlsx(&["Old"])), options).unwrap();
    let error = (0..2_000).find_map(|n| {
        let added = editor.add_sheet(&format!("S{n}"), SheetOptions::default());
        added.err()
    });
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}
