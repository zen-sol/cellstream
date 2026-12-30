//! The Sheets that the Editor adds to an ods (spec §9.6; #889 12.8l).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    CellInput, EditOptions, Editor, ErrorKind, Format, PageOrientation, ReadOptions, Reader,
    Result, SaveOptions, SheetKind, SheetOptions, SheetVisibility, Style, Value, WriteOptions,
    Writer,
};

use crate::editor::files::{files, fixture};
use crate::editor::{changed_part, raw};
use crate::helpers::{open, part, place};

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

/// An ods of cellstream with one Sheet for each of `names`, which opens on
/// the last one with `active`.
fn ods(names: &[&str], active: bool) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    for (at, name) in names.iter().enumerate() {
        let options = SheetOptions::default().active(active && at + 1 == names.len());
        writer.start_sheet(name, options).unwrap();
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

/// The index of the Sheet that `file` opens on.
fn active(file: &[u8]) -> usize {
    open(file.to_vec()).active_sheet().unwrap()
}

// Spec §9.6: the new Sheet goes at the end and is the current one at once.
#[test]
fn a_new_sheet_goes_at_the_end_and_is_the_current_one() {
    for name in ["indent-ods.ods", "column-widths-calibri11.ods"] {
        let file = read(name);
        let before = names(&file);
        let old: Vec<_> = (0..before.len()).map(|at| cells(&file, at)).collect();
        let mut editor = edit(file);
        let at = editor.add_sheet("New", SheetOptions::default()).unwrap();
        assert_eq!(at, before.len());
        let info = &editor.sheets()[at];
        assert_eq!((info.name(), info.kind()), ("New", SheetKind::Worksheet));
        editor.set_cell(1, 1, CellInput::new("text")).unwrap();
        editor.append_row([(0, CellInput::new(1.5))]).unwrap();
        let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();

        let mut expected = before;
        expected.push("New".into());
        assert_eq!(names(&saved), expected, "{name}");
        let new = [
            (1, 1, "String(\"text\")".to_owned()),
            (2, 0, "Number(1.5)".to_owned()),
        ];
        assert_eq!(cells(&saved, at), new, "{name}");
        for (at, old) in old.iter().enumerate() {
            assert_eq!(&cells(&saved, at), old, "{name}");
        }
    }
}

/// What the Reader says of the Sheet `sheet` of `file`, besides its Cells.
fn view(file: &[u8], sheet: usize) -> impl PartialEq + std::fmt::Debug + use<> {
    let mut reader = open(file.to_vec());
    let visibility = reader.sheets().unwrap()[sheet].visibility();
    reader.select_sheet(sheet).unwrap();
    let widths = reader.column_widths().unwrap();
    let columns: Vec<_> = (0..20).map(|column| widths.get(column)).collect();
    let default = widths.default_width();
    while reader.next_row().unwrap().is_some() {}
    let frozen = reader.frozen_panes().unwrap();
    let orientation = reader.page_orientation().unwrap();
    (visibility, columns, default, frozen, orientation)
}

// Spec §9.6: the options are those of the Writer, and give the same Sheet,
// also in a file without `settings.xml` and with one.
#[test]
fn the_options_are_those_of_the_writer() {
    let widths = [(0, 20.0), (1, 0.0), (3, 8.43), (4, 12.0)];
    let plain = SheetOptions::default();
    for options in [
        plain,
        plain.column_widths(&widths),
        plain.column_widths(&widths).default_column_width(12.0),
        plain.default_column_width(0.0),
        // The standard width beside another default one.
        plain
            .column_widths(&[(2, 0.5), (6, 255.0), (17, 8.43), (16_383, 176.5)])
            .default_column_width(1.0),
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
        let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
        writer.start_sheet("Old", &[]).unwrap();
        writer.start_sheet("New", options).unwrap();
        let written = writer.finish().unwrap();
        // The second one has `settings.xml`, the third not even `styles.xml`.
        let frozen = save(ods(&["Old"], false), |editor| {
            editor.add_sheet("Gone", SheetOptions::default().frozen_panes(1, 0))?;
            Ok(())
        });
        let with_settings = added_to(frozen, options);
        assert_eq!(view(&with_settings, 2), view(&written, 1), "{options:?}");
        for file in [ods(&["Old"], false), without_styles(ods(&["Old"], false))] {
            let added = with_new(file, options);
            assert_eq!(view(&added, 1), view(&written, 1), "{options:?}");
            assert_eq!(active(&added), 0);
        }
    }
}

fn added_to(file: Vec<u8>, options: SheetOptions<'_>) -> Vec<u8> {
    with_new(file, options)
}

fn without_styles(file: Vec<u8>) -> Vec<u8> {
    let mut from = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut to = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for at in 0..from.len() {
        let entry = from.by_index_raw(at).unwrap();
        if entry.name().unwrap() != "styles.xml" {
            to.raw_copy_file(entry).unwrap();
        }
    }
    to.finish().unwrap().into_inner()
}

// The master page of a new orientation takes a name that the file does not
// have, so those of the file stay.
#[test]
fn the_sheets_of_the_file_keep_their_page_orientation() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    let portrait = SheetOptions::default().page_orientation(PageOrientation::Portrait);
    writer.start_sheet("Old", portrait).unwrap();
    let file = writer.finish().unwrap();
    let landscape = SheetOptions::default().page_orientation(PageOrientation::Landscape);
    let once = with_new(file, landscape);
    let twice = save(once, |editor| editor.add_sheet("Third", portrait).map(drop));
    let orientations: Vec<_> = (0..3)
        .map(|at| {
            let mut reader = open(twice.clone());
            reader.select_sheet(at).unwrap();
            while reader.next_row().unwrap().is_some() {}
            reader.page_orientation().unwrap()
        })
        .collect();
    let (p, l) = (PageOrientation::Portrait, PageOrientation::Landscape);
    assert_eq!(orientations, [Some(p), Some(l), Some(p)]);
}

#[test]
fn a_new_sheet_takes_every_other_change() {
    let file = save(ods(&["Old"], false), |editor| {
        editor.add_sheet("A", SheetOptions::default())?;
        editor.add_sheet("B", SheetOptions::default())?;
        editor.select_sheet("A")?;
        let mut bold = Style::default();
        bold.font.bold = Some(true);
        editor.set_cell(0, 0, CellInput::new("a"))?;
        editor.set_style("A1".parse()?, &bold)?;
        editor.set_column_widths(&[(0, Some(30.0))])?;
        editor.merge_cells("B2:C3".parse()?)?;
        editor.select_sheet("B")?;
        editor.append_row([(0, CellInput::new(2.0))])
    });
    assert_eq!(names(&file), ["Old", "A", "B"]);
    assert_eq!(cells(&file, 1), [(0, 0, "String(\"a\")".to_owned())]);
    assert_eq!(cells(&file, 2), [(0, 0, "Number(2.0)".to_owned())]);
    let mut reader = open(file);
    reader.select_sheet(1).unwrap();
    let widths = reader.column_widths().unwrap();
    assert_eq!(widths.get(0), Some(30.0));
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(reader.merged_ranges().unwrap(), ["B2:C3".parse().unwrap()]);
}

#[test]
fn a_formula_can_cite_the_new_sheet_and_the_cached_results_go() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("Old", &[]).unwrap();
    let cell = CellInput::new(3.0).with_formula("=1+2");
    writer.add_row(0, [(0, cell)], None).unwrap();
    let file = writer.finish().unwrap();
    let saved = save(file.clone(), |editor| {
        editor.add_sheet("New sheet", SheetOptions::default())?;
        editor.select_sheet("Old")?;
        let formula = CellInput::new(Value::Empty).with_formula("='New sheet'!A1");
        editor.set_cell(1, 0, formula)
    });
    assert_eq!(
        cells(&saved, 0),
        [
            (0, 0, "=1+2 Empty".to_owned()),
            (1, 0, "='New sheet'!A1 Empty".to_owned()),
        ]
    );
    // Adding alone takes them away too (E6).
    let saved = with_new(file, SheetOptions::default());
    assert_eq!(cells(&saved, 0), [(0, 0, "=1+2 Empty".to_owned())]);
}

#[test]
fn the_workbook_opens_on_the_new_sheet_only_if_active() {
    let on = SheetOptions::default().active(true);
    for (file, was) in [(ods(&["A", "B"], false), 0), (ods(&["A", "B"], true), 1)] {
        assert_eq!(
            active(&with_new(file.clone(), SheetOptions::default())),
            was
        );
        assert_eq!(active(&with_new(file, on)), 2);
    }
    // The settings keep the rest of what they say.
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer
        .start_sheet("A", SheetOptions::default().frozen_panes(1, 0))
        .unwrap();
    let saved = with_new(writer.finish().unwrap(), on.frozen_panes(0, 2));
    assert_eq!(active(&saved), 1);
    let panes = |at: usize| {
        let mut reader = open(saved.clone());
        reader.select_sheet(at).unwrap();
        while reader.next_row().unwrap().is_some() {}
        reader.frozen_panes().unwrap()
    };
    assert_eq!([panes(0), panes(1)], [(1, 0), (0, 2)]);
    // A second active one, or a hidden one, is refused.
    let mut editor = edit(ods(&["A"], false));
    editor.add_sheet("B", on).unwrap();
    for options in [on, on.visibility(SheetVisibility::Hidden)] {
        let error = editor.add_sheet("C", options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
    assert_eq!(editor.sheets().len(), 2);
}

// What `settings.xml` still says of a Sheet with the new name is not of the
// new one.
#[test]
fn a_leftover_of_the_settings_does_not_reach_the_new_sheet() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("A", &[]).unwrap();
    let options = SheetOptions::default().frozen_panes(1, 1).active(true);
    writer.start_sheet("B", options).unwrap();
    let file = changed_part(writer.finish().unwrap(), "content.xml", |xml| {
        xml.replace("table:name=\"B\"", "table:name=\"Was\"")
    });
    let saved = save(file, |editor| {
        editor.add_sheet("b", SheetOptions::default()).map(drop)
    });
    assert_eq!(active(&saved), 0);
    let mut reader = open(saved);
    reader.select_sheet("b").unwrap();
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(reader.frozen_panes().unwrap(), (0, 0));
}

// ODF 1.4 Part 3 §9.1: the tables come before the names and the ranges.
#[test]
fn the_table_goes_before_what_follows_the_tables() {
    let file = changed_part(ods(&["A"], false), "content.xml", |xml| {
        xml.replace(
            "</office:spreadsheet>",
            "<table:named-expressions/></office:spreadsheet>",
        )
    });
    let saved = with_new(file, SheetOptions::default());
    let content = part(&saved, "content.xml");
    let at = |text: &str| content.find(text).unwrap();
    assert!(at("table:name=\"New\"") < at("<table:named-expressions"));
    assert_eq!(names(&saved), ["A", "New"]);
}

#[test]
fn a_refused_sheet_is_not_added() {
    let mut editor = edit(ods(&["Old"], false));
    for name in ["", "OLD", "a\u{1}"] {
        let error = editor.add_sheet(name, SheetOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{name:?}");
    }
    let widths = [(16_384, 1.0)];
    let error = editor
        .add_sheet("New", SheetOptions::default().column_widths(&widths))
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved), ["Old"]);
}

#[test]
fn an_error_of_save_names_the_new_sheet() {
    let mut editor = edit(ods(&["Old"], false));
    editor.add_sheet("New", SheetOptions::default()).unwrap();
    editor.set_cell(0, 1, CellInput::new("hidden")).unwrap();
    editor.merge_cells("A1:B1".parse().unwrap()).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("New"), Some(0), Some(1)));
}

#[test]
fn the_rest_of_the_package_stays() {
    let file = read("indent-ods.ods");
    let options = SheetOptions::default().frozen_panes(1, 0);
    let saved = with_new(file.clone(), options);
    assert_eq!(raw(&saved)[0], raw(&file)[0]);
    // The new part is in the manifest.
    let manifest = part(&saved, "META-INF/manifest.xml");
    assert!(manifest.contains("settings.xml"), "{manifest}");
}

// The settings, the styles and the tables that Excel and LibreOffice write.
#[test]
fn every_ods_fixture_takes_an_active_sheet_with_every_option() {
    let options = SheetOptions::default()
        .active(true)
        .frozen_panes(2, 1)
        .column_widths(&[(1, 20.0)])
        .page_orientation(PageOrientation::Landscape);
    let mut saved = 0;
    for path in [fixture(""), fixture("../libreoffice")]
        .iter()
        .flat_map(|dir| files(dir, &["ods"]))
    {
        let file = fs::read(&path).unwrap();
        // One that is refused or encrypted does not open so.
        let Ok(mut editor) = Editor::open(Cursor::new(file), EditOptions::default()) else {
            continue;
        };
        let at = editor.add_sheet("Added by cellstream", options).unwrap();
        editor.set_cell(0, 0, CellInput::new("a")).unwrap();
        let out = editor.save(Vec::new(), SaveOptions::default()).unwrap();
        let mut reader = open(out);
        assert_eq!(reader.active_sheet().unwrap(), at, "{path:?}");
        reader.select_sheet(at).unwrap();
        while reader.next_row().unwrap().is_some() {}
        assert_eq!(reader.frozen_panes().unwrap(), (2, 1), "{path:?}");
        let orientation = reader.page_orientation().unwrap();
        assert_eq!(orientation, Some(PageOrientation::Landscape), "{path:?}");
        assert!(reader.column_widths().unwrap().get(1).is_some(), "{path:?}");
        saved += 1;
    }
    assert!(saved > 20, "{saved}");
}

#[test]
fn an_encrypted_workbook_takes_a_sheet() {
    let options = WriteOptions::default().password("secret");
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    writer.start_sheet("Old", &[]).unwrap();
    let file = writer.finish().unwrap();
    let options = EditOptions::default().password("secret");
    let mut editor = Editor::open(Cursor::new(file), options).unwrap();
    let sheet = SheetOptions::default()
        .frozen_panes(1, 0)
        .page_orientation(PageOrientation::Landscape);
    editor.add_sheet("New", sheet).unwrap();
    editor.set_cell(0, 0, CellInput::new("a")).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    let options = ReadOptions::default().password("secret");
    let mut reader = Reader::open(Cursor::new(saved), options).unwrap();
    reader.select_sheet("New").unwrap();
    let row = reader.next_row().unwrap().unwrap().to_row();
    assert_eq!(row.get(0).unwrap().value(), Value::String("a"));
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(reader.frozen_panes().unwrap(), (1, 0));
    assert_eq!(
        reader.page_orientation().unwrap(),
        Some(PageOrientation::Landscape)
    );
}
