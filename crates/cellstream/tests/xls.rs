//! Streaming Write of xls through the facade, read back with the `cfb`
//! crate and a small BIFF8 decoder written for the tests ([MS-XLS] 2.4).
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "the decoder helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use cellstream::{
    ArrayKind, Border, BorderStyle, Borders, CellInput, CellRange, Color, Date, DateTime, Diagonal,
    DiagonalDirection, DocumentProperties, Duration, ErrorKind, ErrorValue, Format, HAlign,
    ReadOptions, Reader, Style, StyleFidelity, Timestamp, Value, WriteOptions, Writer,
};

#[path = "common/cells.rs"]
#[expect(dead_code, reason = "only the Cells to write here")]
mod cells;
#[path = "common/xls_records.rs"]
mod xls_records;

use crate::soffice::Soffice;
use cells::cells;
use xls_records::split_records;

// ---------------------------------------------------------------- decoder

/// One record: offset, type and data.
type RawRecord = (usize, u16, Vec<u8>);

const BOF: u16 = 0x0809;
const EOF: u16 = 0x000A;
const SST: u16 = 0x00FC;
const CONTINUE: u16 = 0x003C;
const EXT_SST: u16 = 0x00FF;
const BOUND_SHEET8: u16 = 0x0085;
const INDEX: u16 = 0x020B;
const DB_CELL: u16 = 0x00D7;
const DEF_COL_WIDTH: u16 = 0x0055;
const NUMBER: u16 = 0x0203;
const LABEL_SST: u16 = 0x00FD;
const BOOL_ERR: u16 = 0x0205;
const BLANK: u16 = 0x0201;
const RK: u16 = 0x027E;
const MUL_RK: u16 = 0x00BD;
const MUL_BLANK: u16 = 0x00BE;
const XF: u16 = 0x00E0;
const XF_CRC: u16 = 0x087C;
const XF_EXT: u16 = 0x087D;
const COL_INFO: u16 = 0x007D;
const MERGE_CELLS: u16 = 0x00E5;
const DIMENSIONS: u16 = 0x0200;
const FORMULA: u16 = 0x0006;
const ARRAY: u16 = 0x0221;
const STRING: u16 = 0x0207;
const SUP_BOOK: u16 = 0x01AE;
const EXTERN_SHEET: u16 = 0x0017;
const COUNTRY: u16 = 0x008C;

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn stream(file: &[u8], name: &str) -> Option<Vec<u8>> {
    let mut container = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    assert_eq!(container.version(), cfb::Version::V3);
    let mut data = Vec::new();
    container
        .open_stream(format!("/{name}"))
        .ok()?
        .read_to_end(&mut data)
        .unwrap();
    Some(data)
}

/// The strings of the SST, following the Continue records
/// ([MS-XLS] 2.4.265, 2.5.293).
fn shared_strings(records: &[RawRecord]) -> Vec<String> {
    let start = records.iter().position(|(_, k, _)| *k == SST).unwrap();
    let mut parts: Vec<&[u8]> = vec![&records[start].2[8..]];
    parts.extend(
        records[start + 1..]
            .iter()
            .take_while(|(_, k, _)| *k == CONTINUE)
            .map(|(_, _, d)| d.as_slice()),
    );
    let unique = u32_at(&records[start].2, 4);
    parts.reverse();
    let mut current = parts.pop().unwrap();
    let mut strings = Vec::new();
    for _ in 0..unique {
        if current.is_empty() {
            current = parts.pop().unwrap();
        }
        let count = usize::from(u16_at(current, 0));
        let mut high = current[2] & 1 == 1;
        current = &current[3..];
        let mut units = Vec::new();
        while units.len() < count {
            if current.is_empty() {
                current = parts.pop().unwrap();
                high = current[0] & 1 == 1;
                current = &current[1..];
            }
            if high {
                units.push(u16_at(current, 0));
                current = &current[2..];
            } else {
                units.push(u16::from(current[0]));
                current = &current[1..];
            }
        }
        strings.push(String::from_utf16(&units).unwrap());
    }
    strings
}

/// [MS-XLS] 2.5.217 `RkNumber`: bit 0 `fX100`, bit 1 `fInt`, then `num`.
fn rk_number(rk: u32) -> f64 {
    let num = if rk & 2 == 2 {
        f64::from(rk.cast_signed() >> 2)
    } else {
        f64::from_bits(u64::from(rk >> 2) << 34)
    };
    if rk & 1 == 1 { num / 100.0 } else { num }
}

/// A cell read back.
#[derive(Debug, Clone, PartialEq)]
enum ReadCell {
    Number(f64),
    String(String),
    Bool(bool),
    Error(u8),
    Blank,
}

/// A Workbook read back: sheet names, and per sheet the cells with their XF.
struct Book {
    globals: Vec<RawRecord>,
    sheets: Vec<(String, Vec<RawRecord>)>,
    cells: Vec<BTreeMap<(u16, u16), (ReadCell, u16)>>,
    stream: Vec<u8>,
}

impl Book {
    fn read(file: &[u8]) -> Self {
        let stream = stream(file, "Workbook").expect("a Workbook stream");
        let all = split_records(&stream);
        // [MS-XLS] 2.1.7.20.3: the Globals Substream comes first.
        assert_eq!(all[0].1, BOF);
        assert_eq!(u16_at(&all[0].2, 2), 0x0005);
        let end = all.iter().position(|(_, k, _)| *k == EOF).unwrap();
        let globals = all[..=end].to_vec();
        let strings = shared_strings(&globals);
        let mut sheets = Vec::new();
        let mut cells = Vec::new();
        for (_, kind, data) in &globals {
            if *kind != BOUND_SHEET8 {
                continue;
            }
            let position = u32_at(data, 0) as usize;
            let count = usize::from(data[6]);
            assert_eq!(data[7], 1, "names are written double-byte");
            let units: Vec<u16> = (0..count).map(|i| u16_at(data, 8 + 2 * i)).collect();
            let name = String::from_utf16(&units).unwrap();
            // BoundSheet8.lbPlyPos points at the BOF of the sheet.
            let first = all
                .iter()
                .position(|(at, _, _)| *at == position)
                .expect("lbPlyPos on a record");
            assert_eq!(all[first].1, BOF);
            assert_eq!(u16_at(&all[first].2, 2), 0x0010);
            let last = first + all[first..].iter().position(|(_, k, _)| *k == EOF).unwrap();
            let sheet = all[first..=last].to_vec();
            let mut map = BTreeMap::new();
            for (_, kind, data) in &sheet {
                let key = || (u16_at(data, 0), u16_at(data, 2));
                let xf = || u16_at(data, 4);
                if [MUL_RK, MUL_BLANK].contains(kind) {
                    // [MS-XLS] 2.4.175, 2.4.174: an entry per column from
                    // colFirst to colLast.
                    let (row, first) = key();
                    let (entries, last) = data[4..].split_at(data.len() - 6);
                    let size = if *kind == MUL_RK { 6 } else { 2 };
                    let entries = entries.chunks_exact(size);
                    assert_eq!(entries.remainder().len(), 0);
                    assert!(entries.len() >= 2);
                    assert_eq!(usize::from(u16_at(last, 0) - first) + 1, entries.len());
                    for (column, entry) in (first..).zip(entries) {
                        let value = if *kind == MUL_RK {
                            ReadCell::Number(rk_number(u32_at(entry, 2)))
                        } else {
                            ReadCell::Blank
                        };
                        map.insert((row, column), (value, u16_at(entry, 0)));
                    }
                    continue;
                }
                let value = match *kind {
                    RK => ReadCell::Number(rk_number(u32_at(data, 6))),
                    NUMBER => ReadCell::Number(f64::from_le_bytes(data[6..14].try_into().unwrap())),
                    LABEL_SST => ReadCell::String(strings[u32_at(data, 6) as usize].clone()),
                    BOOL_ERR if data[7] == 0 => ReadCell::Bool(data[6] == 1),
                    BOOL_ERR => ReadCell::Error(data[6]),
                    BLANK => ReadCell::Blank,
                    _ => continue,
                };
                map.insert(key(), (value, xf()));
            }
            sheets.push((name, sheet));
            cells.push(map);
        }
        Self {
            globals,
            sheets,
            cells,
            stream,
        }
    }

    fn cell(&self, sheet: usize, row: u16, column: u16) -> Option<ReadCell> {
        self.cells[sheet]
            .get(&(row, column))
            .map(|(v, _)| v.clone())
    }

    /// The data of the XF record of a cell.
    fn xf(&self, sheet: usize, row: u16, column: u16) -> Vec<u8> {
        let index = self.cells[sheet][&(row, column)].1;
        let xfs: Vec<&Vec<u8>> = self
            .globals
            .iter()
            .filter(|(_, k, _)| *k == XF)
            .map(|(_, _, d)| d)
            .collect();
        xfs[usize::from(index)].clone()
    }

    fn sheet_records(&self, sheet: usize, kind: u16) -> Vec<Vec<u8>> {
        self.sheets[sheet]
            .1
            .iter()
            .filter(|(_, k, _)| *k == kind)
            .map(|(_, _, d)| d.clone())
            .collect()
    }
}

/// A dump of the structure: one line per record, cell records counted.
fn dump(file: &[u8]) -> String {
    let stream = stream(file, "Workbook").unwrap();
    let mut lines = Vec::new();
    for (_, kind, data) in split_records(&stream) {
        let name = match kind {
            0x0809 => "BOF",
            0x000A => "EOF",
            0x00E1 => "InterfaceHdr",
            0x00C1 => "Mms",
            0x00E2 => "InterfaceEnd",
            0x005C => "WriteAccess",
            0x0042 => "CodePage",
            0x0161 => "DSF",
            0x013D => "RRTabId",
            0x0019 => "WinProtect",
            0x0012 => "Protect",
            0x0013 => "Password",
            0x01AF => "Prot4Rev",
            0x01BC => "Prot4RevPass",
            0x003D => "Window1",
            0x0040 => "Backup",
            0x008D => "HideObj",
            0x0022 => "Date1904",
            0x000E => "CalcPrecision",
            0x01B7 => "RefreshAll",
            0x00DA => "BookBool",
            0x0031 => "Font",
            0x041E => "Format",
            0x00E0 => "XF",
            0x0293 => "Style",
            0x0092 => "Palette",
            0x0160 => "UsesELFs",
            0x0085 => "BoundSheet8",
            0x008C => "Country",
            0x00FC => "SST",
            0x003C => "Continue",
            0x00FF => "ExtSST",
            0x020B => "Index",
            0x000D => "CalcMode",
            0x000C => "CalcCount",
            0x000F => "CalcRefMode",
            0x0011 => "CalcIter",
            0x0010 => "CalcDelta",
            0x005F => "CalcSaveRecalc",
            0x002A => "PrintRowCol",
            0x002B => "PrintGrid",
            0x0082 => "GridSet",
            0x0080 => "Guts",
            0x0225 => "DefaultRowHeight",
            0x0081 => "WsBool",
            0x0014 => "Header",
            0x0015 => "Footer",
            0x0083 => "HCenter",
            0x0084 => "VCenter",
            0x00A1 => "Setup",
            0x0055 => "DefColWidth",
            0x007D => "ColInfo",
            0x0200 => "Dimensions",
            0x0208 => "Row",
            0x00D7 => "DBCell",
            0x0201 => "Blank",
            0x0203 => "Number",
            0x027E => "RK",
            0x00FD => "LabelSst",
            0x0205 => "BoolErr",
            0x023E => "Window2",
            0x00E5 => "MergeCells",
            other => panic!("unexpected record {other:#06x}"),
        };
        lines.push(format!("{name} {}", data.len()));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------- helpers

fn writer() -> Writer<Vec<u8>> {
    Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap()
}

fn formula<'a>(text: &'a str, value: Value<'a>) -> [(u16, CellInput<'a>); 1] {
    [(0, CellInput::new(value).with_formula(text))]
}

fn filled() -> Style {
    let mut style = Style::default();
    style.fill = Some(Color::rgb(0x12, 0x34, 0x56));
    style.borders = Borders::all(BorderStyle::Thin, None);
    style
}

fn date(y: u16, m: u8, d: u8) -> Date {
    Date::new(y, m, d).unwrap()
}

// ---------------------------------------------------------------- tests

// Spec §9.2: Number in [MS-XLS] 2.4.180 Number, String in 2.4.149
// LabelSst, Bool and Error Value in 2.4.24 BoolErr.
#[test]
fn values_are_written_as_their_records() {
    let mut w = writer();
    w.start_sheet("Values", &[]).unwrap();
    w.add_row(
        0,
        cells([
            (0, Value::Number(1.5)),
            (1, Value::String("è € 日本語 😀")),
            (2, Value::Bool(true)),
            (3, Value::Error(ErrorValue::Div0)),
            (4, Value::String("")),
            (5, Value::Number(-0.0)),
            (6, Value::Empty),
        ]),
        None,
    )
    .unwrap();
    w.add_row(
        2,
        cells([
            (0, Value::Error(ErrorValue::GettingData)),
            (1, Value::Error(ErrorValue::Other("#N/A".into()))),
        ]),
        None,
    )
    .unwrap();
    let book = Book::read(&w.finish().unwrap());
    assert_eq!(book.sheets[0].0, "Values");
    assert_eq!(book.cell(0, 0, 0), Some(ReadCell::Number(1.5)));
    assert_eq!(
        book.cell(0, 0, 1),
        Some(ReadCell::String("è € 日本語 😀".into()))
    );
    assert_eq!(book.cell(0, 0, 2), Some(ReadCell::Bool(true)));
    assert_eq!(book.cell(0, 0, 3), Some(ReadCell::Error(0x07)));
    // Spec §9.2: the empty String is written as an empty Cell; without a
    // Style nothing is written.
    assert_eq!(book.cell(0, 0, 4), None);
    // [MS-XLS] 2.5.342: never negative zero.
    let Some(ReadCell::Number(zero)) = book.cell(0, 0, 5) else {
        panic!()
    };
    assert_eq!(zero.to_bits(), 0.0_f64.to_bits());
    // An Empty without Style writes nothing.
    assert_eq!(book.cell(0, 0, 6), None);
    assert_eq!(book.cell(0, 2, 0), Some(ReadCell::Error(0x2B)));
    assert_eq!(book.cell(0, 2, 1), Some(ReadCell::Error(0x2A)));
}

/// The Cell records of the only Sheet written with `rows`.
fn cell_records(rows: &[&[(u16, CellInput<'_>)]], style: &Style) -> Vec<(u16, Vec<u8>)> {
    let mut w = writer();
    let id = w.add_style(style.clone()).unwrap();
    w.start_sheet("S", &[]).unwrap();
    for (row, cells) in (0..).zip(rows) {
        w.add_row(row, cells.iter().cloned(), Some(id)).unwrap();
    }
    let book = Book::read(&w.finish().unwrap());
    let kinds = [NUMBER, RK, MUL_RK, BLANK, MUL_BLANK, LABEL_SST, FORMULA];
    book.sheets[0]
        .1
        .iter()
        .filter(|(_, kind, _)| kinds.contains(kind))
        .map(|(_, kind, data)| (*kind, data.clone()))
        .collect()
}

// Spec §9.2: a Number that an [MS-XLS] 2.5.217 RkNumber holds exactly is in
// a 2.4.220 RK, or with those beside it in a 2.4.175 MulRk; any other is in
// a 2.4.180 Number.
#[test]
fn numbers_take_the_smallest_record() {
    let number = |column, value: f64| (column, CellInput::new(value));
    let records = cell_records(
        &[
            &[
                number(0, 1.0),
                number(1, 1.5),
                number(2, -1.23),
                // A column without a Cell ends the run.
                number(4, -2.0),
                // So does a Number that no RkNumber holds.
                number(5, 0.1 + 0.2),
                number(6, 3.0),
                (7, CellInput::new("x")),
                (8, CellInput::new(5.0).with_formula("=2+3")),
                number(9, 4.0),
            ],
            // And the end of the row.
            &[number(10, 4.0)],
        ],
        &Style::default(),
    );
    let mut third = vec![0, 0, 5, 0, 15, 0];
    third.extend((0.1_f64 + 0.2).to_le_bytes());
    assert_eq!(
        records[..4],
        [
            (
                MUL_RK,
                vec![
                    0, 0, 0, 0, // rw, colFirst
                    15, 0, 0x06, 0, 0, 0, // 1: fInt
                    15, 0, 0, 0, 0xF8, 0x3F, // 1.5: the high bits of a double
                    15, 0, 0x17, 0xFE, 0xFF, 0xFF, // -1.23: -123, fInt, fX100
                    2, 0, // colLast
                ]
            ),
            (RK, vec![0, 0, 4, 0, 15, 0, 0xFA, 0xFF, 0xFF, 0xFF]),
            (NUMBER, third),
            (RK, vec![0, 0, 6, 0, 15, 0, 0x0E, 0, 0, 0]),
        ]
    );
    let kinds: Vec<u16> = records[4..].iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [LABEL_SST, FORMULA, RK, RK]);
}

// Spec §9.2: adjacent empty Cells with a Style are one [MS-XLS] 2.4.174
// MulBlank, each with its XF; one alone is a 2.4.20 Blank.
#[test]
fn adjacent_blanks_share_a_record() {
    let empty = |column| (column, CellInput::new(Value::Empty));
    let records = cell_records(&[&[empty(1), empty(2), empty(3), empty(5)]], &filled());
    let [(MUL_BLANK, many), (BLANK, one)] = records.as_slice() else {
        panic!("{records:?}")
    };
    let xf = &one[4..];
    assert_ne!(xf, [15, 0]);
    assert_eq!(one[..4], [0, 0, 5, 0]);
    assert_eq!(*many, [&[0, 0, 1, 0], xf, xf, xf, &[3, 0]].concat());
}

// Spec §9.2: whatever its record, a Number reads back with the same bits.
#[test]
fn numbers_read_back_bit_for_bit() {
    let limit = f64::from(1 << 29);
    let mut numbers = vec![
        0.0,
        limit - 1.0,
        limit,
        limit + 1.0,
        -limit,
        -limit - 1.0,
        (limit - 1.0) / 100.0,
        limit / 100.0,
        -limit / 100.0,
        (-limit - 1.0) / 100.0,
        1.0 / 3.0,
        0.1 + 0.2,
        0.001,
        -0.001,
        1.005,
        1e15 + 0.5,
        1e300,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        // The last bit an RkNumber holds of a double, and the next one.
        f64::from_bits(0x3FF0_0004_0000_0000),
        f64::from_bits(0x3FF0_0002_0000_0000),
    ];
    for n in -20_000..20_000 {
        let n = f64::from(n);
        // Not always the double nearest to the decimal, as sums give.
        numbers.extend([
            n / 100.0,
            n * 0.01,
            n / 1000.0,
            n / 64.0,
            n * 26_843.0 / 100.0,
        ]);
    }
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    for (row, chunk) in (0..).zip(numbers.chunks(256)) {
        let cells = (0..).zip(chunk.iter().map(|&n| CellInput::new(n)));
        w.add_row(row, cells, None).unwrap();
    }
    let file = w.finish().unwrap();
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut read = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (_, cell) in row.cells() {
            let Value::Number(n) = cell.value() else {
                panic!("{:?}", cell.value())
            };
            read.push(n.to_bits());
        }
    }
    // Spec §9.2: negative zero is written as zero.
    let written = numbers.iter().map(|n| (n + 0.0).to_bits());
    assert_eq!(read.len(), numbers.len());
    assert_eq!(read.into_iter().zip(written).find(|(r, w)| r != w), None);
}

// Spec §9.2: an Empty becomes a Blank only if its Style gives an XF other
// than XF 15, whatever its StyleId (decision of the user, #523 8.17 R51).
#[test]
fn an_empty_whose_style_gives_xf_15_writes_nothing() {
    let mut w = writer();
    let general = w
        .add_style({
            let mut s = Style::default();
            s.number_format = Some("General".into());
            s
        })
        .unwrap();
    w.start_sheet("S", &[]).unwrap();
    w.add_row(
        0,
        [(0, CellInput::new(1.0)), (1, CellInput::new(Value::Empty))],
        Some(general),
    )
    .unwrap();
    let book = Book::read(&w.finish().unwrap());
    // The Style is not the default one, but its XF is XF 15.
    assert_eq!(book.cells[0][&(0, 0)].1, 15);
    assert_eq!(book.cell(0, 0, 1), None);
}

// Spec §5.1: 1900 Date System and the default formats 14, 22, 46.
#[test]
fn dates_get_serials_and_default_formats() {
    let mut w = writer();
    w.start_sheet("Dates", &[]).unwrap();
    let noon = DateTime::new(date(2024, 2, 29), 12, 0, 0, 0).unwrap();
    w.add_row(
        0,
        cells([
            (0, Value::Date(date(1900, 3, 1))),
            (1, Value::DateTime(noon)),
            (2, Value::Duration(Duration::from_micros(-3_600_000_000))),
        ]),
        None,
    )
    .unwrap();
    let percent = w
        .add_style({
            let mut s = Style::default();
            s.number_format = Some("0.00%".into());
            s
        })
        .unwrap();
    w.add_row(
        1,
        [(0, CellInput::new(date(1900, 1, 1)).with_style(percent))],
        None,
    )
    .unwrap();
    let book = Book::read(&w.finish().unwrap());
    assert_eq!(book.cell(0, 0, 0), Some(ReadCell::Number(61.0)));
    assert_eq!(book.cell(0, 0, 1), Some(ReadCell::Number(45_351.5)));
    assert_eq!(book.cell(0, 0, 2), Some(ReadCell::Number(-1.0 / 24.0)));
    let format = |row, column| u16_at(&book.xf(0, row, column), 2);
    assert_eq!(format(0, 0), 14);
    assert_eq!(format(0, 1), 22);
    assert_eq!(format(0, 2), 46);
    // An explicit Number Format wins.
    assert_eq!(format(1, 0), 10);
}

// Spec §5.3, [MS-XLS] 2.4.353 XF and 2.4.188 Palette: an equal Style is
// the same StyleId, the row Style applies to Cells without one.
#[test]
fn styles_reach_the_xf_records() {
    let mut w = writer();
    let style = w.add_style(filled()).unwrap();
    let same = w.add_style(filled()).unwrap();
    assert_eq!(style, same);
    w.start_sheet("S", &[]).unwrap();
    // The row Style applies to Cells without one, Blank included.
    w.add_row(
        0,
        [(0, CellInput::new(1.0)), (1, CellInput::new(Value::Empty))],
        Some(style),
    )
    .unwrap();
    let file = w.finish().unwrap();
    let book = Book::read(&file);
    assert_eq!(book.cell(0, 0, 1), Some(ReadCell::Blank));
    let xf = book.xf(0, 0, 0);
    // fls solid, icvFore 8: the first palette slot holds the exact colour.
    assert_eq!(u32_at(&xf, 14) >> 26, 1);
    assert_eq!(u16_at(&xf, 18) & 0x7F, 8);
    let palette = book.globals.iter().find(|(_, k, _)| *k == 0x0092).unwrap();
    assert_eq!(&palette.2[2..6], &[0x12, 0x34, 0x56, 0]);
}

// Spec §5.3, §9.2 (#812): beyond the 56 colours of the palette, and above
// the 15 levels of indent of an XF record, the exact value is in an `XFExt`
// and the XF keeps the nearest one; also for a date, whose XF is derived.
#[test]
fn colours_and_indents_beyond_the_xf_read_back_exact() {
    let mut exact = Style::default();
    exact.font.color = Some(Color::rgb(1, 1, 200));
    exact.fill = Some(Color::rgb(2, 2, 200));
    let border = |blue| Some(Border::new(BorderStyle::Thin, Some(Color::rgb(3, 3, blue))));
    exact.borders.top = border(201);
    exact.borders.right = border(202);
    exact.borders.bottom = border(203);
    exact.borders.left = border(204);
    exact.borders.diagonal = border(205).map(|b| Diagonal::new(DiagonalDirection::Both, b));
    exact.h_align = Some(HAlign::Left);
    exact.indent = Some(40);
    // Nothing but the colour of the fill tells it from the first.
    let mut other = exact.clone();
    other.fill = Some(Color::rgb(2, 2, 199));

    for fidelity in [StyleFidelity::Approximate, StyleFidelity::Strict] {
        let options = WriteOptions::default().style_fidelity(fidelity);
        let mut w = Writer::create(Vec::new(), Format::Xls, options).unwrap();
        for i in 0..56 {
            let mut style = Style::default();
            style.fill = Some(Color::rgb(i * 4, 0, 0));
            w.add_style(style).unwrap();
        }
        let ids = [&exact, &other].map(|style| w.add_style(style.clone()).unwrap());
        w.start_sheet("S", &[]).unwrap();
        let day = date(2024, 1, 1);
        w.add_row(
            0,
            [
                (0, CellInput::new(1.0).with_style(ids[0])),
                (1, CellInput::new(1.0).with_style(ids[1])),
                (2, CellInput::new(day).with_style(ids[0])),
            ],
            None,
        )
        .unwrap();
        let file = w.finish().unwrap();

        let book = Book::read(&file);
        // Slot 0, black, is the nearest to every blue here.
        let xf = book.xf(0, 0, 0);
        assert_eq!(u16_at(&xf, 18) & 0x7F, 8);
        assert_eq!(xf[8] & 0x0F, 15);
        // [MS-XLS] 2.5.20 `fHasXFExt`: without it Excel takes the XFs with
        // the same data for one, with the colours of the last.
        assert_eq!((u32_at(&xf, 14) >> 25) & 1, 1);
        assert_eq!(xf, book.xf(0, 0, 1));
        // [MS-XLS] 2.1.7.20.3 XFS: at least 16 XFExt after the XFCRC, all
        // right after the XF records.
        let kinds: Vec<u16> = book.globals.iter().map(|&(_, kind, _)| kind).collect();
        let crc = kinds.iter().position(|&kind| kind == XF_CRC).unwrap();
        assert_eq!(kinds[crc - 1], XF);
        let extensions = kinds[crc + 1..].iter().take_while(|&&k| k == XF_EXT);
        assert_eq!(extensions.count(), 16 + 3);

        let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let ids: Vec<_> = {
            let row = reader.next_row().unwrap().unwrap();
            row.cells().map(|(_, cell)| cell.style()).collect()
        };
        for (id, expected) in ids.into_iter().zip([&exact, &other, &exact]) {
            let read = reader.style(id).unwrap();
            assert_eq!(read.font.color, expected.font.color);
            assert_eq!(read.fill, expected.fill);
            assert_eq!(read.borders, expected.borders);
            assert_eq!(read.indent, expected.indent);
        }
    }
}

// [MS-XLS] 2.4.354: an `XFCRC` exists only with an `XFExt`.
#[test]
fn a_workbook_within_the_xf_has_no_extension() {
    let mut w = writer();
    let mut style = filled();
    style.indent = Some(15);
    w.add_style(style).unwrap();
    w.start_sheet("S", &[]).unwrap();
    let book = Book::read(&w.finish().unwrap());
    let extension = |&(_, kind, _): &RawRecord| matches!(kind, XF_CRC | XF_EXT);
    assert!(!book.globals.iter().any(extension));
}

// Spec §12: a dump of the BIFF records ([MS-XLS] 2.1.7.20 Workbook
// stream), never of the bytes.
#[test]
fn structure_snapshot() {
    let mut w = Writer::create(
        Vec::new(),
        Format::Xls,
        WriteOptions::default().style_fidelity(StyleFidelity::Strict),
    )
    .unwrap();
    let bold = w
        .add_style({
            let mut s = Style::default();
            s.font.bold = Some(true);
            s.number_format = Some("0.000".into());
            s
        })
        .unwrap();
    w.start_sheet("First", &[(0, 20.0), (1, 0.0)]).unwrap();
    w.merge_cells(CellRange::new(0, 0, 0, 1).unwrap()).unwrap();
    w.add_row(0, [(0, CellInput::new("title").with_style(bold))], None)
        .unwrap();
    w.add_row(40, cells([(2, Value::Number(2.0))]), None)
        .unwrap();
    w.start_sheet("Second", &[]).unwrap();
    insta::assert_snapshot!(dump(&w.finish().unwrap()));
}

// [MS-XLS] 2.4.144, 2.4.78: the Index points at DefColWidth and at every
// DBCell, and each DBCell points back at the first Row of its block.
#[test]
fn index_and_db_cells_are_consistent() {
    let mut w = writer();
    w.start_sheet("Rows", &[]).unwrap();
    for row in (0..2000).step_by(3) {
        w.add_row(
            row,
            cells([(0, Value::Number(f64::from(row))), (7, Value::String("x"))]),
            None,
        )
        .unwrap();
    }
    let book = Book::read(&w.finish().unwrap());
    let index = &book.sheet_records(0, INDEX)[0];
    assert_eq!((u32_at(index, 4), u32_at(index, 8)), (0, 1999));
    let at = |offset: u32| u16_at(&book.stream, offset as usize);
    assert_eq!(at(u32_at(index, 12)), DEF_COL_WIDTH);
    let blocks = (index.len() - 16) / 4;
    // Rows 0 to 1998 every 3: every block of 32 rows has some, 0 to 62.
    assert_eq!(blocks, 63);
    for k in 0..blocks {
        let db = u32_at(index, 16 + 4 * k);
        assert_eq!(at(db), DB_CELL);
        let back = u32_at(&book.stream, db as usize + 4);
        assert_eq!(at(db - back), 0x0208, "first Row of block {k}");
    }
    assert_eq!(book.sheet_records(0, DB_CELL).len(), blocks);
    let dims = &book.sheet_records(0, DIMENSIONS)[0];
    assert_eq!(
        (
            u32_at(dims, 0),
            u32_at(dims, 4),
            u16_at(dims, 8),
            u16_at(dims, 10)
        ),
        (0, 1999, 0, 8)
    );
}

// Spec §5.4, §5.5: [MS-XLS] 2.4.53 ColInfo for the widths, 2.4.168
// MergeCells with at most 1026 ranges each.
#[test]
fn widths_and_merges() {
    let mut w = writer();
    w.start_sheet("S", &[(3, 15.5), (0, 0.0), (1, 8.43)])
        .unwrap();
    for i in 0..1100 {
        w.merge_cells(CellRange::new(i, 0, i, 1).unwrap()).unwrap();
    }
    let book = Book::read(&w.finish().unwrap());
    let col_infos = book.sheet_records(0, COL_INFO);
    let summary: Vec<(u16, u16, u16)> = col_infos
        .iter()
        .map(|d| (u16_at(d, 0), u16_at(d, 4), u16_at(d, 8)))
        .collect();
    assert_eq!(summary, [(0, 0, 0b11), (3, 4169, 0b10)]);
    let merges = book.sheet_records(0, MERGE_CELLS);
    assert_eq!(
        merges.iter().map(|d| u16_at(d, 0)).collect::<Vec<_>>(),
        [1026, 74]
    );
}

// [MS-XLS] 2.4.265 SST goes on in 2.4.58 Continue records, then 2.4.107
// ExtSST.
#[test]
fn long_strings_continue_and_ext_sst_is_written() {
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    let long = "€".repeat(32_767);
    for row in 0..300 {
        let text = format!("{row}-{long}");
        let text: String = text
            .chars()
            .take((20 + usize::try_from(row).unwrap() * 300).min(32_767))
            .collect();
        w.add_row(row, [(0, CellInput::new(text.as_str()))], None)
            .unwrap();
    }
    let book = Book::read(&w.finish().unwrap());
    assert!(book.globals.iter().any(|(_, k, _)| *k == CONTINUE));
    assert!(book.globals.iter().any(|(_, k, _)| *k == EXT_SST));
    for row in [0_u16, 1, 150, 299] {
        let Some(ReadCell::String(text)) = book.cell(0, row, 0) else {
            panic!()
        };
        assert!(text.starts_with(&format!("{row}-")));
    }
}

// Spec §9.2: `\x05SummaryInformation` only if there are properties.
#[test]
fn summary_information_only_with_properties() {
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    assert!(stream(&w.finish().unwrap(), "\u{5}SummaryInformation").is_none());
    let mut properties = DocumentProperties::default();
    properties.title = Some("Title".into());
    properties.created = Some(Timestamp::from_unix_seconds(0));
    let mut w = Writer::create(
        Vec::new(),
        Format::Xls,
        WriteOptions::default().properties(properties),
    )
    .unwrap();
    w.start_sheet("S", &[]).unwrap();
    let file = w.finish().unwrap();
    assert!(stream(&file, "\u{5}SummaryInformation").is_some());
}

// Spec §2: the same input, the same bytes.
#[test]
fn output_is_deterministic() {
    let make = || {
        let mut w = writer();
        w.start_sheet("S", &[(0, 12.0)]).unwrap();
        w.add_row(
            0,
            cells([(0, Value::String("a")), (1, Value::Number(1.0))]),
            None,
        )
        .unwrap();
        w.finish().unwrap()
    };
    assert_eq!(make(), make());
}

// Spec §9.2: a Formula is a `Formula` record with the Ptgs of the compiler,
// `fClearErrors`, `fAlwaysCalc` for a volatile function, `fFill` for a fill
// alignment, and a `String` record for a String result; a Formula citing a
// Sheet adds `SupBook` and `ExternSheet` after `Country`.
#[test]
fn formulas_are_written_with_their_records() {
    let mut w = writer();
    let mut fill = Style::default();
    fill.h_align = Some(HAlign::Fill);
    let fill = w.add_style(fill).unwrap();
    w.start_sheet("Summary", &[]).unwrap();
    w.add_row(
        0,
        [
            (0, CellInput::new(2.0).with_formula("=1+1")),
            (1, CellInput::new(Value::Empty).with_formula("=data!A1")),
            (
                2,
                CellInput::new("x").with_formula("=\"x\"").with_style(fill),
            ),
            (3, CellInput::new(Value::Empty).with_formula("=NOW()")),
            (
                4,
                CellInput::new(Value::Date(date(2024, 1, 1))).with_formula("=DATE(2024,1,1)"),
            ),
        ],
        None,
    )
    .unwrap();
    // The Sheet cited above comes later (spec §5.2).
    w.start_sheet("Data", &[]).unwrap();
    w.add_row(0, cells([(0, Value::Number(5.0))]), None)
        .unwrap();
    let bytes = w.finish().unwrap();
    let workbook = stream(&bytes, "Workbook").unwrap();
    let all = split_records(&workbook);
    let kinds: Vec<u16> = all.iter().map(|(_, kind, _)| *kind).collect();
    let country = kinds.iter().position(|&k| k == COUNTRY).unwrap();
    assert_eq!(kinds[country + 1], SUP_BOOK);
    assert_eq!(kinds[country + 2], EXTERN_SHEET);
    // [MS-XLS] 2.4.271 SupBook of this Workbook: 2 Sheets, `cch` 0x0401.
    assert_eq!(all[country + 1].2, [2, 0, 1, 4]);
    // 2.4.106 ExternSheet: one XTI from Sheet 1 to Sheet 1 (`Data`).
    assert_eq!(all[country + 2].2, [1, 0, 0, 0, 1, 0, 1, 0]);
    let formulas: Vec<(usize, &[u8])> = all
        .iter()
        .enumerate()
        .filter(|(_, (_, kind, _))| *kind == FORMULA)
        .map(|(n, (_, _, data))| (n, data.as_slice()))
        .collect();
    assert_eq!(formulas.len(), 5);
    // 2.4.127 Formula: cell, val, flags, chn, cce, rgce.
    let field = |data: &[u8]| {
        (
            u16_at(data, 2),
            data[6..14].to_vec(),
            u16_at(data, 14),
            u32_at(data, 16),
            data[22..].to_vec(),
        )
    };
    let (column, val, flags, chn, rgce) = field(formulas[0].1);
    assert_eq!((column, flags, chn), (0, 0x0020, 0));
    assert_eq!(val, 2.0_f64.to_le_bytes());
    assert_eq!(u16_at(formulas[0].1, 20), 7);
    assert_eq!(rgce, [0x1E, 1, 0, 0x1E, 1, 0, 0x03]);
    // A reference to a Sheet created later; no result is a blank string.
    let (_, val, _, _, rgce) = field(formulas[1].1);
    assert_eq!(val, [3, 0, 0, 0, 0, 0, 0xFF, 0xFF]);
    assert_eq!(rgce, [0x5A, 0, 0, 0, 0, 0, 0xC0]);
    // `fFill`, and a String result in a String record.
    let (_, val, flags, _, rgce) = field(formulas[2].1);
    assert_eq!((flags, val[0]), (0x0024, 0));
    assert_eq!(rgce, [0x17, 1, 0, b'x']);
    let (_, kind, data) = &all[formulas[2].0 + 1];
    assert_eq!((*kind, data.as_slice()), (STRING, &[1, 0, 0, b'x'][..]));
    // A volatile function: `fAlwaysCalc` and PtgAttrSemi.
    let (_, _, flags, _, rgce) = field(formulas[3].1);
    assert_eq!(flags, 0x0021);
    assert_eq!(rgce, [0x19, 0x01, 0, 0, 0x41, 74, 0]);
    // A date result: its serial, with the XF of the date format.
    let (_, val, _, _, _) = field(formulas[4].1);
    assert_eq!(val, 45_292.0_f64.to_le_bytes());
    assert_ne!(u16_at(formulas[4].1, 4), u16_at(formulas[0].1, 4));
}

/// The `Formula`, `Array` and `String` records of the Workbook of `file`.
fn formula_stream(file: &[u8]) -> Vec<(u16, Vec<u8>)> {
    split_records(&stream(file, "Workbook").unwrap())
        .into_iter()
        .filter(|(_, kind, _)| [FORMULA, ARRAY, STRING].contains(kind))
        .map(|(_, kind, data)| (kind, data))
        .collect()
}

/// The row, column, value and `rgce` of a `Formula` record.
fn formula_at(record: &(u16, Vec<u8>)) -> (u16, u16, [u8; 8], Vec<u8>) {
    let (kind, data) = record;
    assert_eq!(*kind, FORMULA);
    let value = data[6..14].try_into().unwrap();
    (u16_at(data, 0), u16_at(data, 2), value, data[22..].to_vec())
}

// Spec §5.2, §9.2 (#176): every Cell of the range of an array Formula is a
// `Formula` with a `PtgExp` to the first one, followed there by the `Array`;
// the Cells the caller does not write have no result, also in rows it never
// writes, and a Value it writes in the range is the result of its Cell. A
// dynamic array is a classic one.
#[test]
fn an_array_formula_fills_its_range() {
    let number = |value: f64| value.to_le_bytes();
    let blank = [3, 0, 0, 0, 0, 0, 0xFF, 0xFF];
    let ptg_exp = vec![0x01, 1, 0, 2, 0];
    for kind in [ArrayKind::Classic, ArrayKind::Dynamic] {
        // C2:D5 from C2, then a row after the range.
        let mut w = writer();
        w.start_sheet("S", &[]).unwrap();
        let input = CellInput::new(2.0)
            .with_formula("=SUM(A1:A4*2)")
            .with_array_kind(kind)
            .with_array_range("C2:D5".parse().unwrap());
        w.add_row(1, [(2, input)], None).unwrap();
        w.add_row(
            3,
            cells([(3, Value::Number(8.0)), (4, Value::Number(9.0))]),
            None,
        )
        .unwrap();
        w.add_row(5, cells([(2, Value::Number(1.0))]), None)
            .unwrap();
        let records = formula_stream(&w.finish().unwrap());
        assert_eq!(records[1].0, ARRAY);
        // [MS-XLS] 2.4.4 Array: ref, flags, unused, cce, rgce.
        assert_eq!(records[1].1[..6], [1, 0, 4, 0, 2, 3]);
        assert_eq!(records[1].1[6..12], [0; 6]);
        assert_eq!(
            usize::from(u16_at(&records[1].1, 12)),
            records[1].1.len() - 14
        );
        // The area of an array Formula is of class array (0x65).
        assert_eq!(records[1].1[14..23], [0x65, 0, 0, 3, 0, 0, 0xC0, 0, 0xC0]);
        let formulas: Vec<_> = records
            .iter()
            .filter(|(kind, _)| *kind == FORMULA)
            .map(formula_at)
            .collect();
        let expected: Vec<_> = [1, 2, 3, 4]
            .into_iter()
            .flat_map(|row| [(row, 2), (row, 3)])
            .map(|at| {
                let value = match at {
                    (1, 2) => number(2.0),
                    (3, 3) => number(8.0),
                    _ => blank,
                };
                (at.0, at.1, value, ptg_exp.clone())
            })
            .collect();
        assert_eq!(formulas, expected, "{kind:?}");
    }
}

// Spec §9.2 (#122): the array constants of a `Formula` go on in `Continue`
// records and read back; those of an array Formula must fit its `Array`
// record, as Excel opens no other: 910 numbers are 8,219 bytes, 911 too many.
#[test]
fn long_array_constants() {
    let sum = |n: usize| format!("=SUM({{{}}})", vec!["1"; n].join(";"));
    let strings = vec![format!("\"{}\"", "\u{20ac}".repeat(200)); 39].join(",");
    let index = format!("=INDEX({{{strings}}},1)");
    let text = "\u{20ac}".repeat(200);
    let (long, fits, too_long) = (sum(3_000), sum(910), sum(911));
    let array = |formula| {
        CellInput::new(1.0)
            .with_formula(formula)
            .with_array_kind(ArrayKind::Classic)
    };
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    for refused in [&too_long, &index] {
        let error = w.add_row(0, [(0, array(refused))], None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{error}");
    }
    w.add_row(
        0,
        [
            (0, CellInput::new(3_000.0).with_formula(&long)),
            (1, CellInput::new(Value::String(&text)).with_formula(&index)),
            (2, array(&fits)),
        ],
        None,
    )
    .unwrap();
    let file = w.finish().unwrap();
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let read: Vec<_> = row
        .cells()
        .map(|(_, cell)| {
            let formula = cell.formula().map(std::borrow::Cow::into_owned);
            (formula.unwrap(), format!("{:?}", cell.value()))
        })
        .collect();
    let number = |value| format!("{:?}", Value::Number(value));
    let string = format!("{:?}", Value::String(&text));
    assert_eq!(
        read,
        [
            (long, number(3_000.0)),
            (index, string),
            (fits, number(1.0)),
        ]
    );
}

// Spec §9.2 (#122): the reason for the refusal above. Excel saves such an xls
// from an xlsx it opens, and does not open it again (`array-continue.xls`,
// `generation-log-array-continue.json`); cellstream reads it.
#[test]
fn excel_does_not_open_an_array_record_that_goes_on() {
    let fixture = |name: &str| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/files/excel")
            .join(name)
    };
    let log = std::fs::read_to_string(fixture("generation-log-array-continue.json")).unwrap();
    let log: serde_json::Value = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let outcome = |file: &str| log["arrayContinue"][file].as_str().unwrap().to_owned();
    assert!(outcome("xlsx").starts_with("opened"));
    assert!(outcome("xls").starts_with("not opened"));

    let file = std::fs::read(fixture("array-continue.xls")).unwrap();
    let kinds: Vec<u16> = split_records(&stream(&file, "Workbook").unwrap())
        .into_iter()
        .map(|(_, kind, _)| kind)
        .collect();
    assert!(kinds.windows(2).any(|pair| pair == [ARRAY, CONTINUE]));

    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let (_, cell) = row.cells().next().unwrap();
    let sum = format!("=SUM({{{}}})", vec!["1"; 950].join(";"));
    assert_eq!(cell.formula().as_deref(), Some(sum.as_str()));
}

// Spec §5.2, §9.2: without a range the array is the Cell alone; a range
// still open when the Sheet ends is filled then, with its String results in
// a `String` record.
#[test]
fn an_array_formula_is_complete_when_the_sheet_ends() {
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    let input = CellInput::new("x")
        .with_formula("=\"x\"")
        .with_array_kind(ArrayKind::Classic);
    let tall = CellInput::new(1.0)
        .with_formula("=1")
        .with_array_kind(ArrayKind::Classic)
        .with_array_range("B1:B40".parse().unwrap());
    w.add_row(0, [(0, input), (1, tall)], None).unwrap();
    w.start_sheet("T", &[]).unwrap();
    let records = formula_stream(&w.finish().unwrap());
    let kinds: Vec<u16> = records.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds[..5], [FORMULA, ARRAY, STRING, FORMULA, ARRAY]);
    assert_eq!(records[1].1[..6], [0, 0, 0, 0, 0, 0]);
    assert_eq!(kinds[5..], [FORMULA; 39]);
    assert_eq!(formula_at(&records[43]).0, 39);
}

// Spec §5.2, §9.2: a Formula citing a Sheet the Workbook does not have
// fails at `finish`, located at the first Cell that cites it, before an
// [MS-XLS] 2.5.344 XTI of the 2.4.106 ExternSheet points to no Sheet.
#[test]
fn a_formula_citing_a_missing_sheet_fails_at_finish() {
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    w.add_row(
        3,
        [(
            1,
            CellInput::new(Value::Empty).with_formula("=Missing!A1+1"),
        )],
        None,
    )
    .unwrap();
    let error = w.finish().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert!(error.to_string().contains("Missing"), "{error}");
    let location = error.location();
    assert_eq!((location.row(), location.column()), (Some(3), Some(1)));
}

// Spec §9.2: without Formulas citing Sheets there is no [MS-XLS] 2.4.271
// SupBook nor 2.4.106 ExternSheet.
#[test]
fn local_formulas_add_no_links() {
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    w.add_row(0, [(0, CellInput::new(1.0).with_formula("=A2"))], None)
        .unwrap();
    let workbook = stream(&w.finish().unwrap(), "Workbook").unwrap();
    assert!(
        split_records(&workbook)
            .iter()
            .all(|(_, kind, _)| *kind != SUP_BOOK && *kind != EXTERN_SHEET)
    );
}

// Spec §9.2: a Formula that xls cannot hold refuses its row, and the
// Writer stays usable.
#[test]
fn formula_errors_are_recoverable() {
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    let kind = |r: cellstream::Result<()>| r.unwrap_err().kind();
    // Spec §9.2: Formulas outside the grammar or that xls cannot hold, and
    // the limits of [MS-XLS] 2.5.198.104.
    for text in ["=1+", "=XLOOKUP(1,A1:A2,B1:B2)", "=Total"] {
        assert_eq!(
            kind(w.add_row(0, formula(text, Value::Empty), None)),
            ErrorKind::InvalidValue,
            "{text}"
        );
    }
    for text in [
        "=A70000",
        "=ABS(ABS(ABS(ABS(ABS(ABS(ABS(ABS(ABS(1)))))))))",
        "=SUM(1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31)",
    ] {
        assert_eq!(
            kind(w.add_row(0, formula(text, Value::Empty), None)),
            ErrorKind::LimitExceeded,
            "{text}"
        );
    }
    // The Cached Result follows the rules of a Value (spec §5.2).
    assert_eq!(
        kind(w.add_row(0, formula("=1/0", Value::Number(f64::NAN)), None)),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(w.add_row(
            0,
            formula("=REPT(\"a\",2)", Value::String(&"a".repeat(32_768))),
            None
        )),
        ErrorKind::LimitExceeded
    );
    w.add_row(0, formula("=1+1", Value::Number(2.0)), None)
        .unwrap();
    w.finish().unwrap();
}

// Spec §9.2: every limit fails in the method that breaks it, before any
// byte, and the Writer stays usable.
#[test]
fn limits_are_recoverable() {
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    let kind = |r: cellstream::Result<()>| r.unwrap_err().kind();
    assert_eq!(
        kind(w.add_row(65_536, cells([(0, Value::Number(1.0))]), None)),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(w.add_row(0, cells([(256, Value::Number(1.0))]), None)),
        ErrorKind::LimitExceeded
    );
    let long = "a".repeat(32_768);
    assert_eq!(
        kind(w.add_row(0, cells([(0, Value::String(&long))]), None)),
        ErrorKind::LimitExceeded
    );
    for value in [
        Value::Number(f64::NAN),
        Value::Number(f64::INFINITY),
        Value::Number(5e-324),
        Value::Error(ErrorValue::Spill),
        Value::Date(date(1899, 12, 31)),
    ] {
        assert_eq!(
            kind(w.add_row(0, cells([(0, value.clone())]), None)),
            ErrorKind::InvalidValue,
            "{value:?}"
        );
    }
    // A row is rejected whole: its first cell is not written either.
    assert_eq!(
        kind(w.add_row(
            0,
            cells([(0, Value::Number(1.0)), (1, Value::Number(f64::NAN))]),
            None
        )),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(w.add_row(
            0,
            cells([(2, Value::Number(1.0)), (1, Value::Number(1.0))]),
            None
        )),
        ErrorKind::Usage
    );
    w.add_row(1, cells([(0, Value::String("kept"))]), None)
        .unwrap();
    assert_eq!(
        kind(w.add_row(1, cells([(0, Value::Number(1.0))]), None)),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(w.merge_cells(CellRange::new(1, 0, 2, 0).unwrap())),
        ErrorKind::Usage
    );
    // User decision (#834): only the length is a limit.
    for (name, expected) in [
        ("", ErrorKind::InvalidValue),
        ("a[b", ErrorKind::InvalidValue),
        ("'quoted", ErrorKind::InvalidValue),
        ("quoted'", ErrorKind::InvalidValue),
        ("s", ErrorKind::InvalidValue),
        ("x".repeat(32).as_str(), ErrorKind::LimitExceeded),
    ] {
        assert_eq!(kind(w.start_sheet(name, &[])), expected, "{name:?}");
    }
    assert_eq!(
        kind(w.start_sheet("T", &[(256, 10.0)])),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(w.start_sheet("T", &[(0, 256.0)])),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(w.start_sheet("T", &[(0, f64::NAN)])),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(w.start_sheet("T", &[(0, 1.0), (0, 2.0)])),
        ErrorKind::Usage
    );
    let book = Book::read(&w.finish().unwrap());
    assert_eq!(book.sheets.len(), 1);
    assert_eq!(book.cell(0, 0, 0), None);
    assert_eq!(book.cell(0, 1, 0), Some(ReadCell::String("kept".into())));
}

// Spec §10.2: the deduplication cache of the SST freezes when the budget is
// full, and writing goes on; it never leaves the other structures without
// room (the row buffer would poison the Writer).
#[test]
fn unique_strings_do_not_exhaust_the_memory_budget() {
    let mut w = Writer::create(
        Vec::new(),
        Format::Xls,
        WriteOptions::default().memory_budget(1 << 20),
    )
    .unwrap();
    w.start_sheet("S", &[]).unwrap();
    let text = |row: u32, column: u16| format!("{row:06}-{column}-{}", "x".repeat(40));
    for row in 0..20_000 {
        let strings = [text(row, 0), text(row, 1)];
        w.add_row(
            row,
            [
                (0, CellInput::new(strings[0].as_str())),
                (1, CellInput::new(strings[1].as_str())),
            ],
            None,
        )
        .unwrap();
    }
    let first = text(0, 0);
    w.add_row(20_000, [(0, CellInput::new(first.as_str()))], None)
        .unwrap();
    let book = Book::read(&w.finish().unwrap());
    assert_eq!(
        book.cell(0, 19_999, 1),
        Some(ReadCell::String(text(19_999, 1)))
    );
    assert_eq!(book.cell(0, 20_000, 0), Some(ReadCell::String(first)));
}

// CONTRIBUTING: what grows with the file is counted in the Memory Budget,
// the column widths kept for every Sheet until finish included.
#[test]
fn column_widths_of_every_sheet_count_in_the_memory_budget() {
    let mut w = Writer::create(
        Vec::new(),
        Format::Xls,
        WriteOptions::default().memory_budget(1 << 20),
    )
    .unwrap();
    // 256 ColInfo records per Sheet: adjacent widths differ.
    let widths: Vec<(u16, f64)> = (0..256_u16).map(|c| (c, f64::from(c % 2) + 10.0)).collect();
    let error = (0..1_000)
        .find_map(|i| w.start_sheet(&format!("S{i}"), &widths).err())
        .expect("the budget runs out");
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
}

// Spec §12: the 4,034 cell XFs count the distinct XFs a row adds, not the
// Styles that ask for them.
#[test]
fn date_xfs_at_the_limit_count_distinct_xfs() {
    let mut w = writer();
    let rotations: Vec<i16> = (1..=90).chain(-90..=-1).collect();
    let aligns = [
        HAlign::General,
        HAlign::Left,
        HAlign::Center,
        HAlign::Right,
        HAlign::Fill,
        HAlign::Justify,
        HAlign::CenterContinuous,
        HAlign::Distributed,
    ];
    // 4,033 distinct cell XFs: one short of the limit.
    for i in 0..4_033_usize {
        let mut s = Style::default();
        s.rotation = Some(rotations[i % 180]);
        s.h_align = Some(aligns[i / 180 % 8]);
        s.wrap_text = (i / 1_440 % 2 == 1).then_some(true);
        s.shrink_to_fit = (i / 2_880 % 2 == 1).then_some(true);
        w.add_style(s).unwrap();
    }
    // Another Style with the XF of the default one.
    let alias = w
        .add_style({
            let mut s = Style::default();
            s.rotation = Some(0);
            s
        })
        .unwrap();
    w.start_sheet("S", &[]).unwrap();
    let day = date(2024, 1, 1);
    w.add_row(
        0,
        [
            (0, CellInput::new(day).with_style(alias)),
            (1, CellInput::new(day)),
        ],
        None,
    )
    .unwrap();
    let noon = DateTime::new(day, 12, 0, 0, 0).unwrap();
    assert_eq!(
        w.add_row(1, [(0, CellInput::new(noon))], None)
            .unwrap_err()
            .kind(),
        ErrorKind::LimitExceeded
    );
    let book = Book::read(&w.finish().unwrap());
    assert_eq!(book.xf(0, 0, 0), book.xf(0, 0, 1));
}

// Spec §8.2: a StyleId of another Writer, past the Styles of this one, is
// a usage error.
#[test]
fn style_ids_of_another_writer_are_usage_when_unknown() {
    let mut other = writer();
    let mut foreign = other.add_style(Style::default()).unwrap();
    for i in 0..3 {
        foreign = other
            .add_style({
                let mut s = Style::default();
                s.rotation = Some(i + 1);
                s
            })
            .unwrap();
    }
    let mut w = writer();
    w.start_sheet("S", &[]).unwrap();
    let error = w
        .add_row(0, [(0, CellInput::new(1.0).with_style(foreign))], None)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §6: `finish` without any `start_sheet` is Usage.
#[test]
fn finish_without_a_sheet_is_usage() {
    assert_eq!(writer().finish().unwrap_err().kind(), ErrorKind::Usage);
}

// Spec §8.2: an error that poisons makes every later call fail with Usage,
// caused by the original error.
#[test]
fn memory_budget_exceeded_poisons() {
    let mut w = Writer::create(
        Vec::new(),
        Format::Xls,
        WriteOptions::default().memory_budget(1 << 20),
    )
    .unwrap();
    w.start_sheet("S", &[]).unwrap();
    let error = (0..1_000_000_u32)
        .find_map(|i| {
            let (row, column) = (i / 128, u16::try_from(i % 128 * 2).unwrap());
            w.merge_cells(CellRange::new(row, column, row, column + 1).unwrap())
                .err()
        })
        .expect("the budget runs out");
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    let later = w.add_row(300_000, cells([]), None).unwrap_err();
    assert_eq!(later.kind(), ErrorKind::Usage);
    let source = std::error::Error::source(&later).unwrap();
    assert!(source.to_string().contains("memory budget"), "{source}");
    assert_eq!(w.finish().unwrap_err().kind(), ErrorKind::Usage);
}

// Spec §6: a `WriteOptions::format` other than the format of `create` is
// Usage.
#[test]
fn create_checks_the_format() {
    let options = WriteOptions::default().format(Format::Xlsx);
    assert_eq!(
        Writer::create(Vec::new(), Format::Xls, options)
            .unwrap_err()
            .kind(),
        ErrorKind::Usage
    );
}

// Spec §10.4: a sibling file renamed over the destination at `finish`.
#[test]
fn create_path_renames_at_finish() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.XLS");
    let mut w = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    w.start_sheet("S", &[]).unwrap();
    w.add_row(0, cells([(0, Value::Number(1.0))]), None)
        .unwrap();
    assert!(!path.exists());
    w.finish().unwrap();
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["out.XLS"]);
    assert_eq!(
        Book::read(&std::fs::read(&path).unwrap()).cell(0, 0, 0),
        Some(ReadCell::Number(1.0))
    );

    // Dropped without finish: nothing is left and the old file stays.
    let mut w = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    w.start_sheet("S", &[]).unwrap();
    drop(w);
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["out.XLS"]);

    let other = dir.path().join("out.data");
    assert_eq!(
        cellstream::create_path(&other, WriteOptions::default())
            .unwrap_err()
            .kind(),
        ErrorKind::Usage
    );
    let w = cellstream::create_path(&other, WriteOptions::default().format(Format::Xls)).unwrap();
    drop(w);
}

/// Converts the xls at `path` to csv next to it with `LibreOffice`.
fn convert_to_csv(soffice: &Soffice, path: &std::path::Path) {
    soffice.convert(
        "csv:Text - txt - csv (StarCalc):44,34,76",
        path,
        path.parent().unwrap(),
    );
}

/// Formulas for the `LibreOffice` oracle, with the result `LibreOffice` must
/// compute: one per kind of Ptg, class, operator and control token of the
/// compiler (spec §9.2, §12). The Sheets `data`, `Altro foglio` and `S3`
/// hold 1, 2, 3 in A1:A3 and 4, 5, 6 in B1:B3, as in formula-probes.xls.
const ORACLE_FORMULAS: &[(&str, &str)] = &[
    ("=data!A1", "1"),
    ("=ABS(-data!A2)", "2"),
    ("=SUM(data!A1:A3)", "6"),
    ("=SUM(data!A1,data!A2,data!A3)", "6"),
    ("=SUMPRODUCT(data!A1:A3,data!B1:B3)", "32"),
    ("=SUMPRODUCT(data!A1:A3*data!B1:B3)", "32"),
    ("=SUM(MMULT(data!A1:B2,data!A1:B2))", "78"),
    ("=INDEX(data!A1:B3,2,1)", "2"),
    ("=SUM(INDEX(data!A1:B3,0,1))", "6"),
    ("=SUM(OFFSET(data!A1,0,0,3,1))", "6"),
    ("=ROWS(data!A1:B3)", "3"),
    ("=AREAS((data!A1,data!B1))", "2"),
    ("=VLOOKUP(2,data!A1:B3,2,FALSE)", "5"),
    ("=MATCH(2,data!A1:A3,0)", "2"),
    ("=COUNTIF(data!A1:A3,\">1\")", "2"),
    ("=SUMIF(data!A1:A3,\">1\",data!B1:B3)", "11"),
    ("=SUM(data!A:A)", "6"),
    ("=SUM(data!1:1)", "5"),
    ("=SUM(data!B2:A1)", "12"),
    ("=IF(data!A1>1,\"a\",\"b\")", "b"),
    ("=IF(data!A1>1,IF(data!A2>1,1,2),3)", "3"),
    ("=IF(data!A1,,1)", "0"),
    ("=CHOOSE(2,data!A1,data!A2,data!A3)", "2"),
    ("=CHOOSE(2,\"x\",data!A1+1,SUM(data!A1:A3))", "2"),
    ("=SUM(data!A1:A2 data!A2:A3)", "2"),
    ("=SUM((data!A1,data!A3))", "4"),
    ("=SUM(data!A1:INDEX(data!A1:A3,2))", "3"),
    ("=SUM((data!A1,data!B1) data!A1)", "1"),
    ("=data!A1:A2 data!A2:A3", "2"),
    ("=-data!A1^2", "1"),
    ("=data!A2%*100", "2"),
    ("=\"abc\"&data!A1", "abc1"),
    ("=IF(data!A1<>data!A2,7,8)", "7"),
    ("=1+65535", "65536"),
    ("=0.5*4", "2"),
    ("='Altro foglio'!A2", "2"),
    ("=SUM(data:S3!A1)", "3"),
    ("=SUM('data:Altro foglio'!B1)", "8"),
    ("=SUMPRODUCT(ABS(data!A1:A3))", "6"),
    // Implicit intersection on a row outside A1:A3: #VALUE!, as Excel
    // computed `class-value-in-refval`; ERROR.TYPE ignores the locale.
    ("=ERROR.TYPE(SUM(ABS(data!A1:A3)))", "3"),
    // `=SUM(TRANSPOSE(data!A1:A3))` is left out: Excel computes #VALUE!
    // (implicit intersection, phase 3 checklist), LibreOffice 6.
    ("=MDETERM(data!A1:B2)", "-3"),
    ("=SUMPRODUCT(INDEX(data!A1:B3,0,1))", "6"),
    ("=SUMPRODUCT(SUM(data!A1:A3)*data!A1:A3)", "36"),
    ("=SUM(IF(data!A1>1,data!A1:A3,data!B1:B3))", "15"),
    ("=SUM(CHOOSE(1,data!A1:A3,data!B1:B3))", "6"),
    ("=INDEX(data!A1:B3,2,2)+1", "6"),
    ("=ROUND(2.5,)", "3"),
    ("=LEN(REPT(\"x\",300))", "300"),
    ("=IF(YEAR(NOW())>2000,1,0)", "1"),
    ("=IF(ISREF(data!A1),1,0)", "1"),
    ("=ERROR.TYPE(#REF!+1)", "4"),
    ("=SUM($A$1:A2)", "3"),
    ("=A1:A2 A2:A3", "2"),
];

/// `LibreOffice` as a black-box oracle of the formula compiler (spec §12): it
/// opens our xls, computes every Formula, whose Cached Result is left empty
/// on purpose, and converts the first Sheet to csv. `LibreOffice`
/// recalculates an xls on load without options: the empty Cached Results
/// prove it. Runs only with `CELLSTREAM_SOFFICE` set to the path of
/// `soffice`.
#[test]
fn libreoffice_computes_the_formulas() {
    let Some(soffice) = Soffice::from_env() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("formulas.xls");
    let mut w = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    w.start_sheet("Oracle", &[]).unwrap();
    for (row, &(text, _)) in (0..).zip(ORACLE_FORMULAS) {
        w.add_row(row, formula(text, Value::Empty), None).unwrap();
    }
    for name in ["data", "Altro foglio", "S3"] {
        w.start_sheet(name, &[]).unwrap();
        for row in 0..3 {
            let n = f64::from(row);
            w.add_row(
                row,
                cells([(0, Value::Number(n + 1.0)), (1, Value::Number(n + 4.0))]),
                None,
            )
            .unwrap();
        }
    }
    w.finish().unwrap();
    convert_to_csv(&soffice, &path);
    let csv = std::fs::read_to_string(dir.path().join("formulas.csv")).unwrap();
    let results: Vec<String> = csv
        .lines()
        .map(|line| line.trim_matches('"').replace(',', "."))
        .collect();
    let mut wrong = Vec::new();
    for (n, &(text, expected)) in ORACLE_FORMULAS.iter().enumerate() {
        let got = results.get(n).map_or("", String::as_str);
        if got != expected {
            wrong.push(format!("{text}: expected {expected}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `LibreOffice` as a black-box oracle: it converts our file to csv. Runs only
/// with `CELLSTREAM_SOFFICE` set to the path of `soffice`.
#[test]
fn libreoffice_reads_the_values() {
    let Some(soffice) = Soffice::from_env() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("oracle.xls");
    let mut w = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    w.start_sheet("Oracle", &[(0, 20.0)]).unwrap();
    w.add_row(
        0,
        cells([
            (0, Value::String("text")),
            (1, Value::Number(1.25)),
            (2, Value::Bool(true)),
        ]),
        None,
    )
    .unwrap();
    w.add_row(
        1,
        cells([
            (0, Value::String("è€日本")),
            (1, Value::Error(ErrorValue::Na)),
            (2, Value::Number(-3.0)),
        ]),
        None,
    )
    .unwrap();
    for row in 2..100 {
        w.add_row(row, cells([(0, Value::Number(f64::from(row)))]), None)
            .unwrap();
    }
    w.finish().unwrap();
    convert_to_csv(&soffice, &path);
    let csv = std::fs::read_to_string(dir.path().join("oracle.csv")).unwrap();
    // The csv follows the locale of LibreOffice: fields are compared without
    // quotes and with the decimal comma read as a point.
    let fields = |line: &str| -> Vec<String> {
        let mut out = vec![String::new()];
        let mut quoted = false;
        for c in line.chars() {
            match c {
                '"' => quoted = !quoted,
                ',' if !quoted => out.push(String::new()),
                c => out.last_mut().unwrap().push(c),
            }
        }
        out.into_iter()
            .map(|f| {
                if f.replace(',', ".").parse::<f64>().is_ok() {
                    f.replace(',', ".")
                } else {
                    f
                }
            })
            .collect()
    };
    let lines: Vec<Vec<String>> = csv.lines().map(fields).collect();
    // LibreOffice shows a Bool with the General format as 1.
    assert_eq!(lines[0], ["text", "1.25", "1"]);
    assert_eq!(
        (lines[1][0].as_str(), lines[1][2].as_str()),
        ("è€日本", "-3")
    );
    // #N/A, with its name in the language of LibreOffice (#N/D in Italian).
    assert!(
        ["#N/A", "#N/D"].contains(&lines[1][1].as_str()),
        "{}",
        lines[1][1]
    );
    assert_eq!(lines[99], ["99", "", ""]);
}
