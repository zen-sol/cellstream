//! The column widths that the Editor changes in an xlsx (spec §5.4, §9.6;
//! #889 12.8b). `column-elements.xlsx` holds one form of `<cols>` per Sheet,
//! `column-elements-standard.xlsx` what Excel makes of it with another default
//! width, and their log what Excel shows.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    CellInput, EditOptions, Editor, ErrorKind, Format, Reader, Result, SaveOptions, WriteOptions,
    Writer,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, raw, same, with_part};
use crate::editor_ods_cells::{content, ods_table};
use crate::editor_xls::records;
use crate::helpers::{open, part, place};

const SHEET: &str = "xl/worksheets/sheet1.xml";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

type Edited = Editor<Cursor<Vec<u8>>>;
type Widths<'a> = &'a [(u16, Option<f64>)];

fn edit(file: Vec<u8>) -> Edited {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

/// `file` after `change`.
fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Result<Vec<u8>> {
    let mut editor = edit(file);
    change(&mut editor)?;
    editor.save(Vec::new(), SaveOptions::default())
}

/// The default xlsx with `body` as the children of its worksheet.
fn sheet(body: &str) -> Vec<u8> {
    with_part(SHEET, |_| {
        format!("<worksheet xmlns=\"{MAIN}\">{body}</worksheet>")
    })
}

/// What `change` makes of `head`, the elements before an empty `<sheetData/>`.
fn changed(head: &str, change: impl FnOnce(&mut Edited) -> Result<()>) -> String {
    let file = save(sheet(&format!("{head}<sheetData/>")), change).unwrap();
    let text = part(&file, SHEET);
    let text = text.strip_prefix(&format!("<worksheet xmlns=\"{MAIN}\">"));
    let text = text.unwrap().strip_suffix("<sheetData/></worksheet>");
    text.unwrap().into()
}

/// What `widths` make of `head`.
fn cols(head: &str, widths: Widths<'_>) -> String {
    changed(head, |editor| editor.set_column_widths(widths))
}

/// The pixels of the first `count` columns of the Sheet `sheet` of `reader`:
/// their own width, else the default one.
fn pixels(reader: &mut Reader<Cursor<Vec<u8>>>, sheet: usize, count: u16) -> Vec<u16> {
    reader.select_sheet(sheet).unwrap();
    let widths = reader.column_widths().unwrap();
    let default = widths.default_width_pixels().unwrap_or(64);
    (0..count)
        .map(|column| widths.get_pixels(column).unwrap_or(default))
        .collect()
}

fn read(name: &str) -> Vec<u8> {
    fs::read(fixture(name)).unwrap()
}

// Spec §9.6 (E9): only the columns given change; Style and outline of a group
// stay on every piece. The widths are those of §5.4.
#[test]
fn a_col_of_more_columns_is_split_around_the_one_given() {
    let group = "<cols><col min=\"2\" max=\"6\" width=\"9.7109375\" style=\"0\" outlineLevel=\"1\" \
                 customWidth=\"1\"/></cols>";
    // The attributes of a piece that change come last.
    let kept = "width=\"9.7109375\" style=\"0\" outlineLevel=\"1\" customWidth=\"1\"";
    let new = "style=\"0\" outlineLevel=\"1\"";
    let wide = "width=\"10.7109375\" customWidth=\"1\"";
    assert_eq!(
        cols(group, &[(3, Some(10.0))]),
        format!(
            "<cols><col {kept} min=\"2\" max=\"3\"/><col {new} min=\"4\" max=\"4\" {wide}/>\
             <col {kept} min=\"5\" max=\"6\"/></cols>"
        )
    );
    // Adjacent columns of the same width stay together, in any order given.
    assert_eq!(
        cols(group, &[(5, Some(10.0)), (4, Some(10.0))]),
        format!(
            "<cols><col {kept} min=\"2\" max=\"4\"/><col {new} min=\"5\" max=\"6\" {wide}/></cols>"
        )
    );
}

// Spec §9.6 (E9): 0 hides, another width shows again, `None` takes back the
// default width. Excel hides a column whose `<col>` has no width ("no width" in
// `generation-log-column-elements.json`), so one with a Style says the default.
#[test]
fn a_column_is_hidden_shown_and_taken_back() {
    let one = |attributes: &str| format!("<cols><col min=\"2\" max=\"2\" {attributes}/></cols>");
    let wide = "width=\"10.7109375\" customWidth=\"1\"";
    let hidden = "width=\"0\" hidden=\"1\" customWidth=\"1\"";
    for (from, width, to) in [
        (wide, Some(0.0), one(hidden)),
        (hidden, Some(10.0), one(wide)),
        ("width=\"9.140625\" bestFit=\"1\"", Some(10.0), one(wide)),
        ("hidden=\"1\"", Some(10.0), one(wide)),
        // Nothing else to say: the element goes, and an empty `<cols>`, which
        // Excel refuses, with it.
        (hidden, None, String::new()),
        // As wide as the default (§5.4).
        (wide, Some(8.43), String::new()),
    ] {
        assert_eq!(cols(&one(from), &[(1, width)]), to, "{from}, {width:?}");
    }
    let styled = "<cols><col min=\"2\" max=\"2\" width=\"0\" hidden=\"1\" customWidth=\"1\" \
                  outlineLevel=\"1\"/></cols>";
    let back = "<cols><col outlineLevel=\"1\" min=\"2\" max=\"2\" width=\"9.140625\"/></cols>";
    assert_eq!(cols(styled, &[(1, None)]), back);
    // Only the last width of a column counts.
    let last = changed(styled, |editor| {
        editor.set_column_widths(&[(1, Some(50.0)), (3, Some(50.0))])?;
        editor.set_column_widths(&[(3, None), (1, None)])
    });
    assert_eq!(last, back);
}

// Spec §9.6, [ECMA-376-1] §18.3.1.99: a new `<col>` goes among those of the
// part, in their order, and a new `<cols>` before `sheetData`.
#[test]
fn a_column_without_an_element_takes_one() {
    let col = |column: u32| {
        format!("<col min=\"{column}\" max=\"{column}\" width=\"10.7109375\" customWidth=\"1\"/>")
    };
    let widths = [(6, Some(10.0)), (0, Some(10.0)), (3, Some(10.0))];
    let old = "<col min=\"3\" max=\"3\" width=\"20.7109375\" customWidth=\"1\"/>";
    assert_eq!(
        cols(&format!("<cols>\n {old}\n</cols>"), &widths),
        format!("<cols>\n {}{old}\n{}{}</cols>", col(1), col(4), col(7))
    );
    assert_eq!(
        cols("<sheetViews/>", &widths),
        format!("<sheetViews/><cols>{}{}{}</cols>", col(1), col(4), col(7))
    );
    // Without a width there is nothing to write.
    assert_eq!(cols("<cols/>", &[(4, None)]), "");
    assert_eq!(cols("", &[(4, None)]), "");
    // In the namespace of the part.
    let file = with_part(SHEET, |_| {
        format!("<x:worksheet xmlns:x=\"{MAIN}\"><x:sheetData/></x:worksheet>")
    });
    let change = |editor: &mut Edited| {
        editor.set_default_column_width(Some(20.0))?;
        editor.set_column_widths(&[(0, Some(0.0))])
    };
    let text = part(&save(file, change).unwrap(), SHEET);
    let head = "<x:sheetFormatPr defaultColWidth=\"20.7109375\" defaultRowHeight=\"15\"/><x:cols>\
                <x:col min=\"1\" max=\"1\" width=\"0\" hidden=\"1\" customWidth=\"1\"/></x:cols>\
                <x:sheetData/>";
    assert!(text.contains(head), "{text}");
}

// Spec §5.4, §9.6, [ECMA-376-1] §18.3.1.81: the default width; `None`, as
// 8.43, is the standard one, also of a part that gives it as `baseColWidth`.
#[test]
fn the_default_width_changes() {
    let format = |attributes: &str| format!("<sheetFormatPr {attributes}/>");
    let set = |head: &str, width| changed(head, |e| e.set_default_column_width(width));
    let old = format("baseColWidth=\"10\" defaultColWidth=\"12\" defaultRowHeight=\"14\"");
    let new = "baseColWidth=\"10\" defaultRowHeight=\"14\" defaultColWidth=\"20.7109375\"";
    assert_eq!(set(&old, Some(20.0)), format(new));
    for standard in [None, Some(8.43)] {
        assert_eq!(set(&old, standard), format("defaultRowHeight=\"14\""));
        assert_eq!(set("", standard), "");
    }
    // The columns with a width of their own keep it, and one as wide as the
    // new default has none (§5.4).
    let own = "<cols><col min=\"1\" max=\"2\" width=\"9.140625\" customWidth=\"1\"/></cols>";
    let zero = format("defaultColWidth=\"0\" defaultRowHeight=\"15\"");
    assert_eq!(set(own, Some(0.0)), format!("{zero}{own}"));
    let both = changed(own, |editor| {
        editor.set_column_widths(&[(0, Some(20.0)), (1, Some(8.43)), (2, Some(20.0))])?;
        editor.set_default_column_width(Some(20.0))
    });
    let twenty = format("defaultColWidth=\"20.7109375\" defaultRowHeight=\"15\"");
    let second = own.replace("min=\"1\" max=\"2\"", "min=\"2\" max=\"2\"");
    assert_eq!(both, format!("{twenty}{second}"));
}

// Spec §9.6: the columns without `customWidth` take the new default width, as
// when Excel changes it; but a hidden one stays hidden.
#[test]
fn another_default_width_reaches_the_columns_that_excel_changes() {
    let source = read("column-elements.xlsx");
    let sheets = edit(source.clone()).sheets().len();
    assert_eq!(sheets, 6);
    let file = save(source, |editor| {
        for sheet in 0..sheets {
            editor.select_sheet(sheet)?;
            editor.set_default_column_width(Some(30.0))?;
        }
        Ok(())
    });
    let (mut ours, mut excel) = (
        open(file.unwrap()),
        open(read("column-elements-standard.xlsx")),
    );
    for sheet in 0..sheets {
        let mut expected = pixels(&mut excel, sheet, 8);
        if sheet == 0 {
            assert_eq!(expected, [215, 215, 75, 64, 215, 215, 215, 215]);
            // The hidden column E, which Excel shows.
            expected[4] = 0;
        }
        assert_eq!(pixels(&mut ours, sheet, 8), expected, "{sheet}");
    }
}

// Spec §9.6, on the forms of `<cols>` that Excel opens: out of order, in two
// elements, without a width.
#[test]
fn every_form_of_cols_takes_the_widths() {
    let source = read("column-elements.xlsx");
    let given = [(1, Some(0.0)), (2, Some(20.0)), (3, None), (6, Some(20.0))];
    let mut before = open(source.clone());
    let file = save(source, |editor| {
        for sheet in 0..6 {
            editor.select_sheet(sheet)?;
            editor.set_column_widths(&given)?;
        }
        Ok(())
    });
    let mut after = open(file.unwrap());
    for sheet in 0..6 {
        let mut expected = pixels(&mut before, sheet, 8);
        for (column, pixels) in [(1, 0), (2, 145), (3, 64), (6, 145)] {
            expected[column] = pixels;
        }
        assert_eq!(pixels(&mut after, sheet, 8), expected, "{sheet}");
    }
}

// Spec §5.4: the digits of the Normal font of the file, 8 px in Arial 11: 10
// characters are the 10.625 that Excel saved in column F.
#[test]
fn the_widths_are_in_digits_of_the_normal_font() {
    let file = read("normal-font-arial11.xlsx");
    let change = |editor: &mut Edited| editor.set_column_widths(&[(0, Some(10.0)), (5, None)]);
    let text = part(&save(file, change).unwrap(), SHEET);
    let first = "<cols><col min=\"1\" max=\"1\" width=\"10.625\" customWidth=\"1\"/>";
    assert!(text.contains(first), "{text}");
    assert!(!text.contains("min=\"6\""), "{text}");
}

// Spec §9.6, "Cached Result": the widths change only the part of the Sheet, and
// in it only the columns.
#[test]
fn nothing_else_changes() {
    let file = read("editing/recalc.xlsx");
    let change = |editor: &mut Edited| editor.set_column_widths(&[(1, Some(20.0))]);
    let saved = save(file.clone(), change).unwrap();
    let names = |file: &[u8]| -> Vec<_> { raw(file).into_iter().map(|entry| entry.0).collect() };
    assert_eq!(names(&saved), names(&file));
    let pairs = raw(&file).into_iter().zip(raw(&saved));
    let changed = pairs.filter(|(old, new)| old != new);
    let changed: Vec<_> = changed.map(|(old, _)| old.0).collect();
    assert_eq!(changed, [SHEET.as_bytes()]);
    let col = "<cols><col min=\"2\" max=\"2\" width=\"20.7109375\" customWidth=\"1\"/></cols>";
    assert_eq!(part(&saved, SHEET).replace(col, ""), part(&file, SHEET));
    // No width at all is no change.
    let saved = save(file.clone(), |editor| editor.set_column_widths(&[])).unwrap();
    assert!(same(&saved, &file));
}

// Spec §9.6 (D9): a new Cell still takes the Style of its column.
#[test]
fn a_new_cell_takes_the_style_of_a_changed_column() {
    let file = read("editing/columns.xlsx");
    let change = |editor: &mut Edited| {
        editor.set_column_widths(&[(1, Some(20.0))])?;
        editor.set_cell(5, 1, CellInput::new(1.0))
    };
    let text = part(&save(file, change).unwrap(), SHEET);
    assert!(
        text.contains("<col style=\"1\" min=\"2\" max=\"2\""),
        "{text}"
    );
    assert!(text.contains("<c r=\"B6\" s=\"1\">"), "{text}");
}

// Spec §5.4: the errors of the Writer, at once, with nothing changed.
#[test]
fn a_wrong_width_is_refused_at_once() {
    let file = sheet("<sheetData/>");
    let mut editor = edit(file.clone());
    let wrong: [(Widths<'_>, _, _); 4] = [
        (
            &[(0, Some(9.0)), (16_384, None)],
            ErrorKind::LimitExceeded,
            16_384,
        ),
        (
            &[(0, Some(9.0)), (2, Some(255.5))],
            ErrorKind::InvalidValue,
            2,
        ),
        (&[(3, Some(f64::NAN))], ErrorKind::InvalidValue, 3),
        (&[(4, Some(9.0)), (4, None)], ErrorKind::Usage, 4),
    ];
    for (widths, kind, column) in wrong {
        let error = editor.set_column_widths(widths).unwrap_err();
        assert_eq!(error.kind(), kind);
        assert_eq!(place(&error), (Some("Data"), None, Some(column)));
    }
    for width in [-1.0, 256.0, f64::INFINITY] {
        let error = editor.set_default_column_width(Some(width)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(place(&error), (Some("Data"), None, None));
    }
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(same(&saved, &file));
}

const COL_INFO: u16 = 0x007D;
const DEF_COL_WIDTH: u16 = 0x0055;
const DX_GCOL: u16 = 0x0099;

/// An xls of one Sheet with `widths`.
fn xls(widths: &[(u16, f64)]) -> Vec<u8> {
    let options = WriteOptions::default();
    let mut writer = Writer::create(Cursor::new(Vec::new()), Format::Xls, options).unwrap();
    writer.start_sheet("Data", widths).unwrap();
    writer.finish().unwrap().into_inner()
}

/// The fields of each record of `kind` in `file`, in the order of the stream.
fn fields(file: &[u8], kind: u16) -> Vec<Vec<u16>> {
    let of_kind = records(file).into_iter().filter(|record| record.1 == kind);
    of_kind
        .map(|(_, _, data)| {
            let words = data.as_chunks::<2>().0.iter();
            words.map(|&w| u16::from_le_bytes(w)).collect()
        })
        .collect()
}

/// `colFirst`, `colLast`, `coldx`, `ixfe` and the flags of each `ColInfo`.
fn col_infos(file: &[u8]) -> Vec<[u16; 5]> {
    let records = fields(file, COL_INFO).into_iter();
    records.map(|r| r[..5].try_into().unwrap()).collect()
}

/// An xls whose columns B to F share one `ColInfo` of 9 characters, with the
/// flags `flags`.
fn grouped(flags: u16) -> Vec<u8> {
    let widths: Vec<_> = (1..=5).map(|column| (column, 9.0)).collect();
    let mut file = xls(&widths);
    let head = [0x7D, 0, 12, 0, 1, 0, 5, 0];
    let at = file.windows(8).position(|w| w == head).unwrap();
    file[at + 12..at + 14].copy_from_slice(&flags.to_le_bytes());
    file
}

/// `fUserSet` of [MS-XLS] 2.4.53, and an `iOutLevel` of 1.
const USER_SET: u16 = 0x0002;
const OUTLINE: u16 = 0x0100;

// Spec §9.6 (E9): only the columns given change; a `ColInfo` of more columns
// is split, and every piece keeps the outline.
#[test]
fn xls_col_infos_are_split_around_the_column_given() {
    let file = save(grouped(USER_SET | OUTLINE), |editor| {
        editor.set_column_widths(&[(3, Some(10.0))])
    });
    let flags = USER_SET | OUTLINE;
    assert_eq!(
        col_infos(&file.unwrap()),
        [
            [1, 2, 2486, 15, flags],
            [3, 3, 2742, 15, flags],
            [4, 5, 2486, 15, flags],
        ]
    );
}

// Spec §9.6 (E9): 0 hides, another width shows again, and `None` takes back
// the default one, with a `ColInfo` only if it says something else.
#[test]
fn xls_columns_are_hidden_shown_and_taken_back() {
    let file = save(grouped(USER_SET | OUTLINE), |editor| {
        editor.set_column_widths(&[(1, Some(0.0)), (2, None), (4, Some(8.43))])
    })
    .unwrap();
    assert_eq!(
        col_infos(&file),
        [
            [1, 1, 0, 15, 0x0103],
            [2, 2, 2340, 15, OUTLINE],
            [3, 3, 2486, 15, 0x0102],
            [4, 4, 2340, 15, OUTLINE],
            [5, 5, 2486, 15, 0x0102],
        ]
    );
    assert_eq!(
        pixels(&mut open(file.clone()), 0, 6),
        [64, 0, 64, 68, 64, 68]
    );
    let shown = save(file, |editor| editor.set_column_widths(&[(1, Some(10.0))]));
    assert_eq!(col_infos(&shown.unwrap())[0], [1, 1, 2742, 15, 0x0102]);
    // Without anything else to say, the record goes.
    let saved = save(grouped(USER_SET), |editor| {
        editor.set_column_widths(&[(1, None), (3, None)])
    });
    assert_eq!(
        col_infos(&saved.unwrap()),
        [[2, 2, 2486, 15, USER_SET], [4, 5, 2486, 15, USER_SET]]
    );
}

// Spec §9.6, [MS-XLS] 2.1.7.20.5: a new `ColInfo` goes among those of the
// Sheet, in their order, or after `DefColWidth`.
#[test]
fn xls_columns_without_a_record_take_one() {
    let change = |editor: &mut Edited| {
        editor.set_column_widths(&[(0, Some(10.0)), (3, Some(10.0)), (9, Some(10.0))])
    };
    let file = save(xls(&[(1, 9.0), (5, 9.0)]), change).unwrap();
    let columns: Vec<_> = col_infos(&file).iter().map(|info| info[0]).collect();
    assert_eq!(columns, [0, 1, 3, 5, 9]);
    assert_eq!(
        pixels(&mut open(file), 0, 10),
        [75, 68, 64, 75, 64, 68, 64, 64, 64, 75]
    );
    let source = xls(&[]);
    let file = save(source.clone(), change).unwrap();
    assert_eq!(col_infos(&file).len(), 3);
    let kinds: Vec<_> = records(&file).iter().map(|record| record.1).collect();
    let at = kinds.iter().position(|&k| k == DEF_COL_WIDTH).unwrap();
    assert_eq!(kinds[at + 1..at + 4], [COL_INFO; 3]);
    // Every other record is as it was.
    let rest = |file: &[u8]| -> Vec<_> {
        let records = records(file).into_iter();
        let records = records.filter(|record| record.1 != COL_INFO);
        records.map(|(_, kind, data)| (kind, data)).collect()
    };
    assert_eq!(rest(&file).len(), rest(&source).len());
}

// Spec §9.6 (E9), on a file of Excel.
#[test]
fn xls_columns_of_excel_are_hidden_and_shown() {
    let source = read("excel-05-widths.xls");
    let count = 12;
    let mut before = pixels(&mut open(source.clone()), 0, count);
    assert_eq!(before[0], 0);
    let file = save(source, |editor| {
        editor.set_column_widths(&[(0, Some(10.0)), (2, Some(0.0)), (20, Some(20.0))])
    });
    let mut after = open(file.unwrap());
    before[0] = 75;
    before[2] = 0;
    assert_eq!(pixels(&mut after, 0, count), before);
    assert_eq!(pixels(&mut after, 0, 22)[19..], [64, 145, 64]);
}

// Spec §9.6: the default width is `DxGCol`, over a `DefColWidth` of 8 as the
// Writer writes it; the standard one needs no `DxGCol`. A `ColInfo` without
// `fUserSet`, as Excel writes for every column with another default, takes the
// new one; the hidden and the set ones stay.
#[test]
fn xls_default_width_changes() {
    let source = xls(&[(1, 10.0), (2, 0.0)]);
    let change = |editor: &mut Edited| editor.set_default_column_width(Some(20.0));
    let file = save(source.clone(), change).unwrap();
    assert_eq!(fields(&file, DX_GCOL), [[5302]]);
    assert_eq!(fields(&file, DEF_COL_WIDTH), [[8]]);
    let mut reader = open(file.clone());
    assert_eq!(pixels(&mut reader, 0, 4), [145, 75, 0, 145]);
    assert_eq!(reader.column_widths().unwrap().default_width(), Some(20.0));
    let back = save(file, |editor| editor.set_default_column_width(None)).unwrap();
    assert_eq!(fields(&back, DX_GCOL), Vec::<Vec<u16>>::new());
    assert_eq!(col_infos(&back), col_infos(&source));
    assert_eq!(pixels(&mut open(back), 0, 4), [64, 75, 0, 64]);
    // The third Sheet of Excel: A and C to IV are 16 px, without `fUserSet`.
    let excel = read("default-width.xls");
    let mut before = open(excel.clone());
    let wide = pixels(&mut before, 2, 3)[1];
    let mut editor = edit(excel);
    editor.select_sheet(2).unwrap();
    editor.set_default_column_width(Some(20.0)).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(pixels(&mut open(saved), 2, 4), [145, wide, 145, 145]);
}

// Spec §9.6, on files of Excel 16.0: with a `ColInfo` up to `colLast` 256,
// Excel shows a column without one 64 px wide, whatever `DxGCol` says, so those
// that take the default width get one.
#[test]
fn xls_columns_take_a_record_where_the_last_one_reaches_the_end() {
    // The third Sheet: a default of 16 px and a `ColInfo` for every column.
    let change = |editor: &mut Edited| {
        editor.select_sheet(2)?;
        editor.set_column_widths(&[(3, None), (4, None)])
    };
    let saved = save(read("default-width.xls"), change).unwrap();
    assert!(col_infos(&saved).contains(&[3, 4, 585, 15, 0]));
    // Columns B to IV without records, then one that reaches the end.
    let mut file = xls(&[(0, 9.0), (9, 0.0)]);
    let head = [0x7D, 0, 12, 0, 9, 0, 9, 0];
    let at = file.windows(8).position(|w| w == head).unwrap();
    file[at + 6..at + 8].copy_from_slice(&256_u16.to_le_bytes());
    let saved = save(file, |editor| editor.set_default_column_width(Some(20.0)));
    assert_eq!(
        col_infos(&saved.unwrap()),
        [
            [0, 0, 2486, 15, 0x0002],
            [1, 8, 5302, 15, 0],
            [9, 256, 0, 15, 0x0003],
        ]
    );
}

// Spec §9.6: the errors of the Writer on the grid of xls, at once; two
// `ColInfo` over the same column are `Corrupt` in `save`, as in xlsx.
#[test]
fn xls_wrong_widths_and_columns() {
    let mut editor = edit(xls(&[]));
    let error = editor.set_column_widths(&[(256, None)]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    assert_eq!(place(&error), (Some("Data"), None, Some(256)));
    let error = editor.set_default_column_width(Some(256.0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    let mut file = xls(&[(1, 9.0), (3, 10.0)]);
    let head = [0x7D, 0, 12, 0, 3, 0, 3, 0];
    let at = file.windows(8).position(|w| w == head).unwrap();
    file[at + 4] = 1;
    let change = |editor: &mut Edited| editor.set_column_widths(&[(0, Some(9.0))]);
    let error = save(file, change).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    assert_eq!(error.location().sheet(), Some("Data"));
}

/// An ods whose first Sheet has `columns` before one empty row, with the column
/// styles `narrow`, 1in, and `page`, 2in after a page break.
fn ods_columns(columns: &str) -> Vec<u8> {
    let row = "<table:table-row><table:table-cell/></table:table-row>";
    let file = ods_table(&format!("{columns}{row}"));
    let styles = "<style:style style:name=\"narrow\" style:family=\"table-column\">\
                  <style:table-column-properties style:column-width=\"1in\"/></style:style>\
                  <style:style style:name=\"page\" style:family=\"table-column\">\
                  <style:table-column-properties fo:break-before=\"page\" \
                  style:column-width=\"2in\" style:use-optimal-column-width=\"true\"/>\
                  </style:style></office:automatic-styles>";
    changed_part(file, "content.xml", |xml| {
        xml.replace("</office:automatic-styles>", styles)
    })
}

/// The columns of the first Sheet after `change`, and the whole `content.xml`.
fn ods_changed(columns: &str, change: impl FnOnce(&mut Edited) -> Result<()>) -> (String, String) {
    let xml = content(&save(ods_columns(columns), change).unwrap());
    let name = "<table:table table:name=\"Data\">";
    let after = &xml[xml.find(name).unwrap() + name.len()..];
    let columns = after[..after.find("<table:table-row").unwrap()].to_owned();
    (columns, xml)
}

// Spec §9.6 (E9): an element of more columns is divided around the given ones;
// cell style, group and the other properties of the column style stay.
#[test]
fn ods_columns_of_one_element_are_divided() {
    let group =
        |inner: &str| format!("<table:table-column-group>{inner}</table:table-column-group>");
    let column =
        |rest: &str| format!("<table:table-column table:default-cell-style-name=\"bold\"{rest}/>");
    let old = column(" table:style-name=\"page\" table:number-columns-repeated=\"5\"");
    let (columns, xml) = ods_changed(&group(&old), |editor| {
        editor.set_column_widths(&[(1, Some(10.0)), (2, Some(10.0)), (3, Some(0.0))])
    });
    let new = column(" table:style-name=\"cs1-1\" table:number-columns-repeated=\"2\"");
    let hidden = column(" table:style-name=\"page\" table:visibility=\"collapse\"");
    let first = column(" table:style-name=\"page\"");
    assert_eq!(columns, group(&[&*first, &new, &hidden, &first].concat()));
    let style = "<style:style style:name=\"cs1-1\" style:family=\"table-column\">\
                 <style:table-column-properties fo:break-before=\"page\" \
                 style:column-width=\"1.984375cm\"/></style:style>";
    assert!(xml.contains(style), "{xml}");
}

// Spec §9.6 (E9), on a file of Excel: 0 hides, another width shows again, and
// the other columns are as they were.
#[test]
fn ods_columns_are_hidden_and_shown() {
    let source = read("excel-05-widths.ods");
    let count = 12;
    let mut before = pixels(&mut open(source.clone()), 0, count);
    assert_eq!(before[0], 0);
    let file = save(source, |editor| {
        editor.set_column_widths(&[(0, Some(10.0)), (2, Some(0.0)), (20, Some(20.0))])
    });
    let mut after = open(file.unwrap());
    before[0] = 75;
    before[2] = 0;
    assert_eq!(pixels(&mut after, 0, count), before);
    assert_eq!(pixels(&mut after, 0, 22)[19..], [64, 145, 64]);
}

// Spec §9.6: the columns without a width, and those as wide as the default,
// take the new default width; those with another one and the hidden stay.
#[test]
fn ods_default_width_changes() {
    let source = |default: &str| {
        format!(
            "<table:table-column/>\
             <table:table-column table:style-name=\"narrow\"/>\
             <table:table-column table:visibility=\"collapse\"/>{default}"
        )
    };
    let rest = "<table:table-column table:number-columns-repeated=\"16381\"/>";
    let change = |editor: &mut Edited| editor.set_default_column_width(Some(20.0));
    let file = save(ods_columns(&source(rest)), change).unwrap();
    let mut reader = open(file.clone());
    assert_eq!(pixels(&mut reader, 0, 5), [145, 96, 0, 145, 145]);
    assert_eq!(reader.column_widths().unwrap().default_width(), Some(20.0));
    // And back to the standard one, which no column has to say.
    let file = save(file, |editor| editor.set_default_column_width(None)).unwrap();
    let mut reader = open(file);
    assert_eq!(pixels(&mut reader, 0, 5), [64, 96, 0, 64, 64]);
    assert_eq!(reader.column_widths().unwrap().default_width(), None);
    // A part that declares few columns takes the others.
    for declared in [
        "",
        "<table:table-column table:number-columns-repeated=\"2\"/>",
    ] {
        let file = save(ods_columns(&source(declared)), change).unwrap();
        let mut reader = open(file);
        assert_eq!(pixels(&mut reader, 0, 6), [145, 96, 0, 145, 145, 145]);
        assert_eq!(reader.column_widths().unwrap().default_width(), Some(20.0));
    }
    // A given column past the declared ones takes an element too.
    let file = save(ods_columns(&source("")), |editor| {
        editor.set_column_widths(&[(6, Some(20.0))])
    });
    let mut reader = open(file.unwrap());
    assert_eq!(pixels(&mut reader, 0, 8), [64, 96, 0, 64, 64, 64, 145, 64]);
    // Without a change the part is as it was.
    let (columns, _) = ods_changed(&source(rest), |editor| {
        editor.set_column_widths(&[(4, None)])
    });
    assert_eq!(columns, source(rest));
}

// Spec §9.1, §9.6: a part whose columns cannot be told is `Corrupt` in `save`,
// not one that a program reads in another way.
#[test]
fn columns_that_cannot_be_read_are_corrupt() {
    let col = |min: u32, max: u32| format!("<col min=\"{min}\" max=\"{max}\" style=\"0\"/>");
    for body in [
        format!("<cols>{}{}</cols><sheetData/>", col(1, 3), col(2, 2)),
        "<cols><col max=\"3\"/></cols><sheetData/>".to_owned(),
        format!("<sheetData/><cols>{}</cols>", col(1, 1)),
        String::new(),
    ] {
        let change = |editor: &mut Edited| editor.set_column_widths(&[(0, Some(9.0))]);
        let error = save(sheet(&body), change).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{body}");
    }
    // One that the Readers ignore, and one past the grid, stay (§9.1).
    let past = col(16_385, u32::MAX);
    let ignored = format!("<cols>{}{past}{}</cols>", col(5, 4), col(6, 6));
    let text = cols(&ignored, &[(0, None)]);
    assert_eq!(text, ignored);
}

// Spec §10.1: the widths count in the Memory Budget.
#[test]
fn the_widths_count_in_the_memory_budget() {
    let options = EditOptions::default().memory_budget(1024 * 1024);
    let mut editor = Editor::open(Cursor::new(sheet("<sheetData/>")), options).unwrap();
    let widths: Vec<_> = (0..16_384).map(|column| (column, Some(9.0))).collect();
    let error = editor.set_column_widths(&widths).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    // Given again, a column does not count twice.
    let few = &widths[..1000];
    for _ in 0..100 {
        editor.set_column_widths(few).unwrap();
    }
    editor.save(Vec::new(), SaveOptions::default()).unwrap();
}

// Spec §9.6: an xlsx Strict stays Strict, and takes the widths.
#[test]
fn a_strict_workbook_takes_the_widths() {
    let file = read("editing/strict.xlsx");
    let change = |editor: &mut Edited| editor.set_column_widths(&[(0, Some(20.0))]);
    let saved = save(file, change).unwrap();
    assert!(part(&saved, SHEET).contains("http://purl.oclc.org/ooxml/spreadsheetml/main"));
    assert_eq!(pixels(&mut open(saved), 0, 2), [145, 64]);
}

// A `<col>` is empty in the schema; what one has inside goes with it.
#[test]
fn the_content_of_a_changed_col_goes() {
    let body = "<cols><col min=\"1\" max=\"1\" width=\"9\"><a><b><c>x</c></b></a></col></cols>";
    let file = changed_part(sheet("<sheetData/>"), SHEET, |text| {
        text.replace("<sheetData/>", &format!("{body}<sheetData/>"))
    });
    let change = |editor: &mut Edited| editor.set_column_widths(&[(0, Some(10.0))]);
    let text = part(&save(file, change).unwrap(), SHEET);
    let col = "<cols><col min=\"1\" max=\"1\" width=\"10.7109375\" customWidth=\"1\"/></cols>";
    assert!(text.contains(&format!("{col}<sheetData/>")), "{text}");
}
