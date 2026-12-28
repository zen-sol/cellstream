//! The Styles that the Editor gives to the Cells of an xlsx (spec §6, §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::io::Cursor;

use cellstream::{
    Border, BorderStyle, CellInput, Color, Date, Diagonal, DiagonalDirection, EditOptions, Editor,
    ErrorKind, Font, Format, HAlign, RichText, SaveOptions, Script, SheetInfo, SheetKind, Style,
    TextRun, Underline, VAlign, Value, WriteOptions, Writer,
};

use crate::editor::files::{files, fixture};
use crate::editor::{raw, same, with_part};
use crate::helpers::{open, part, place, text_range};

const SHEET: &str = "xl/worksheets/sheet1.xml";
const STYLES: &str = "xl/styles.xml";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

fn edit(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// `file` after `change`.
fn edited(file: Vec<u8>, change: impl FnOnce(&mut Editor<Cursor<Vec<u8>>>)) -> Vec<u8> {
    let mut editor = edit(file);
    change(&mut editor);
    save(editor)
}

/// A Style with what `set` says.
fn style(set: impl FnOnce(&mut Style)) -> Style {
    let mut style = Style::default();
    set(&mut style);
    style
}

fn bold() -> Style {
    style(|s| s.font.bold = Some(true))
}

/// The Cells of the first Sheet as "A1", with their Styles.
fn styles(file: &[u8]) -> Vec<(String, Style)> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(0).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let row = row.to_row();
        for (column, cell) in row.cells() {
            let letter = char::from(b'A' + u8::try_from(column).unwrap());
            cells.push((format!("{letter}{}", row.index() + 1), cell.style()));
        }
    }
    let styled = |(at, id)| (at, reader.style(id).cloned().unwrap_or_default());
    cells.into_iter().map(styled).collect()
}

/// The Style of the Cell `at`, which has to be there; the Reader does not give
/// an empty one with the default Style.
fn style_of(file: &[u8], at: &str) -> Style {
    assert!(places(file).contains(&at.to_owned()), "{at}");
    let found = styles(file).into_iter().find(|(cell, _)| cell == at);
    found.map_or_else(Style::default, |found| found.1)
}

/// The Cells that the part of the first Sheet has, as "A1".
fn places(file: &[u8]) -> Vec<String> {
    let sheet = part(file, SHEET);
    let cells = sheet.split("c r=\"").skip(1);
    cells
        .map(|cell| cell[..cell.find('"').unwrap()].to_owned())
        .collect()
}

/// The default xlsx with `data` in its Sheet and `body` in its Styles, both
/// with a prefix of their own.
fn crafted(data: &str, body: &str) -> Vec<u8> {
    let sheet =
        format!("<x:worksheet xmlns:x=\"{MAIN}\"><x:sheetData>{data}</x:sheetData></x:worksheet>");
    let file = with_part(SHEET, |_| sheet.clone());
    replaced(
        &file,
        STYLES,
        &format!("<x:styleSheet xmlns:x=\"{MAIN}\" xmlns:y=\"urn:y\">{body}</x:styleSheet>"),
    )
}

/// `file` with `text` as the part `name`, or without it if `text` is empty.
fn replaced(file: &[u8], name: &str, text: &str) -> Vec<u8> {
    use std::io::{Read, Write};
    let mut source = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..source.len() {
        let mut entry = source.by_index(i).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        let mut data = String::new();
        entry.read_to_string(&mut data).unwrap();
        if entry_name == name {
            text.clone_into(&mut data);
            if data.is_empty() {
                continue;
            }
        }
        target
            .start_file(entry_name, zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        target.write_all(data.as_bytes()).unwrap();
    }
    target.finish().unwrap().into_inner()
}

/// A stylesheet with a Cell format 1 that holds much that cellstream does
/// not read.
const RICH_BODY: &str = "<x:numFmts count=\"1\"><x:numFmt numFmtId=\"164\" formatCode=\"0.0\"/></x:numFmts>\
     <x:fonts count=\"2\"><x:font><x:sz val=\"11\"/><x:name val=\"Calibri\"/></x:font>\
     <x:font><x:i/><x:shadow/><x:sz val=\"9\"/><x:color theme=\"1\"/><x:name val=\"Aptos\"/>\
     <x:family val=\"2\"/><x:scheme val=\"minor\"/></x:font></x:fonts>\
     <x:fills count=\"3\"><x:fill><x:patternFill patternType=\"none\"/></x:fill>\
     <x:fill><x:patternFill patternType=\"gray125\"/></x:fill>\
     <x:fill><x:patternFill patternType=\"lightUp\"/></x:fill></x:fills>\
     <x:borders count=\"2\"><x:border><x:left/></x:border>\
     <x:border outline=\"0\"><x:left style=\"thin\"><x:color theme=\"4\"/></x:left><x:top/></x:border></x:borders>\
     <x:cellXfs count=\"2\"><x:xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/>\
     <x:xf numFmtId=\"164\" fontId=\"1\" fillId=\"2\" borderId=\"1\" quotePrefix=\"1\" y:odd=\"a&amp;b\">\
     <x:alignment readingOrder=\"2\" vertical=\"top\"/><x:extLst><x:ext uri=\"u\">t</x:ext></x:extLst></x:xf></x:cellXfs>\
     <x:dxfs count=\"1\"><x:dxf><x:numFmt numFmtId=\"165\" formatCode=\"0\"/></x:dxf></x:dxfs>";

// Spec §9.6: only the properties given change; the rest of the entries of the
// Cell stays, also what cellstream does not read, and so do the entries that
// the file had.
#[test]
fn a_style_changes_only_what_it_says() {
    let cells = "<x:row r=\"1\"><x:c r=\"A1\" s=\"1\"><x:f>1+1</x:f><x:v>2</x:v></x:c>\
                 <x:c r=\"B1\" s=\"1\"/></x:row>";
    let given = style(|s| {
        s.font.bold = Some(true);
        s.borders.bottom = Some(Border::new(BorderStyle::Double, None));
        s.h_align = Some(HAlign::Center);
        s.locked = Some(false);
        s.number_format = Some("0.000".into());
    });
    let file = edited(crafted(cells, RICH_BODY), |editor| {
        editor.set_style(text_range("A1:B1"), &given).unwrap();
    });
    // The Formula, its result and the empty Cell stay as they are.
    assert!(
        part(&file, SHEET).contains(
            "<x:c r=\"A1\" s=\"2\"><x:f>1+1</x:f><x:v>2</x:v></x:c><x:c r=\"B1\" s=\"2\"/>"
        ),
        "{}",
        part(&file, SHEET)
    );
    let expected = RICH_BODY
        .replace("numFmts count=\"1\"", "numFmts count=\"2\"")
        .replace(
            "</x:numFmts>",
            "<x:numFmt numFmtId=\"166\" formatCode=\"0.000\"/></x:numFmts>",
        )
        .replace("fonts count=\"2\"", "fonts count=\"3\"")
        .replace(
            "</x:fonts>",
            "<x:font><x:b/><x:i/><x:shadow/><x:sz val=\"9\"/><x:color theme=\"1\"/>\
             <x:name val=\"Aptos\"/><x:family val=\"2\"/><x:scheme val=\"minor\"/></x:font></x:fonts>",
        )
        .replace("borders count=\"2\"", "borders count=\"3\"")
        .replace(
            "</x:borders>",
            "<x:border outline=\"0\"><x:left style=\"thin\"><x:color theme=\"4\"/></x:left>\
             <x:top/><x:bottom style=\"double\"/></x:border></x:borders>",
        )
        .replace("cellXfs count=\"2\"", "cellXfs count=\"3\"")
        .replace(
            "</x:cellXfs>",
            "<x:xf numFmtId=\"166\" fontId=\"2\" fillId=\"2\" borderId=\"2\" quotePrefix=\"1\" \
             y:odd=\"a&amp;b\" applyNumberFormat=\"1\" applyFont=\"1\" applyBorder=\"1\" \
             applyAlignment=\"1\" applyProtection=\"1\">\
             <x:alignment readingOrder=\"2\" vertical=\"top\" horizontal=\"center\"/>\
             <x:protection locked=\"0\"/><x:extLst><x:ext uri=\"u\">t</x:ext></x:extLst></x:xf>\
             </x:cellXfs>",
        );
    let found = part(&file, STYLES);
    assert!(found.contains(&expected), "{found}\n\n{expected}");
}

// Spec §9.6 (user decision, D12): a false flag, no underline, the baseline and
// `General` take away what the Cell has; a new font name leaves the theme.
#[test]
fn neutral_values_take_away_what_the_cell_has() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let full = style(|s| {
        s.font.bold = Some(true);
        s.font.italic = Some(true);
        s.font.strikethrough = Some(true);
        s.font.underline = Some(Underline::Double);
        s.font.script = Some(Script::Subscript);
        s.fill = Some(Color::rgb(1, 2, 3));
        s.h_align = Some(HAlign::Right);
        s.v_align = Some(VAlign::Top);
        s.wrap_text = Some(true);
        s.shrink_to_fit = Some(true);
        s.rotation = Some(45);
        s.indent = Some(3);
        s.locked = Some(false);
        s.hidden = Some(true);
        s.number_format = Some("0.0".into());
    });
    let id = writer.add_style(full).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cell = CellInput::new(1.0).with_style(id);
    writer.add_row(0, [(0, cell)], None).unwrap();
    let neutral = style(|s| {
        s.font.bold = Some(false);
        s.font.italic = Some(false);
        s.font.strikethrough = Some(false);
        s.font.underline = Some(Underline::None);
        s.font.script = Some(Script::Baseline);
        s.h_align = Some(HAlign::General);
        s.v_align = Some(VAlign::Bottom);
        s.wrap_text = Some(false);
        s.shrink_to_fit = Some(false);
        s.rotation = Some(0);
        s.indent = Some(0);
        s.locked = Some(true);
        s.hidden = Some(false);
        s.number_format = Some("General".into());
    });
    let file = edited(writer.finish().unwrap(), |editor| {
        editor.set_style(text_range("A1"), &neutral).unwrap();
    });
    let left = style(|s| s.fill = Some(Color::rgb(1, 2, 3)));
    assert_eq!(style_of(&file, "A1"), left);

    let file = std::fs::read(fixture("editing/columns.xlsx")).unwrap();
    let named = style(|s| s.font.name = Some("A & B".into()));
    let file = edited(file, |editor| {
        editor.set_style(text_range("A1"), &named).unwrap();
    });
    let table = part(&file, STYLES);
    assert!(
        table.contains(
            "<font><sz val=\"11\"/><color theme=\"1\"/><name val=\"A &amp; B\"/></font></fonts>"
        ),
        "{table}"
    );
}

// Every property reaches the Cell, on top of a Style that has none, in
// Transitional and in Strict.
#[test]
fn every_property_is_written() {
    let line = |style, blue| Some(Border::new(style, Some(Color::rgb(0, 0, blue))));
    let full = style(|s| {
        s.font.name = Some("Arial".into());
        s.font.size = Some(10.5);
        s.font.bold = Some(true);
        s.font.italic = Some(true);
        s.font.strikethrough = Some(true);
        s.font.underline = Some(Underline::SingleAccounting);
        s.font.script = Some(Script::Superscript);
        s.font.color = Some(Color::rgb(9, 8, 7));
        s.fill = Some(Color::rgb(1, 2, 3));
        s.borders.left = line(BorderStyle::Thin, 1);
        s.borders.right = line(BorderStyle::Hair, 2);
        s.borders.top = line(BorderStyle::Thick, 3);
        s.borders.bottom = line(BorderStyle::SlantDashDot, 4);
        let diagonal = Border::new(BorderStyle::Dashed, None);
        s.borders.diagonal = Some(Diagonal::new(DiagonalDirection::Down, diagonal));
        s.h_align = Some(HAlign::Distributed);
        s.v_align = Some(VAlign::Center);
        s.wrap_text = Some(true);
        s.shrink_to_fit = Some(true);
        s.rotation = Some(-30);
        s.indent = Some(20);
        s.locked = Some(false);
        s.hidden = Some(true);
        s.number_format = Some("0.00%".into());
    });
    for name in ["editing/columns.xlsx", "editing/strict.xlsx"] {
        let file = std::fs::read(fixture(name)).unwrap();
        let file = edited(file, |editor| {
            editor.set_style(text_range("A1"), &full).unwrap();
        });
        assert_eq!(style_of(&file, "A1"), full, "{name}");
    }
    let file = edited(
        std::fs::read(fixture("editing/strict.xlsx")).unwrap(),
        |editor| editor.set_style(text_range("A1"), &full).unwrap(),
    );
    assert!(!part(&file, STYLES).contains("<left"), "Strict has start");
}

// Spec §9.6 (user decision, D11): a range formats also the Cells and rows that
// are not there, from the Style of their row or column; `clear_style` makes
// none, and leads to the default, not to that of the column.
#[test]
fn missing_cells_are_made_with_the_style() {
    let file = std::fs::read(fixture("editing/columns.xlsx")).unwrap();
    let before = styles(&file);
    let saved = edited(file.clone(), |editor| {
        editor.set_style(text_range("A2:C4"), &bold()).unwrap();
        editor.clear_style(text_range("B3:D9")).unwrap();
    });
    assert_eq!(
        places(&saved),
        ["A1", "A2", "B2", "C2", "A3", "B3", "C3", "A4", "B4", "C4"]
    );
    assert_eq!(styles(&saved)[0], before[0]);
    // B2 has the Number Format and the fill of its column, A3 that of its row.
    let b2 = style_of(&saved, "B2");
    assert_eq!(b2.font.bold, Some(true));
    assert_eq!(b2.number_format.as_deref(), Some("0.00"));
    let a3 = style_of(&saved, "A3");
    assert_eq!(
        (a3.font.bold, a3.fill),
        (Some(true), Some(Color::rgb(0, 255, 0)))
    );
    for cleared in ["B3", "C3", "B4"] {
        assert_eq!(style_of(&saved, cleared), Style::default(), "{cleared}");
    }
    let sheet = part(&saved, SHEET);
    assert!(sheet.contains("<dimension ref=\"A1:C4\"/>"), "{sheet}");
    assert!(!sheet.contains("<row r=\"3\" spans"), "{sheet}");

    let saved = edited(file, |editor| {
        editor.clear_style(text_range("A1:Z100")).unwrap();
        // A new Value in a cleared place has the default Style too, whatever
        // comes first.
        editor.set_cell(6, 1, CellInput::new(1.0)).unwrap();
    });
    assert_eq!(places(&saved), ["A1", "B3", "B7"]);
    for at in ["A1", "B3", "B7"] {
        assert_eq!(style_of(&saved, at), Style::default(), "{at}");
    }
    assert!(part(&saved, SHEET).contains("<c r=\"B3\"/>"));
}

// Spec §9.6 (user decision, D12): in the order they are given, a property at a
// time; that against `set_cell` does not count.
#[test]
fn styles_add_up_in_their_order() {
    let red = Color::rgb(255, 0, 0);
    let blue = Color::rgb(0, 0, 255);
    let solid = |color| style(|s| s.fill = Some(color));
    let left = style(|s| s.borders.left = Some(Border::new(BorderStyle::Thin, Some(red))));
    let thick = style(|s| s.borders.left = Some(Border::new(BorderStyle::Thick, None)));
    let file = edited(crafted("", ""), |editor| {
        editor.set_style(text_range("A1:D3"), &solid(red)).unwrap();
        editor.set_style(text_range("B2:C9"), &solid(blue)).unwrap();
        editor.set_style(text_range("C1:C3"), &bold()).unwrap();
        editor.set_style(text_range("A1:A3"), &left).unwrap();
        editor.set_style(text_range("A2"), &thick).unwrap();
        editor.clear_style(text_range("C3:D3")).unwrap();
        editor.set_style(text_range("D3"), &bold()).unwrap();
        editor.set_cell(1, 1, CellInput::new(5.0)).unwrap();
    });
    let look = |at| {
        let style = style_of(&file, at);
        (style.fill, style.font.bold)
    };
    assert_eq!(look("A1"), (Some(red), None));
    assert_eq!(look("B1"), (Some(red), None));
    assert_eq!(look("B2"), (Some(blue), None));
    assert_eq!(look("C1"), (Some(red), Some(true)));
    assert_eq!(look("C2"), (Some(blue), Some(true)));
    assert_eq!(look("C3"), (None, None));
    assert_eq!(look("D3"), (None, Some(true)));
    assert_eq!(look("C9"), (Some(blue), None));
    // A side is replaced whole, style and colour.
    let side = |at| style_of(&file, at).borders.left.unwrap();
    assert_eq!(side("A1"), Border::new(BorderStyle::Thin, Some(red)));
    assert_eq!(side("A2"), Border::new(BorderStyle::Thick, None));
}

// Spec §6: the Style of a `CellInput` is one of `add_style` and changes only
// what it says, as `set_style`; a date keeps the Number Format given (D8).
#[test]
fn a_cell_input_takes_a_style_of_the_editor() {
    let file = std::fs::read(fixture("editing/columns.xlsx")).unwrap();
    let date = Date::new(2026, 12, 28).unwrap();
    let mut editor = edit(file.clone());
    let id = editor.add_style(&bold()).unwrap();
    assert_eq!(editor.add_style(&bold()).unwrap(), id);
    let year = editor
        .add_style(&style(|s| s.number_format = Some("0".into())))
        .unwrap();
    editor
        .set_cell(0, 0, CellInput::new(date).with_style(year))
        .unwrap();
    editor
        .set_cell(1, 1, CellInput::new(date).with_style(id))
        .unwrap();
    editor
        .set_cell(2, 1, CellInput::new(Value::Empty).with_style(id))
        .unwrap();
    let saved = save(editor);
    assert_eq!(style_of(&saved, "A1").number_format.as_deref(), Some("0"));
    let b2 = style_of(&saved, "B2");
    assert_eq!(b2.font.bold, Some(true));
    assert_eq!(b2.number_format.as_deref(), Some("m/d/yyyy"));
    assert_eq!(b2.fill, Some(Color::rgb(255, 0, 0)));
    assert_eq!(style_of(&saved, "B3").font.bold, Some(true));

    let mut other = edit(file.clone());
    for known in [false, true] {
        if known {
            other.add_style(&Style::default()).unwrap();
        }
        let cell = CellInput::new(1.0).with_style(id);
        let error = other.set_cell(0, 0, cell).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
    assert!(same(&save(other), &file));
}

// Spec §9.6: a Workbook without `styles.xml`, or without `cellXfs`, takes
// them, also for a date.
#[test]
fn a_workbook_without_cell_formats_takes_them() {
    let date = Date::new(2026, 12, 28).unwrap();
    for name in ["editing/recalc.xlsx", "editing/strict.xlsx"] {
        let source = std::fs::read(fixture(name)).unwrap();
        let types = part(&source, "[Content_Types].xml");
        let from = types.find("<Override PartName=\"/xl/styles.xml\"").unwrap();
        let to = from + types[from..].find("/>").unwrap() + 2;
        let types = types.replace(&types[from..to], "");
        let rels = "xl/_rels/workbook.xml.rels";
        let links = part(&source, rels);
        let at = links.find("relationships/styles\"").unwrap();
        let from = links[..at].rfind("<Relationship ").unwrap();
        let to = at + links[at..].find("/>").unwrap() + 2;
        let unlinked = links.replace(&links[from..to], "");
        let missing = replaced(&source, STYLES, "");
        let missing = replaced(&missing, "[Content_Types].xml", &types);
        for file in [replaced(&missing, rels, &unlinked), missing] {
            let saved = edited(file, |editor| {
                editor.set_cell(0, 0, CellInput::new(date)).unwrap();
                editor.set_cell(5, 5, CellInput::new("new")).unwrap();
                editor.set_style(text_range("A1"), &bold()).unwrap();
            });
            let a1 = style_of(&saved, "A1");
            assert_eq!(a1.font.bold, Some(true), "{name}");
            assert_eq!(a1.number_format.as_deref(), Some("m/d/yyyy"));
            let types = part(&saved, "[Content_Types].xml");
            assert_eq!(types.matches("styles+xml").count(), 1, "{types}");
            let links = part(&saved, rels);
            assert_eq!(links.matches("relationships/styles\"").count(), 1);
        }
    }
    let empty = crafted("<x:row r=\"1\"><x:c r=\"A1\"/></x:row>", "<x:dxfs/>");
    let saved = edited(empty, |editor| {
        editor.set_cell(0, 0, CellInput::new(date)).unwrap();
    });
    let mut reader = open(saved.clone());
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap().to_row();
    assert_eq!(row.get(0).unwrap().value(), Value::Date(date));
    assert!(part(&saved, STYLES).ends_with("</x:cellXfs><x:dxfs/></x:styleSheet>"));
}

// Spec §9.6: what an entry of the file already says is not added again, so a
// Workbook edited over and over does not grow.
#[test]
fn equal_entries_are_not_added_again() {
    let full = style(|s| {
        s.font.bold = Some(true);
        s.fill = Some(Color::rgb(4, 5, 6));
        s.borders.top = Some(Border::new(BorderStyle::Thin, None));
        s.wrap_text = Some(true);
        s.number_format = Some("0.0000".into());
    });
    let change = |editor: &mut Editor<_>| {
        editor.set_style(text_range("A1:C3"), &full).unwrap();
    };
    let once = edited(
        std::fs::read(fixture("editing/columns.xlsx")).unwrap(),
        change,
    );
    let twice = edited(once.clone(), change);
    assert_eq!(part(&once, STYLES), part(&twice, STYLES));
    assert_eq!(part(&once, SHEET), part(&twice, SHEET));
    // Nothing but the Sheet and the Styles changes.
    let source = std::fs::read(fixture("editing/columns.xlsx")).unwrap();
    let source = raw(&source);
    let changed: Vec<_> = raw(&once)
        .into_iter()
        .filter(|entry| !source.contains(entry))
        .map(|entry| String::from_utf8(entry.0).unwrap())
        .collect();
    assert_eq!(changed, [SHEET, STYLES]);
}

// Of a rotation and a vertical text, one field in the file, the last given
// wins.
#[test]
fn a_rotation_and_a_vertical_text_replace_each_other() {
    let turned = style(|s| s.rotation = Some(45));
    let vertical = style(|s| s.vertical_text = Some(true));
    let file = edited(crafted("", ""), |editor| {
        editor.set_style(text_range("A1"), &turned).unwrap();
        editor.set_style(text_range("A1:B1"), &vertical).unwrap();
        editor.set_style(text_range("B1"), &turned).unwrap();
    });
    let look = |file: &[u8], at| {
        let style = style_of(file, at);
        (style.rotation, style.vertical_text)
    };
    assert_eq!(look(&file, "A1"), (None, Some(true)));
    assert_eq!(look(&file, "B1"), (Some(45), None));
    let file = edited(file, |editor| {
        editor.set_style(text_range("A1"), &turned).unwrap();
        editor.set_style(text_range("B1"), &vertical).unwrap();
    });
    assert_eq!(look(&file, "A1"), (Some(45), None));
    assert_eq!(look(&file, "B1"), (None, Some(true)));
}

// Spec §9.6: the runs of a new Rich Text take what they do not say from the
// Font that the Cell ends with; those of one that is there stay.
#[test]
fn a_new_rich_text_follows_the_style_of_its_cell() {
    let run = |text: &str, italic: Option<bool>| {
        let mut font = Font::default();
        font.italic = italic;
        TextRun::new(text).with_font(font)
    };
    let rich = RichText::new([run("a", None), run("b", Some(true))]);
    let text = |file: &[u8]| part(file, "xl/sharedStrings.xml");
    let file = edited(crafted("", ""), |editor| {
        editor.set_cell(0, 0, CellInput::new(&rich)).unwrap();
        editor.set_style(text_range("A1"), &bold()).unwrap();
    });
    assert_eq!(text(&file).matches("<b/>").count(), 2, "{}", text(&file));
    let small = style(|s| s.font.size = Some(8.0));
    let again = edited(file.clone(), |editor| {
        editor.set_style(text_range("A1"), &small).unwrap();
    });
    assert_eq!(text(&again), text(&file));
}

// Spec §9.6: errors on the Style and the range come at once.
#[test]
fn what_cannot_be_set_is_refused_at_once() {
    let file = std::fs::read(fixture("editing/columns.xlsx")).unwrap();
    let mut editor = edit(file.clone());
    let a1 = text_range("A1");
    for (style, kind) in [
        (style(|s| s.rotation = Some(91)), ErrorKind::InvalidValue),
        (
            style(|s| s.number_format = Some("[".into())),
            ErrorKind::InvalidValue,
        ),
        (
            style(|s| s.font.size = Some(500.0)),
            ErrorKind::LimitExceeded,
        ),
    ] {
        assert_eq!(editor.set_style(a1, &style).unwrap_err().kind(), kind);
        assert_eq!(editor.add_style(&style).unwrap_err().kind(), kind);
    }
    for range in ["A1:A1048577", "A1:XFE1"] {
        let range = text_range(range);
        for error in [
            editor.set_style(range, &bold()).unwrap_err(),
            editor.clear_style(range).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::LimitExceeded);
            assert_eq!(error.location().sheet(), Some("columns"));
        }
    }
    assert!(same(&save(editor), &file));
}

// Spec §9.1, §9.6: 206 Number Formats with those of the file.
#[test]
fn the_number_formats_have_the_limit_of_xlsx() {
    let numbered = |n: usize| style(|s| s.number_format = Some(format!("\"{n}\"0")));
    let fill = |count| {
        let mut editor = edit(crafted("", RICH_BODY));
        for n in 0..count {
            let row = u32::try_from(n).unwrap() + 1;
            let range = text_range(&format!("A{row}"));
            editor.set_style(range, &numbered(n)).unwrap();
        }
        editor.save(Vec::new(), SaveOptions::default())
    };
    assert!(fill(205).is_ok());
    let error = fill(206).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    assert_eq!(place(&error), (Some("Data"), Some(205), Some(0)));
}

// Spec §9.6: a Cell, a row or a column that points past the cell formats
// would take a new one.
#[test]
fn a_cell_past_the_cell_formats_refuses_new_ones() {
    let cells = "<x:row r=\"1\"><x:c r=\"A1\"/><x:c r=\"B1\" s=\"7\"/></x:row>";
    let mut editor = edit(crafted(cells, RICH_BODY));
    editor.set_style(text_range("A1"), &bold()).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    assert_eq!(place(&error), (Some("Data"), Some(0), Some(1)));
    // Without new entries nothing happens to it.
    edited(crafted(cells, RICH_BODY), |editor| {
        editor.clear_style(text_range("A1")).unwrap();
        editor.set_cell(0, 0, CellInput::new(1.0)).unwrap();
    });
    // An entry of `cellXfs` that points past the fonts, the same.
    let body = RICH_BODY.replace("fontId=\"1\"", "fontId=\"2\"");
    let mut editor = edit(crafted("", &body));
    editor.set_style(text_range("A1"), &bold()).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");

    // Also on a Sheet without changes.
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    for name in ["One", "Two"] {
        writer.start_sheet(name, &[]).unwrap();
        writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    }
    let file = writer.finish().unwrap();
    let second = "xl/worksheets/sheet2.xml";
    for broken in [
        "<sheetData><row r=\"1\"><c r=\"A1\" s=\"1\"/></row></sheetData>",
        "<sheetData><row r=\"1\" s=\"1\" customFormat=\"1\"/></sheetData>",
        "<cols><col min=\"1\" max=\"1\" style=\"1\"/></cols><sheetData/>",
    ] {
        let sheet = format!("<worksheet xmlns=\"{MAIN}\">{broken}</worksheet>");
        let mut editor = edit(replaced(&file, second, &sheet));
        editor.set_style(text_range("A1"), &bold()).unwrap();
        let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{broken}");
        assert_eq!(error.location().sheet(), Some("Two"), "{broken}");
    }
}

/// Every Cell of the Sheet `sheet` of `file` as text, with its Style.
fn cells(file: Vec<u8>, sheet: usize) -> BTreeMap<(u32, u16), (String, Style)> {
    let mut reader = open(file);
    reader.select_sheet(sheet).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            let text = format!("{:?} {:?}", cell.value(), cell.formula());
            cells.push(((row.index(), column), text, cell.style()));
        }
    }
    let styled = |(at, text, id)| (at, (text, reader.style(id).cloned().unwrap_or_default()));
    cells.into_iter().map(styled).collect()
}

// Spec §9.6: in the files of Excel and LibreOffice one Cell takes the Style,
// and every other one, with every Value and Formula, stays as it is.
#[test]
fn the_other_cells_of_every_file_stay_as_they_are() {
    let color = Color::rgb(0x12, 0x34, 0x56);
    let filled = style(|s| s.fill = Some(color));
    let mut changed = 0;
    for path in files(&fixture(""), &["xlsx", "xlsm"]) {
        let file = std::fs::read(&path).unwrap();
        // An encrypted one is a Compound File, and a big one takes long.
        if !file.starts_with(b"PK") || file.len() > 200_000 {
            continue;
        }
        let mut editor = edit(file.clone());
        let worksheet = |s: &SheetInfo| s.kind() == SheetKind::Worksheet;
        let Some(sheet) = editor.sheets().iter().position(worksheet) else {
            continue;
        };
        editor.select_sheet(sheet).unwrap();
        editor.set_style(text_range("A1"), &filled).unwrap();
        let mut expected = cells(file, sheet);
        let none = || (String::new(), Style::default());
        expected.entry((0, 0)).or_insert_with(none).1.fill = Some(color);
        let mut found = cells(save(editor), sheet);
        // A Cell that was not there can take the Style of its row or column.
        if expected[&(0, 0)].0.is_empty() {
            let made = found.remove(&(0, 0)).unwrap();
            assert_eq!(made.1.fill, Some(color), "{}", path.display());
            expected.remove(&(0, 0));
        }
        assert_eq!(found, expected, "{}", path.display());
        changed += 1;
    }
    assert!(changed > 50, "{changed}");
}

// Spec §9.6, §10: a range is kept as such, and its Cells are written one after
// the other; the changes are in the Memory Budget.
#[test]
fn a_long_range_takes_no_memory() {
    let options = EditOptions::default().memory_budget(1 << 20);
    let mut editor = Editor::open(Cursor::new(crafted("", RICH_BODY)), options.clone()).unwrap();
    editor.set_style(text_range("A1:A100000"), &bold()).unwrap();
    let file = save(editor);
    let mut reader = open(file);
    reader.select_sheet(0).unwrap();
    let mut rows = 0;
    while reader.next_row().unwrap().is_some() {
        rows += 1;
    }
    assert_eq!(rows, 100_000);

    let mut editor = Editor::open(Cursor::new(crafted("", RICH_BODY)), options).unwrap();
    let error = (0..100_000)
        .find_map(|_| editor.set_style(text_range("A1"), &bold()).err())
        .unwrap();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
}
