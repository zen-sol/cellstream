//! The xlsx files of the phase 2 and phase 3 checklists, which Excel
//! desktop resaved as the `excel-NN-*.xlsx` fixtures: written by the
//! `xlsx_checklist` example, and again by the tests that compare them with
//! the fixtures. Needs the `formulas` module next to it.
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`. Some files are variants
//! that cellstream cannot write on purpose, made by rewriting one part of a
//! file it wrote: `_x000D_` instead of `&#13;`, a Number Format of 128
//! characters (spec §5.3.1, §16), and Formulas beyond the limits of Excel
//! or with `xlpm.` (spec §5.2, §9.1).

use std::error::Error;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use cellstream::{
    Border, BorderStyle, Borders, CellInput, CellRange, Color, Date, DateTime, DocumentProperties,
    Duration, ErrorValue, HAlign, PageOrientation, SheetOptions, Style, Timestamp, Underline,
    VAlign, Value, WriteOptions, Writer,
};
use zip::write::SimpleFileOptions;

use super::formulas;

pub(crate) type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// Writes every file of the checklists into `dir`.
pub(crate) fn write_all(dir: &Path) -> Result {
    std::fs::create_dir_all(dir)?;
    properties(dir)?;
    values(dir)?;
    styles(dir)?;
    fonts(dir)?;
    widths(dir)?;
    merged(dir)?;
    shared_strings(dir)?;
    number_formats(dir)?;
    limits(dir)?;
    carriage_return(dir)?;
    formula_file(dir)?;
    formula_limits(dir)?;
    Ok(())
}

pub(crate) fn create(dir: &Path, name: &str, options: WriteOptions) -> Result<Writer<File>> {
    Ok(cellstream::create_path(dir.join(name), options)?)
}

/// A label in column A and a value in column B.
pub(crate) fn labelled<'a>(
    writer: &mut Writer<File>,
    row: u32,
    label: &'a str,
    value: CellInput<'a>,
) -> Result {
    writer.add_row(row, [(0, CellInput::new(label)), (1, value)], None)?;
    Ok(())
}

pub(crate) fn style(change: impl FnOnce(&mut Style)) -> Style {
    let mut style = Style::default();
    change(&mut style);
    style
}

/// Copies the archive `from` to `to`, replacing `old` with `new` in the
/// part `name`, which must contain it.
fn rewrite(from: &Path, to: &Path, name: &str, old: &str, new: &str) -> Result {
    let mut input = zip::ZipArchive::new(File::open(from)?)?;
    let mut output = zip::ZipWriter::new(File::create(to)?);
    for i in 0..input.len() {
        let mut entry = input.by_index(i)?;
        let entry_name = entry.name()?.into_owned();
        let mut text = Vec::new();
        entry.read_to_end(&mut text)?;
        if entry_name == name {
            let xml = String::from_utf8(text)?;
            if !xml.contains(old) {
                return Err(format!("{name} has no {old:?}").into());
            }
            text = xml.replace(old, new).into_bytes();
        }
        output.start_file(entry_name, SimpleFileOptions::DEFAULT)?;
        output.write_all(&text)?;
    }
    output.finish()?;
    Ok(())
}

pub(crate) fn properties(dir: &Path) -> Result {
    properties_in(dir, "01-properties.xlsx")
}

/// The Document Properties file, named `name` (its extension gives the
/// File Format): also the ods checklist.
pub(crate) fn properties_in(dir: &Path, name: &str) -> Result {
    let mut p = DocumentProperties::default();
    p.title = Some("Titolo è € 日本語".into());
    p.subject = Some("Oggetto con emoji 😀".into());
    p.author = Some("Autore Àccentato".into());
    p.keywords = Some("uno, due, tre".into());
    p.description = Some("Descrizione\nsu due righe".into());
    p.last_modified_by = Some("Ultimo Autore".into());
    // 2024-03-01T12:34:56Z and 2025-01-21T08:00:00Z.
    p.created = Some(Timestamp::from_unix_seconds(1_709_296_496));
    p.modified = Some(Timestamp::from_unix_seconds(1_737_446_400));
    let mut w = create(dir, name, WriteOptions::default().properties(p))?;
    w.start_sheet("Properties", &[(0, 40.0)])?;
    labelled(
        &mut w,
        0,
        "See File > Info and Explorer > Properties > Details",
        CellInput::new(Value::Empty),
    )?;
    w.finish()?;
    Ok(())
}

pub(crate) fn values(dir: &Path) -> Result {
    let mut w = create(dir, "02-values.xlsx", WriteOptions::default())?;
    let bordered = w.add_style(style(|s| s.borders = Borders::all(BorderStyle::Thin, None)))?;
    w.start_sheet("Values", &[(0, 40.0), (1, 30.0)])?;
    let long = "x".repeat(32_767);
    let date = |y, m, d| Date::new(y, m, d).ok_or("date");
    let rows: Vec<(&str, CellInput<'_>)> = vec![
        ("String non ASCII", CellInput::new("è € 日本語 😀")),
        ("String with line break", CellInput::new("first\nsecond")),
        (
            "String with spaces at the ends",
            CellInput::new("  padded  "),
        ),
        ("String of 32,767 characters", CellInput::new(long.as_str())),
        ("Empty String, written as an empty Cell", CellInput::new("")),
        (
            "String with U+0000 between a and b",
            CellInput::new("a\u{0}b"),
        ),
        (
            "String with U+0001, U+001F, U+FFFE between dots",
            CellInput::new(".\u{1}.\u{1F}.\u{FFFE}."),
        ),
        ("String _x0041_ (literal, not A)", CellInput::new("_x0041_")),
        ("String a & b <c>", CellInput::new("a & b <c>")),
        ("Number 0.1", CellInput::new(0.1)),
        ("Number 1E308", CellInput::new(1e308)),
        (
            "Number 2^53+1 (shown 9007199254740992)",
            CellInput::new(9_007_199_254_740_993.0),
        ),
        ("Number smallest normal", CellInput::new(f64::MIN_POSITIVE)),
        ("Number -7.25", CellInput::new(-7.25)),
        ("Number -0 (written as 0)", CellInput::new(-0.0)),
        ("Number 1E-7 (exponent form)", CellInput::new(1e-7)),
        ("Bool TRUE", CellInput::new(true)),
        ("Bool FALSE", CellInput::new(false)),
        ("#NULL!", CellInput::new(ErrorValue::Null)),
        ("#DIV/0!", CellInput::new(ErrorValue::Div0)),
        ("#VALUE!", CellInput::new(ErrorValue::Value)),
        ("#REF!", CellInput::new(ErrorValue::Ref)),
        ("#NAME?", CellInput::new(ErrorValue::Name)),
        ("#NUM!", CellInput::new(ErrorValue::Num)),
        ("#N/A", CellInput::new(ErrorValue::Na)),
        ("#GETTING_DATA", CellInput::new(ErrorValue::GettingData)),
        (
            "Date 1900-01-01 (serial 1)",
            CellInput::new(date(1900, 1, 1)?),
        ),
        (
            "Date 1900-02-28 (serial 59)",
            CellInput::new(date(1900, 2, 28)?),
        ),
        (
            "Date 1900-03-01 (serial 61)",
            CellInput::new(date(1900, 3, 1)?),
        ),
        ("Date 2024-02-29", CellInput::new(date(2024, 2, 29)?)),
        ("Date 9999-12-31", CellInput::new(date(9999, 12, 31)?)),
        (
            "DateTime 2024-03-01 13:45:30",
            CellInput::new(DateTime::new(date(2024, 3, 1)?, 13, 45, 30, 0).ok_or("datetime")?),
        ),
        (
            "Duration 36:30:00",
            CellInput::new(Duration::from_micros(131_400_000_000)),
        ),
        (
            "Duration -1:00:00 (shown ####)",
            CellInput::new(Duration::from_micros(-3_600_000_000)),
        ),
        (
            "Blank with a border (B)",
            CellInput::new(Value::Empty).with_style(bordered),
        ),
    ];
    for (row, (label, value)) in (0..).zip(rows) {
        labelled(&mut w, row, label, value)?;
    }
    w.finish()?;
    Ok(())
}

/// One sample of the styles file: label, Style, text of the sample.
type Sample = (String, Style, &'static str);

fn sample(label: &str, change: impl FnOnce(&mut Style)) -> Sample {
    (label.to_owned(), style(change), "Sample")
}

fn font_samples() -> Vec<Sample> {
    vec![
        sample("Bold", |s| s.font.bold = Some(true)),
        sample("Italic", |s| s.font.italic = Some(true)),
        sample("Underline single", |s| {
            s.font.underline = Some(Underline::Single);
        }),
        sample("Underline double", |s| {
            s.font.underline = Some(Underline::Double);
        }),
        sample("Strikethrough", |s| s.font.strikethrough = Some(true)),
        sample("Times New Roman 14", |s| {
            s.font.name = Some("Times New Roman".into());
            s.font.size = Some(14.0);
        }),
        sample("Font 10.3 pt (as given)", |s| s.font.size = Some(10.3)),
        sample("Font 1 pt", |s| s.font.size = Some(1.0)),
        sample("Font 409 pt", |s| s.font.size = Some(409.0)),
        sample("Font colour #C00000", |s| {
            s.font.color = Some(Color::rgb(0xC0, 0, 0));
        }),
        sample("Solid fill #FFFF00, no bgColor", |s| {
            s.fill = Some(Color::rgb(0xFF, 0xFF, 0));
        }),
        sample("Not locked", |s| s.locked = Some(false)),
        sample("Hidden formula", |s| s.hidden = Some(true)),
    ]
}

fn border_samples() -> Vec<Sample> {
    let mut samples: Vec<Sample> = [
        ("Thin", BorderStyle::Thin),
        ("Medium", BorderStyle::Medium),
        ("Dashed", BorderStyle::Dashed),
        ("Dotted", BorderStyle::Dotted),
        ("Thick", BorderStyle::Thick),
        ("Double", BorderStyle::Double),
        ("Hair", BorderStyle::Hair),
        ("MediumDashed", BorderStyle::MediumDashed),
        ("DashDot", BorderStyle::DashDot),
        ("MediumDashDot", BorderStyle::MediumDashDot),
        ("DashDotDot", BorderStyle::DashDotDot),
        ("MediumDashDotDot", BorderStyle::MediumDashDotDot),
        ("SlantDashDot", BorderStyle::SlantDashDot),
    ]
    .into_iter()
    .map(|(name, border)| {
        sample(&format!("Border {name}, all sides"), |s| {
            s.borders = Borders::all(border, None);
        })
    })
    .collect();
    samples.push(sample("Bottom border only, medium blue #0070C0", |s| {
        s.borders.bottom = Some(Border::new(
            BorderStyle::Medium,
            Some(Color::rgb(0, 0x70, 0xC0)),
        ));
    }));
    samples
}

fn alignment_samples() -> Vec<Sample> {
    let mut samples: Vec<Sample> = [
        ("General", HAlign::General),
        ("Left", HAlign::Left),
        ("Center", HAlign::Center),
        ("Right", HAlign::Right),
        ("Fill", HAlign::Fill),
        ("Justify", HAlign::Justify),
        ("CenterContinuous", HAlign::CenterContinuous),
        ("Distributed", HAlign::Distributed),
    ]
    .into_iter()
    .map(|(name, align)| sample(&format!("Horizontal {name}"), |s| s.h_align = Some(align)))
    .collect();
    samples.extend(
        [
            ("Top", VAlign::Top),
            ("Center", VAlign::Center),
            ("Bottom", VAlign::Bottom),
            ("Justify", VAlign::Justify),
            ("Distributed", VAlign::Distributed),
        ]
        .into_iter()
        .map(|(name, align)| sample(&format!("Vertical {name}"), |s| s.v_align = Some(align))),
    );
    samples.extend([
        (
            "Wrap text".to_owned(),
            style(|s| s.wrap_text = Some(true)),
            "a long text that wraps on more lines",
        ),
        (
            "Shrink to fit".to_owned(),
            style(|s| s.shrink_to_fit = Some(true)),
            "a long text that shrinks",
        ),
        sample("Rotation +45", |s| s.rotation = Some(45)),
        sample("Rotation +90", |s| s.rotation = Some(90)),
        sample("Rotation -45", |s| s.rotation = Some(-45)),
        sample("Rotation -90", |s| s.rotation = Some(-90)),
        sample("Vertical text", |s| s.vertical_text = Some(true)),
    ]);
    samples
}

/// Number Formats, each shown on a negative number and on a date.
const NUMBER_FORMATS: [&str; 12] = [
    "0.00",
    "#,##0.00",
    "0.00%",
    "0.00E+00",
    "# ?/?",
    "[h]:mm:ss",
    "@",
    "mm-dd-yy",
    "dd/mm/yyyy",
    "#,##0.00\\ [$€-410]",
    "[$-410]dddd\\ d\\ mmmm\\ yyyy",
    "#,##0.00;[Red]\\-#,##0.00;\"zero\";\"text: \"@",
];

pub(crate) fn styles(dir: &Path) -> Result {
    styles_in(dir, "03-styles.xlsx")
}

/// The Style file, named `name`: also the ods checklist.
pub(crate) fn styles_in(dir: &Path, name: &str) -> Result {
    let mut w = create(dir, name, WriteOptions::default())?;
    let mut samples = font_samples();
    samples.extend(border_samples());
    samples.extend(alignment_samples());
    let mut rows = Vec::new();
    for (label, s, text) in samples {
        rows.push((label, w.add_style(s)?, text));
    }
    let mut formats = Vec::new();
    for format in NUMBER_FORMATS {
        let id = w.add_style(style(|s| s.number_format = Some(format.into())))?;
        formats.push((format!("Number Format {format}"), id));
    }
    w.start_sheet("Styles", &[(0, 40.0), (1, 30.0), (2, 30.0)])?;
    let mut row = 0;
    for (label, id, text) in &rows {
        w.add_row(
            row,
            [
                (0, CellInput::new(label.as_str())),
                (1, CellInput::new(*text).with_style(*id)),
            ],
            None,
        )?;
        row += 2;
    }
    let date = Date::new(2024, 3, 1).ok_or("date")?;
    for (label, id) in &formats {
        w.add_row(
            row,
            [
                (0, CellInput::new(label.as_str())),
                (1, CellInput::new(-1234.5).with_style(*id)),
                (2, CellInput::new(date).with_style(*id)),
            ],
            None,
        )?;
        row += 1;
    }
    w.finish()?;
    Ok(())
}

/// 600 distinct fonts besides the default one (spec §9.1: no own limit).
pub(crate) fn fonts(dir: &Path) -> Result {
    let mut w = create(dir, "04-fonts-600.xlsx", WriteOptions::default())?;
    let mut ids = Vec::new();
    for i in 0..600_u32 {
        let size = 6.0 + f64::from(i) * 0.5;
        ids.push((size, w.add_style(style(|s| s.font.size = Some(size)))?));
    }
    w.start_sheet("Fonts", &[(0, 20.0)])?;
    for (row, (size, id)) in (0..).zip(&ids) {
        let label = format!("{size} pt");
        w.add_row(
            row,
            [(0, CellInput::new(label.as_str()).with_style(*id))],
            None,
        )?;
    }
    w.finish()?;
    Ok(())
}

/// The widths of the `column-widths-calibri11` fixture (spec §5.4).
pub(crate) fn widths(dir: &Path) -> Result {
    widths_in(dir, "05-widths.xlsx")
}

/// The widths file, named `name`: also the ods checklist.
pub(crate) fn widths_in(dir: &Path, name: &str) -> Result {
    let widths = [0.0, 0.5, 1.0, 2.0, 8.43, 10.0, 15.5, 50.0, 100.0, 255.0];
    let mut w = create(dir, name, WriteOptions::default())?;
    let columns: Vec<(u16, f64)> = (0..).zip(widths).collect();
    w.start_sheet("Widths", &columns)?;
    let labels: Vec<String> = widths.iter().map(|c| format!("{c}")).collect();
    w.add_row(
        0,
        (0..).zip(labels.iter().map(|l| CellInput::new(l.as_str()))),
        None,
    )?;
    w.finish()?;
    Ok(())
}

pub(crate) fn merged(dir: &Path) -> Result {
    merged_in(dir, "06-merged.xlsx")
}

/// The merged cells file, named `name`: also the ods checklist.
pub(crate) fn merged_in(dir: &Path, name: &str) -> Result {
    let mut w = create(dir, name, WriteOptions::default())?;
    w.start_sheet("Merged", &[])?;
    let range = |r0, c0, r1, c1| CellRange::new(r0, c0, r1, c1).ok_or("range");
    w.merge_cells(range(0, 0, 0, 3)?)?;
    w.merge_cells(range(2, 0, 5, 0)?)?;
    w.merge_cells(range(2, 2, 4, 4)?)?;
    w.merge_cells(range(9, 0, 1999, 25)?)?;
    w.add_row(0, [(0, CellInput::new("A1:D1, horizontal"))], None)?;
    w.add_row(
        2,
        [(0, CellInput::new("A3:A6")), (2, CellInput::new("C3:E5"))],
        None,
    )?;
    w.add_row(9, [(0, CellInput::new("A10:Z2000, large"))], None)?;
    // Also the only settings.xml and master page that scripts/validate_ods.py
    // checks.
    let options = SheetOptions::default()
        .active(true)
        .frozen_panes(1, 2)
        .page_orientation(PageOrientation::Landscape);
    w.start_sheet("Many merges", options)?;
    for row in 0..1100 {
        w.merge_cells(range(row, 0, row, 1)?)?;
    }
    for row in 0..1100 {
        let text = format!("A{0}:B{0}", row + 1);
        w.add_row(row, [(0, CellInput::new(text.as_str()))], None)?;
    }
    w.finish()?;
    Ok(())
}

/// Many long strings, some repeated: the Shared Strings Table at scale.
pub(crate) fn shared_strings(dir: &Path) -> Result {
    let mut w = create(dir, "07-shared-strings.xlsx", WriteOptions::default())?;
    w.start_sheet("Strings", &[(0, 50.0), (1, 20.0)])?;
    for row in 0..5000_u32 {
        let repeat = usize::try_from(row % 40 * 100 + 1)?;
        let text = format!("row {row:05} {}", "x".repeat(repeat));
        let shared = format!("repeated {}", row % 7);
        w.add_row(
            row,
            [
                (0, CellInput::new(text.as_str())),
                (1, CellInput::new(shared.as_str())),
            ],
            None,
        )?;
    }
    w.finish()?;
    Ok(())
}

/// A Number Format of 127 characters, and a copy of the file with one more
/// character, which cellstream refuses (spec §5.3.1, §16).
pub(crate) fn number_formats(dir: &Path) -> Result {
    let format = format!("0.00\"{}\"", "x".repeat(121));
    if format.len() != 127 {
        return Err("the format must have 127 characters".into());
    }
    let path = dir.join("08-number-format-127.xlsx");
    let mut w = cellstream::create_path(&path, WriteOptions::default())?;
    let id = w.add_style(style(|s| s.number_format = Some(format.clone())))?;
    w.start_sheet("Formats", &[(0, 30.0), (1, 80.0)])?;
    labelled(
        &mut w,
        0,
        "Number Format of 127 characters",
        CellInput::new(1.5).with_style(id),
    )?;
    w.finish()?;
    let longer = format.replacen("0.00\"", "0.00\"y", 1);
    rewrite(
        &path,
        &dir.join("08-number-format-128.xlsx"),
        "xl/styles.xml",
        &format!("formatCode=\"{}\"", format.replace('"', "&quot;")),
        &format!("formatCode=\"{}\"", longer.replace('"', "&quot;")),
    )
}

pub(crate) fn limits(dir: &Path) -> Result {
    let mut w = create(dir, "09-limits.xlsx", WriteOptions::default())?;
    w.start_sheet("Corners", &[])?;
    w.add_row(
        0,
        [(0, CellInput::new("A1")), (16_383, CellInput::new("XFD1"))],
        None,
    )?;
    w.add_row(
        1_048_575,
        [
            (0, CellInput::new("A1048576")),
            (16_383, CellInput::new("XFD1048576")),
        ],
        None,
    )?;
    for name in [
        "Name with spaces",
        "Àccénti 日本",
        "Thirty-one characters, exactly!",
        "A & B <C>",
        "Empty",
    ] {
        w.start_sheet(name, &[])?;
    }
    w.finish()?;
    Ok(())
}

/// A carriage return in a Cell and in a Document Property, written as
/// `&#13;` and, in a copy, as `_x000D_` (spec §9.1, §16).
pub(crate) fn carriage_return(dir: &Path) -> Result {
    let mut p = DocumentProperties::default();
    p.description = Some("before CR\rafter CR".into());
    let path = dir.join("10-carriage-return-entity.xlsx");
    let mut w = cellstream::create_path(&path, WriteOptions::default().properties(p))?;
    w.start_sheet("CR", &[(0, 40.0), (1, 30.0)])?;
    labelled(
        &mut w,
        0,
        "B1: CR between the words; =CODE(MID(B1,4,1)) gives 13",
        CellInput::new("one\rtwo"),
    )?;
    w.finish()?;
    let copy = dir.join("10-carriage-return-x000D.xlsx");
    rewrite(&path, &copy, "xl/sharedStrings.xml", "&#13;", "_x000D_")?;
    let temporary = dir.join("10-carriage-return-x000D.tmp");
    rewrite(&copy, &temporary, "docProps/core.xml", "&#13;", "_x000D_")?;
    std::fs::rename(&temporary, &copy)?;
    Ok(())
}

/// Phase 3: the sample of the compiler, shared with xls, and the cases of
/// spec §16 that only xlsx has, each with its check; the Sheet `Recalc`; the
/// Sheets the Formulas cite, after them.
pub(crate) fn formula_file(dir: &Path) -> Result {
    let mut w = create(dir, "11-formulas.xlsx", WriteOptions::default())?;
    let mut samples = formulas::samples();
    samples.extend([
        // Spaces are kept in xlsx (spec §9.1).
        ("=SUM( data!A1 , data!A2 )", Value::Number(3.0)),
        // Future functions get `_xlfn.` in the file.
        ("=CONCAT(\"a\",\"b\")", Value::String("ab")),
        ("=XLOOKUP(2,data!A1:A3,data!B1:B3)", Value::Number(5.0)),
        ("=SUM({1,2;3,4})", Value::Number(10.0)),
        // A Sheet name in another case links to the Sheet.
        ("=DATA!A1", Value::Number(1.0)),
        // The intersection binds tighter than the union: A1:B2 and B2.
        ("=SUM((data!A1:B2,data!B2:C3 data!B2))", Value::Number(17.0)),
        // `_xHHHH_` in the `<v>` of the Cached Result (XML refuses U+0001
        // in `<f>`), and `_x005F_` in `<f>` and in `<v>`.
        ("=\"a\"&CHAR(1)&\"b\"", Value::String("a\u{1}b")),
        ("=\"_x0041_\"", Value::String("_x0041_")),
        // Names that do not exist, `XFE1` (a name in xlsx) and `_xlfn.` on a
        // function outside the table: #NAME? without repair.
        ("=MyName+1", Value::Error(ErrorValue::Name)),
        ("=XFE1", Value::Error(ErrorValue::Name)),
        ("=_xlfn.MYFUNCTION(1)", Value::Error(ErrorValue::Name)),
        // The empty String as Cached Result, `t="str"` with an empty `<v>`.
        ("=\"\"", Value::String("")),
    ]);
    formulas::checked_sheet(&mut w, &samples)?;
    // No Cached Result at all, against the empty String above (spec §9.1).
    let row = u32::try_from(samples.len())? + 1;
    w.add_row(
        row,
        [
            (0, CellInput::new("=\"\" without Cached Result: empty")),
            (1, CellInput::new(Value::Empty).with_formula("=\"\"")),
        ],
        None,
    )?;
    formulas::recalc_sheet(&mut w)?;
    formulas::data_sheets(&mut w)?;
    w.finish()?;
    Ok(())
}

/// A file with a single Formula in B1 and its Cached Result, and a copy with
/// `old` replaced by `new` in the Sheet, beyond what cellstream writes.
fn formula_pair(
    dir: &Path,
    (name, beyond): (&str, &str),
    label: &str,
    (text, result): (&str, f64),
    (old, new): (&str, &str),
) -> Result {
    let path = dir.join(name);
    let mut w = cellstream::create_path(&path, WriteOptions::default())?;
    w.start_sheet("Formula", &[(0, 50.0)])?;
    labelled(&mut w, 0, label, CellInput::new(result).with_formula(text))?;
    w.finish()?;
    rewrite(
        &path,
        &dir.join(beyond),
        "xl/worksheets/sheet1.xml",
        old,
        new,
    )
}

/// Phase 3: Formulas at the limits of Excel that cellstream checks in xlsx
/// (spec §5.2, §9.1), each with a copy one step beyond, and `LET` with
/// `_xlpm.` and with `xlpm.` (spec §9.1).
pub(crate) fn formula_limits(dir: &Path) -> Result {
    // 8,192 characters after `=`: `11+1+…+1`, 4,106.
    let long = format!("=11{}", "+1".repeat(4_095));
    formula_pair(
        dir,
        (
            "12-formula-8192-characters.xlsx",
            "12-formula-8193-characters.xlsx",
        ),
        "8,192 characters (8,193 in the copy): 4106 (4206)",
        (&long, 4_106.0),
        ("<f>11+", "<f>111+"),
    )?;
    let nested = format!("={}1{}", "ABS(".repeat(64), ")".repeat(64));
    formula_pair(
        dir,
        ("13-formula-64-levels.xlsx", "13-formula-65-levels.xlsx"),
        "64 nested functions (65 in the copy): 1",
        (&nested, 1.0),
        ("(1)", "(ABS(1))"),
    )?;
    let arguments = format!(
        "=SUM({})",
        (1..=255)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    formula_pair(
        dir,
        (
            "14-formula-255-arguments.xlsx",
            "14-formula-256-arguments.xlsx",
        ),
        "SUM with 255 arguments (256 in the copy): 32640 (32641)",
        (&arguments, 32_640.0),
        ("<f>SUM(1,", "<f>SUM(1,1,"),
    )?;
    let constant = format!("=LEN(\"z{}\")", "y".repeat(254));
    formula_pair(
        dir,
        (
            "15-formula-255-character-constant.xlsx",
            "15-formula-256-character-constant.xlsx",
        ),
        "Text constant of 255 characters (256 in the copy): 255 (256)",
        (&constant, 255.0),
        ("zy", "zyy"),
    )?;
    // cellstream wrote `xlpm.` in phase 3 and writes `_xlpm.` since #790; the
    // label is the one of the fixture, resaved then.
    formula_pair(
        dir,
        ("16-let-_xlpm.xlsx", "16-let-xlpm.xlsx"),
        "LET with xlpm. (_xlpm. in the copy): 2",
        ("=LET(x,1,x+1)", 2.0),
        ("_xlpm.", "xlpm."),
    )
}
