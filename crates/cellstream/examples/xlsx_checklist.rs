//! Writes the xlsx files of the phase 2 checklist in Excel desktop.
//!
//! ```text
//! cargo run --release --example xlsx_checklist -- <directory>
//! ```
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`. Two files are variants
//! that cellstream cannot write on purpose, made by rewriting one part of a
//! file it wrote: `_x000D_` instead of `&#13;`, and a Number Format of 128
//! characters (spec §5.3.1, §16).

use std::error::Error;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use cellstream::{
    Border, BorderStyle, Borders, CellInput, CellRange, Color, Date, DateTime, DocumentProperties,
    Duration, ErrorValue, HAlign, Style, Timestamp, Underline, VAlign, Value, WriteOptions, Writer,
};
use zip::write::SimpleFileOptions;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return Err("usage: xlsx_checklist <directory>".into());
    };
    std::fs::create_dir_all(&dir)?;
    properties(&dir)?;
    values(&dir)?;
    styles(&dir)?;
    fonts(&dir)?;
    widths(&dir)?;
    merged(&dir)?;
    shared_strings(&dir)?;
    number_formats(&dir)?;
    limits(&dir)?;
    carriage_return(&dir)?;
    println!("written to {}", dir.display());
    Ok(())
}

fn create(dir: &Path, name: &str, options: WriteOptions) -> Result<Writer<File>> {
    Ok(cellstream::create_path(dir.join(name), options)?)
}

/// A label in column A and a value in column B.
fn labelled<'a>(
    writer: &mut Writer<File>,
    row: u32,
    label: &'a str,
    value: CellInput<'a>,
) -> Result {
    writer.add_row(row, [(0, CellInput::new(label)), (1, value)], None)?;
    Ok(())
}

fn style(change: impl FnOnce(&mut Style)) -> Style {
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

fn properties(dir: &Path) -> Result {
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
    let mut w = create(
        dir,
        "01-properties.xlsx",
        WriteOptions::default().properties(p),
    )?;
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

fn values(dir: &Path) -> Result {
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
        ("Number subnormal 5E-324", CellInput::new(5e-324)),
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

fn styles(dir: &Path) -> Result {
    let mut w = create(dir, "03-styles.xlsx", WriteOptions::default())?;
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
fn fonts(dir: &Path) -> Result {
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
fn widths(dir: &Path) -> Result {
    let widths = [0.0, 0.5, 1.0, 2.0, 8.43, 10.0, 15.5, 50.0, 100.0, 255.0];
    let mut w = create(dir, "05-widths.xlsx", WriteOptions::default())?;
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

fn merged(dir: &Path) -> Result {
    let mut w = create(dir, "06-merged.xlsx", WriteOptions::default())?;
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
    w.start_sheet("Many merges", &[])?;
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
fn shared_strings(dir: &Path) -> Result {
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
fn number_formats(dir: &Path) -> Result {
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

fn limits(dir: &Path) -> Result {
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
fn carriage_return(dir: &Path) -> Result {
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
