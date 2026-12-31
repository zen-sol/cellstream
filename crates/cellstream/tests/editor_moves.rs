//! The rows and the columns that the Editor inserts and deletes in an xlsx
//! (spec §9.6; #889 12.9b). `insert-cells-excel.xlsx` is what Excel makes of
//! `insert-cells.xlsx` with the same changes, and their log what it refuses at
//! the end of the grid.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    CellInput, Color, Date, EditOptions, Editor, ErrorKind, Format, ReadOptions, Reader, Result,
    SaveOptions, SheetOptions, Style, Value, WriteOptions, Writer,
};

use crate::editor::files::{files, fixture};
use crate::editor::{changed_part, same, with_part};
use crate::editor_rename::{Edited, edit, formula, read, refused, save, text, xlsx};
use crate::helpers::{open, text_range};

const SHEET: &str = "xl/worksheets/sheet1.xml";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// The default xlsx with `body` as the children of its worksheet.
fn sheet(body: &str) -> Vec<u8> {
    with_part(SHEET, |_| {
        format!("<worksheet xmlns=\"{MAIN}\">{body}</worksheet>")
    })
}

/// The default xlsx with `rows`.
fn with_rows(rows: &str) -> Vec<u8> {
    sheet(&format!("<sheetData>{rows}</sheetData>"))
}

/// The children of the worksheet of `file`.
fn body(file: &[u8]) -> String {
    let text = text(file, SHEET);
    let text = text.strip_prefix(&format!("<worksheet xmlns=\"{MAIN}\">"));
    text.unwrap().strip_suffix("</worksheet>").unwrap().into()
}

/// What `change` makes of `rows`.
fn rows(rows: &str, change: impl FnOnce(&mut Edited) -> Result<()>) -> String {
    let body = body(&save(with_rows(rows), change));
    let rows = body.strip_prefix("<sheetData>").unwrap();
    rows.strip_suffix("</sheetData>").unwrap().into()
}

/// The Values of the first Sheet of `file`, such as `A1=Number(1.0)`.
fn values(file: &[u8]) -> Vec<String> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(0).unwrap();
    let mut found = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            if cell.value() != Value::Empty {
                let letter = char::from(b'A' + u8::try_from(column).unwrap());
                found.push(format!("{letter}{}={:?}", row.index() + 1, cell.value()));
            }
        }
    }
    found
}

/// The tags and the texts of `xml` from the dimension to the last row, with
/// their attributes in order but those that Excel recomputes.
fn tags(xml: &str) -> Vec<String> {
    let from = xml.find("<dimension").unwrap();
    let to = xml.find("</sheetData>").unwrap();
    let tags = xml.get(from..to).unwrap().split('<').skip(1).map(|tag| {
        let (tag, text) = tag.split_once('>').unwrap();
        let (name, attributes) = tag.split_once(' ').unwrap_or((tag, ""));
        let mut attributes: Vec<_> = attributes
            .trim_end_matches('/')
            .split_inclusive("\" ")
            .map(str::trim)
            .filter(|a| !a.starts_with("spans") && !a.starts_with("x14ac"))
            .collect();
        attributes.sort_unstable();
        let name = name.trim_end_matches('/');
        format!("{name} {} {text}", attributes.join(" "))
    });
    tags.filter(|tag| !tag.starts_with('/')).collect()
}

fn as_excel(editor: &mut Edited) -> Result<()> {
    for row in [11, 9, 7, 5, 3] {
        editor.insert_rows(row, 1)?;
    }
    editor.insert_rows(2, 2)?;
    editor.insert_rows(0, 1)?;
    editor.select_sheet("columns")?;
    for column in [11, 9, 7, 5, 3] {
        editor.insert_columns(column, 1)?;
    }
    editor.insert_columns(2, 2)?;
    editor.insert_columns(0, 1)?;
    editor.select_sheet("delete")?;
    editor.delete_rows(2, 2)?;
    editor.delete_columns(1, 1)?;
    editor.delete_rows(0, 1)
}

// Spec §9.6 (F1, F2): the same as Excel, but for the borders, that Excel gives
// only between two Cells that have them (style 7 is 4 without), and for two
// Cells that say once more the Style of their whole row or column.
#[test]
fn rows_and_columns_go_where_excel_puts_them() {
    let saved = save(read("insert-cells.xlsx"), as_excel);
    let excel = read("insert-cells-excel.xlsx");
    for (sheet, again) in [
        (1, "c r=\"A7\" s=\"5\" "),
        (2, "c r=\"G1\" s=\"5\" "),
        (3, ""),
    ] {
        let part = format!("xl/worksheets/sheet{sheet}.xml");
        let mut ours = tags(&text(&saved, &part));
        ours.retain(|tag| tag != again);
        let theirs = tags(&text(&excel, &part).replace("s=\"7\"", "s=\"4\""));
        assert_eq!(ours, theirs, "{part}");
    }
}

// Spec §9.6 (F1): what was given before moves, what is given after has the new
// places.
#[test]
fn the_changes_given_before_move() {
    let file = || {
        with_rows(
            "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row><row r=\"3\"><c r=\"A3\"><v>3</v></c><c r=\"C3\"><v>4</v></c></row>",
        )
    };
    let saved = save(file(), |editor| {
        editor.set_cell(2, 0, CellInput::new(30.0))?;
        editor.set_cell(4, 1, CellInput::new(50.0))?;
        editor.insert_rows(1, 2)?;
        editor.set_cell(2, 0, CellInput::new(20.0))?;
        editor.insert_columns(1, 1)
    });
    assert_eq!(
        values(&saved),
        [
            "A1=Number(1.0)",
            "A3=Number(20.0)",
            "A5=Number(30.0)",
            "D5=Number(4.0)",
            "C7=Number(50.0)",
        ]
    );
    let saved = save(file(), |editor| {
        editor.set_cell(1, 0, CellInput::new(20.0))?;
        editor.set_cell(5, 1, CellInput::new(60.0))?;
        editor.delete_rows(1, 1)?;
        editor.delete_columns(0, 1)
    });
    assert_eq!(values(&saved), ["B2=Number(4.0)", "A5=Number(60.0)"]);
}

fn red() -> Style {
    let mut style = Style::default();
    style.fill = Some(Color::rgb(255, 0, 0));
    style
}

/// The Cells of the first Sheet of `file` with a fill.
fn filled(file: &[u8]) -> Vec<String> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(0).unwrap();
    let mut found = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let row = row.to_row();
        for (column, cell) in row.cells() {
            if reader.style(cell.style()).unwrap().fill.is_some() {
                let letter = char::from(b'A' + u8::try_from(column).unwrap());
                found.push(format!("{letter}{}", row.index() + 1));
            }
        }
    }
    found
}

// Spec §9.6 (F1, F2): a Style given before moves, and the new rows and columns
// take it too.
#[test]
fn the_styles_given_before_move_and_spread() {
    let file = || with_rows("<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>");
    let saved = save(file(), |editor| {
        editor.set_style(text_range("B2:B3"), &red())?;
        editor.insert_rows(0, 1)?;
        editor.insert_rows(4, 1)?;
        editor.insert_columns(2, 1)
    });
    assert_eq!(filled(&saved), ["B3", "C3", "B4", "C4", "B5", "C5"]);
    let saved = save(file(), |editor| {
        let red = editor.add_style(&red())?;
        editor.set_cell(1, 1, CellInput::new(1.0).with_style(red))?;
        editor.insert_rows(2, 1)?;
        editor.set_style(text_range("D4:D6"), &self::red())?;
        editor.delete_rows(4, 1)
    });
    assert_eq!(filled(&saved), ["B2", "B3", "D4", "D5"]);
}

// Spec §9.6 (F2): the Number Format that a date takes by itself is part of the
// Style of its Cell, so the new ones after it have it too.
#[test]
fn the_new_ones_after_a_date_have_its_number_format() {
    let date = || CellInput::new(Date::new(2027, 1, 2).unwrap());
    let saved = save(with_rows(""), |editor| {
        editor.set_cell(0, 0, date())?;
        editor.append_row([(0, date())])?;
        editor.insert_rows(1, 1)?;
        editor.insert_columns(1, 1)
    });
    let rows = body(&saved);
    let cells: Vec<_> = rows.split("<c ").skip(1).collect();
    let style = |cell: &str| cell.split("s=\"").nth(1).unwrap().split('"').next() == Some("1");
    assert_eq!(cells.len(), 6, "{rows}");
    assert!(cells.iter().all(|cell| style(cell)), "{rows}");
}

// Spec §9.6 (F1): the rows of `append_row` go to the end of the result; a new
// column moves only those given before it.
#[test]
fn the_added_rows_stay_at_the_end() {
    let file = with_rows("<row r=\"2\"><c r=\"C2\"><v>1</v></c></row>");
    let saved = save(file, |editor| {
        editor.append_row([(0, CellInput::new(2.0)), (1, CellInput::new(3.0))])?;
        editor.insert_rows(1, 3)?;
        editor.insert_columns(1, 1)?;
        editor.append_row([(1, CellInput::new(4.0))])?;
        editor.delete_columns(0, 1)
    });
    assert_eq!(
        values(&saved),
        ["C5=Number(1.0)", "B6=Number(3.0)", "A7=Number(4.0)"]
    );
}

// Spec §9.6 (F1, F2): the widths given before move, and a new column takes
// that of the one before it.
#[test]
fn the_widths_given_before_move() {
    let widths = |change: fn(&mut Edited) -> Result<()>| {
        let saved = save(with_rows("<row r=\"1\"/>"), |editor| {
            editor.set_column_widths(&[(1, Some(20.0)), (4, Some(0.0))])?;
            change(editor)
        });
        let mut reader = open(saved);
        reader.select_sheet(0).unwrap();
        let widths = reader.column_widths().unwrap();
        (0..8)
            .map(|column| widths.get_pixels(column))
            .collect::<Vec<_>>()
    };
    let (wide, hidden) = (Some(145), Some(0));
    assert_eq!(
        widths(|editor| {
            editor.insert_columns(5, 1)?;
            editor.insert_columns(2, 2)
        }),
        [None, wide, wide, wide, None, None, hidden, None]
    );
    assert_eq!(
        widths(|editor| editor.delete_columns(1, 2)),
        [None, None, hidden, None, None, None, None, None]
    );
}

// Spec §9.6 (F1): the merges given before move with their Cells.
#[test]
fn the_merges_given_before_move() {
    let file = with_rows("<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>");
    let saved = save(file, |editor| {
        editor.merge_cells(text_range("A1:B3"))?;
        editor.merge_cells(text_range("D1:D2"))?;
        editor.insert_rows(1, 1)?;
        editor.delete_columns(2, 1)
    });
    let body = body(&saved);
    let merges = body.split_once("<mergeCells").unwrap().1;
    assert!(
        merges.contains("\"A1:B4\"") && merges.contains("\"C1:C3\""),
        "{merges}"
    );
}

// ECMA-376-1 §18.3.1.73, §18.3.1.4: numbers and references may be missing; the
// new ones say them.
#[test]
fn a_row_without_numbers_gets_them() {
    assert_eq!(
        rows(
            "<row><c><v>1</v></c><c><v>2</v></c></row><row/>",
            |editor| {
                editor.insert_rows(0, 1)?;
                editor.insert_columns(1, 1)
            }
        ),
        "<row r=\"2\"><c r=\"A2\"><v>1</v></c><c r=\"C2\"><v>2</v></c></row><row r=\"3\"/>"
    );
}

// ECMA-376-1 §18.3.1.73, §18.3.1.13: the new ones look like the one before
// them, also in a part with a prefix; all of a row that goes is out, and
// `<cols>` with no column left too.
#[test]
fn what_is_not_a_cell_follows_its_row() {
    let prefixed = |rows: &str| {
        format!("<x:worksheet xmlns:x=\"{MAIN}\"><x:sheetData>{rows}</x:sheetData></x:worksheet>")
    };
    let before = prefixed(
        "<x:row r=\"1\" ht=\"40\" customHeight=\"1\" spans=\"1:1\"><x:c r=\"A1\" s=\"0\"/></x:row>\
         <x:row r=\"4\" ht=\"40\" hidden=\"1\"><x:extLst>a</x:extLst></x:row>",
    );
    let after = prefixed(
        "<x:row r=\"1\" ht=\"40\" customHeight=\"1\" spans=\"1:1\"><x:c r=\"A1\" s=\"0\"/></x:row>\
         <x:row ht=\"40\" customHeight=\"1\" r=\"2\"/><x:row ht=\"40\" customHeight=\"1\" r=\"3\"/>",
    );
    let change = |editor: &mut Edited| {
        editor.insert_rows(1, 2)?;
        editor.delete_rows(4, 5)
    };
    let saved = save(with_part(SHEET, |_| before.clone()), change);
    assert_eq!(text(&saved, SHEET), after);

    let saved = save(
        sheet("<cols><col min=\"2\" max=\"3\" width=\"20\"/></cols><sheetData/>"),
        |editor| editor.delete_columns(1, 2),
    );
    assert_eq!(body(&saved), "<sheetData/>");
}

// Spec §9.6: the Strings that only the deleted Cells had leave the table
// empty, as those of a changed Cell.
#[test]
fn the_text_of_a_deleted_cell_goes() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for (row, name) in (0..).zip(["kept", "secret", "both", "both"]) {
        writer
            .add_row(row, [(0, CellInput::new(name))], None)
            .unwrap();
    }
    let saved = save(writer.finish().unwrap(), |editor| editor.delete_rows(1, 2));
    let strings = text(&saved, "xl/sharedStrings.xml");
    assert!(!strings.contains("secret"), "{strings}");
    assert_eq!(
        values(&saved),
        ["A1=String(\"kept\")", "A2=String(\"both\")"]
    );
}

/// Inserts a row and a column at the start, and says whether each is refused.
fn full(body: &str) -> [bool; 2] {
    [true, false].map(|row| {
        let mut editor = edit(sheet(body));
        let insert = if row {
            editor.insert_rows(0, 1)
        } else {
            editor.insert_columns(0, 1)
        };
        insert.unwrap();
        let saved = editor.save(Vec::new(), SaveOptions::default());
        saved.is_err_and(|error| {
            assert_eq!(error.kind(), ErrorKind::EditRefused);
            assert_eq!(error.location().sheet(), Some("Data"), "{error}");
            true
        })
    })
}

// Spec §9.6 (F8), `insertCells` of `generation-log-insert-cells.json`.
#[test]
fn nothing_falls_off_the_end_of_the_grid() {
    let row = |row: &str| format!("<sheetData>{row}</sheetData>");
    let cols = |cols: &str| format!("<cols>{cols}</cols><sheetData/>");
    for (body, refused) in [
        (
            row("<row r=\"1048576\"><c r=\"C1048576\"><v>1</v></c></row>"),
            [true, false],
        ),
        (
            row("<row r=\"1048576\"><c r=\"C1048576\" s=\"1\"/></row>"),
            [true, false],
        ),
        (
            row("<row r=\"1048576\"><c r=\"C1048576\"/></row>"),
            [false, false],
        ),
        (
            row("<row r=\"1048576\" s=\"1\" customFormat=\"1\"/>"),
            [false, false],
        ),
        (
            row("<row r=\"1048576\" ht=\"40\" customHeight=\"1\"/>"),
            [false, false],
        ),
        (
            row("<row r=\"3\"><c r=\"XFD3\"><v>1</v></c></row>"),
            [false, true],
        ),
        (
            row("<row r=\"3\"><c r=\"XFD3\" s=\"1\"/></row>"),
            [false, true],
        ),
        (
            row("<row r=\"3\"><c r=\"XFD3\" t=\"inlineStr\"><is><t>a</t></is></c></row>"),
            [false, true],
        ),
        (
            cols("<col min=\"16384\" max=\"16384\" width=\"9\" style=\"1\"/>"),
            [false, true],
        ),
        (
            cols("<col min=\"16384\" max=\"16384\" width=\"30\" customWidth=\"1\"/>"),
            [false, false],
        ),
        (
            cols("<col min=\"3\" max=\"16384\" width=\"9\" style=\"1\"/>"),
            [false, false],
        ),
    ] {
        assert_eq!(full(&body), refused, "{body}");
    }
}

// Spec §9.6 (F8): what was taken away before, or deleted, leaves room; what
// was given does not.
#[test]
fn a_cell_emptied_before_leaves_room() {
    let last = "<row r=\"1048576\"><c r=\"C1048576\"><v>1</v></c></row>";
    let file = || with_rows(last);
    assert_eq!(
        rows(last, |editor| {
            editor.set_cell(1_048_575, 2, CellInput::new(Value::Empty))?;
            editor.insert_rows(5, 1)
        }),
        ""
    );
    assert_eq!(
        rows(last, |editor| {
            editor.delete_rows(1_048_575, 1)?;
            editor.insert_rows(5, 1)
        }),
        ""
    );
    let styled = "<row r=\"1048576\"><c r=\"C1048576\" s=\"1\"/></row>";
    assert_eq!(
        rows(styled, |editor| {
            editor.insert_columns(0, 1)?;
            editor.clear_style(text_range("A1048576:XFD1048576"))?;
            editor.insert_rows(5, 1)
        }),
        ""
    );
    let error = refused(file(), |editor| {
        editor.delete_rows(0, 1)?;
        editor.insert_rows(5, 2)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().row(), Some(1_048_575));
    for change in [
        |editor: &mut Edited| editor.set_cell(1_048_575, 0, CellInput::new(1.0)),
        |editor: &mut Edited| editor.set_style(text_range("A1048576"), &red()),
    ] {
        let error = refused(with_rows(""), |editor| {
            change(editor)?;
            editor.insert_rows(0, 1)
        });
        assert_eq!(error.kind(), ErrorKind::EditRefused);
    }
}

// Spec §9.6 (F1): the calls outside the grid are refused at once, and a count
// of 0 does nothing.
#[test]
fn a_call_outside_the_grid_is_refused_at_once() {
    let file = with_rows("<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>");
    let mut editor = edit(file.clone());
    for result in [
        editor.insert_rows(1_048_576, 1),
        editor.delete_rows(1_048_575, 2),
        editor.delete_rows(0, u32::MAX),
        editor.insert_columns(16_384, 1),
        editor.delete_columns(16_383, 2),
    ] {
        let error = result.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!(error.location().sheet(), Some("Data"));
    }
    editor.insert_rows(0, 0).unwrap();
    editor.delete_columns(3, 0).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    let untouched = save(file, |_| Ok(()));
    assert!(same(&saved, &untouched));
}

// Spec §9.6: what the next boxes of #889 move is refused until then, never
// left at the old places.
#[test]
fn what_does_not_move_yet_is_refused() {
    let data = "<sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData>";
    for after in [
        "<mergeCells><mergeCell ref=\"A1:B2\"/></mergeCells>",
        "<autoFilter ref=\"A1:B2\"/>",
        "<conditionalFormatting sqref=\"A1\"/>",
        "<dataValidations count=\"0\"/>",
        "<hyperlinks><hyperlink ref=\"A1\" location=\"Data!A1\"/></hyperlinks>",
        "<rowBreaks><brk id=\"1\"/></rowBreaks>",
        "<extLst><ext/></extLst>",
        "<unknown/>",
    ] {
        let error = refused(sheet(&format!("{data}{after}")), |editor| {
            editor.insert_rows(0, 1)
        });
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{after}");
        assert_eq!(error.location().sheet(), Some("Data"), "{after}");
    }
    let pane = "<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" \
                state=\"frozen\"/></sheetView></sheetViews>";
    let error = refused(sheet(&format!("{pane}{data}")), |editor| {
        editor.delete_rows(0, 1)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);

    // A Formula of any Sheet, also one given before.
    let error = refused(xlsx(&["a", "b"], &["a!A1"]), |editor| {
        editor.insert_rows(0, 1)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    let at = error.location();
    assert_eq!(
        (at.sheet(), at.row(), at.column()),
        (Some("b"), Some(0), Some(0))
    );
    let error = refused(xlsx(&["a", "b"], &[]), |editor| {
        editor.set_cell(3, 0, formula("b!A1"))?;
        editor.insert_rows(0, 1)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().row(), Some(4));
    let error = refused(xlsx(&["a"], &[]), |editor| {
        editor.append_row([(0, formula("A1"))])?;
        editor.insert_rows(0, 1)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);

    // One given after it has the new places, and stays.
    let saved = save(xlsx(&["a"], &[]), |editor| {
        editor.insert_rows(0, 1)?;
        editor.set_cell(0, 0, formula("B7"))
    });
    assert!(text(&saved, SHEET).contains("<f>B7</f>"));

    let named = changed_part(xlsx(&["a"], &[]), "xl/workbook.xml", |xml| {
        let names =
            "</sheets><definedNames><definedName name=\"n\">a!$A$1</definedName></definedNames>";
        xml.replace("</sheets>", names)
    });
    let error = refused(named, |editor| editor.insert_rows(0, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
}

// Spec §9.6: a Sheet taken away or new has nothing in the file to move, and a
// renamed one has.
#[test]
fn a_new_and_a_removed_sheet_move_too() {
    let row = "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>";
    let file = changed_part(xlsx(&["a", "b"], &["1+1"]), SHEET, |_| {
        format!("<worksheet xmlns=\"{MAIN}\"><sheetData>{row}</sheetData></worksheet>")
    });
    let saved = save(file, |editor| {
        editor.insert_rows(0, 3)?;
        editor.rename_sheet("a", "z")?;
        editor.select_sheet("b")?;
        editor.insert_rows(0, 1)?;
        editor.remove_sheet("b")?;
        editor.add_sheet("c", SheetOptions::default())?;
        editor.select_sheet("c")?;
        editor.set_cell(0, 0, CellInput::new(1.0))?;
        editor.insert_rows(0, 2)
    });
    assert_eq!(values(&saved), ["A4=Number(1.0)"]);
    let mut reader = open(saved);
    reader.select_sheet("c").unwrap();
    let row = reader.next_row().unwrap().unwrap().to_row();
    let (_, cell) = row.cells().next().unwrap();
    assert_eq!((row.index(), cell.value()), (2, Value::Number(1.0)));
}

/// The row, the column and the Value of each Cell of the Sheet `sheet`.
fn cells(file: &[u8], sheet: usize) -> Result<Vec<(u32, u16, String)>> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default())?;
    reader.select_sheet(sheet)?;
    let mut found = Vec::new();
    while let Some(row) = reader.next_row()? {
        let cells = row.cells().filter(|(_, cell)| cell.value() != Value::Empty);
        found.extend(cells.map(|(at, cell)| (row.index(), at, format!("{:?}", cell.value()))));
    }
    Ok(found)
}

// Spec §9.6: every Workbook of the fixtures is refused, or each of its Cells
// is in its new place.
#[test]
fn every_workbook_moves_or_is_refused() {
    let (mut moved, mut refused) = (0, 0);
    for path in files(&fixture(""), &["xlsx", "xlsm"]) {
        let file = fs::read(&path).unwrap();
        let (shown, options) = (path.display(), EditOptions::default());
        let Ok(mut editor) = Editor::open(Cursor::new(file.clone()), options) else {
            continue;
        };
        if !file.starts_with(b"PK") || editor.select_sheet(0).is_err() {
            continue;
        }
        editor.insert_rows(1, 2).unwrap();
        editor.delete_columns(1, 1).unwrap();
        let saved = match editor.save(Vec::new(), SaveOptions::default()) {
            Ok(saved) => saved,
            // A few are broken on purpose, and the Reader refuses them too.
            Err(error) => {
                refused += usize::from(error.kind() == ErrorKind::EditRefused);
                continue;
            }
        };
        let old = cells(&file, 0).unwrap().into_iter();
        let old = old.filter(|(_, column, _)| *column != 1);
        let new = old.map(|(row, column, value)| {
            let row = if row < 1 { row } else { row + 2 };
            (row, column.saturating_sub(1), value)
        });
        assert_eq!(
            cells(&saved, 0).unwrap(),
            new.collect::<Vec<_>>(),
            "{shown}"
        );
        moved += 1;
    }
    assert!(moved > 50 && refused > 50, "{moved} {refused}");
}

// Spec §9.6: for now the other File Formats refuse it at once.
#[test]
fn the_other_formats_refuse_it_for_now() {
    for format in [Format::Ods, Format::Xls, Format::Csv] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        writer.add_row(0, [(0, CellInput::new("a"))], None).unwrap();
        let file = Cursor::new(writer.finish().unwrap());
        let mut editor = Editor::open(file, EditOptions::default().format(format)).unwrap();
        for result in [
            editor.insert_rows(0, 1),
            editor.delete_rows(0, 1),
            editor.insert_columns(0, 1),
            editor.delete_columns(0, 1),
        ] {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::UnsupportedFormat);
        }
    }
}

// Spec §10.1: the changes count in the Memory Budget.
#[test]
fn the_moves_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let file = Cursor::new(with_rows(""));
    let mut editor = Editor::open(file, options).unwrap();
    let error = (0..100_000).find_map(|_| editor.insert_rows(3, 1).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}
