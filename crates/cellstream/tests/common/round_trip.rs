//! The round trip of spec §12: a Workbook written by cellstream reads back
//! alike, once `normalize_for` has applied to what was written the losses
//! the spec declares. The model, the generator of the Workbooks the writers
//! accept, the writing, the reading and the comparison, shared by the
//! round trips of each File Format.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use cellstream::{
    Border, BorderStyle, Borders, CellInput, CellRange, Color, CsvOptions, Date, DateTime,
    DocumentProperties, Duration, ErrorValue, Font, Format, HAlign, ReadOptions, Reader, Style,
    Timestamp, Underline, VAlign, Value, WriteOptions, Writer,
};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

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
        return normalized_csv(workbook);
    }
    let palette = (format == Format::Xls).then(|| Palette::of(workbook));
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

/// `workbook` as the csv reads it back with Type Inference (§9.4): one
/// Sheet `Sheet1` with the Values alone, a Formula's Cached Result without
/// the Formula, no Style, width, merged range nor Document Property; no
/// Cell for an Empty Value or an empty String, and a String that has the
/// form of another Value read back as that Value.
fn normalized_csv(workbook: &Workbook) -> Workbook {
    let sheets = workbook
        .sheets
        .iter()
        .take(1)
        .map(|sheet| {
            let cells = sheet
                .cells
                .iter()
                .filter_map(|(&at, cell)| {
                    let value = match &cell.value {
                        Owned::Empty => return None,
                        Owned::String(text) if text.is_empty() => return None,
                        Owned::String(text) => inferred(text),
                        // §5.1: an `Other` holding a known code is that code.
                        Owned::Error(error) => Owned::Error(ErrorValue::from_code(error.code())),
                        other => other.clone(),
                    };
                    let cell = Cell {
                        value,
                        style: Some(Style::default()),
                        formula: None,
                    };
                    Some((at, cell))
                })
                .collect();
            Sheet {
                cells,
                ..Sheet::new("Sheet1".to_owned())
            }
        })
        .collect();
    Workbook {
        sheets,
        properties: DocumentProperties::default(),
    }
}

/// What the Type Inference of the csv makes of `text` (§9.4): only the
/// forms the writer produces, the whole field, else the String.
fn inferred(text: &str) -> Owned {
    if let Some(number) = csv_number(text) {
        return Owned::Number(number);
    }
    for (word, value) in [("TRUE", true), ("FALSE", false)] {
        if text.eq_ignore_ascii_case(word) {
            return Owned::Bool(value);
        }
    }
    let error = ErrorValue::from_code(&text.to_ascii_uppercase());
    if !matches!(error, ErrorValue::Other(_)) {
        return Owned::Error(error);
    }
    if let Some(date) = csv_date(text) {
        return Owned::Date(date);
    }
    if let Some(date_time) = csv_date_time(text) {
        return Owned::DateTime(date_time);
    }
    csv_duration(text).map_or_else(|| Owned::String(text.to_owned()), Owned::Duration)
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A Number of the csv (§9.4): `-`, digits without leading zeros, then
/// `.` and digits, an exponent; an integer beyond 2^53, a value beyond the
/// `f64` or one that becomes 0 stays a String.
fn csv_number(text: &str) -> Option<f64> {
    let body = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (body, None),
    };
    let (integer, fraction) = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (mantissa, None),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if !digits(integer) || !fraction.is_none_or(digits) || !exponent_ok {
        return None;
    }
    if integer.len() > 1 && integer.starts_with('0') {
        return None;
    }
    let number: f64 = text.parse().ok()?;
    let zero_digits = mantissa.bytes().all(|b| matches!(b, b'0' | b'.'));
    let integer_only = fraction.is_none() && exponent.is_none();
    // The integer as written, not the `f64` it rounds to.
    let beyond_2_53 = integer_only
        && !integer
            .parse::<u128>()
            .is_ok_and(|n| n <= 9_007_199_254_740_992);
    let underflow = number == 0.0 && !zero_digits;
    (number.is_finite() && !beyond_2_53 && !underflow).then_some(number)
}

/// A Date of the csv: `2024-03-01`, the year in 4 digits (§9.4).
fn csv_date(text: &str) -> Option<Date> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let (year, month, day) = (&text[..4], &text[5..7], &text[8..]);
    if !digits(year) || !digits(month) || !digits(day) {
        return None;
    }
    Date::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

/// `ss` or `ss.fffffffff` (1 to 9 digits): the seconds from 00 to 59 and
/// the microseconds, the rest truncated (§9.4).
fn seconds(text: &str) -> Option<(u8, u32)> {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    if whole.len() != 2 || !digits(whole) {
        return None;
    }
    let micros = match fraction {
        None => 0,
        Some(fraction) if digits(fraction) && fraction.len() <= 9 => {
            format!("{fraction:0<6}")[..6].parse().ok()?
        }
        Some(_) => return None,
    };
    let second: u8 = whole.parse().ok()?;
    (second < 60).then_some((second, micros))
}

/// Two digits from 00 to `below` - 1.
fn two_digits(text: &str, below: u8) -> Option<u8> {
    let value: u8 = (text.len() == 2 && digits(text))
        .then(|| text.parse().ok())
        .flatten()?;
    (value < below).then_some(value)
}

/// A `DateTime` of the csv: the date, `T` or a space, `hh:mm:ss` and a
/// fraction (§9.4).
fn csv_date_time(text: &str) -> Option<DateTime> {
    let date = csv_date(text.get(..10)?)?;
    let rest = text.get(10..)?;
    let time = rest.strip_prefix(['T', ' '])?;
    let mut parts = time.splitn(3, ':');
    let hour = two_digits(parts.next()?, 24)?;
    let minute = two_digits(parts.next()?, 60)?;
    let (second, micros) = seconds(parts.next()?)?;
    DateTime::new(date, hour, minute, second, micros)
}

/// A Duration of the csv: `-`, hours of one digit or more, `mm:ss` and a
/// fraction, within the microseconds of an `i64` (§9.4).
fn csv_duration(text: &str) -> Option<Duration> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(body) => (true, body),
        None => (false, text),
    };
    let mut parts = body.splitn(3, ':');
    let hours = parts.next()?;
    if !digits(hours) {
        return None;
    }
    let minute = two_digits(parts.next()?, 60)?;
    let (second, micros) = seconds(parts.next()?)?;
    let seconds = i128::from(hours.parse::<u64>().ok()?) * 3600
        + i128::from(minute) * 60
        + i128::from(second);
    let magnitude = seconds * 1_000_000 + i128::from(micros);
    let micros = if negative { -magnitude } else { magnitude };
    i64::try_from(micros).ok().map(Duration::from_micros)
}

/// The custom palette of an xls (§5.3): the first 56 distinct colours, in
/// the order in which `write` registers the Styles and, in a Style, font,
/// fill, then the borders top, right, bottom and left.
struct Palette(Vec<Color>);

impl Palette {
    const SLOTS: usize = 56;

    fn of(workbook: &Workbook) -> Self {
        let mut palette = Self(Vec::new());
        for sheet in &workbook.sheets {
            // `write` adds the Styles of the Cells, then those of the rows
            // that have Cells.
            for cell in sheet.cells.values() {
                if let Some(style) = &cell.style {
                    palette.add(style);
                }
            }
            let rows: BTreeSet<u32> = sheet.cells.keys().map(|&(row, _)| row).collect();
            for row in rows {
                if let Some(style) = sheet.row_styles.get(&row) {
                    palette.add(style);
                }
            }
        }
        palette
    }

    fn add(&mut self, style: &Style) {
        for color in colors(style) {
            if self.0.len() < Self::SLOTS && !self.0.contains(&color) {
                self.0.push(color);
            }
        }
    }

    /// `color` itself if it has a slot, else the nearest slot in RGB, the
    /// lowest of equals (§5.3).
    fn map(&self, color: Color) -> Color {
        if self.0.contains(&color) {
            return color;
        }
        let distance = |slot: &Color| {
            let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
            d(slot.r(), color.r()) + d(slot.g(), color.g()) + d(slot.b(), color.b())
        };
        // `min_by_key` keeps the first of equal keys: the lowest slot.
        self.0.iter().copied().min_by_key(distance).unwrap_or(color)
    }

    fn apply(&self, style: &mut Style) {
        let map = |color: &mut Option<Color>| *color = color.map(|color| self.map(color));
        map(&mut style.font.color);
        map(&mut style.fill);
        for border in [
            &mut style.borders.top,
            &mut style.borders.right,
            &mut style.borders.bottom,
            &mut style.borders.left,
        ]
        .into_iter()
        .flatten()
        {
            map(&mut border.color);
        }
    }
}

/// The colours of `style` in the order of the palette (§5.3).
fn colors(style: &Style) -> impl Iterator<Item = Color> {
    let borders = [
        style.borders.top,
        style.borders.right,
        style.borders.bottom,
        style.borders.left,
    ];
    [style.font.color, style.fill]
        .into_iter()
        .chain(
            borders
                .into_iter()
                .map(|border| border.and_then(|b| b.color)),
        )
        .flatten()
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
    palette: Option<&Palette>,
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
        approximated_in_ods(&mut style);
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
        style.number_format = style.number_format.map(read_in_ods);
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

/// `style` as ods reads it back, by the fixed table of §5.3: ODF has no
/// hair nor dash-dot borders, nor the alignments of Excel alone.
fn approximated_in_ods(style: &mut Style) {
    for border in [
        &mut style.borders.top,
        &mut style.borders.right,
        &mut style.borders.bottom,
        &mut style.borders.left,
    ]
    .into_iter()
    .flatten()
    {
        let approximated = match border.style {
            BorderStyle::Hair => BorderStyle::Thin,
            BorderStyle::DashDot | BorderStyle::DashDotDot => BorderStyle::Dashed,
            BorderStyle::MediumDashDot
            | BorderStyle::MediumDashDotDot
            | BorderStyle::SlantDashDot => BorderStyle::MediumDashed,
            other => other,
        };
        *border = Border::new(approximated, border.color);
    }
    style.h_align = style.h_align.map(|align| match align {
        HAlign::CenterContinuous => HAlign::Center,
        HAlign::Distributed => HAlign::Justify,
        other => other,
    });
    style.v_align = style.v_align.map(|align| match align {
        VAlign::Justify => VAlign::Top,
        VAlign::Distributed => VAlign::Center,
        other => other,
    });
}

/// What a Number Format makes of a serial (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Number,
    Date,
    DateTime,
    Duration,
}

/// The Number Formats of the generator, each with what it makes of a
/// serial by the rules of §5.1, written by hand: a time alone or an
/// elapsed time is a Duration. The first three are the default formats of
/// the dates; "General" is the default of the Workbook.
const FORMATS: [(&str, Kind); 22] = [
    ("mm-dd-yy", Kind::Date),
    ("m/d/yy h:mm", Kind::DateTime),
    ("[h]:mm:ss", Kind::Duration),
    ("General", Kind::Number),
    ("0", Kind::Number),
    ("0.00", Kind::Number),
    ("#,##0.00", Kind::Number),
    ("0%", Kind::Number),
    ("0.00E+00", Kind::Number),
    ("# ?/?", Kind::Number),
    ("@", Kind::Number),
    ("\"cost\" 0.00;[Red]-0.00", Kind::Number),
    ("yyyy-mm-dd", Kind::Date),
    ("d/m/yyyy", Kind::Date),
    ("[$-410]dddd d mmmm yyyy", Kind::Date),
    ("yyyy-mm-dd hh:mm:ss.000", Kind::DateTime),
    ("d mmm yyyy h:mm AM/PM", Kind::DateTime),
    ("hh:mm", Kind::Duration),
    ("h:mm:ss AM/PM", Kind::Duration),
    ("[mm]:ss", Kind::Duration),
    ("mm:ss.0", Kind::Duration),
    ("[Blue]0;\"negative\"", Kind::Number),
];

/// The formats of [`FORMATS`] that ods reads back in another form, the
/// canonical form of the translator (§5.3.1): adjacent texts are one
/// `number:text`. The others read back as written.
const IN_ODS: [(&str, &str); 1] = [("\"cost\" 0.00;[Red]-0.00", "\"cost \"0.00;[Red]-0.00")];

/// `format` as ods reads it back (§5.3.1).
fn read_in_ods(format: String) -> String {
    IN_ODS
        .iter()
        .find(|(written, _)| *written == format)
        .map_or(format, |(_, read)| (*read).to_owned())
}

/// The kind of `format`: every format of the round trip is in [`FORMATS`],
/// and without one the Cell is General.
fn kind_of(format: Option<&str>) -> Kind {
    let format = format.unwrap_or("General");
    FORMATS
        .iter()
        .find(|(known, _)| *known == format)
        .map_or(Kind::Number, |(_, kind)| *kind)
}

/// `value` as it reads back under a Number Format of `kind` (§5.1): a
/// Number, `Date`, `DateTime` or `Duration` is a serial in the file, and
/// the format chooses the Value.
fn retyped(value: Owned, kind: Kind) -> Owned {
    let serial = match (&value, kind) {
        (Owned::Number(_), Kind::Number)
        | (Owned::Date(_), Kind::Date)
        | (Owned::DateTime(_), Kind::DateTime)
        | (Owned::Duration(_), Kind::Duration) => return value,
        (Owned::Number(number), _) => *number,
        (Owned::Date(date), _) => date_serial(*date),
        (Owned::DateTime(date_time), _) => date_time_serial(*date_time),
        (Owned::Duration(duration), _) => duration_serial(*duration),
        _ => return value,
    };
    read_serial(serial, kind)
}

/// The Value of `serial` under a Number Format of `kind` (§5.1), rounded
/// to the microsecond; a serial that is no date stays a Number.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "in range, checked first"
)]
fn read_serial(serial: f64, kind: Kind) -> Owned {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    let per_day = MICROS_PER_DAY as f64;
    match kind {
        Kind::Number => Owned::Number(serial),
        Kind::Duration => {
            let micros = (serial * per_day).round();
            if (-LIMIT..LIMIT).contains(&micros) {
                Owned::Duration(Duration::from_micros(micros as i64))
            } else {
                Owned::Number(serial)
            }
        }
        Kind::Date | Kind::DateTime => {
            if !(0.0..3_000_000.0).contains(&serial) {
                return Owned::Number(serial);
            }
            let mut days = serial.floor() as i64;
            let mut micros = ((serial - serial.floor()) * per_day).round() as i64;
            if micros == MICROS_PER_DAY {
                days += 1;
                micros = 0;
            }
            // Serial 0 and the 29 February 1900 of serial 60 are no date.
            if days == 0 || days == 60 {
                return Owned::Number(serial);
            }
            let days = if days > 60 { days - 1 } else { days };
            let Some(date) = date_after_1899_12_31(days) else {
                return Owned::Number(serial);
            };
            if kind == Kind::Date && micros == 0 {
                return Owned::Date(date);
            }
            let (seconds, microsecond) = (micros / 1_000_000, micros % 1_000_000);
            let time = DateTime::new(
                date,
                (seconds / 3600) as u8,
                (seconds / 60 % 60) as u8,
                (seconds % 60) as u8,
                microsecond as u32,
            );
            time.map_or(Owned::Number(serial), Owned::DateTime)
        }
    }
}

/// The date `days` after 1899-12-31, if it is in 9999 or before.
fn date_after_1899_12_31(days: i64) -> Option<Date> {
    let target = days_from_year_one(date(1899, 12, 31)) + days;
    let first_of = |year: u16, month: u8| Date::new(year, month, 1).map(days_from_year_one);
    let mut year = 1900_u16;
    while year < 9999 && first_of(year + 1, 1)? <= target {
        year += 1;
    }
    let mut month = 12_u8;
    while first_of(year, month)? > target {
        month -= 1;
    }
    let day = u8::try_from(target - first_of(year, month)? + 1).ok()?;
    Date::new(year, month, day)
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

const MICROS_PER_DAY: i64 = 86_400_000_000;

/// `count` gaps between two `f64` around `serial`, in whole microseconds.
fn gaps(serial: f64, count: f64) -> u64 {
    let serial = serial.abs();
    let gap = f64::from_bits(serial.to_bits() + 1) - serial;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "positive, at most a few thousand microseconds"
    )]
    let micros = (count * gap * MICROS_PER_DAY as f64).floor() as u64;
    micros
}

/// Days from 0001-01-01 to `date`, in the proleptic Gregorian calendar.
fn days_from_year_one(date: Date) -> i64 {
    const DAYS_BEFORE_MONTH: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let year = i64::from(date.year());
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let past = year - 1;
    past * 365 + past / 4 - past / 100
        + past / 400
        + DAYS_BEFORE_MONTH[usize::from(date.month() - 1)]
        + i64::from(leap && date.month() > 2)
        + i64::from(date.day())
        - 1
}

fn micros_of_day(value: DateTime) -> i64 {
    ((i64::from(value.hour()) * 60 + i64::from(value.minute())) * 60 + i64::from(value.second()))
        * 1_000_000
        + i64::from(value.microsecond())
}

fn micros_of_date_time(value: DateTime) -> i64 {
    days_from_year_one(value.date()) * MICROS_PER_DAY + micros_of_day(value)
}

/// The serial of `value` in the 1900 Date System (§5.1): 1899-12-31 is 0,
/// and from 1900-03-01 on one more for the 29 February 1900 of Excel.
#[expect(
    clippy::cast_precision_loss,
    reason = "at most 2,958,465: exact in an f64"
)]
fn date_serial(value: Date) -> f64 {
    let days = days_from_year_one(value) - days_from_year_one(date(1899, 12, 31));
    let days = if days >= 60 { days + 1 } else { days };
    days as f64
}

/// The serial of `value`: the serial of its date plus the fraction of the
/// day, kept below 10000-01-01 (§5.1).
#[expect(
    clippy::cast_precision_loss,
    reason = "below one day of microseconds: exact in an f64"
)]
fn date_time_serial(value: DateTime) -> f64 {
    const LAST: f64 = 2_958_466.0;
    let serial = date_serial(value.date()) + micros_of_day(value) as f64 / MICROS_PER_DAY as f64;
    if serial >= LAST {
        f64::from_bits(LAST.to_bits() - 1)
    } else {
        serial
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "the size of a serial is what matters, not its last bits"
)]
fn duration_serial(value: Duration) -> f64 {
    value.as_micros() as f64 / MICROS_PER_DAY as f64
}

#[expect(clippy::expect_used, reason = "only the constant dates of the tests")]
fn date(year: u16, month: u8, day: u8) -> Date {
    Date::new(year, month, day).expect("a valid date")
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

/// Names of Sheets, some of which a Formula must quote (§5.2): a space,
/// a quote, a leading digit, an R1C1 reference.
const NAMES: [&str; 8] = [
    "Sheet1",
    "Data",
    "x",
    "My Sheet",
    "2024",
    "Ünï cödé",
    "a'b",
    "R1C1",
];

/// The names of [`NAMES`] that a reference can use without quotes.
const PLAIN: [&str; 3] = ["Sheet1", "Data", "x"];

/// The names of [`NAMES`] that xls reads back without quotes: those the
/// parser reads bare (§9.2, decision of 4.31), `2024` too.
const BARE: [&str; 4] = ["Sheet1", "Data", "x", "2024"];

/// The Cells of a Sheet with the index of their Style, the rows with the
/// index of their Style, the widths and the merged ranges.
type SheetParts = (
    BTreeMap<(u32, u16), (Owned, Option<usize>, Option<Formula>)>,
    BTreeMap<u32, usize>,
    BTreeMap<u16, f64>,
    Vec<CellRange>,
);

/// The File Formats a Workbook of the generator passes through: one for
/// the round trip, two for a pair of the matrix (§12). The generator stays
/// within the limits of both, and a Formula carries the text it reads back
/// with after both.
#[derive(Debug, Clone, Copy)]
struct Formats(Format, Format);

impl Formats {
    fn has(self, format: Format) -> bool {
        self.0 == format || self.1 == format
    }

    /// Whether one of the two writes the dates as serials (§5.1), which
    /// start in 1900 and know no subnormal Number.
    fn serials(self) -> bool {
        serials(self.0) || serials(self.1)
    }
}

/// A Workbook of the pair `from` → `to` of the matrix (§12), within the
/// limits of both File Formats.
pub(crate) fn pair(from: Format, to: Format) -> impl Strategy<Value = Workbook> {
    workbook_in(Formats(from, to))
}

/// A Workbook that the writers accept: one to four Sheets with Cells of
/// every Value, some with a Style of their own and some in a row with a
/// Style, taken from a few Styles so that they repeat (in xls more, so that
/// their colours can pass the 56 of the palette); Formulas that cite the
/// Sheets; widths, merged ranges and Document Properties.
pub(crate) fn workbook(format: Format) -> impl Strategy<Value = Workbook> {
    workbook_in(Formats(format, format))
}

fn workbook_in(format: Formats) -> impl Strategy<Value = Workbook> {
    // §9.4: the csv writes one Sheet.
    let csv = format.has(Format::Csv);
    let names = names().prop_map(move |mut names| {
        if csv {
            names.truncate(1);
        }
        names
    });
    names.prop_flat_map(move |names| {
        let count = style_count(format);
        let sheets = prop::collection::vec(sheet(format, prefixes(&names, format)), names.len());
        let styles = prop::collection::vec(styles(format), count);
        (Just(names), sheets, styles, properties()).prop_map(
            |(names, sheets, styles, properties)| {
                let sheets = names
                    .into_iter()
                    .zip(sheets)
                    .map(|(name, (cells, row_styles, widths, merges))| {
                        let cells = cells
                            .into_iter()
                            .map(|(at, (value, style, formula))| {
                                let style = style.map(|index| styles[index].clone());
                                let cell = Cell {
                                    value,
                                    style,
                                    formula,
                                };
                                (at, cell)
                            })
                            .collect();
                        let row_styles = row_styles
                            .into_iter()
                            .map(|(row, index)| (row, styles[index].clone()))
                            .collect();
                        Sheet {
                            name,
                            cells,
                            row_styles,
                            widths,
                            merges,
                        }
                    })
                    .collect();
                Workbook { sheets, properties }
            },
        )
    })
}

/// One to three names of [`NAMES`] in any order and, sometimes, a name
/// of any characters the writers accept (§9.2), unique ignoring case.
fn names() -> impl Strategy<Value = Vec<String>> {
    let known = prop::sample::subsequence(NAMES.to_vec(), 1..=3).prop_shuffle();
    let allowed = any::<char>().prop_filter("a character of a Sheet name", |&c| {
        u32::from(c) <= 0xFFFF && xml_char(c) && !"[]:*?/\\".contains(c)
    });
    let other = prop::collection::vec(allowed, 1..=31)
        .prop_map(String::from_iter)
        .prop_filter("no quote at the edges", |name| {
            !name.starts_with('\'') && !name.ends_with('\'')
        });
    (known, prop::option::of(other)).prop_map(|(known, other)| {
        let mut names: Vec<String> = known.into_iter().map(str::to_owned).collect();
        if let Some(other) = other
            && !names
                .iter()
                .any(|name| name.to_lowercase() == other.to_lowercase())
        {
            names.push(other);
        }
        names
    })
}

/// The prefixes a reference can take with the Sheets `names`, as written
/// and as `format` reads them back: none, each Sheet of [`NAMES`] quoted,
/// the plain ones also without quotes and in lowercase, and a 3D range
/// between two of them. xlsx keeps the text (§5.2). xls keeps the Sheets,
/// not the text: it reads back the name of the Sheet, quoted only when the
/// parser needs it (§9.2). ods reads back the name as written, quoted only
/// when the parser needs it (§9.3). Through both, a lowercase name reads
/// back as the Sheet's name if one of the two is xls.
fn prefixes(names: &[String], format: Formats) -> Vec<Piece> {
    let known: Vec<&String> = names
        .iter()
        .filter(|name| NAMES.contains(&name.as_str()))
        .collect();
    let escaped = |name: &str| name.replace('\'', "''");
    let plain = |name: &str| PLAIN.contains(&name);
    let bare = |name: &str| BARE.contains(&name);
    let mut prefixes = vec![(String::new(), String::new())];
    for name in &known {
        let read = if bare(name) {
            format!("{name}!")
        } else {
            format!("'{}'!", escaped(name))
        };
        prefixes.push((format!("'{}'!", escaped(name)), read.clone()));
        if plain(name) {
            let lower = format!("{}!", name.to_lowercase());
            let lower_read = if format.has(Format::Ods) && !format.has(Format::Xls) {
                lower.clone()
            } else {
                read.clone()
            };
            prefixes.push((format!("{name}!"), read));
            prefixes.push((lower, lower_read));
        }
    }
    if let [first, second, ..] = known.as_slice() {
        let range = format!("{}:{}", escaped(first), escaped(second));
        let read = if bare(first) && bare(second) {
            format!("{range}!")
        } else {
            format!("'{range}'!")
        };
        prefixes.push((format!("'{range}'!"), read));
    }
    if !format.has(Format::Xls) && !format.has(Format::Ods) {
        for (written, read) in &mut prefixes {
            read.clone_from(written);
        }
    }
    prefixes
}

/// Whether XML 1.0 represents `c` (§9.0).
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}')
        || u32::from(c) > 0xFFFF
}

/// The last row and the last column of the grid of `format` (§9.0).
fn last_cell(format: Formats) -> (u32, u16) {
    if format.has(Format::Xls) {
        (65_535, 255)
    } else {
        (1_048_575, 16_383)
    }
}

/// The Styles of a Workbook of `format`: in xls enough, half of them full
/// of colours, to pass the 56 slots of the palette (§5.3).
fn style_count(format: Formats) -> usize {
    if format.has(Format::Xls) { 24 } else { 4 }
}

/// A Style of `format`: in xls half of them with six colours, so that the
/// Workbook passes the 56 slots of the palette.
fn styles(format: Formats) -> impl Strategy<Value = Style> {
    let colorful = (style(), prop::collection::vec(color(), 6)).prop_map(|(mut style, colors)| {
        style.font.color = Some(colors[0]);
        style.fill = Some(colors[1]);
        let sides = [
            &mut style.borders.top,
            &mut style.borders.right,
            &mut style.borders.bottom,
            &mut style.borders.left,
        ];
        for (side, &color) in sides.into_iter().zip(&colors[2..]) {
            *side = Some(Border::new(BorderStyle::Thin, Some(color)));
        }
        style
    });
    let colorful_weight = u32::from(format.has(Format::Xls));
    prop_oneof![1 => style(), colorful_weight => colorful]
}

/// The parts of a Sheet of `format` whose Formulas cite the Sheets with
/// `prefixes`.
fn sheet(format: Formats, prefixes: Vec<Piece>) -> impl Strategy<Value = SheetParts> {
    let (last_row, last_column) = last_cell(format);
    let row = move || prop_oneof![4 => 0_u32..30, 1 => Just(last_row)];
    let column = move || prop_oneof![4 => 0_u16..20, 1 => Just(last_column)];
    let count = style_count(format);
    let cell = (
        value(format),
        prop::option::of(0..count),
        prop::option::weighted(0.3, formula(format, prefixes)),
    );
    let cells = prop::collection::btree_map((row(), column()), cell, 0..30);
    let row_styles = prop::collection::btree_map(row(), 0..count, 0..5);
    let width = prop_oneof![
        prop::sample::select(vec![0.0, 0.5, 1.0, 8.43, 15.5, 255.0]),
        0.0_f64..=255.0,
    ];
    let widths = prop::collection::btree_map(column(), width, 0..6);
    (cells, row_styles, widths, merges(format))
}

/// Merged ranges of two Cells or more that do not overlap, one of them
/// sometimes at the corner of the grid of `format` (§5.5).
fn merges(format: Formats) -> impl Strategy<Value = Vec<CellRange>> {
    let (last_row, last_column) = last_cell(format);
    let range = prop_oneof![
        5 => (0_u32..30, 0_u16..20, 0_u32..3, 0_u16..3),
        1 => Just((last_row - 1, last_column - 1, 1, 1)),
    ];
    prop::collection::vec(range, 0..6).prop_map(|ranges| {
        let mut kept: Vec<CellRange> = Vec::new();
        for (row, column, height, width) in ranges {
            let Some(range) = CellRange::new(row, column, row + height, column + width) else {
                continue;
            };
            let single = height == 0 && width == 0;
            let overlaps = kept.iter().any(|other| {
                range.first_row() <= other.last_row()
                    && other.first_row() <= range.last_row()
                    && range.first_column() <= other.last_column()
                    && other.first_column() <= range.last_column()
            });
            if !single && !overlaps {
                kept.push(range);
            }
        }
        kept
    })
}

/// Document Properties that the writers accept (§5.6): any text XML
/// represents, dates from 1601 to 9999.
fn properties() -> impl Strategy<Value = DocumentProperties> {
    let text = || prop::option::of(property_text());
    let time = || {
        prop::option::of(
            prop_oneof![
                -11_644_473_600_i64..=253_402_300_799,
                prop::sample::select(vec![-11_644_473_600, 0, 253_402_300_799]),
            ]
            .prop_map(Timestamp::from_unix_seconds),
        )
    };
    (
        text(),
        text(),
        text(),
        text(),
        text(),
        text(),
        time(),
        time(),
    )
        .prop_map(
            |(
                title,
                subject,
                author,
                keywords,
                description,
                last_modified_by,
                created,
                modified,
            )| {
                let mut properties = DocumentProperties::default();
                properties.title = title;
                properties.subject = subject;
                properties.author = author;
                properties.keywords = keywords;
                properties.description = description;
                properties.last_modified_by = last_modified_by;
                properties.created = created;
                properties.modified = modified;
                properties
            },
        )
}

/// Text of a Document Property: characters XML represents, with the ones
/// the writers escape more likely than chance.
fn property_text() -> impl Strategy<Value = String> {
    let special = prop::sample::select(vec!['\r', '\n', '\t', ' ', '<', '&', '_', 'x', '0']);
    let chars = prop::collection::vec(
        prop_oneof![any::<char>().prop_filter("XML", |&c| xml_char(c)), special],
        0..20,
    )
    .prop_map(String::from_iter);
    prop_oneof![
        4 => chars,
        1 => prop::sample::select(vec!["", " edge ", "_x000D_", "a\r\nb"]).prop_map(str::to_owned),
    ]
}

/// A piece of a Formula: the text written and the text it reads back with.
type Piece = (String, String);

/// A Formula that the writers of `format` accept (§5.2), with the canonical
/// text it reads back with: function names, references, booleans and error
/// codes in uppercase, Numbers in their shortest form, the rest as written.
/// Its references take the prefixes `prefixes`. In xls (§9.2) only the
/// functions of BIFF8 with their number of arguments, no names nor arrays,
/// and the text reads back without spaces and with the ranges turned
/// around.
fn formula(format: Formats, prefixes: Vec<Piece>) -> impl Strategy<Value = Formula> {
    let xls = format.has(Format::Xls);
    let mut constants = vec!["\"a\"\"b\"", "\"\"", "\"some text\""];
    if !xls {
        constants.push("{1,2;3,4}");
    }
    let constant =
        prop::sample::select(constants).prop_map(|text| (text.to_owned(), text.to_owned()));
    let names = prop::sample::select(vec!["my_name", "Rate", "_total", "Name.With.Dots"])
        .prop_map(|name| (name.to_owned(), name.to_owned()));
    // §9.2: xls writes no names.
    let names_weight = u32::from(!xls);
    // §9.3: OpenFormula has no logical constants, so in ods a Bool is a
    // call and reads back as one.
    let ods = format.has(Format::Ods);
    let booleans = cased(&["TRUE", "FALSE"]).prop_map(move |(text, upper)| {
        let canonical = if ods { format!("{upper}()") } else { upper };
        (text, canonical)
    });
    let leaf = prop_oneof![
        1 => number_text(),
        1 => constant,
        1 => booleans,
        1 => cased(&["#N/A", "#DIV/0!", "#REF!"]),
        1 => reference(format, prefixes),
        names_weight => names,
    ];
    let expression = leaf.prop_recursive(3, 16, 4, move |inner| {
        let separator = prop::sample::select(vec![",", ", "]);
        let call = if xls {
            biff8_call(inner.clone(), separator).boxed()
        } else {
            xlsx_call(inner.clone(), separator).boxed()
        };
        let operator = prop::sample::select(vec![
            "+", "-", "*", "/", "^", "&", "=", "<>", "<", ">", "<=", ">=",
        ]);
        let space = prop::sample::select(vec!["", " ", "\r\n"]);
        let binary = (inner.clone(), operator, space, inner.clone()).prop_map(
            move |((a, a_upper), operator, space, (b, b_upper))| {
                // §9.2: xls keeps no spaces.
                let kept = if xls { "" } else { space };
                (
                    format!("{a}{space}{operator}{space}{b}"),
                    format!("{a_upper}{kept}{operator}{kept}{b_upper}"),
                )
            },
        );
        prop_oneof![
            call,
            binary,
            inner
                .clone()
                .prop_map(|(text, upper)| (format!("-{text}"), format!("-{upper}"))),
            inner
                .clone()
                .prop_map(|(text, upper)| (format!("{text}%"), format!("{upper}%"))),
            inner.prop_map(|(text, upper)| (format!("({text})"), format!("({upper})"))),
        ]
    });
    expression.prop_map(|(text, canonical)| Formula {
        text: format!("={text}"),
        canonical: format!("={canonical}"),
    })
}

/// A call of the functions of xlsx (§5.2): known, future and unknown ones,
/// which keep the case they were written with, with up to three arguments.
fn xlsx_call(
    argument: BoxedStrategy<Piece>,
    separator: impl Strategy<Value = &'static str>,
) -> impl Strategy<Value = Piece> {
    let functions = prop_oneof![
        4 => cased(&[
            "SUM", "AVERAGE", "IF", "CONCAT", "ROUND", "MAX", "XLOOKUP", "TEXTJOIN",
        ]),
        1 => cased(&["MYFUNC", "UDF.TOTAL"]).prop_map(|(text, _)| (text.clone(), text)),
    ];
    (functions, prop::collection::vec(argument, 0..4), separator).prop_map(
        |((name, upper), arguments, separator)| {
            let (written, canonical): (Vec<_>, Vec<_>) = arguments.into_iter().unzip();
            (
                format!("{name}({})", written.join(separator)),
                format!("{upper}({})", canonical.join(separator)),
            )
        },
    )
}

/// A call of a function of BIFF8 with as many arguments as it takes
/// (§9.2), read back without the spaces after the commas.
fn biff8_call(
    argument: BoxedStrategy<Piece>,
    separator: impl Strategy<Value = &'static str>,
) -> impl Strategy<Value = Piece> {
    let functions = prop::sample::select(vec![
        ("SUM", 1, 3),
        ("AVERAGE", 1, 3),
        ("IF", 2, 3),
        ("ROUND", 2, 2),
        ("MAX", 1, 3),
        ("ABS", 1, 1),
        ("LEN", 1, 1),
        ("CONCATENATE", 1, 3),
        ("NOW", 0, 0),
    ]);
    let case = any::<u64>();
    (
        functions,
        case,
        prop::collection::vec(argument, 3),
        0_usize..=3,
        separator,
    )
        .prop_map(|((name, least, most), case, arguments, count, separator)| {
            let (written, canonical): (Vec<_>, Vec<_>) =
                arguments.into_iter().take(count.clamp(least, most)).unzip();
            (
                format!("{}({})", with_case(name, case), written.join(separator)),
                format!("{name}({})", canonical.join(",")),
            )
        })
}

/// `word` with each letter in lowercase where `bits` has a 1.
fn with_case(word: &str, bits: u64) -> String {
    word.chars()
        .enumerate()
        .map(|(at, c)| {
            if bits >> (at % 64) & 1 == 1 {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

/// One of `words`, each letter in either case, and the word in uppercase.
fn cased(words: &[&'static str]) -> impl Strategy<Value = Piece> + use<> {
    (prop::sample::select(words.to_vec()), any::<u64>())
        .prop_map(|(word, bits)| (with_case(word, bits), word.to_owned()))
}

/// A Number as written, and in its shortest form.
fn number_text() -> impl Strategy<Value = Piece> {
    prop::sample::select(vec![
        ("1", "1"),
        ("2.5", "2.5"),
        ("100", "100"),
        ("1E+21", "1E+21"),
        ("1E-7", "1E-7"),
        ("1.50", "1.5"),
        (".5", "0.5"),
        ("1e3", "1000"),
        ("007", "7"),
    ])
    .prop_map(|(text, canonical)| (text.to_owned(), canonical.to_owned()))
}

/// A Cell of a reference: `$` of the column, the column as written and in
/// uppercase, `$` of the row, the row.
type CellParts = (
    &'static str,
    String,
    &'static str,
    &'static str,
    &'static str,
);

/// A reference to a Cell, an area, columns or rows of the grid of `format`,
/// with or without `$` and one of `prefixes`. xlsx keeps the prefix as
/// written (§5.2); xls reads back the Sheet's own name and turns the
/// ranges written backwards around, each end of a dimension with its `$`
/// (§9.2).
fn reference(format: Formats, prefixes: Vec<Piece>) -> impl Strategy<Value = Piece> {
    let xls = format.has(Format::Xls);
    let (columns, rows) = if xls {
        (["A", "B", "Z", "AA", "IV"], ["1", "2", "10", "65536"])
    } else {
        (["A", "B", "Z", "AA", "XFD"], ["1", "2", "10", "1048576"])
    };
    // The column as written, in either case, and its word in uppercase.
    let column = move || {
        (prop::sample::select(columns.to_vec()), any::<u64>())
            .prop_map(|(word, bits)| (with_case(word, bits), word))
    };
    let row = move || prop::sample::select(rows.to_vec());
    let dollar = || prop::sample::select(vec!["", "$"]);
    let cell = move || {
        (dollar(), column(), dollar(), row())
            .prop_map(|(d1, (c, c_upper), d2, r)| (d1, c, d2, r, c_upper))
    };
    let text = |(d1, c, d2, r, _): &CellParts| format!("{d1}{c}{d2}{r}");
    let upper = |(d1, _, d2, r, c): &CellParts| format!("{d1}{c}{d2}{r}");
    let area = prop_oneof![
        cell().prop_map(move |a| (text(&a), upper(&a))),
        (cell(), cell()).prop_map(move |(a, b)| {
            let written = format!("{}:{}", text(&a), text(&b));
            if !xls {
                return (written, format!("{}:{}", upper(&a), upper(&b)));
            }
            // §9.2: each dimension from its lower end, with its `$`.
            let (c1, c2) = ordered((a.4, a.0), (b.4, b.0), column_index);
            let (r1, r2) = ordered((a.3, a.2), (b.3, b.2), row_index);
            (written, xls_area(c1, c2, r1, r2))
        }),
        (column(), column()).prop_map(move |((a, a_upper), (b, b_upper))| {
            let written = format!("{a}:{b}");
            if !xls {
                return (written, format!("{a_upper}:{b_upper}"));
            }
            // Whole columns are rows 1 to 65,536, absolute.
            let (c1, c2) = ordered((a_upper, ""), (b_upper, ""), column_index);
            (written, xls_area(c1, c2, ("1", "$"), ("65536", "$")))
        }),
        (row(), row()).prop_map(move |(a, b)| {
            let written = format!("{a}:{b}");
            if !xls {
                return (written.clone(), written);
            }
            // Whole rows are columns A to IV, absolute.
            let (r1, r2) = ordered((a, ""), (b, ""), row_index);
            (written, xls_area(("A", "$"), ("IV", "$"), r1, r2))
        }),
    ];
    let sheet = prop::sample::select(prefixes);
    let ods = format.has(Format::Ods);
    (sheet, area).prop_map(move |((written, read), (text, upper))| {
        // §9.3: in ods a 3D reference to one Cell reads back with the Cell
        // once.
        let three_d = read.contains(':');
        let upper = match upper.split_once(':') {
            Some((first, last)) if ods && three_d && first == last && is_cell(first) => {
                first.to_owned()
            }
            _ => upper,
        };
        (format!("{written}{text}"), format!("{read}{upper}"))
    })
}

/// Whether `address` is one Cell, with a column and a row (`$A$1`), not a
/// whole column or row.
fn is_cell(address: &str) -> bool {
    address.contains(|c: char| c.is_ascii_alphabetic())
        && address.contains(|c: char| c.is_ascii_digit())
}

/// The text xls reads back for the area from column `c1` to `c2` and from
/// row `r1` to `r2`, each with its `$` (§9.2): all the rows are whole
/// columns, all the columns whole rows, and both whole rows.
fn xls_area(c1: (&str, &str), c2: (&str, &str), r1: (&str, &str), r2: (&str, &str)) -> String {
    let (all_rows, all_columns) = (r1.0 == "1" && r2.0 == "65536", c1.0 == "A" && c2.0 == "IV");
    let columns = format!("{}{}:{}{}", c1.1, c1.0, c2.1, c2.0);
    let rows = format!("{}{}:{}{}", r1.1, r1.0, r2.1, r2.0);
    match (all_rows, all_columns) {
        (true, false) => columns,
        (_, true) => rows,
        (false, false) => format!(
            "{}{}{}{}:{}{}{}{}",
            c1.1, c1.0, r1.1, r1.0, c2.1, c2.0, r2.1, r2.0
        ),
    }
}

/// `a` and `b` from the lower `key` to the higher.
fn ordered<T, U>(a: (T, U), b: (T, U), key: impl Fn(T) -> u32) -> ((T, U), (T, U))
where
    T: Copy,
{
    if key(b.0) < key(a.0) { (b, a) } else { (a, b) }
}

/// The index of a column written in letters, from 1.
fn column_index(column: &str) -> u32 {
    column
        .bytes()
        .fold(0, |index, letter| index * 26 + u32::from(letter - b'A') + 1)
}

fn row_index(row: &str) -> u32 {
    row.parse().unwrap_or(0)
}

/// A Style that the writers accept (§5.3, §9.1, §9.3), every attribute
/// present or absent.
fn style() -> impl Strategy<Value = Style> {
    let alignment = (
        prop::option::of(prop::sample::select(vec![
            HAlign::General,
            HAlign::Left,
            HAlign::Center,
            HAlign::Right,
            HAlign::Fill,
            HAlign::Justify,
            HAlign::CenterContinuous,
            HAlign::Distributed,
        ])),
        prop::option::of(prop::sample::select(vec![
            VAlign::Top,
            VAlign::Center,
            VAlign::Bottom,
            VAlign::Justify,
            VAlign::Distributed,
        ])),
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
        // §5.3: vertical text only without a rotation.
        (
            prop::option::of(-90_i16..=90),
            prop::option::of(any::<bool>()),
        )
            .prop_filter("vertical text with a rotation", |(rotation, vertical)| {
                *vertical != Some(true) || rotation.unwrap_or(0) == 0
            }),
    );
    let protection = (
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
    );
    let format = prop::option::of(prop::sample::select(FORMATS.to_vec()));
    (
        font(),
        prop::option::of(color()),
        borders(),
        alignment,
        protection,
        format,
    )
        .prop_map(
            |(
                font,
                fill,
                borders,
                (h, v, wrap, shrink, (rotation, vertical)),
                (locked, hidden),
                format,
            )| {
                let mut style = Style::default();
                style.font = font;
                style.fill = fill;
                style.borders = borders;
                style.h_align = h;
                style.v_align = v;
                style.wrap_text = wrap;
                style.shrink_to_fit = shrink;
                style.rotation = rotation;
                style.vertical_text = vertical;
                style.locked = locked;
                style.hidden = hidden;
                style.number_format = format.map(|(format, _)| format.to_owned());
                style
            },
        )
}

/// A font of 1 to 31 characters and 1 to 409 points (§9.1).
fn font() -> impl Strategy<Value = Font> {
    let name = prop::sample::select(vec![
        "Calibri",
        "Arial",
        "Aptos Narrow",
        "Times New Roman",
        "X",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcde",
        "Ünïcödé €",
    ]);
    let size = prop_oneof![
        prop::sample::select(vec![1.0, 8.0, 10.0, 10.3, 11.0, 409.0]),
        1.0_f64..=409.0,
    ];
    (
        prop::option::of(name),
        prop::option::of(size),
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
        prop::option::of(prop::sample::select(vec![
            Underline::Single,
            Underline::Double,
        ])),
        prop::option::of(any::<bool>()),
        prop::option::of(color()),
    )
        .prop_map(
            |(name, size, bold, italic, underline, strikethrough, color)| {
                let mut font = Font::default();
                font.name = name.map(str::to_owned);
                font.size = size;
                font.bold = bold;
                font.italic = italic;
                font.underline = underline;
                font.strikethrough = strikethrough;
                font.color = color;
                font
            },
        )
}

fn color() -> impl Strategy<Value = Color> {
    any::<(u8, u8, u8)>().prop_map(|(r, g, b)| Color::rgb(r, g, b))
}

fn borders() -> impl Strategy<Value = Borders> {
    let border = || {
        let style = prop::sample::select(vec![
            BorderStyle::Thin,
            BorderStyle::Medium,
            BorderStyle::Dashed,
            BorderStyle::Dotted,
            BorderStyle::Thick,
            BorderStyle::Double,
            BorderStyle::Hair,
            BorderStyle::MediumDashed,
            BorderStyle::DashDot,
            BorderStyle::MediumDashDot,
            BorderStyle::DashDotDot,
            BorderStyle::MediumDashDotDot,
            BorderStyle::SlantDashDot,
        ]);
        prop::option::of(
            (style, prop::option::of(color())).prop_map(|(style, color)| Border::new(style, color)),
        )
    };
    (border(), border(), border(), border()).prop_map(|(top, right, bottom, left)| {
        let mut borders = Borders::default();
        borders.top = top;
        borders.right = right;
        borders.bottom = bottom;
        borders.left = left;
        borders
    })
}

/// A Value the writer of `format` accepts.
fn value(format: Formats) -> impl Strategy<Value = Owned> {
    prop_oneof![
        Just(Owned::Empty),
        text(format).prop_map(Owned::String),
        number(format).prop_map(Owned::Number),
        any::<bool>().prop_map(Owned::Bool),
        error(format).prop_map(Owned::Error),
        a_date(format).prop_map(Owned::Date),
        date_time(format).prop_map(Owned::DateTime),
        duration().prop_map(Owned::Duration),
    ]
}

/// Any text within the limits, with the characters that the writers
/// escape (§9.1) more likely than chance; in ods only the characters of
/// XML 1.0, which has no escape for the others (§9.3).
fn text(format: Formats) -> impl Strategy<Value = String> {
    let special = prop::sample::select(vec![
        '_', 'x', '0', 'D', '\r', '\n', '\t', ' ', '\u{0}', '\u{1}', '\u{FFFE}', '<', '&', '"',
    ]);
    let ods = format.has(Format::Ods);
    let chars = prop::collection::vec(prop_oneof![any::<char>(), special], 0..20)
        .prop_map(String::from_iter)
        .prop_map(move |text| {
            if ods {
                text.chars().filter(|&c| xml_char(c)).collect()
            } else {
                text
            }
        });
    let csv_weight = u32::from(format.has(Format::Csv));
    let mut look_alikes = LOOK_ALIKES.to_vec();
    if !format.serials() {
        look_alikes.extend(["5e-324", "0001-01-01", "1899-12-31 23:59:59"]);
    }
    // §9.3: the Error Value it reads back as is not one of the 7 of ods.
    if !format.has(Format::Ods) {
        look_alikes.push("#GETTING_DATA");
    }
    prop_oneof![
        4 => chars,
        1 => prop::sample::select(vec!["", "_x000D_", "_x005F_x0041_", " edge ", "\r\n", "a\rb"])
            .prop_map(str::to_owned),
        csv_weight => prop::sample::select(look_alikes).prop_map(str::to_owned),
    ]
}

/// Strings with the form of another Value of the csv, or just outside it,
/// which its Type Inference reads back as that Value or as a String
/// (§9.4).
const LOOK_ALIKES: [&str; 26] = [
    "1",
    "-0",
    "1e3",
    "1.50",
    "1E+21",
    "007",
    ".5",
    "9007199254740992",
    "9007199254740993",
    "1e400",
    "1e-400",
    "0e-400",
    "true",
    "False",
    "#n/a",
    "#FOO",
    "2024-03-01",
    "2024-02-30",
    "2024-03-01T13:45:00.1234567",
    "2024-03-01 24:00:00",
    "2024-03-01 13:45",
    "0:30:00",
    "-36:30:00.5",
    "12:30",
    "1:60:00",
    "TRUE ",
];

/// Any finite Number: in xlsx and xls not subnormal (§9.1, §9.2), in ods
/// also subnormal (§9.3).
fn number(format: Formats) -> impl Strategy<Value = f64> {
    let subnormal_weight = u32::from(!format.serials());
    prop_oneof![
        4 => (-1_000_000_i32..1_000_000).prop_map(f64::from),
        4 => prop::num::f64::POSITIVE
            | prop::num::f64::NEGATIVE
            | prop::num::f64::NORMAL
            | prop::num::f64::ZERO,
        4 => prop::sample::select(vec![
            -0.0,
            f64::MAX,
            f64::MIN,
            f64::MIN_POSITIVE,
            1e21,
            1e-7
        ]),
        subnormal_weight => prop::num::f64::POSITIVE
            | prop::num::f64::NEGATIVE
            | prop::num::f64::SUBNORMAL,
    ]
}

/// The codes the writer of `format` writes (§5.1), also as `Other`: in
/// ods only the 7 codes of §5.1 (§9.3).
fn error(format: Formats) -> impl Strategy<Value = ErrorValue> {
    let mut codes = vec![
        "#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A",
    ];
    if !format.has(Format::Ods) {
        codes.push("#GETTING_DATA");
    }
    (prop::sample::select(codes), any::<bool>()).prop_map(|(code, other)| {
        if other {
            ErrorValue::Other(code.to_owned())
        } else {
            ErrorValue::from_code(code)
        }
    })
}

/// A date of the 1900 Date System, from 1900-01-01 to 9999-12-31 (§5.1),
/// with its edges more likely than chance; in ods any date of the model,
/// from the year 1 (§9.3).
fn a_date(format: Formats) -> impl Strategy<Value = Date> {
    let first = if format.serials() { 1900 } else { 1 };
    let mut edges = vec![
        date(1900, 1, 1),
        date(1900, 2, 28),
        date(1900, 3, 1),
        date(2079, 6, 6),
        date(9999, 12, 31),
    ];
    if !format.serials() {
        edges.extend([date(1, 1, 1), date(1899, 12, 31), date(1600, 2, 29)]);
    }
    prop_oneof![
        4 => (first..=9999_u16, 1_u8..=12, 1_u8..=31)
            .prop_filter_map("a valid date", |(y, m, d)| Date::new(y, m, d)),
        1 => prop::sample::select(edges),
    ]
}

fn date_time(format: Formats) -> impl Strategy<Value = DateTime> {
    let time = prop_oneof![
        4 => (0_u8..24, 0_u8..60, 0_u8..60, 0_u32..1_000_000),
        1 => prop::sample::select(vec![(0, 0, 0, 0), (0, 0, 0, 1), (23, 59, 59, 999_999)]),
    ];
    (a_date(format), time).prop_filter_map("a valid time", |(date, (h, m, s, us))| {
        DateTime::new(date, h, m, s, us)
    })
}

fn duration() -> impl Strategy<Value = Duration> {
    prop_oneof![
        4 => (-1_000_000_000_000_i64..1_000_000_000_000).prop_map(Duration::from_micros),
        1 => any::<i64>().prop_map(Duration::from_micros),
        1 => prop::sample::select(vec![0, 1, -1, i64::MAX, i64::MIN]).prop_map(Duration::from_micros),
    ]
}
