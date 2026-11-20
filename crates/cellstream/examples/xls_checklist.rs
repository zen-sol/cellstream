//! Writes the xls files of the phase 1 and phase 3 checklists in Excel
//! desktop.
//!
//! ```text
//! cargo run --release --example xls_checklist -- <directory>
//! ```
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`.

use std::error::Error;
use std::path::{Path, PathBuf};

use cellstream::{
    Border, BorderStyle, Borders, CellInput, CellRange, Color, Date, DateTime, DocumentProperties,
    Duration, ErrorValue, Format, HAlign, Style, Timestamp, Underline, VAlign, Value, WriteOptions,
    Writer,
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return Err("usage: xls_checklist <directory>".into());
    };
    std::fs::create_dir_all(&dir)?;
    properties(&dir)?;
    values(&dir)?;
    styles(&dir)?;
    palette(&dir)?;
    widths(&dir)?;
    merged(&dir)?;
    shared_strings(&dir)?;
    tiny(&dir)?;
    for fat in [109, 110] {
        fat_sectors(&dir, fat)?;
    }
    limits(&dir)?;
    formulas(&dir)?;
    formula_results(&dir)?;
    formula_limits(&dir)?;
    println!("written to {}", dir.display());
    Ok(())
}

fn create(dir: &Path, name: &str, options: WriteOptions) -> Result<Writer<std::fs::File>> {
    Ok(cellstream::create_path(dir.join(name), options)?)
}

/// A label in column A and a value in column B.
fn labelled<'a>(
    writer: &mut Writer<std::fs::File>,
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
        "01-properties.xls",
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
    let mut w = create(dir, "02-values.xls", WriteOptions::default())?;
    let bordered = w.add_style(style(|s| s.borders = Borders::all(BorderStyle::Thin, None)))?;
    w.start_sheet("Values", &[(0, 30.0), (1, 30.0)])?;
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
        ("Number 0.1", CellInput::new(0.1)),
        ("Number 1E308", CellInput::new(1e308)),
        (
            "Number 2^53+1 (shown 9007199254740992)",
            CellInput::new(9_007_199_254_740_993.0),
        ),
        ("Number smallest normal", CellInput::new(f64::MIN_POSITIVE)),
        ("Number -7.25", CellInput::new(-7.25)),
        ("Number -0 (written as 0)", CellInput::new(-0.0)),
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
            "Duration 13:45 (time of day)",
            CellInput::new(Duration::from_micros(49_500_000_000)),
        ),
        (
            "Duration -1:00:00 (shown ####, Q7)",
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
        sample("Font 10.25 pt", |s| s.font.size = Some(10.25)),
        sample("Font colour #C00000", |s| {
            s.font.color = Some(Color::rgb(0xC0, 0, 0));
        }),
        sample("Fill #FFFF00", |s| s.fill = Some(Color::rgb(0xFF, 0xFF, 0))),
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
        sample("Rotation -45", |s| s.rotation = Some(-45)),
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
    let mut w = create(dir, "03-styles.xls", WriteOptions::default())?;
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

/// 57 distinct colours: the first 56 exact, the 57th the nearest (spec §5.3).
fn palette(dir: &Path) -> Result {
    let mut w = create(dir, "04-palette-57.xls", WriteOptions::default())?;
    let colors: Vec<Color> = (0..57_u8)
        .map(|i| {
            Color::rgb(
                i.wrapping_mul(37),
                255 - i.wrapping_mul(4),
                i.wrapping_mul(97),
            )
        })
        .collect();
    let mut ids = Vec::new();
    for color in &colors {
        ids.push(w.add_style(style(|s| s.fill = Some(*color)))?);
    }
    w.start_sheet("Palette", &[(0, 12.0), (1, 12.0)])?;
    for (row, (color, id)) in (0..).zip(colors.iter().zip(&ids)) {
        let label = if row == 56 {
            format!("{color} (57th: nearest)")
        } else {
            color.to_string()
        };
        w.add_row(
            row,
            [
                (0, CellInput::new(label.as_str())),
                (1, CellInput::new(Value::Empty).with_style(*id)),
            ],
            None,
        )?;
    }
    w.finish()?;
    Ok(())
}

/// The widths of the `column-widths-arial10` fixture (spec §5.4).
fn widths(dir: &Path) -> Result {
    let widths = [0.0, 0.5, 1.0, 2.0, 8.43, 10.0, 15.5, 50.0, 100.0, 255.0];
    let mut w = create(dir, "05-widths.xls", WriteOptions::default())?;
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
    let mut w = create(dir, "06-merged.xls", WriteOptions::default())?;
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
    // 1,100 ranges: two MergeCells records (1,026 and 74).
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

/// Long strings in `Continue` records, and enough of them for an `ExtSST` with
/// many buckets (spec §9.2, §16: cbOffset).
fn shared_strings(dir: &Path) -> Result {
    let mut w = create(dir, "07-sst-continue.xls", WriteOptions::default())?;
    w.start_sheet("Strings", &[(0, 50.0)])?;
    for row in 0..5000_u32 {
        let repeat = usize::try_from(row % 40 * 100 + 1)?;
        let text = format!(
            "row {:05} {}",
            row + 1,
            if row % 2 == 0 { "€" } else { "e" }.repeat(repeat)
        );
        w.add_row(row, [(0, CellInput::new(text.as_str()))], None)?;
    }
    w.finish()?;
    Ok(())
}

/// A Workbook stream below 4,096 bytes: it lives in the mini stream.
fn tiny(dir: &Path) -> Result {
    let mut w = create(dir, "08-tiny-ministream.xls", WriteOptions::default())?;
    w.start_sheet("Tiny", &[])?;
    w.add_row(0, [(0, CellInput::new("tiny"))], None)?;
    w.finish()?;
    let file = std::fs::read(dir.join("08-tiny-ministream.xls"))?;
    // [MS-CFB] 2.2: a mini FAT exists only for streams below the cutoff.
    let mini_fat_sectors = u32::from_le_bytes(file[0x40..0x44].try_into()?);
    if mini_fat_sectors == 0 {
        return Err("08-tiny-ministream.xls has no mini stream".into());
    }
    Ok(())
}

/// The FAT sectors of a written file ([MS-CFB] 2.2).
fn fat_of(path: &Path) -> Result<u32> {
    let file = std::fs::read(path)?;
    Ok(u32::from_le_bytes(file[0x2C..0x30].try_into()?))
}

fn write_rows(path: &Path, rows: u32) -> Result {
    let mut w = cellstream::create_path(path, WriteOptions::default().format(Format::Xls))?;
    w.start_sheet("Rows", &[])?;
    for row in 0..rows {
        let values = (0..20).map(|c| (c, CellInput::new(f64::from(row) * 20.0 + f64::from(c))));
        w.add_row(row, values, None)?;
    }
    w.finish()?;
    Ok(())
}

/// A file with exactly `fat` FAT sectors, the most rows that fit: 109 is
/// the last one in the header, 110 needs a DIFAT sector ([MS-CFB] 2.5).
fn fat_sectors(dir: &Path, fat: u32) -> Result {
    let path = dir.join(format!(
        "{}-fat-{fat}.xls",
        if fat == 109 { "09" } else { "10" }
    ));
    let (mut low, mut high) = (1_u32, 65_536_u32);
    while low < high {
        let middle = (low + high).div_ceil(2);
        write_rows(&path, middle)?;
        if fat_of(&path)? <= fat {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    write_rows(&path, low)?;
    if fat_of(&path)? != fat {
        return Err(format!("no row count gives {fat} FAT sectors").into());
    }
    Ok(())
}

fn limits(dir: &Path) -> Result {
    let mut w = create(dir, "11-limits.xls", WriteOptions::default())?;
    w.start_sheet("Corners", &[])?;
    w.add_row(
        0,
        [(0, CellInput::new("A1")), (255, CellInput::new("IV1"))],
        None,
    )?;
    w.add_row(
        65_535,
        [
            (0, CellInput::new("A65536")),
            (255, CellInput::new("IV65536")),
        ],
        None,
    )?;
    for name in [
        "Name with spaces",
        "Àccénti 日本",
        "Thirty-one characters, exactly!",
        "Empty",
    ] {
        w.start_sheet(name, &[])?;
    }
    w.finish()?;
    Ok(())
}

/// The Sheets `data`, `Altro foglio` and `S3` of the formula files: 1, 2, 3
/// in A1:A3 and 4, 5, 6 in B1:B3, as in formula-probes.xls.
fn data_sheets(w: &mut Writer<std::fs::File>) -> Result {
    for name in ["data", "Altro foglio", "S3"] {
        w.start_sheet(name, &[])?;
        for row in 0..3 {
            let n = f64::from(row);
            w.add_row(
                row,
                [(0, CellInput::new(n + 1.0)), (1, CellInput::new(n + 4.0))],
                None,
            )?;
        }
    }
    Ok(())
}

/// A sample of the compiler: one Formula per kind of Ptg, class, operator
/// and control token (spec §9.2), with the result Excel must compute. The
/// local ones use F2:F4 of the same Sheet, which hold 1, 2, 3.
fn formula_samples() -> Vec<(&'static str, Value<'static>)> {
    let n = Value::Number;
    vec![
        ("=data!A1", n(1.0)),
        ("=ABS(-data!A2)", n(2.0)),
        ("=SUM(data!A1:A3)", n(6.0)),
        ("=SUM(data!A1,data!A2,data!A3)", n(6.0)),
        ("=SUMPRODUCT(data!A1:A3,data!B1:B3)", n(32.0)),
        ("=SUMPRODUCT(data!A1:A3*data!B1:B3)", n(32.0)),
        ("=SUM(MMULT(data!A1:B2,data!A1:B2))", n(78.0)),
        ("=INDEX(data!A1:B3,2,1)", n(2.0)),
        ("=SUM(INDEX(data!A1:B3,0,1))", n(6.0)),
        ("=SUM(OFFSET(data!A1,0,0,3,1))", n(6.0)),
        ("=SUM(INDIRECT(\"data!A1:A3\"))", n(6.0)),
        ("=ROWS(data!A1:B3)", n(3.0)),
        ("=AREAS((data!A1,data!B1))", n(2.0)),
        ("=VLOOKUP(2,data!A1:B3,2,FALSE)", n(5.0)),
        ("=MATCH(2,data!A1:A3,0)", n(2.0)),
        ("=COUNTIF(data!A1:A3,\">1\")", n(2.0)),
        ("=SUMIF(data!A1:A3,\">1\",data!B1:B3)", n(11.0)),
        ("=SUM(data!A:A)", n(6.0)),
        ("=SUM(data!1:1)", n(5.0)),
        ("=SUM(data!B2:A1)", n(12.0)),
        ("=IF(data!A1>1,\"a\",\"b\")", Value::String("b")),
        ("=IF(data!A1>1,IF(data!A2>1,1,2),3)", n(3.0)),
        ("=IF(data!A1,,1)", n(0.0)),
        ("=CHOOSE(2,data!A1,data!A2,data!A3)", n(2.0)),
        ("=CHOOSE(2,\"x\",data!A1+1,SUM(data!A1:A3))", n(2.0)),
        ("=SUM(data!A1:A2 data!A2:A3)", n(2.0)),
        ("=SUM((data!A1,data!A3))", n(4.0)),
        ("=SUM(data!A1:INDEX(data!A1:A3,2))", n(3.0)),
        ("=SUM((data!A1,data!B1) data!A1)", n(1.0)),
        ("=data!A1:A2 data!A2:A3", n(2.0)),
        ("=-data!A1^2", n(1.0)),
        ("=data!A2%*100", n(2.0)),
        ("=\"abc\"&data!A1", Value::String("abc1")),
        ("=data!A1<>data!A2", Value::Bool(true)),
        ("=1+65535", n(65_536.0)),
        ("=0.5*4", n(2.0)),
        ("='Altro foglio'!A2", n(2.0)),
        ("=SUM(data:S3!A1)", n(3.0)),
        ("=SUM('data:Altro foglio'!B1)", n(8.0)),
        ("=SUMPRODUCT(ABS(data!A1:A3))", n(6.0)),
        ("=SUM(ABS(data!A1:A3))", Value::Error(ErrorValue::Value)),
        ("=SUM(TRANSPOSE(data!A1:A3))", n(6.0)),
        ("=MDETERM(data!A1:B2)", n(-3.0)),
        ("=SUMPRODUCT(INDEX(data!A1:B3,0,1))", n(6.0)),
        ("=SUMPRODUCT(SUM(data!A1:A3)*data!A1:A3)", n(36.0)),
        ("=SUM(IF(data!A1>1,data!A1:A3,data!B1:B3))", n(15.0)),
        ("=SUM(CHOOSE(1,data!A1:A3,data!B1:B3))", n(6.0)),
        ("=INDEX(data!A1:B3,2,2)+1", n(6.0)),
        ("=ROUND(2.5,)", n(3.0)),
        ("=IF(YEAR(NOW())>2000,1,0)", n(1.0)),
        ("=ISREF(data!A1)", Value::Bool(true)),
        ("=#REF!+1", Value::Error(ErrorValue::Ref)),
        ("='Altro foglio'!#REF!", Value::Error(ErrorValue::Ref)),
        ("=NA()", Value::Error(ErrorValue::Na)),
        ("=SUM($F$2:F3)", n(3.0)),
        ("=F2:F3 F3:F4", n(2.0)),
        ("=SUM(F2:F3 F3:F4)", n(2.0)),
    ]
}

/// Phase 3: every sample of the compiler with the result Excel must compute
/// as Cached Result, the expected result as a constant and a check. After
/// Ctrl+Alt+F9 every check must still say `ok`. The Sheet `Recalc` holds a
/// Formula with a wrong Cached Result, to see whether Excel recalculates on
/// opening (spec §5.2). The Sheets the Formulas cite come after them.
fn formulas(dir: &Path) -> Result {
    let mut w = create(dir, "12-formulas.xls", WriteOptions::default())?;
    w.start_sheet("Formulas", &[(0, 45.0), (1, 12.0), (2, 12.0)])?;
    w.add_row(
        0,
        [
            (0, CellInput::new("Formula")),
            (1, CellInput::new("Result")),
            (2, CellInput::new("Expected")),
            (3, CellInput::new("Check")),
            (5, CellInput::new("Local")),
        ],
        None,
    )?;
    let samples = formula_samples();
    let checks: Vec<String> = (2..)
        .zip(&samples)
        .map(|(line, (_, expected))| {
            if matches!(expected, Value::Error(_)) {
                format!("=IF(ERROR.TYPE(B{line})=ERROR.TYPE(C{line}),\"ok\",\"DIFF\")")
            } else {
                format!("=IF(B{line}=C{line},\"ok\",\"DIFF\")")
            }
        })
        .collect();
    for ((row, (text, expected)), check) in (1..).zip(&samples).zip(&checks) {
        let mut cells = vec![
            (0, CellInput::new(*text)),
            (1, CellInput::new(expected.clone()).with_formula(text)),
            (2, CellInput::new(expected.clone())),
            (3, CellInput::new("ok").with_formula(check)),
        ];
        if row <= 3 {
            cells.push((5, CellInput::new(f64::from(row))));
        }
        w.add_row(row, cells, None)?;
    }
    w.start_sheet("Recalc", &[(0, 45.0)])?;
    labelled(
        &mut w,
        0,
        "=1+1 written with the Cached Result 5",
        CellInput::new(5.0).with_formula("=1+1"),
    )?;
    data_sheets(&mut w)?;
    w.finish()?;
    Ok(())
}

/// Phase 3: the Cached Results of every type of `FormulaValue`, a String
/// result of 32,767 characters split in `Continue` records, and `fFill`.
fn formula_results(dir: &Path) -> Result {
    let mut w = create(dir, "13-formula-results.xls", WriteOptions::default())?;
    let fill = w.add_style(style(|s| s.h_align = Some(HAlign::Fill)))?;
    w.start_sheet("Results", &[(0, 45.0), (1, 20.0)])?;
    let compressed = "x".repeat(32_767);
    let wide = "€".repeat(20_000);
    let rows: Vec<(&str, CellInput<'_>)> = vec![
        ("Number 2", CellInput::new(2.0).with_formula("=1+1")),
        ("String abc", CellInput::new("abc").with_formula("=\"abc\"")),
        ("Bool VERO", CellInput::new(true).with_formula("=1<2")),
        (
            "Error #N/D",
            CellInput::new(ErrorValue::Na).with_formula("=NA()"),
        ),
        ("Empty String", CellInput::new("").with_formula("=\"\"")),
        (
            "No Cached Result (shown empty)",
            CellInput::new(Value::Empty).with_formula("=\"\""),
        ),
        (
            "Date 01/01/2024",
            CellInput::new(Value::Date(Date::new(2024, 1, 1).ok_or("date")?))
                .with_formula("=DATE(2024,1,1)"),
        ),
        (
            "32,767 x (LEN in C)",
            CellInput::new(compressed.as_str()).with_formula("=REPT(\"x\",32767)"),
        ),
        (
            "20,000 € (LEN in C)",
            CellInput::new(wide.as_str()).with_formula("=REPT(\"€\",20000)"),
        ),
        (
            "Fill alignment: ababab repeated",
            CellInput::new("ab")
                .with_formula("=\"a\"&\"b\"")
                .with_style(fill),
        ),
    ];
    for (row, (label, input)) in (0..).zip(rows) {
        let mut cells = vec![(0, CellInput::new(label)), (1, input)];
        // The lengths of the two long results, in rows 8 and 9.
        match row {
            7 => cells.push((2, CellInput::new(32_767.0).with_formula("=LEN(B8)"))),
            8 => cells.push((2, CellInput::new(20_000.0).with_formula("=LEN(B9)"))),
            _ => {}
        }
        w.add_row(row, cells, None)?;
    }
    w.finish()?;
    Ok(())
}

/// Phase 3: Formulas at the limits of [MS-XLS] 2.5.198.104 and of Ftab
/// (spec §9.2), each with its result.
fn formula_limits(dir: &Path) -> Result {
    let mut w = create(dir, "14-formula-limits.xls", WriteOptions::default())?;
    w.start_sheet("Limits", &[(0, 45.0)])?;
    let nested = format!("={}1{}", "ABS(".repeat(8), ")".repeat(8));
    let nested_if = format!("={}1{}", "IF(1,".repeat(8), ")".repeat(8));
    let arguments = format!(
        "=SUM({})",
        (1..=30)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let choices = format!(
        "=CHOOSE(29,{})",
        (1..=29)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let operands = format!("={}1{}", "1+(".repeat(39), ")".repeat(39));
    let weighted = format!("={}", vec!["$B$1"; 225].join("+"));
    let strings = format!(
        "=LEN({})",
        vec![format!("\"{}\"", "y".repeat(255)); 3].join("&")
    );
    let rows: Vec<(&str, &str, f64)> = vec![
        ("8 nested functions: 1", &nested, 1.0),
        ("8 nested IF: 1", &nested_if, 1.0),
        ("SUM with 30 arguments: 465", &arguments, 465.0),
        ("CHOOSE with 29 choices: 29", &choices, 29.0),
        ("40 pending operands: 40", &operands, 40.0),
        (
            "1,799 weighted bytes (225 references to B1): 225",
            &weighted,
            225.0,
        ),
        (
            "Three text constants of 255 characters: 765",
            &strings,
            765.0,
        ),
    ];
    w.add_row(
        0,
        [(0, CellInput::new("B1 holds 1")), (1, CellInput::new(1.0))],
        None,
    )?;
    for (row, (label, text, result)) in (1..).zip(rows) {
        labelled(
            &mut w,
            row,
            label,
            CellInput::new(result).with_formula(text),
        )?;
    }
    w.finish()?;
    Ok(())
}
