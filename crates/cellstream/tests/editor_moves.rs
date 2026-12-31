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
    ArrayKind, CellInput, Color, Date, EditOptions, Editor, ErrorKind, Format, ReadOptions, Reader,
    Result, SaveOptions, SheetOptions, Style, Value, WriteOptions, Writer,
};

use crate::editor::files::{files, fixture};
use crate::editor::{changed_part, same, with_part};
use crate::editor_rename::{Edited, edit, formula, read, refused, save, text, xlsx};
use crate::helpers::{open, place, text_range};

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

/// The worksheet whose children after the Cells are `after`.
fn applied(after: &str) -> Vec<u8> {
    sheet(&format!("<sheetData/>{after}"))
}

/// What `change` makes of `after`, the children of a worksheet after the Cells.
fn followed(after: &str, change: impl FnOnce(&mut Edited) -> Result<()>) -> String {
    let body = body(&save(applied(after), change));
    body.strip_prefix("<sheetData/>").unwrap().into()
}

/// A conditional format of `cells` with the rules `rules`.
fn conditional(cells: &str, rules: &str) -> String {
    format!("<conditionalFormatting sqref=\"{cells}\">{rules}</conditionalFormatting>")
}

/// A rule with the Formula `text`.
fn rule(priority: u32, text: &str) -> String {
    format!(
        "<cfRule type=\"expression\" priority=\"{priority}\"><formula>{text}</formula></cfRule>"
    )
}

/// A validation of `cells`, with `text` and the attributes `more`.
fn validation(cells: &str, more: &str, text: &str) -> String {
    format!(
        "<dataValidation type=\"custom\"{more} sqref=\"{cells}\"><formula1>{text}</formula1>\
         </dataValidation>"
    )
}

// Spec §9.6: a conditional format goes to its Cells, and only what the
// changes divide is in more of them.
#[test]
fn a_conditional_format_follows_its_cells() {
    let insert = |editor: &mut Edited| editor.insert_rows(2, 1);
    let same = rule(1, "$A3&gt;4");
    assert_eq!(
        followed(&conditional("E3:E6", &same), insert),
        conditional("E4:E7", &rule(1, "$A4&gt;4"))
    );
    let two = same + &rule(2, "E2&gt;0");
    let expected = [
        conditional("E4:E7", &rule(1, "$A4&gt;4")),
        conditional("E4", &rule(2, "E2&gt;0")),
        conditional("E5:E7", &rule(2, "E4&gt;0")),
    ];
    let found = followed(&conditional("E3:E6", &two), insert);
    assert_eq!(found, expected.concat());

    // One whose Cells are all deleted goes, whatever it cites.
    let gone = conditional("E3:E4", &rule(1, "$A$3&gt;0"));
    let left = conditional("E9", &rule(2, "$A$9&gt;0"));
    assert_eq!(
        followed(&(gone + &left), |editor| editor.delete_rows(2, 2)),
        conditional("E7", &rule(2, "$A$7&gt;0"))
    );
    // One without rules, and one that a change does not touch.
    assert_eq!(
        followed(&conditional("E3 G9", ""), insert),
        conditional("E4 G10", "")
    );
    let far = "<conditionalFormatting  sqref='E1'><cfRule type='cellIs'><formula >A1</formula>\
               </cfRule></conditionalFormatting>";
    assert_eq!(followed(far, insert), far);
}

// ECMA-376-1 §18.3.1.11: what a scale is compared with, in an attribute.
#[test]
fn a_color_scale_stays_whole() {
    let scale = |cells: &str, cited: &str| {
        let rule = format!(
            "<cfRule type=\"colorScale\" priority=\"1\"><colorScale><cfvo type=\"num\" \
             val=\"{cited}\"/><cfvo type=\"num\" val=\"5\"/></colorScale></cfRule>"
        );
        conditional(cells, &rule)
    };
    let insert = |editor: &mut Edited| editor.insert_rows(3, 1);
    assert_eq!(
        followed(&scale("E3:E6", "$A$4&amp;&quot;&quot;"), insert),
        scale("E3:E7", "$A$5&amp;&quot;&quot;")
    );
    let error = refused(applied(&scale("E3:E6", "E2")), insert);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
}

// Spec §9.6: the same for the validations, whose list goes with the last one.
#[test]
fn a_validation_follows_its_cells() {
    let uid = " xr:uid=\"{1}\"";
    let list = |validations: &str| {
        let xr = "http://schemas.microsoft.com/office/spreadsheetml/2014/revision";
        format!("<dataValidations xmlns:xr=\"{xr}\" count=\"2\">{validations}</dataValidations>")
    };
    let two = validation("E3:E6", uid, "E2&gt;0") + &validation("G1:G2", "", "$G1&lt;9");
    let found = followed(&list(&two), |editor| editor.insert_rows(2, 1));
    let expected = [
        validation("E4", uid, "E2&gt;0"),
        validation("E5:E7", "", "E4&gt;0"),
        validation("G1:G3", "", "$G1&lt;9"),
    ];
    assert_eq!(found, list(&expected.concat()).replace(" count=\"2\"", ""));

    let gone = followed(&list(&validation("E3:E6", "", "E2")), |editor| {
        editor.delete_rows(2, 4)
    });
    assert_eq!(gone, "");
}

// [MS-XLSX] 2.6.36, 2.6.37: those of `extLst`, whose Cells come last and that
// can cite another Sheet; an `ext` goes with the last of its own.
#[test]
fn those_of_an_extension_follow_too() {
    let space = |name: &str, namespace: &str| {
        format!(" xmlns:{name}=\"http://schemas.microsoft.com/office/{namespace}\"")
    };
    let names = space("x14", "spreadsheetml/2009/9/main") + &space("xm", "excel/2006/main");
    let format = |cells: &str, text: &str| {
        format!(
            "<x14:conditionalFormatting><x14:cfRule type=\"expression\" id=\"{{1}}\"><xm:f>{text}\
             </xm:f><x14:dxf/></x14:cfRule><xm:sqref>{cells}</xm:sqref></x14:conditionalFormatting>"
        )
    };
    let valid = |cells: &str, text: &str| {
        format!(
            "<x14:dataValidation><x14:formula1><xm:f>{text}</xm:f></x14:formula1><xm:sqref>{cells}\
             </xm:sqref></x14:dataValidation>"
        )
    };
    let lists = |formats: &str, validations: &str| {
        let ext = |name: &str, items: &str| {
            format!("<ext uri=\"{name}\"><x14:{name}>{items}</x14:{name}></ext>")
        };
        let mut all = String::new();
        if !formats.is_empty() {
            all += &ext("conditionalFormattings", formats);
        }
        if !validations.is_empty() {
            all += &ext("dataValidations", validations);
        }
        format!("<extLst{names}>{all}</extLst>")
    };
    let file = |formats: &str, validations: &str| {
        changed_part(
            xlsx(&["a", "b"], &["1"]),
            "xl/worksheets/sheet2.xml",
            |xml| {
                let lists = lists(formats, validations);
                xml.replace("</worksheet>", &format!("{lists}</worksheet>"))
            },
        )
    };
    let of = |saved: &[u8]| {
        let xml = text(saved, "xl/worksheets/sheet2.xml");
        let lists = xml.find("<extLst").map(|at| xml.get(at..).unwrap());
        lists.map(|lists| lists.strip_suffix("</worksheet>").unwrap().to_owned())
    };
    // Rows of the Sheet that they cite, then of their own.
    let saved = save(
        file(&format("E3:E6", "a!A3"), &valid("E3:E6", "a!$A$3")),
        |e| e.insert_rows(3, 1),
    );
    let formats = format("E3", "a!A3") + &format("E4:E6", "a!A5");
    assert_eq!(of(&saved), Some(lists(&formats, &valid("E3:E6", "a!$A$3"))));
    let own = |editor: &mut Edited| {
        editor.rename_sheet("a", "z")?;
        editor.select_sheet("b")?;
        editor.delete_rows(2, 2)
    };
    let saved = save(file(&format("E3:E4", "a!A3"), &valid("E3:E6", "a!A3")), own);
    assert_eq!(of(&saved), Some(lists("", &valid("E3:E4", "z!A5"))));
    let saved = save(file(&format("E3:E4", "a!A3"), &valid("E3", "a!A3")), own);
    assert_eq!(of(&saved), None);

    let error = refused(file(&format("E3:E6", "a!A3"), ""), |e| e.delete_rows(2, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().sheet(), Some("b"));
}

// Spec §9.6 (F3): a format or a validation that is left and would cite only
// deleted Cells, and one whose Cells cannot be read.
#[test]
fn what_applies_to_cells_and_cannot_follow_is_refused() {
    for after in [
        conditional("E3:E6", &rule(1, "E2&gt;0")),
        conditional("E9", &rule(1, "$A$3")),
        conditional("E:E", &rule(1, "$A$9")),
        "<conditionalFormatting/>".to_owned(),
        format!(
            "<dataValidations>{}</dataValidations>",
            validation("E9", "", "$A$3")
        ),
    ] {
        let error = refused(applied(&after), |editor| editor.delete_rows(2, 1));
        assert_eq!(error.kind(), ErrorKind::EditRefused, "{after}");
        assert_eq!(error.location().sheet(), Some("Data"), "{after}");
        assert_eq!(error.location().part(), Some(SHEET), "{after}");
    }
}

// Spec §9.6: what the next boxes of #889 move is refused until then, never
// left at the old places.
#[test]
fn what_does_not_move_yet_is_refused() {
    let data = "<sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData>";
    for after in [
        "<mergeCells><mergeCell ref=\"A1:B2\"/></mergeCells>",
        "<autoFilter ref=\"A1:B2\"/>",
        "<hyperlinks><hyperlink ref=\"A1\" location=\"Data!A1\"/></hyperlinks>",
        "<rowBreaks><brk id=\"1\"/></rowBreaks>",
        "<extLst><ext><unknown/></ext></extLst>",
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

    // An array of the Sheet, also one given before.
    let array = "<row r=\"2\"><c r=\"B2\"><f t=\"array\" ref=\"B2:B3\">A1:A2</f></c></row>";
    let error = refused(with_rows(array), |editor| editor.insert_rows(0, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("Data"), Some(1), Some(1)));
    let error = refused(with_rows(""), |editor| {
        editor.set_cell(3, 0, formula("B1:B2").with_array_kind(ArrayKind::Classic))?;
        editor.insert_rows(0, 1)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
}

/// The Formulas of the Sheet `sheet` of `file`, each with its Cell:
/// `F4 =A4*2`.
fn cited(file: &[u8], sheet: &str) -> Vec<String> {
    let mut reader = open(file.to_vec());
    reader.select_sheet(sheet).unwrap();
    let mut found = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            if let Some(formula) = cell.formula() {
                let letter = char::from(b'A' + u8::try_from(column).unwrap());
                found.push(format!("{letter}{} {formula}", row.index() + 1));
            }
        }
    }
    found
}

/// The defined names of `file`: `total=data!$A$3:$A$6`.
fn defined(file: &[u8]) -> Vec<String> {
    let book = text(file, "xl/workbook.xml");
    let names = book.split("<definedName ").skip(1).map(|name| {
        let (tag, rest) = name.split_once('>').unwrap();
        let name = tag.split("name=\"").nth(1).unwrap().split('"').next();
        let text = rest.split_once('<').unwrap().0;
        format!("{}={text}", name.unwrap())
    });
    names.collect()
}

/// The conditional formats and the validations of the worksheet `part` of
/// `file`: the element, its ranges and its Formulas, all in order.
fn applying(file: &[u8], part: &str) -> Vec<String> {
    let xml = text(file, part);
    let between = |text: &str, from: &str, to: &str| -> Vec<String> {
        let found = text.split(from).skip(1);
        found
            .map(|rest| rest.split(to).next().unwrap().to_owned())
            .collect()
    };
    let mut found = Vec::new();
    for prefix in ["", "x14:"] {
        for name in ["conditionalFormatting", "dataValidation"] {
            let name = format!("{prefix}{name}");
            for item in between(&xml, &format!("<{name} "), &format!("</{name}>")) {
                let mut cells = between(&item, "sqref=\"", "\"");
                cells.extend(between(&item, "<xm:sqref>", "<"));
                let mut cells: Vec<_> = cells[0].split(' ').collect();
                cells.sort_unstable();
                let mut texts = between(&item, " val=\"", "\"");
                for tag in ["<formula>", "<formula1>", "<formula2>", "<xm:f>"] {
                    texts.extend(between(&item, tag, "<"));
                }
                found.push(format!("{name} {} {}", cells.join(" "), texts.join(" ")));
            }
        }
    }
    found.sort_unstable();
    found
}

// Spec §9.6 (F3): what Excel makes of the conditional formats and of the
// validations with the same changes, `Step-Applied` of `make-fixtures.ps1`.
#[test]
fn what_applies_to_cells_follows_as_in_excel() {
    let saved = save(read("move-applied.xlsx"), |editor| {
        type Change = fn(&mut Edited) -> Result<()>;
        let changes: [(&str, Change); 16] = [
            ("c01", |e| e.insert_rows(2, 1)),
            ("c02", |e| e.insert_rows(6, 1)),
            ("c03", |e| e.delete_rows(2, 4)),
            ("c04", |e| e.insert_rows(2, 1)),
            ("c05", |e| e.insert_rows(3, 1)),
            ("c06", |e| e.delete_rows(3, 1)),
            ("c07", |e| e.insert_rows(3, 1)),
            ("c08", |e| e.delete_rows(0, 1)),
            ("c09", |e| e.delete_columns(4, 1)),
            ("c10", |e| e.delete_rows(0, 1)),
            ("c11", |e| e.insert_rows(2, 1)),
            ("c12", |e| e.insert_rows(2, 1)),
            ("c13", |e| {
                e.insert_rows(6, 1)?;
                e.delete_rows(2, 4)
            }),
            ("c14", |e| e.delete_rows(4, 1)),
            ("scales", |e| e.insert_rows(3, 1)),
            ("data", |e| e.insert_rows(3, 1)),
        ];
        for (sheet, change) in changes {
            editor.select_sheet(sheet)?;
            change(editor)?;
        }
        Ok(())
    });
    let excel = read("move-applied-excel.xlsx");
    let mut count = 0;
    for sheet in 1..=16 {
        let part = format!("xl/worksheets/sheet{sheet}.xml");
        let ours = applying(&saved, &part);
        assert_eq!(ours, applying(&excel, &part), "{part}");
        count += ours.len();
    }
    assert_eq!(count, 41);
}

// Spec §9.6 (F3): what Excel makes of the Formulas, shared ones too, and of the
// defined names with the same changes.
#[test]
fn the_formulas_and_the_names_follow_as_in_excel() {
    let saved = save(read("move-formulas.xlsx"), |editor| {
        editor.insert_rows(4, 2)?;
        editor.insert_rows(0, 1)?;
        editor.insert_columns(1, 1)?;
        editor.delete_columns(4, 1)?;
        editor.select_sheet("end")?;
        editor.delete_rows(0, 2)?;
        editor.select_sheet("use")?;
        editor.insert_rows(1, 1)
    });
    let excel = read("move-formulas-excel.xlsx");
    for sheet in ["data", "use", "end"] {
        assert_eq!(cited(&saved, sheet), cited(&excel, sheet), "{sheet}");
    }
    assert_eq!(defined(&saved), defined(&excel));
    // Those of a shared Formula that a new row does not divide stay so.
    let shared = text(&saved, SHEET).matches("t=\"shared\"").count();
    assert_eq!(shared, 8);
}

/// `xlsx` with the defined names `names`, each with its attributes and text.
fn named(file: Vec<u8>, names: &[(&str, &str)]) -> Vec<u8> {
    let names = names
        .iter()
        .map(|(attributes, text)| format!("<definedName {attributes}>{text}</definedName>"));
    let names = names.collect::<String>();
    changed_part(file, "xl/workbook.xml", |xml| {
        xml.replace(
            "</sheets>",
            &format!("</sheets><definedNames>{names}</definedNames>"),
        )
    })
}

// Spec §9.6 (F3): a Formula given before a change moves with it, also in a row
// added at the end, and one given after it has the new places.
#[test]
fn the_formulas_given_before_move() {
    let saved = save(xlsx(&["a", "b"], &["a!A1"]), |editor| {
        editor.set_cell(3, 0, formula("b!A1+B$2"))?;
        editor.append_row([(1, formula("SUM(A1:A4)"))])?;
        editor.insert_rows(1, 1)?;
        editor.set_cell(5, 0, formula("B7"))?;
        editor.rename_sheet("b", "c")?;
        editor.select_sheet("c")?;
        editor.insert_columns(0, 2)
    });
    assert_eq!(
        cited(&saved, "a"),
        ["A5 =c!C1+B$3", "A6 =B7", "B7 =SUM(A1:A5)"]
    );
    assert_eq!(cited(&saved, "c"), ["C1 =a!A1"]);
}

// Spec §9.6 (F4): the first Cell that would cite only deleted Cells, by its
// place after the changes.
#[test]
fn what_would_cite_only_deleted_cells_is_refused() {
    let file = || xlsx(&["a", "b"], &["1", "SUM(a!A2:A3)", "a!A2"]);
    let delete = |editor: &mut Edited| editor.delete_rows(1, 1);
    let error = refused(file(), delete);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("b"), Some(2), Some(0)));
    let error = refused(file(), |editor| {
        editor.select_sheet("b")?;
        editor.insert_rows(0, 3)?;
        editor.select_sheet("a")?;
        editor.delete_rows(1, 1)
    });
    assert_eq!(place(&error), (Some("b"), Some(5), Some(0)));

    // Given another Value, or deleted, the Cell cites them no more.
    let saved = save(file(), |editor| {
        delete(editor)?;
        editor.select_sheet("b")?;
        editor.set_cell(2, 0, CellInput::new(5.0))
    });
    assert_eq!(cited(&saved, "b"), ["A1 =1", "A2 =SUM(a!A2:A2)"]);
    let saved = save(file(), |editor| {
        delete(editor)?;
        editor.select_sheet("b")?;
        editor.delete_rows(2, 1)
    });
    assert_eq!(cited(&saved, "b"), ["A1 =1", "A2 =SUM(a!A2:A2)"]);

    // One given before, and Cells pushed off the end of the grid.
    let error = refused(xlsx(&["a"], &[]), |editor| {
        editor.set_cell(3, 1, formula("A2"))?;
        delete(editor)
    });
    assert_eq!(place(&error), (Some("a"), Some(2), Some(1)));
    let error = refused(xlsx(&["a"], &["A1048576"]), |editor| {
        editor.insert_rows(5, 1)
    });
    assert_eq!(place(&error), (Some("a"), Some(0), Some(0)));
    let error = refused(xlsx(&["a"], &[]), |editor| {
        editor.append_row([(0, formula("B2"))])?;
        delete(editor)
    });
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().sheet(), Some("a"));
}

// Spec §9.6 (F4): a name whose Cells are all deleted goes, if nothing uses it.
#[test]
fn a_name_goes_with_its_cells() {
    let file = |cited: &str| {
        let print = "name=\"_xlnm.Print_Area\" localSheetId=\"0\"";
        named(
            xlsx(&["a", "b"], &[cited]),
            &[
                ("name=\"gone\"", "a!$A$2"),
                ("name=\"left\"", "a!$A$3"),
                (print, "a!$A$2,a!$A$1:$B$4"),
            ],
        )
    };
    let delete = |editor: &mut Edited| editor.delete_rows(1, 1);
    assert_eq!(
        defined(&save(file("left"), delete)),
        ["left=a!$A$2", "_xlnm.Print_Area=a!$A$1:$B$3"]
    );
    let error = refused(file("gone+1"), delete);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("b"), Some(0), Some(0)));

    // Of another one something is left, but not all.
    let list = || named(xlsx(&["a"], &[]), &[("name=\"list\"", "a!$A$2,a!$A$1")]);
    let error = refused(list(), delete);
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(error.location().part(), Some("xl/workbook.xml"));

    // The last names go with their list.
    let one = named(xlsx(&["a"], &[]), &[("name=\"n\"", "a!$A$2")]);
    let saved = save(one, delete);
    assert!(!text(&saved, "xl/workbook.xml").contains("definedName"));
}

/// The rows of `F1:F6`, a shared Formula `A1*2` whose master is `F1`.
fn shared_rows() -> String {
    let master = "<c r=\"F1\"><f t=\"shared\" ref=\"F1:F6\" si=\"0\">A1*2</f><v>0</v></c>";
    let rows = (2..=6).map(|row| {
        format!("<row r=\"{row}\"><c r=\"F{row}\"><f t=\"shared\" si=\"0\"/><v>0</v></c></row>")
    });
    format!("<row r=\"1\">{master}</row>{}", rows.collect::<String>())
}

// Spec §9.6: each Cell of a shared Formula cites what it did, whatever happens
// to the others.
#[test]
fn a_shared_formula_that_a_change_divides_holds() {
    let of = |change: &dyn Fn(&mut Edited) -> Result<()>| {
        let saved = save(with_rows(&shared_rows()), change);
        (cited(&saved, "Data"), text(&saved, SHEET))
    };
    let (found, xml) = of(&|editor| editor.insert_rows(3, 1));
    let whole = [
        "F1 =A1*2", "F2 =A2*2", "F3 =A3*2", "F5 =A5*2", "F6 =A6*2", "F7 =A7*2",
    ];
    assert_eq!(found, whole);
    assert!(xml.contains("ref=\"F1:F7\""));
    assert_eq!(xml.matches("t=\"shared\"").count(), 6);

    // The master goes, and the others have their own.
    let (found, xml) = of(&|editor| editor.delete_rows(0, 2));
    assert_eq!(found, ["F1 =A1*2", "F2 =A2*2", "F3 =A3*2", "F4 =A4*2"]);
    assert!(!xml.contains("shared"));

    // The master is written anew while the others move.
    let (found, _) = of(&|editor| {
        editor.set_cell(0, 5, CellInput::new(1.0))?;
        editor.insert_rows(3, 1)
    });
    assert_eq!(found, whole[1..]);

    // The Cells that one of them cites move, not those of the others.
    let master = "<row r=\"1\"><c r=\"B1\"><f t=\"shared\" ref=\"B1:B3\" si=\"0\">D1&amp;\"&lt;\"\
                  </f></c></row>";
    let others = "<row r=\"2\"><c r=\"B2\"><f t=\"shared\" si=\"0\"/></c></row>\
                  <row r=\"3\"><c r=\"B3\"><f t=\"shared\" si=\"0\"></f></c></row>";
    let rows = || with_rows(&format!("{master}{others}"));
    let saved = save(rows(), |editor| {
        editor.insert_rows(1, 1)?;
        editor.delete_rows(1, 1)?;
        editor.insert_columns(2, 1)
    });
    assert_eq!(
        cited(&saved, "Data"),
        ["B1 =E1&\"<\"", "B2 =E2&\"<\"", "B3 =E3&\"<\""]
    );
    let from = save(rows(), |editor| editor.insert_rows(2, 1));
    assert_eq!(
        cited(&from, "Data"),
        ["B1 =D1&\"<\"", "B2 =D2&\"<\"", "B4 =D4&\"<\""]
    );
    let error = refused(rows(), |editor| editor.delete_columns(3, 1));
    assert_eq!(place(&error), (Some("Data"), Some(0), Some(1)));
}

// Spec §9.6: the same Cells of many Sheets move only together.
#[test]
fn a_range_of_sheets_moves_if_all_do() {
    let file = || xlsx(&["a", "b", "use"], &["SUM(a:b!A3)"]);
    let error = refused(file(), |editor| editor.insert_rows(1, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("use"), Some(0), Some(0)));
    let saved = save(file(), |editor| {
        editor.insert_rows(1, 1)?;
        editor.select_sheet("b")?;
        editor.insert_rows(1, 1)
    });
    assert_eq!(cited(&saved, "use"), ["A1 =SUM(a:b!A4)"]);
    // What is before the change does not move.
    let saved = save(file(), |editor| editor.insert_rows(7, 1));
    assert_eq!(cited(&saved, "use"), ["A1 =SUM(a:b!A3)"]);
}

// An array of a Sheet that does not move cites the Cells that do.
#[test]
fn an_array_of_another_sheet_follows() {
    let file = changed_part(
        xlsx(&["a", "b"], &["a!A1"]),
        "xl/worksheets/sheet2.xml",
        |xml| xml.replace("<f>a!A1", "<f t=\"array\" ref=\"A1:A2\">a!A1:A2"),
    );
    let saved = save(file, |editor| editor.insert_rows(1, 1));
    let xml = text(&saved, "xl/worksheets/sheet2.xml");
    assert!(
        xml.contains("<f t=\"array\" ref=\"A1:A2\">a!A1:A3</f>"),
        "{xml}"
    );
}

// Spec §9.6: Excel takes 8,192 characters.
#[test]
fn a_formula_too_long_once_it_moves_is_refused() {
    let long = format!("A9{}", "+A9".repeat(2_730));
    assert_eq!(long.len(), 8_192);
    let error = refused(xlsx(&["a"], &[&long]), |editor| editor.insert_rows(5, 1));
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert_eq!(place(&error), (Some("a"), Some(0), Some(0)));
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

/// The row, the column and the Value of each Cell of the Sheet `sheet`, but the
/// Cached Results, which go.
fn cells(file: &[u8], sheet: usize) -> Result<Vec<(u32, u16, String)>> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default())?;
    reader.select_sheet(sheet)?;
    let mut found = Vec::new();
    while let Some(row) = reader.next_row()? {
        found.extend(row.cells().filter_map(|(at, cell)| {
            let what = match (cell.has_formula(), cell.value()) {
                (true, _) => "Formula".to_owned(),
                (false, Value::Empty) => return None,
                (false, value) => format!("{value:?}"),
            };
            Some((row.index(), at, what))
        }));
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

// Spec §9.6 (F3): the Formulas of every Workbook of the fixtures go back where
// they were with their Cells.
#[test]
fn the_formulas_of_every_workbook_go_and_come_back() {
    let options = || EditOptions::default();
    let all = |file: &[u8]| {
        let mut reader = open(file.to_vec());
        let sheets = reader.sheets().unwrap().len();
        let mut found = Vec::new();
        for sheet in 0..sheets {
            if reader.select_sheet(sheet).is_err() {
                continue;
            }
            while let Some(row) = reader.next_row().unwrap() {
                let cells = row.cells().filter(|(_, cell)| cell.has_formula());
                let cells = cells.map(|(at, cell)| {
                    let formula = cell.formula().map(std::borrow::Cow::into_owned);
                    (sheet, row.index(), at, formula)
                });
                // What reaches the end of the grid loses its last rows there.
                found.extend(cells.filter(|(.., formula)| {
                    !formula
                        .as_ref()
                        .is_some_and(|text| text.contains("1048576"))
                }));
            }
        }
        found
    };
    let mut formulas = 0;
    for path in files(&fixture(""), &["xlsx", "xlsm"]) {
        let file = fs::read(&path).unwrap();
        let Ok(mut editor) = Editor::open(Cursor::new(file.clone()), options()) else {
            continue;
        };
        if !file.starts_with(b"PK") || editor.select_sheet(0).is_err() {
            continue;
        }
        editor.insert_rows(1, 2).unwrap();
        let Ok(there) = editor.save(Vec::new(), SaveOptions::default()) else {
            continue;
        };
        let back = save(there, |editor| {
            editor.select_sheet(0)?;
            editor.delete_rows(1, 2)
        });
        let old = all(&file);
        let back = all(&back);
        let back = back.into_iter().filter(|(.., formula)| {
            !formula
                .as_ref()
                .is_some_and(|text| text.contains("1048574"))
        });
        assert_eq!(back.collect::<Vec<_>>(), old, "{}", path.display());
        formulas += old.len();
    }
    assert!(formulas > 100, "{formulas}");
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
