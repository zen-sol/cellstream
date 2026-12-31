//! The Sheets that the Editor adds to an xls (spec §9.6; #889 12.8s), over
//! the fixtures that Excel saved.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Read};

use cellstream::{
    CellInput, DocumentProperties, EditOptions, Editor, ErrorKind, Format, PageOrientation, Result,
    SaveOptions, SheetKind, SheetOptions, SheetVisibility, Value, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::helpers::{open, text_range};

pub(crate) type Edited = Editor<Cursor<Vec<u8>>>;

/// [MS-XLS] 2.3: the record types that the tests look at.
const BOF: u16 = 0x0809;
const EOF: u16 = 0x000A;
const WINDOW1: u16 = 0x003D;
const WINDOW2: u16 = 0x023E;
const RR_TAB_ID: u16 = 0x013D;
const SUP_BOOK: u16 = 0x01AE;

pub(crate) fn read(name: &str) -> Vec<u8> {
    fs::read(fixture(&format!("{name}.xls"))).unwrap()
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

/// `file` with a Sheet `New` of `options`.
fn with_new(file: Vec<u8>, options: SheetOptions<'_>) -> Vec<u8> {
    save(file, |editor| editor.add_sheet("New", options).map(drop))
}

/// An xls of cellstream with one Sheet for each of `names`.
pub(crate) fn xls(names: &[&str]) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    for name in names {
        writer.start_sheet(name, &[]).unwrap();
    }
    writer.finish().unwrap()
}

/// The names of the Sheets of `file`, for the Reader.
pub(crate) fn names(file: &[u8]) -> Vec<String> {
    let mut reader = open(file.to_vec());
    let sheets = reader.sheets().unwrap();
    sheets.iter().map(|sheet| sheet.name().into()).collect()
}

/// The Cells with something of the Sheet `sheet` of `file`.
pub(crate) fn cells(file: &[u8], sheet: usize) -> Vec<(u32, u16, String)> {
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

/// The stream `name` of the Compound File `file`.
pub(crate) fn stream(file: &[u8], name: &str) -> Vec<u8> {
    let mut compound = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    let mut bytes = Vec::new();
    let mut stream = compound.open_stream(name).unwrap();
    stream.read_to_end(&mut bytes).unwrap();
    bytes
}

/// The records of each substream of the Workbook of `file`, the Globals one
/// first, without those of the substreams inside them.
pub(crate) fn substreams(file: &[u8]) -> Vec<Vec<(u16, Vec<u8>)>> {
    let bytes = stream(file, "Workbook");
    let mut all: Vec<Vec<(u16, Vec<u8>)>> = Vec::new();
    let (mut at, mut depth) = (0, 0_usize);
    while let Some(head) = bytes.get(at..at + 4) {
        let kind = u16::from_le_bytes([head[0], head[1]]);
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let data = bytes[at + 4..at + 4 + len].to_vec();
        at += 4 + len;
        match kind {
            BOF => {
                depth += 1;
                if depth == 1 {
                    all.push(Vec::new());
                }
            }
            EOF => depth = depth.saturating_sub(1),
            _ if depth == 1 => all.last_mut().unwrap().push((kind, data)),
            _ => {}
        }
    }
    all
}

/// The data of the records of `kind` among `records`.
fn of(records: &[(u16, Vec<u8>)], kind: u16) -> impl Iterator<Item = &[u8]> {
    let found = records.iter().filter(move |record| record.0 == kind);
    found.map(|record| record.1.as_slice())
}

pub(crate) fn words(data: &[u8]) -> Vec<u16> {
    let pairs = data.as_chunks::<2>().0.iter();
    pairs.map(|&pair| u16::from_le_bytes(pair)).collect()
}

// Spec §9.6: the new Sheet goes at the end and is the current one at once.
#[test]
fn a_new_sheet_goes_at_the_end_and_is_the_current_one() {
    let file = read("sheet-kinds");
    let before = names(&file);
    let mut editor = edit(file.clone());
    let at = editor.add_sheet("New", SheetOptions::default()).unwrap();
    assert_eq!(at, before.len());
    let info = &editor.sheets()[at];
    assert_eq!((info.name(), info.kind()), ("New", SheetKind::Worksheet));
    editor.set_cell(1, 1, CellInput::new("text")).unwrap();
    editor.append_row([(0, CellInput::new(1.5))]).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();

    let mut expected = before.clone();
    expected.push("New".into());
    assert_eq!(names(&saved), expected);
    let expected = [
        (1, 1, "String(\"text\")".to_owned()),
        (2, 0, "Number(1.5)".to_owned()),
    ];
    assert_eq!(cells(&saved, at), expected);
    // The Sheets of the file are as they were.
    let mut reader = open(file.clone());
    for sheet in 0..before.len() {
        if reader.sheets().unwrap()[sheet].kind() == SheetKind::Worksheet {
            assert_eq!(cells(&saved, sheet), cells(&file, sheet), "{sheet}");
        }
    }
}

// Spec §9.6: two new Sheets, one without a change; the second has an
// identifier of its own, and the `SupBook` counts them ([MS-XLS] 2.4.241,
// 2.4.271).
#[test]
fn two_new_sheets_are_counted_in_the_globals() {
    let file = read("excel-12-formulas");
    let before = substreams(&file);
    let saved = save(file, |editor| {
        editor.add_sheet("One", SheetOptions::default())?;
        editor.add_sheet("Two", SheetOptions::default()).map(drop)
    });
    assert_eq!(&names(&saved)[names(&saved).len() - 2..], ["One", "Two"]);
    let after = substreams(&saved);
    assert_eq!(after.len(), before.len() + 2);
    let ids = words(of(&after[0], RR_TAB_ID).next().unwrap());
    let old = words(of(&before[0], RR_TAB_ID).next().unwrap());
    assert_eq!(ids[..old.len()], old[..]);
    let top = old.iter().max().unwrap();
    assert_eq!(ids[old.len()..], [top + 1, top + 2]);
    let ctab = |records: &[(u16, Vec<u8>)]| {
        let own = of(records, SUP_BOOK).find(|data| data.get(2..4) == Some(&[1, 4]));
        words(own.unwrap())[0]
    };
    assert_eq!(ctab(&after[0]), ctab(&before[0]) + 2);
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
        let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
        writer.start_sheet("Old", &[]).unwrap();
        writer.start_sheet("New", options).unwrap();
        let written = writer.finish().unwrap();
        let added = with_new(xls(&["Old"]), options);
        assert_eq!(view(&added, 1), view(&written, 1), "{options:?}");
    }
}

// Spec §9.6: what else changes a Sheet of the file changes a new one too.
#[test]
fn a_new_sheet_takes_every_other_change() {
    let mut editor = edit(xls(&["Old"]));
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

// Spec §9.6, "Regole comuni": a Formula can cite the new Sheet at once, also
// from another Sheet, and the new one can cite the others.
#[test]
fn a_formula_can_cite_the_new_sheet() {
    // With and without an `ExternSheet` in the file.
    for file in [xls(&["Old"]), read("excel-12-formulas")] {
        let mut editor = edit(file);
        let old = editor.sheets()[0].name().to_owned();
        let cites = || CellInput::new(Value::Empty).with_formula("=New!A1");
        let error = editor.set_cell(0, 0, cites()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        let new = editor.add_sheet("New", SheetOptions::default()).unwrap();
        let back = format!("='{old}'!A1");
        let input = CellInput::new(Value::Empty).with_formula(&back);
        editor.set_cell(0, 0, input).unwrap();
        editor.select_sheet(old.as_str()).unwrap();
        editor.set_cell(0, 0, cites()).unwrap();
        assert_eq!(editor.select_sheet("new").unwrap(), new);
        let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
        // In xls an empty Cached Result is an empty String.
        let formula = |sheet| cells(&saved, sheet)[0].2.replace(['\'', '"'], "");
        assert_eq!(formula(0), "=New!A1 String()");
        assert_eq!(formula(new), format!("={old}!A1 String()"));
    }
}

// Spec §9.6: with `active` the file opens on the new Sheet alone, else where
// it opened before ([MS-XLS] 2.4.345 itabCur, 2.4.346 fSelected).
#[test]
fn only_an_active_new_sheet_is_the_one_the_file_opens_on() {
    let file = xls(&["Old", "Other"]);
    let selected = |file: &[u8]| -> Vec<bool> {
        let sheets = substreams(file).into_iter().skip(1);
        let of_window = sheets.map(|records| words(of(&records, WINDOW2).next().unwrap())[0]);
        of_window.map(|flags| flags & 0x0200 != 0).collect()
    };
    let opened = |file: &[u8]| open(file.to_vec()).active_sheet().unwrap();

    let kept = with_new(file.clone(), SheetOptions::default());
    assert_eq!(opened(&kept), 0);
    assert_eq!(selected(&kept), [true, false, false]);

    let active = with_new(file, SheetOptions::default().active(true));
    assert_eq!(opened(&active), 2);
    assert_eq!(selected(&active), [false, false, true]);
    let records = substreams(&active);
    let window = words(of(&records[0], WINDOW1).next().unwrap());
    // itabCur and ctabSel.
    assert_eq!((window[5], window[7]), (2, 1));
}

// Spec §9.6, "Cached Result": an xls keeps them, and the program recalculates.
#[test]
fn a_new_sheet_asks_for_a_recalculation() {
    let file = read("excel-12-formulas");
    let saved = with_new(file.clone(), SheetOptions::default());
    assert_eq!(cells(&saved, 0), cells(&file, 0));
    let records = substreams(&saved);
    // [MS-XLS] 2.4.34 CalcMode: automatic in every Sheet.
    for sheet in &records[1..] {
        for mode in of(sheet, 0x000D) {
            assert_eq!(mode, [1, 0]);
        }
    }
}

// Spec §9.6: the errors are those of the Writer, at once, and add nothing.
#[test]
fn a_refused_sheet_is_not_added() {
    let file = read("sheet-kinds");
    let before = names(&file);
    let mut editor = edit(file);
    let plain = SheetOptions::default();
    // Also the name of a Sheet that is not a worksheet.
    for name in before.iter().map(String::as_str).chain(["a:b", ""]) {
        let error = editor.add_sheet(name, plain).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{name}");
    }
    let long = "x".repeat(32);
    let widths = [(256, 10.0)];
    for (name, options) in [
        (long.as_str(), plain),
        ("Wide", plain.column_widths(&widths)),
        ("Frozen", plain.frozen_panes(65_536, 0)),
    ] {
        let error = editor.add_sheet(name, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{name}");
    }
    let hidden = plain.visibility(SheetVisibility::Hidden).active(true);
    let error = editor.add_sheet("Hidden", hidden).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    editor.add_sheet("First", plain.active(true)).unwrap();
    let error = editor.add_sheet("Second", plain.active(true)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(editor.sheets().len(), before.len() + 1);
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(names(&saved)[before.len()..], ["First"]);
}

/// The `TitlesOfParts` of `file`, and the pairs of its `HeadingPairs`
/// ([MS-OSHARED] 2.3.3.2.1.1: `PIDDSI_HEADINGPAIR` 12, `PIDDSI_DOCPARTS` 13,
/// in a code page whose texts are read as ASCII here).
pub(crate) fn parts(file: &[u8]) -> (Vec<String>, Vec<(String, u32)>) {
    let stream = stream(file, "\u{5}DocumentSummaryInformation");
    let dword = |at: usize| u32::from_le_bytes(stream[at..at + 4].try_into().unwrap()) as usize;
    let set = dword(44);
    let value = |id: usize| {
        let pairs = (0..dword(set + 4)).map(|pair| set + 8 + 8 * pair);
        let found = pairs.filter(|&at| dword(at) == id).map(|at| dword(at + 4));
        set + found.into_iter().next().unwrap()
    };
    let text = |at: usize| {
        let bytes = &stream[at + 4..at + 4 + dword(at)];
        let bytes = bytes.split(|&byte| byte == 0).next().unwrap();
        String::from_utf8_lossy(bytes).into_owned()
    };
    let mut at = value(13) + 8;
    let titles = (0..dword(at - 4)).map(|_| {
        let title = text(at);
        at += 4 + dword(at);
        title
    });
    let titles = titles.collect();
    let mut at = value(12) + 8;
    let pairs = (0..dword(at - 4) / 2).map(|_| {
        // Each a type and its value: VT_LPSTR, then VT_I4.
        let name = text(at + 4);
        at += 8 + dword(at + 4);
        let count = u32::try_from(dword(at + 4)).unwrap();
        at += 8;
        (name, count)
    });
    (titles, pairs.collect())
}

// Spec §9.6: the names go in `TitlesOfParts` after those of the worksheets,
// and their count in `HeadingPairs` grows, with the other properties in one
// pass.
#[test]
fn the_new_names_go_among_the_titles_of_the_worksheets() {
    for name in ["excel-12-formulas", "sheet-kinds", "office-properties"] {
        let file = read(name);
        let (titles, pairs) = parts(&file);
        let saved = save(file.clone(), |editor| {
            editor.add_sheet("New", SheetOptions::default())?;
            editor.add_sheet("Newer", SheetOptions::default())?;
            let mut properties = DocumentProperties::default();
            properties.company = Some("Acme".into());
            editor.set_properties(properties)
        });
        let (new_titles, new_pairs) = parts(&saved);
        // The first kind is that of the worksheets in these files.
        let count = pairs[0].1 as usize;
        let mut expected = titles.clone();
        expected.splice(count..count, ["New".to_owned(), "Newer".to_owned()]);
        assert_eq!(new_titles, expected, "{name}");
        let mut expected = pairs.clone();
        expected[0].1 += 2;
        assert_eq!(new_pairs, expected, "{name}");
        let properties = open(saved).properties().unwrap();
        assert_eq!(properties.company.as_deref(), Some("Acme"), "{name}");
    }
}
