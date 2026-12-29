//! The Styles and the dates that the Editor gives to the Cells of an xls
//! (spec §9.2, §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use cellstream::{
    Border, BorderStyle, CellInput, Color, Date, DateTime, Diagonal, DiagonalDirection, Duration,
    EditOptions, Editor, ErrorKind, Font, HAlign, ReadOptions, RichText, SaveOptions, Script,
    SheetInfo, SheetKind, Style, TextRun, Underline, VAlign, Value, WriteOptions,
};

use crate::editor_xls::{assert_cell_tables, records};

#[path = "common/files.rs"]
mod files;
#[path = "common/parallel.rs"]
mod parallel;

use files::{files, fixture};

type Xls = Editor<Cursor<Vec<u8>>>;

/// The Style of each Cell of a Sheet, also of the empty ones.
type Styles = BTreeMap<(u32, u16), Style>;

fn edited(file: &[u8], change: impl FnOnce(&mut Xls)) -> Vec<u8> {
    let source = Cursor::new(file.to_vec());
    let mut editor = Editor::open(source, EditOptions::default()).unwrap();
    change(&mut editor);
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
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

/// A row to write: its index, then the column, the Value and the Style of each
/// Cell.
type Cells<'a> = (u32, &'a [(u16, Value<'a>, Option<Style>)]);

/// An xls of one Sheet, "Data", with `rows` of Cells and their Styles.
fn written(rows: &[Cells<'_>]) -> Vec<u8> {
    let options = WriteOptions::default();
    let mut writer = cellstream::xls::Writer::create(Vec::new(), options).unwrap();
    let mut cells = Vec::new();
    for (row, row_cells) in rows {
        let row_cells = row_cells.iter().map(|(column, value, style)| {
            let cell = CellInput::new(value.clone());
            let style = style.clone().map(|style| writer.add_style(style).unwrap());
            (
                *column,
                style.map_or(cell.clone(), |id| cell.with_style(id)),
            )
        });
        cells.push((*row, row_cells.collect::<Vec<_>>()));
    }
    writer.start_sheet("Data", &[]).unwrap();
    for (row, cells) in cells {
        writer.add_row(row, cells, None).unwrap();
    }
    writer.finish().unwrap()
}

fn styles(file: &[u8], sheet: usize) -> Styles {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut ids = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let index = row.index();
        ids.extend(row.cells().map(|(c, cell)| ((index, c), cell.style())));
    }
    let style = |id| reader.style(id).unwrap().clone();
    ids.into_iter().map(|(at, id)| (at, style(id))).collect()
}

/// The data of the records of `kind` of the Globals.
fn globals(file: &[u8], kind: u16) -> Vec<Vec<u8>> {
    let records = records(file).into_iter();
    let globals = records.take_while(|record| record.1 != 0x000A);
    globals.filter(|r| r.1 == kind).map(|r| r.2).collect()
}

const XF: u16 = 0x00E0;

// Spec §9.6: only what is given changes, in the Cells that are there, alone or
// in a `MulRk`, and in those that are made.
#[test]
fn a_style_goes_over_that_of_the_cells_of_an_xls() {
    let italic = style(|s| s.font.italic = Some(true));
    let number = |n: f64| Value::Number(n);
    let file = written(&[
        (
            0,
            &[
                (0, number(1.0), None),
                (1, number(2.0), Some(italic.clone())),
                (2, number(3.0), None),
            ],
        ),
        (1, &[(0, Value::String("a"), Some(italic.clone()))]),
    ]);
    let saved = edited(&file, |editor| {
        editor.set_style("B1:D2".parse().unwrap(), &bold()).unwrap();
        editor.set_style("A2".parse().unwrap(), &bold()).unwrap();
    });
    assert_cell_tables(&saved);
    let both = style(|s| {
        s.font.italic = Some(true);
        s.font.bold = Some(true);
    });
    let found = styles(&saved, 0);
    let of = |row, column| found.get(&(row, column)).cloned();
    assert_eq!(of(0, 0), Some(Style::default()));
    assert_eq!(of(0, 1), Some(both.clone()));
    assert_eq!(of(0, 2), Some(bold()));
    assert_eq!(of(0, 3), Some(bold()));
    assert_eq!(of(1, 0), Some(both));
    assert_eq!(of(1, 3), Some(bold()));
    // The formats of the file stay in their places.
    let (before, after) = (globals(&file, XF), globals(&saved, XF));
    assert_eq!(after[..before.len()], before);
}

/// The xls with the data of its records as `change` leaves them, with the same
/// length.
fn patched(file: &[u8], mut change: impl FnMut(u16, &mut Vec<u8>)) -> Vec<u8> {
    let mut stream = Vec::new();
    for (_, kind, mut data) in records(file) {
        let len = data.len();
        change(kind, &mut data);
        assert_eq!(data.len(), len, "the positions of the Sheets would move");
        stream.extend(kind.to_le_bytes());
        stream.extend(u16::try_from(len).unwrap().to_le_bytes());
        stream.extend(data);
    }
    let mut compound = cfb::CompoundFile::open(Cursor::new(file.to_vec())).unwrap();
    let mut workbook = compound.create_stream("/Workbook").unwrap();
    workbook.write_all(&stream).unwrap();
    drop(workbook);
    compound.flush().unwrap();
    compound.into_inner().into_inner()
}

fn u16_of(data: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([data[at], data[at + 1]]))
}

fn set(editor: &mut Xls, range: &str, style: &Style) {
    editor.set_style(range.parse().unwrap(), style).unwrap();
}

fn excel(name: &str) -> Vec<u8> {
    fs::read(fixture(name)).unwrap()
}

const FONT: u16 = 0x0031;
const FORMAT: u16 = 0x041E;
const PALETTE: u16 = 0x0092;
const XF_CRC: u16 = 0x087C;
const XF_EXT: u16 = 0x087D;
const ROW: u16 = 0x0208;
const COL_INFO: u16 = 0x007D;
const MUL_BLANK: u16 = 0x00BE;

fn full() -> Style {
    let line = |style, blue| Some(Border::new(style, Some(Color::rgb(0, 0, blue))));
    style(|s| {
        s.font.name = Some("Courier New".into());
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
        let diagonal = Border::new(BorderStyle::Dashed, Some(Color::rgb(0, 0, 5)));
        s.borders.diagonal = Some(Diagonal::new(DiagonalDirection::Down, diagonal));
        s.h_align = Some(HAlign::Distributed);
        s.v_align = Some(VAlign::Center);
        s.wrap_text = Some(true);
        s.shrink_to_fit = Some(true);
        s.rotation = Some(-30);
        s.indent = Some(20);
        s.locked = Some(false);
        s.hidden = Some(true);
        s.number_format = Some("0.0000".into());
    })
}

// Spec §9.6 (user decision, D24): every property reaches the Cell, a colour
// exact, and the palette of the file stays as it was. The Font of the Cell is
// that of Normal, whose exact colour Excel would ignore.
#[test]
fn every_property_is_written_and_the_palette_stays() {
    let plain = written(&[(0, &[(0, Value::Number(1.0), None)])]);
    for file in [plain, excel("excel-04-palette-57.xls")] {
        let saved = edited(&file, |editor| set(editor, "A1", &full()));
        assert_eq!(styles(&saved, 0)[&(0, 0)], full());
        assert_eq!(globals(&saved, PALETTE), globals(&file, PALETTE));
        let last = globals(&saved, XF).pop().unwrap();
        assert_ne!(u16_of(&last, 0), 0, "the Font of Normal");
        // The checksum counts the new records.
        let crc = globals(&saved, XF_CRC).pop().unwrap();
        assert_eq!(u16_of(&crc, 14), globals(&saved, XF).len());
        for kind in [FONT, FORMAT, XF] {
            let (before, after) = (globals(&file, kind), globals(&saved, kind));
            assert_eq!(after[..before.len()], before, "{kind:X}");
            assert_eq!(after.len(), before.len() + 1, "{kind:X}");
        }
    }
    // Only the colour of the text, over the Font of Normal.
    let red = style(|s| s.font.color = Some(Color::rgb(201, 2, 3)));
    let file = written(&[(0, &[(0, Value::Number(1.0), None)])]);
    let saved = edited(&file, |editor| set(editor, "A1", &red));
    assert_eq!(styles(&saved, 0)[&(0, 0)], red);
    // [MS-XLS] 2.5.161: for the programs that do not read `XFExt`, the nearest
    // one, here entry 2 of the palette, a pure red.
    let near = style(|s| s.fill = Some(Color::rgb(254, 1, 0)));
    let saved = edited(&file, |editor| set(editor, "A1", &near));
    let last = globals(&saved, XF).pop().unwrap();
    assert_eq!(u16_of(&last, 18) & 0x7F, 8 + 2);
}

// Spec §9.6 (user decision, D12): a false flag, no underline, the baseline and
// `General` take away what the Cell has.
#[test]
fn neutral_values_take_away_what_an_xls_cell_has() {
    let file = written(&[(0, &[(0, Value::Number(1.0), Some(full()))])]);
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
    let saved = edited(&file, |editor| set(editor, "A1", &neutral));
    let left = style(|s| {
        s.font.name = full().font.name;
        s.font.size = full().font.size;
        s.font.color = full().font.color;
        s.fill = full().fill;
        s.borders = full().borders;
    });
    assert_eq!(styles(&saved, 0)[&(0, 0)], left);
}

// Of a rotation and a vertical text, one field in the file, the last given
// wins; the edits add up in their order.
#[test]
fn a_rotation_and_a_vertical_text_replace_each_other_in_xls() {
    let turned = style(|s| s.rotation = Some(45));
    let vertical = style(|s| s.vertical_text = Some(true));
    let cell = |column, style| (column, Value::Number(1.0), Some(style));
    let file = written(&[(0, &[cell(0, turned.clone()), cell(1, vertical.clone())])]);
    let saved = edited(&file, |editor| {
        set(editor, "A1:C1", &bold());
        set(editor, "A1", &vertical);
        set(editor, "B1:C1", &vertical);
        set(editor, "B1:C1", &turned);
    });
    let found = styles(&saved, 0);
    let look = |column| {
        let style = &found[&(0, column)];
        (style.rotation, style.vertical_text, style.font.bold)
    };
    assert_eq!(look(0), (None, Some(true), Some(true)));
    assert_eq!(look(1), (Some(45), None, Some(true)));
    assert_eq!(look(2), (Some(45), None, Some(true)));
}

/// The properties of the `XFExt` of each XF ([MS-XLS] 2.4.355), by type.
fn exts(file: &[u8]) -> BTreeMap<usize, BTreeMap<usize, Vec<u8>>> {
    let mut found = BTreeMap::new();
    for data in globals(file, XF_EXT) {
        let (count, mut at) = (u16_of(&data, 18), 20);
        let of: &mut BTreeMap<_, _> = found.entry(u16_of(&data, 14)).or_default();
        for _ in 0..count {
            let size = u16_of(&data, at + 2);
            of.insert(u16_of(&data, at), data[at + 4..at + size].to_vec());
            at += size;
        }
    }
    found
}

/// The XF of the Cells at `row` in the records of the first Sheet with them.
fn xf_of(file: &[u8], row: usize, column: usize) -> usize {
    let mut records = records(file).into_iter();
    let cell = records.find_map(|(_, kind, data)| {
        let (first, size) = match kind {
            0x0006 | 0x00FD | 0x0201 | 0x0203 | 0x0205 | 0x027E => (u16_of(&data, 2), 0),
            MUL_BLANK => (u16_of(&data, 2), 2),
            0x00BD => (u16_of(&data, 2), 6),
            _ => return None,
        };
        let last = if size == 0 {
            first
        } else {
            u16_of(&data, data.len() - 2)
        };
        let there = u16_of(&data, 0) == row && (first..=last).contains(&column);
        there.then(|| u16_of(&data, 4 + (column.saturating_sub(first)) * size))
    });
    cell.unwrap()
}

// Spec §9.6 (user decision, D24): the whole Style of the Cell is copied, also
// what cellstream does not read, as the gradient that Excel wrote in B6; a new
// fill replaces it.
#[test]
fn a_gradient_stays_until_a_new_fill() {
    const GRADIENT: usize = 6;
    let file = excel("xf-ext/cells.xls");
    let gradient = exts(&file)[&xf_of(&file, 5, 1)][&GRADIENT].clone();
    let filled = style(|s| s.fill = Some(Color::rgb(1, 2, 3)));
    let saved = edited(&file, |editor| {
        set(editor, "B6", &bold());
        set(editor, "B2", &filled);
    });
    let xf = xf_of(&saved, 5, 1);
    assert_ne!(xf, xf_of(&file, 5, 1));
    assert_eq!(exts(&saved)[&xf][&GRADIENT], gradient);
    let again = edited(&saved, |editor| set(editor, "B6", &filled));
    assert_eq!(exts(&again)[&xf_of(&again, 5, 1)].get(&GRADIENT), None);
    let found = &styles(&again, 0)[&(5, 1)];
    assert_eq!((found.fill, found.font.bold), (filled.fill, Some(true)));
}

// Spec §9.2, §9.6: the `XFExt` records that Excel does not count, without a
// good `XFCRC`, do not come back with that of a new Style; the other Cells
// stay as they were.
#[test]
fn the_ext_records_that_do_not_count_do_not_come_back() {
    let exact = Color::rgb(1, 2, 3);
    let filled = style(|s| s.fill = Some(exact));
    for name in ["cells", "count", "crc", "no-crc", "ext-first"] {
        let file = excel(&format!("xf-ext/{name}.xls"));
        let mut expected = styles(&file, 0);
        for given in [filled.clone(), bold()] {
            let saved = edited(&file, |editor| set(editor, "H40", &given));
            let mut found = styles(&saved, 0);
            assert_eq!(found.remove(&(39, 7)), Some(given), "{name}");
            expected.remove(&(39, 7));
            assert_eq!(found, expected, "{name}");
            let before = globals(&file, XF).len();
            assert_eq!(globals(&saved, XF).len(), before + 1, "{name}");
        }
    }
}

// Spec §9.6 (user decisions, D9, D11): the Cells that are not there are made
// from the Style of their row or column, adjacent ones in a `MulBlank`;
// `clear_style` makes none, and leads to the default.
#[test]
fn missing_cells_of_an_xls_are_made_with_the_style() {
    let red = style(|s| s.fill = Some(Color::rgb(255, 0, 0)));
    let italic = style(|s| s.font.italic = Some(true));
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    let ids = [&red, &italic].map(|s| writer.add_style(s.clone()).unwrap());
    writer.start_sheet("Data", &[(1, 20.0)]).unwrap();
    let cells = [(0, ids[0]), (4, ids[1])];
    let cells = cells.map(|(column, id)| (column, CellInput::new(1.0).with_style(id)));
    writer.add_row(0, cells, None).unwrap();
    writer.add_row(2, [(0, CellInput::new(2.0))], None).unwrap();
    let file = writer.finish().unwrap();
    let (red_xf, italic_xf) = (xf_of(&file, 0, 0), xf_of(&file, 0, 4));
    let file = patched(&file, |kind, data| match kind {
        // [MS-XLS] 2.4.53 and 2.4.221: column B is red, row 3 italic.
        COL_INFO => data[6..8].copy_from_slice(&u16::try_from(red_xf).unwrap().to_le_bytes()),
        ROW if u16_of(data, 0) == 2 => {
            data[12] |= 0x80;
            let xf = u16::try_from(italic_xf | u16_of(data, 14) & 0xF000).unwrap();
            data[14..16].copy_from_slice(&xf.to_le_bytes());
        }
        _ => {}
    });
    let saved = edited(&file, |editor| {
        set(editor, "A2:C4", &bold());
        editor.clear_style("C3:F9".parse().unwrap()).unwrap();
        editor.clear_style("E1".parse().unwrap()).unwrap();
        editor.set_cell(8, 1, CellInput::new(3.0)).unwrap();
        editor.set_cell(8, 3, CellInput::new(3.0)).unwrap();
    });
    assert_cell_tables(&saved);
    let found = styles(&saved, 0);
    let both = |style: &Style| {
        let mut both = style.clone();
        both.font.bold = Some(true);
        both
    };
    let plain = Style::default();
    let expected: Styles = [
        ((0, 0), red.clone()),
        ((0, 4), plain.clone()),
        ((1, 0), bold()),
        ((1, 1), both(&red)),
        ((1, 2), bold()),
        // A3 was there, with the default Style and not that of its row.
        ((2, 0), bold()),
        ((2, 1), both(&italic)),
        ((3, 0), bold()),
        ((3, 1), both(&red)),
        ((8, 1), red),
        ((8, 3), plain),
    ]
    .into();
    assert_eq!(found, expected);
    // Made, then cleared: blanks with the default format, no Cells for the
    // Reader.
    assert_eq!((xf_of(&saved, 2, 2), xf_of(&saved, 3, 2)), (15, 15));
    let blanks = records(&saved).into_iter().filter(|r| r.1 == MUL_BLANK);
    assert_eq!(blanks.count(), 3);
}

// Spec §9.6: what a record of the file already says is not added again, so a
// Workbook edited over and over does not grow.
#[test]
fn equal_records_are_not_added_again() {
    let file = written(&[(0, &[(0, Value::Number(1.0), None)])]);
    let change = |editor: &mut Xls| {
        set(editor, "A1:C3", &full());
        let date = Date::new(2026, 12, 29).unwrap();
        editor.set_cell(5, 0, CellInput::new(date)).unwrap();
    };
    let once = edited(&file, change);
    let twice = edited(&once, change);
    assert_eq!(records(&once), records(&twice));
}

// Spec §9.6 (user decision, D8): a date takes the default Number Format of its
// type only where that of the Cell does not show it, or none is given.
#[test]
fn a_date_in_xls_takes_the_default_format_where_the_cell_shows_none() {
    let formats = [
        "General",
        "0.00",
        "yyyy-mm-dd",
        "h:mm",
        "yyyy-mm-dd",
        "[h]:mm",
    ];
    let styled = |format: &str| {
        style(|s| {
            s.font.italic = Some(true);
            s.number_format = Some(format.to_owned());
        })
    };
    let cells: Vec<_> = formats
        .iter()
        .zip(0..)
        .map(|(format, column)| (column, Value::Number(1.0), Some(styled(format))))
        .collect();
    let file = written(&[(0, &cells)]);
    let date = Date::new(2026, 12, 28).unwrap();
    let time = DateTime::new(date, 6, 30, 0, 0).unwrap();
    let span = Duration::from_micros(90_000_000_000);
    let values = [
        Value::Date(date),
        Value::DateTime(time),
        Value::Date(date),
        Value::Date(date),
        Value::Duration(span),
        Value::Duration(span),
    ];
    let given = style(|s| s.number_format = Some("0".into()));
    let saved = edited(&file, |editor| {
        for (value, column) in values.iter().zip(0..) {
            let cell = CellInput::new(value.clone());
            editor.set_cell(0, column, cell).unwrap();
        }
        let id = editor.add_style(&given).unwrap();
        let cell = CellInput::new(date).with_style(id);
        editor.set_cell(1, 0, cell).unwrap();
        let id = editor.add_style(&bold()).unwrap();
        let cell = CellInput::new(date).with_style(id);
        editor.set_cell(1, 1, cell).unwrap();
        editor.set_cell(1, 2, CellInput::new(date)).unwrap();
        set(editor, "C2", &given);
    });
    let found = styles(&saved, 0);
    let shown = |row, column| {
        let format = &found[&(row, column)].number_format;
        format.clone().unwrap_or_default()
    };
    let first: Vec<_> = (0..6).map(|column| shown(0, column)).collect();
    let expected = [
        "m/d/yyyy",
        "m/d/yyyy h:mm",
        "yyyy-mm-dd",
        "m/d/yyyy",
        "[h]:mm:ss",
        "[h]:mm",
    ];
    assert_eq!(first, expected);
    assert!((0..6).all(|column| found[&(0, column)].font.italic == Some(true)));
    let second: Vec<_> = (0..3).map(|column| shown(1, column)).collect();
    assert_eq!(second, ["0", "m/d/yyyy", "0"]);
    assert_eq!(found[&(1, 1)].font.bold, Some(true));
    let row = first_row(&saved);
    assert_eq!(row, values.map(|value| format!("{value:?}")));
}

/// The Values of the first row of the first Sheet.
fn first_row(file: &[u8]) -> Vec<String> {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    row.cells()
        .map(|(_, c)| format!("{:?}", c.value()))
        .collect()
}

// Spec §9.6: in the Date System of the file; a date before its first one comes
// at once.
#[test]
fn a_date_is_written_in_the_date_system_of_the_xls() {
    for (name, first, before) in [
        ("dates-1904.xls", (1904, 1, 1), (1903, 12, 31)),
        ("dates-1900.xls", (1900, 1, 1), (1899, 12, 31)),
    ] {
        let file = excel(name);
        let day = |(year, month, day)| Date::new(year, month, day).unwrap();
        for date in [day(first), day((2026, 12, 28))] {
            let saved = edited(&file, |editor| {
                editor.set_cell(0, 0, CellInput::new(date)).unwrap();
            });
            let value = format!("{:?}", Value::Date(date));
            assert_eq!(first_row(&saved)[0], value, "{name}");
        }
        let mut editor = Editor::open(Cursor::new(file), EditOptions::default()).unwrap();
        let cell = CellInput::new(day(before));
        let error = editor.set_cell(0, 0, cell).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{name}");
    }
}

// Spec §9.6: the runs of a new Rich Text take what they do not say from the
// Font that the Cell ends with.
#[test]
fn a_new_rich_text_follows_the_style_of_its_xls_cell() {
    let mut italic = Font::default();
    italic.italic = Some(true);
    let rich = RichText::new([TextRun::new("a"), TextRun::new("b").with_font(italic)]);
    let file = written(&[(0, &[(0, Value::Number(1.0), None)])]);
    let saved = edited(&file, |editor| {
        editor.set_cell(0, 0, CellInput::new(&rich)).unwrap();
        set(editor, "A1", &style(|s| s.font.size = Some(8.0)));
    });
    // The two new Fonts: that of the Cell and that of the second run.
    let fonts = globals(&saved, FONT);
    let new = &fonts[globals(&file, FONT).len()..];
    let look: Vec<_> = new.iter().map(|f| (u16_of(f, 0), f[2] & 2 != 0)).collect();
    assert_eq!(look, [(160, false), (160, true)]);
}

// Spec §9.6: errors on the Style and the range come at once, those that count
// the records of the file in `save`.
#[test]
fn styles_that_an_xls_cannot_take_are_refused() {
    let file = written(&[(0, &[(0, Value::Number(1.0), None)])]);
    let open = || {
        let source = Cursor::new(file.clone());
        Editor::open(source, EditOptions::default()).unwrap()
    };
    let mut editor = open();
    let a1 = "A1".parse().unwrap();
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
        (
            style(|s| s.font.name = Some("n".repeat(32))),
            ErrorKind::LimitExceeded,
        ),
    ] {
        assert_eq!(editor.set_style(a1, &style).unwrap_err().kind(), kind);
        assert_eq!(editor.add_style(&style).unwrap_err().kind(), kind);
    }
    for range in ["A1:A65537", "A1:IW1"] {
        let range = range.parse().unwrap();
        for error in [
            editor.set_style(range, &bold()).unwrap_err(),
            editor.clear_style(range).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::LimitExceeded);
            assert_eq!(error.location().sheet(), Some("Data"));
        }
    }
    let id = editor.add_style(&bold()).unwrap();
    let mut other = open();
    for known in [false, true] {
        if known {
            other.add_style(&Style::default()).unwrap();
        }
        let cell = CellInput::new(1.0).with_style(id);
        let error = other.set_cell(0, 0, cell).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
    let same = other.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(records(&same), records(&file));

    // [MS-XLS] 2.4.126, 2.4.122 and 2.1.7.20.3: how many of each.
    let format = |n: u16| style(|s| s.number_format = Some(format!("\"{n}\"0")));
    let font = |n: u16| style(|s| s.font.size = Some(30.0 + f64::from(n) / 20.0));
    for (kind, most) in [(FORMAT, 218), (FONT, 510)] {
        let with_new = |count: usize| {
            let mut editor = open();
            for n in 0..u16::try_from(count).unwrap() {
                let style = if kind == FONT { font(n) } else { format(n) };
                set(&mut editor, &format!("A{}", n + 1), &style);
            }
            editor.save(Vec::new(), SaveOptions::default())
        };
        let free = most - globals(&file, kind).len();
        let saved = with_new(free).unwrap();
        assert_eq!(globals(&saved, kind).len(), most);
        let error = with_new(free + 1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{error}");
        let at = error.location();
        let last = u32::try_from(free).unwrap();
        assert_eq!(
            (at.sheet(), at.row(), at.column()),
            (Some("Data"), Some(last), Some(0))
        );
    }
}

// Spec §9.6: a Cell, a row or a column that points past the cell formats would
// take a new one, also on a Sheet without changes.
#[test]
fn an_xls_cell_past_the_cell_formats_refuses_new_ones() {
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    for name in ["One", "Two"] {
        writer.start_sheet(name, &[(3, 20.0)]).unwrap();
        writer
            .add_row(0, [(0, CellInput::new(1.5e300))], None)
            .unwrap();
    }
    let file = writer.finish().unwrap();
    // The last record of its kind is that of "Two".
    for (wanted, at) in [(0x0203, 4), (COL_INFO, 6), (ROW, 14)] {
        let mut left = records(&file).iter().filter(|r| r.1 == wanted).count();
        let broken = patched(&file, |kind, data| {
            if kind != wanted {
                return;
            }
            left -= 1;
            if left == 0 {
                data[at..at + 2].copy_from_slice(&900_u16.to_le_bytes());
                if kind == ROW {
                    data[12] |= 0x80;
                }
            }
        });
        for sheet in ["One", "Two"] {
            let source = Cursor::new(broken.clone());
            let mut editor = Editor::open(source, EditOptions::default()).unwrap();
            editor.select_sheet(sheet).unwrap();
            set(&mut editor, "B9", &bold());
            let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
            assert_eq!(error.location().sheet(), Some("Two"), "{error}");
        }
        // Without new records nothing happens to it.
        edited(&broken, |editor| {
            editor.set_cell(0, 0, CellInput::new(2.0)).unwrap();
            editor.clear_style("A1".parse().unwrap()).unwrap();
        });
    }
}

/// The Cells of a Sheet as text, with their Styles; `None` for a Sheet that
/// cannot be read.
fn cells(file: &[u8], sheet: usize) -> Option<BTreeMap<(u32, u16), (String, Style)>> {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).ok()?;
    reader.select_sheet(sheet).ok()?;
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().ok()? {
        for (column, cell) in row.cells() {
            let text = format!("{:?} {:?}", cell.value(), cell.formula());
            cells.push(((row.index(), column), text, cell.style()));
        }
    }
    let styled = |(at, text, id)| (at, (text, reader.style(id).cloned().unwrap_or_default()));
    Some(cells.into_iter().map(styled).collect())
}

// Spec §9.6: in every xls of Excel and of the corpus some Cells take a Style,
// and every other one, with every Value and Formula, stays as it is.
#[test]
fn the_other_cells_of_every_xls_keep_their_styles() {
    let color = Color::rgb(0x12, 0x34, 0x56);
    let given = style(|s| {
        s.fill = Some(color);
        s.font.color = Some(color);
        s.indent = Some(18);
    });
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/files");
    let mut paths = files(&fixture(""), &["xls", "xlt"]);
    paths.extend(files(&corpus, &["xls", "xlt"]));
    let changed = parallel::map(&paths, |path| {
        let file = fs::read(path).unwrap();
        // A big one takes long.
        if file.len() > 2_000_000 {
            return false;
        }
        let source = Cursor::new(file.clone());
        let Ok(mut editor) = Editor::open(source, EditOptions::default()) else {
            return false;
        };
        let worksheet = |s: &SheetInfo| s.kind() == SheetKind::Worksheet;
        let Some(sheet) = editor.sheets().iter().position(worksheet) else {
            return false;
        };
        let Some(before) = cells(&file, sheet) else {
            return false;
        };
        editor.select_sheet(sheet).unwrap();
        set(&mut editor, "A1:B40", &given);
        let options = SaveOptions::default().remove_password(true);
        let saved = match editor.save(Vec::new(), options) {
            Ok(saved) => saved,
            Err(error) => {
                assert_eq!(
                    error.kind(),
                    ErrorKind::Corrupt,
                    "{}: {error}",
                    path.display()
                );
                return false;
            }
        };
        let after = cells(&saved, sheet).unwrap();
        for row in 0..40 {
            for at in [(row, 0), (row, 1)] {
                let (text, style) = &after[&at];
                let name = path.display();
                let look = (style.fill, style.font.color, style.indent);
                assert_eq!(
                    look,
                    (given.fill, given.font.color, given.indent),
                    "{name} {at:?}"
                );
                let old = before.get(&at).map_or("Empty None", |old| &old.0);
                assert_eq!(text, old, "{name} {at:?}");
            }
        }
        let outside = |at: &(u32, u16)| at.0 >= 40 || at.1 >= 2;
        let others = |cells: BTreeMap<_, _>| -> Vec<_> {
            cells.into_iter().filter(|(at, _)| outside(at)).collect()
        };
        assert!(others(after) == others(before), "{}", path.display());
        true
    });
    let changed = changed.into_iter().filter(|changed| *changed).count();
    assert!(changed > 40, "{changed}");
    if corpus.is_dir() {
        assert!(changed > 400, "{changed}");
    }
}

// Spec §9.6, §10: a range is kept as such, and its Cells are written one after
// the other; the changes are in the Memory Budget.
#[test]
fn a_long_range_of_an_xls_takes_no_memory() {
    let file = written(&[(0, &[(0, Value::Number(1.0), None)])]);
    let open = |budget| {
        let options = EditOptions::default().memory_budget(budget);
        Editor::open(Cursor::new(file.clone()), options).unwrap()
    };
    let mut editor = open(16 << 20);
    set(&mut editor, "A1:IV65536", &bold());
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    let mut reader =
        cellstream::xls::Reader::open(Cursor::new(saved), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut found = 0;
    while let Some(row) = reader.next_row().unwrap() {
        found += row.cells().count();
    }
    assert_eq!(found, 65_536 * 256);

    let mut editor = open(1 << 20);
    let a1 = "A1".parse().unwrap();
    let error = (0..100_000).find_map(|_| editor.set_style(a1, &bold()).err());
    assert_eq!(error.unwrap().kind(), ErrorKind::MemoryBudgetExceeded);
}
