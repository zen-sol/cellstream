//! The round trip of spec §12: a Workbook written by cellstream reads back
//! alike, once `normalize_for` has applied to what was written the losses
//! the spec declares. The model, the writing, the reading and the
//! comparison, shared by the round trips of each File Format; the
//! generator of the Workbooks the writers accept in `generate`, the
//! serials in `serial`, what belongs to one File Format alone in its own
//! module.

#[path = "round_trip/csv.rs"]
mod csv;
#[path = "round_trip/generate.rs"]
mod generate;
#[path = "round_trip/ods.rs"]
mod ods;
#[path = "round_trip/serial.rs"]
mod serial;
#[path = "round_trip/xls.rs"]
mod xls;
#[path = "round_trip/xlsx.rs"]
mod xlsx;

use std::collections::BTreeMap;
use std::io::Cursor;

use cellstream::{
    CellInput, CellRange, CsvOptions, Date, DateTime, DocumentProperties, Duration, ErrorValue,
    Format, HAlign, ReadOptions, Reader, Style, VAlign, Value, WriteOptions, Writer,
};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

pub(crate) use generate::{pair, workbook};
use serial::{
    Kind, date, date_time_serial, duration_serial, gaps, kind_of, micros_of_date_time,
    micros_of_day, retyped,
};

/// A [`Value`] that owns its text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Owned {
    Empty,
    String(String),
    Number(f64),
    Bool(bool),
    Error(ErrorValue),
    Date(Date),
    DateTime(DateTime),
    Duration(Duration),
}

impl Owned {
    fn from_value(value: &Value<'_>) -> Result<Self, String> {
        Ok(match value {
            Value::Empty => Self::Empty,
            Value::String(text) => Self::String((*text).to_owned()),
            Value::Number(number) => Self::Number(*number),
            Value::Bool(bool) => Self::Bool(*bool),
            Value::Error(error) => Self::Error(error.clone()),
            Value::Date(date) => Self::Date(*date),
            Value::DateTime(date_time) => Self::DateTime(*date_time),
            Value::Duration(duration) => Self::Duration(*duration),
            other => return Err(format!("a Value the round trip does not know: {other:?}")),
        })
    }

    fn as_value(&self) -> Value<'_> {
        match self {
            Self::Empty => Value::Empty,
            Self::String(text) => Value::String(text),
            Self::Number(number) => Value::Number(*number),
            Self::Bool(bool) => Value::Bool(*bool),
            Self::Error(error) => Value::Error(error.clone()),
            Self::Date(date) => Value::Date(*date),
            Self::DateTime(date_time) => Value::DateTime(*date_time),
            Self::Duration(duration) => Value::Duration(*duration),
        }
    }
}

/// A Cell: its Value and its Style. Written, the Cell's own Style, if any;
/// read, the Style the Reader gives, compared by value (spec §12).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cell {
    pub(crate) value: Owned,
    pub(crate) style: Option<Style>,
    pub(crate) formula: Option<Formula>,
}

/// The text of a Formula and the text it reads back with, which the
/// generator builds with it (§5.2); read, the two are the same.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Formula {
    pub(crate) text: String,
    pub(crate) canonical: String,
}

/// A Sheet: its name, its Cells by row and column, its column widths in
/// characters, its merged ranges and, written, the Styles of `add_row` by
/// row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sheet {
    pub(crate) name: String,
    pub(crate) cells: BTreeMap<(u32, u16), Cell>,
    pub(crate) row_styles: BTreeMap<u32, Style>,
    pub(crate) widths: BTreeMap<u16, f64>,
    pub(crate) merges: Vec<CellRange>,
}

impl Sheet {
    fn new(name: String) -> Self {
        Self {
            name,
            cells: BTreeMap::new(),
            row_styles: BTreeMap::new(),
            widths: BTreeMap::new(),
            merges: Vec::new(),
        }
    }
}

/// What the round trip writes and reads of a Workbook.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Workbook {
    pub(crate) sheets: Vec<Sheet>,
    pub(crate) properties: DocumentProperties,
}

/// Writes `workbook` in `format`, reads it back and compares what it reads
/// with `normalize_for(format, workbook)`.
pub(crate) fn check(format: Format, workbook: &Workbook) -> Result<(), TestCaseError> {
    let bytes = write(format, workbook).map_err(|error| fail("write", &error))?;
    let read =
        read(format, bytes).map_err(|error| TestCaseError::fail(format!("read: {error}")))?;
    same(&normalize_for(format, workbook), &read, !serials(format))
}

/// Whether `format` writes the dates and the Durations as serials (§5.1),
/// which round trip at their precision; ods writes them as text (§9.3).
fn serials(format: Format) -> bool {
    matches!(format, Format::Xlsx | Format::Xls)
}

/// The cross-format pair of the matrix of spec §12: writes `workbook` in
/// `from`, reads it back, writes what it read in `to` and reads that back;
/// what it reads is `workbook` with the losses of `from`, then those of
/// `to`.
pub(crate) fn check_cross(
    from: Format,
    to: Format,
    workbook: &Workbook,
) -> Result<(), TestCaseError> {
    let bytes = write(from, workbook).map_err(|error| fail("write", &error))?;
    let first = read(from, bytes).map_err(|error| TestCaseError::fail(format!("read: {error}")))?;
    let bytes = write(to, &first).map_err(|error| fail("write again", &error))?;
    let second =
        read(to, bytes).map_err(|error| TestCaseError::fail(format!("read again: {error}")))?;
    let exact = !serials(from) && !serials(to);
    same(
        &normalize_for(to, &normalize_for(from, workbook)),
        &second,
        exact,
    )
}

fn fail(step: &str, error: &cellstream::Error) -> TestCaseError {
    TestCaseError::fail(format!("{step}: {error}"))
}

fn write(format: Format, workbook: &Workbook) -> cellstream::Result<Vec<u8>> {
    let options = WriteOptions::default().properties(workbook.properties.clone());
    let mut writer = Writer::create(Vec::new(), format, options)?;
    for sheet in &workbook.sheets {
        let widths: Vec<(u16, f64)> = sheet.widths.iter().map(|(&c, &w)| (c, w)).collect();
        writer.start_sheet(&sheet.name, &widths)?;
        for &range in &sheet.merges {
            writer.merge_cells(range)?;
        }
        let mut rows: BTreeMap<u32, Vec<(u16, CellInput<'_>)>> = BTreeMap::new();
        for (&(row, column), cell) in &sheet.cells {
            let mut input = CellInput::new(cell.value.as_value());
            if let Some(formula) = &cell.formula {
                input = input.with_formula(&formula.text);
            }
            if let Some(style) = &cell.style {
                input = input.with_style(writer.add_style(style.clone())?);
            }
            rows.entry(row).or_default().push((column, input));
        }
        for (row, cells) in rows {
            let row_style = match sheet.row_styles.get(&row) {
                Some(style) => Some(writer.add_style(style.clone())?),
                None => None,
            };
            writer.add_row(row, cells, row_style)?;
        }
    }
    writer.finish()
}

/// Reads the Workbook in `bytes`, written in `format`: the csv with Type
/// Inference (§9.4), the others by their content.
fn read(format: Format, bytes: Vec<u8>) -> Result<Workbook, String> {
    let text = |error: cellstream::Error| error.to_string();
    let options = if format == Format::Csv {
        let csv = CsvOptions::default().infer_types(true);
        ReadOptions::default().format(Format::Csv).csv(csv)
    } else {
        ReadOptions::default()
    };
    let mut reader = Reader::open(Cursor::new(bytes), options).map_err(text)?;
    let names: Vec<String> = reader
        .sheets()
        .map_err(text)?
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let properties = reader.properties().map_err(text)?;
    let mut sheets = Vec::new();
    for (at, name) in names.into_iter().enumerate() {
        reader.select_sheet(at).map_err(text)?;
        let widths = reader.column_widths().map_err(text)?.iter().collect();
        let mut cells = Vec::new();
        while let Some(row) = reader.next_row().map_err(text)? {
            for (column, cell) in row.cells() {
                let value = Owned::from_value(&cell.value())?;
                let formula = if cell.has_formula() {
                    let text = cell.formula().ok_or("a Formula that reads as None")?;
                    Some(Formula {
                        text: text.to_string(),
                        canonical: text.into_owned(),
                    })
                } else {
                    None
                };
                cells.push(((row.index(), column), value, cell.style(), formula));
            }
        }
        let cells = cells
            .into_iter()
            .map(|(at, value, style, formula)| {
                let cell = Cell {
                    value,
                    style: Some(reader.style(style).clone()),
                    formula,
                };
                (at, cell)
            })
            .collect();
        let merges = reader.merged_ranges().map_err(text)?.to_vec();
        sheets.push(Sheet {
            cells,
            widths,
            merges,
            ..Sheet::new(name)
        });
    }
    Ok(Workbook { sheets, properties })
}

/// `workbook` with the losses of `format` that spec §12 declares: what it
/// reads back, but for the precision of the serials, which [`same`] allows.
pub(crate) fn normalize_for(format: Format, workbook: &Workbook) -> Workbook {
    if format == Format::Csv {
        return csv::normalized(workbook);
    }
    let palette = (format == Format::Xls).then(|| xls::Palette::of(workbook));
    let sheets = workbook
        .sheets
        .iter()
        .map(|sheet| {
            let cells = sheet
                .cells
                .iter()
                .map(|(&at, cell)| {
                    let row_style = sheet.row_styles.get(&at.0);
                    (at, normalized(format, palette.as_ref(), cell, row_style))
                })
                // §9.0, §9.1: an Empty Cell whose Style holds only the
                // defaults is not written, or not present when read.
                // A Cell with a Formula is always present.
                .filter(|(_, cell)| {
                    cell.value != Owned::Empty
                        || cell.style != Some(Style::default())
                        || cell.formula.is_some()
                })
                .collect();
            // §5.4: a width reads back at the pixel, and a column as wide
            // as the default (64 px) is not written.
            let widths = sheet
                .widths
                .iter()
                .map(|(&column, &chars)| (column, pixels(chars)))
                .filter(|&(_, pixels)| pixels != 64)
                .map(|(column, pixels)| (column, characters(pixels)))
                .collect();
            Sheet {
                cells,
                widths,
                merges: sheet.merges.clone(),
                ..Sheet::new(sheet.name.clone())
            }
        })
        .collect();
    let mut properties = workbook.properties.clone();
    // §5.6: ods reads the keywords without the spaces at their edges.
    if format == Format::Ods {
        properties.keywords = properties.keywords.map(|text| text.trim().to_owned());
    }
    Workbook { sheets, properties }
}

/// The pixels of a width of `chars` characters (§5.4).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "at most 255 characters, 1790 pixels"
)]
fn pixels(chars: f64) -> u16 {
    if chars >= 1.0 {
        (chars * 7.0).round() as u16 + 5
    } else {
        (chars * 12.0).round() as u16
    }
}

/// The characters of `pixels`, their exact inverse (§5.4).
fn characters(pixels: u16) -> f64 {
    let pixels = f64::from(pixels);
    if pixels >= 12.0 {
        (pixels - 5.0) / 7.0
    } else {
        pixels / 12.0
    }
}

fn normalized(
    format: Format,
    palette: Option<&xls::Palette>,
    cell: &Cell,
    row_style: Option<&Style>,
) -> Cell {
    // §5.3: the Style of the row is the Style of each Cell without its own.
    let mut style = cell
        .style
        .clone()
        .or_else(|| row_style.cloned())
        .unwrap_or_default();
    if let Some(palette) = palette {
        palette.apply(&mut style);
    }
    // §9.2: xls writes the size of the font in twips.
    if format == Format::Xls {
        style.font.size = style.font.size.map(|size| (size * 20.0).round() / 20.0);
    }
    if format == Format::Ods {
        ods::approximated(&mut style);
    }
    let mut formula = cell.formula.clone();
    let value = match &cell.value {
        // §9.1: the empty string is written as an Empty Cell, but as the
        // Cached Result of a Formula it stays the empty string (§5.2).
        Owned::String(text) if text.is_empty() && cell.formula.is_none() => Owned::Empty,
        // §9.3: ods has no literal CR, which reads back as LF.
        Owned::String(text) if format == Format::Ods => {
            Owned::String(text.replace("\r\n", "\n").replace('\r', "\n"))
        }
        // §9.3: in ods an Error Value reads back with the Formula of its
        // code, as Excel writes it.
        Owned::Error(error) if format == Format::Ods && formula.is_none() => {
            let code = format!("={}", error.code());
            formula = Some(Formula {
                text: code.clone(),
                canonical: code,
            });
            Owned::Error(ErrorValue::from_code(error.code()))
        }
        // §9.1: negative zero is written `0`.
        Owned::Number(number) if *number == 0.0 => Owned::Number(0.0),
        // §5.1: an `Other` holding a known code is that code.
        Owned::Error(error) => Owned::Error(ErrorValue::from_code(error.code())),
        // §9.2: xls writes an Empty Cached Result as the empty string.
        Owned::Empty if format == Format::Xls && cell.formula.is_some() => {
            Owned::String(String::new())
        }
        other => other.clone(),
    };
    // §5.1: without a Number Format a date takes ID 14, 22 or 46, which
    // reads back with the strings of ECMA-376 §18.8.30 (§5.3.1).
    let default_format = match value {
        Owned::Date(_) => Some("mm-dd-yy"),
        Owned::DateTime(_) => Some("m/d/yy h:mm"),
        Owned::Duration(_) => Some("[h]:mm:ss"),
        _ => None,
    };
    if style.number_format.is_none() {
        style.number_format = default_format.map(str::to_owned);
    }
    let kind = kind_of(style.number_format.as_deref());
    let value = if format == Format::Ods {
        // §9.3: ods keeps the type of a Value whatever its Number Format,
        // but a DateTime at midnight with the format of a date alone reads
        // back as a Date, as Excel writes every Date.
        style.number_format = style.number_format.map(ods::read_format);
        match value {
            Owned::DateTime(value) if kind == Kind::Date && micros_of_day(value) == 0 => {
                Owned::Date(value.date())
            }
            other => other,
        }
    } else {
        retyped(value, kind)
    };
    // §5.2: the Formula reads back in its canonical text.
    let formula = formula.as_ref().map(|formula| Formula {
        text: formula.canonical.clone(),
        canonical: formula.canonical.clone(),
    });
    Cell {
        value,
        style: Some(without_defaults(format, style)),
        formula,
    }
}

/// `style` without the attributes equal to the default of a Workbook that
/// cellstream wrote in `format` (§5.3): in xlsx `cellXfs[0]` with the font
/// Calibri 11 (§9.1), in xls the XF 15 with the font Arial 10 (§9.2); the
/// defaults of the format for the rest.
fn without_defaults(format: Format, style: Style) -> Style {
    fn drop<T: PartialEq>(value: Option<T>, default: &T) -> Option<T> {
        value.filter(|value| value != default)
    }
    let (font, size) = match format {
        Format::Xls => ("Arial", 10.0),
        Format::Ods => ("Liberation Sans", 10.0),
        _ => ("Calibri", 11.0),
    };
    let mut out = style;
    out.font.name = out.font.name.filter(|name| name != font);
    out.font.size = drop(out.font.size, &size);
    out.font.bold = drop(out.font.bold, &false);
    out.font.italic = drop(out.font.italic, &false);
    out.font.strikethrough = drop(out.font.strikethrough, &false);
    out.h_align = drop(out.h_align, &HAlign::General);
    // §5.3: the default Style of ods names no vertical alignment (it is
    // `automatic`, not `Bottom`) nor rotation, so a `Bottom` or a rotation
    // of 0 written reads back.
    if format != Format::Ods {
        out.v_align = drop(out.v_align, &VAlign::Bottom);
        out.rotation = drop(out.rotation, &0);
    }
    out.wrap_text = drop(out.wrap_text, &false);
    out.shrink_to_fit = drop(out.shrink_to_fit, &false);
    out.vertical_text = drop(out.vertical_text, &false);
    // §5.3: ods has one attribute for both, written when one of them is
    // not the default; then both read back.
    let protected = out.locked == Some(false) || out.hidden == Some(true);
    if format == Format::Ods && protected {
        out.locked = Some(out.locked.unwrap_or(true));
        out.hidden = Some(out.hidden.unwrap_or(false));
    } else {
        out.locked = drop(out.locked, &true);
        out.hidden = drop(out.hidden, &false);
    }
    out.number_format = out.number_format.filter(|format| format != "General");
    out
}

/// Compares what was written, normalized, with what was read: equal, but,
/// unless `exact`, for the `DateTime` and `Duration` Values, which round
/// trip at the precision of their serial (§5.1, §12).
fn same(expected: &Workbook, read: &Workbook, exact: bool) -> Result<(), TestCaseError> {
    let names = |workbook: &Workbook| -> Vec<String> {
        workbook
            .sheets
            .iter()
            .map(|sheet| sheet.name.clone())
            .collect()
    };
    prop_assert_eq!(names(expected), names(read));
    prop_assert_eq!(&expected.properties, &read.properties);
    for (expected, read) in expected.sheets.iter().zip(&read.sheets) {
        prop_assert_eq!(&expected.widths, &read.widths, "Sheet {}", expected.name);
        let sorted = |sheet: &Sheet| -> Vec<(u32, u16, u32, u16)> {
            let mut ranges: Vec<_> = sheet
                .merges
                .iter()
                .map(|r| {
                    (
                        r.first_row(),
                        r.first_column(),
                        r.last_row(),
                        r.last_column(),
                    )
                })
                .collect();
            ranges.sort_unstable();
            ranges
        };
        prop_assert_eq!(sorted(expected), sorted(read), "Sheet {}", expected.name);
        let at = |sheet: &Sheet| -> Vec<(u32, u16)> { sheet.cells.keys().copied().collect() };
        prop_assert_eq!(at(expected), at(read), "Sheet {}", expected.name);
        for ((at, expected), read) in expected.cells.iter().zip(read.cells.values()) {
            prop_assert_eq!(&expected.style, &read.style, "Cell {:?}", at);
            prop_assert_eq!(&expected.formula, &read.formula, "Cell {:?}", at);
            let same = if exact {
                same_bits(&expected.value, &read.value)
            } else {
                same_value(&expected.value, &read.value)
            };
            prop_assert!(
                same,
                "Cell {:?}: written {:?}, read {:?}",
                at,
                expected.value,
                read.value
            );
        }
    }
    Ok(())
}

/// Equal, the Numbers bit for bit, so that `-0` and `0` differ.
fn same_bits(expected: &Owned, read: &Owned) -> bool {
    match (expected, read) {
        (Owned::Number(expected), Owned::Number(read)) => expected.to_bits() == read.to_bits(),
        _ => expected == read,
    }
}

fn same_value(expected: &Owned, read: &Owned) -> bool {
    match (expected, read) {
        (Owned::Number(_), Owned::Number(_)) => same_bits(expected, read),
        // §5.1: exact up to the serial 65,536; beyond, within one gap
        // between two serials (±20 µs in 9999).
        (Owned::DateTime(expected), Owned::DateTime(read)) => {
            let serial = date_time_serial(*expected);
            let allowed = if serial < 65_536.0 {
                0
            } else {
                gaps(serial, 1.0)
            };
            micros_of_date_time(*expected).abs_diff(micros_of_date_time(*read)) <= allowed
        }
        // §5.1: within two gaps between two serials, for the three roundings
        // of microseconds to `f64`, of the division into days and of the
        // product back; exact while that is below one microsecond.
        (Owned::Duration(expected), Owned::Duration(read)) => {
            let serial = duration_serial(*expected);
            expected.as_micros().abs_diff(read.as_micros()) <= gaps(serial, 2.0)
        }
        // §5.1: a Duration whose serial reads back past the microseconds of
        // an `i64` stays the Number of its serial.
        (Owned::Duration(expected), Owned::Number(read)) => {
            let serial = duration_serial(*expected);
            let edge =
                expected.as_micros().unsigned_abs() >= i64::MAX.unsigned_abs() - gaps(serial, 2.0);
            edge && (read - serial).abs()
                <= f64::from_bits(serial.abs().to_bits() + 1) - serial.abs()
        }
        _ => expected == read,
    }
}

/// The last microsecond of 9999 (§5.1).
#[expect(clippy::expect_used, reason = "a constant time")]
pub(crate) fn last_date_time() -> Owned {
    let last = DateTime::new(date(9999, 12, 31), 23, 59, 59, 999_999);
    Owned::DateTime(last.expect("a valid time"))
}

/// A Workbook of one Sheet with `value` in A1.
pub(crate) fn one_cell(value: Owned) -> Workbook {
    let cell = Cell {
        value,
        style: None,
        formula: None,
    };
    Workbook {
        sheets: vec![Sheet {
            cells: BTreeMap::from([((0, 0), cell)]),
            ..Sheet::new("Sheet1".to_owned())
        }],
        properties: DocumentProperties::default(),
    }
}
