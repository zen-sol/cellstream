//! The xls files of the phase 1 and phase 3 checklists, which Excel
//! desktop resaved as the `excel-NN-*.xls` fixtures: written by the
//! `xls_checklist` example, and again by the tests that compare them with
//! the fixtures. Needs the `formulas` and `xlsx_checklist` modules next to
//! it, whose helpers it shares.
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`.

use std::path::Path;

use cellstream::{
    Border, BorderStyle, Borders, CellInput, CellRange, Color, Date, DateTime, Diagonal,
    DiagonalDirection, DocumentProperties, Duration, ErrorValue, Format, HAlign, Style, Timestamp,
    Underline, VAlign, Value, WriteOptions,
};

use super::formulas;
use super::xlsx_checklist::{Result, create, labelled, style};

/// Writes every file of the checklists into `dir`.
pub(crate) fn write_all(dir: &Path) -> Result {
    std::fs::create_dir_all(dir)?;
    properties(dir)?;
    values(dir)?;
    styles(dir)?;
    palette(dir)?;
    widths(dir)?;
    merged(dir)?;
    shared_strings(dir)?;
    tiny(dir)?;
    for fat in [109, 110] {
        fat_sectors(dir, fat)?;
    }
    limits(dir)?;
    formulas(dir)?;
    formula_results(dir)?;
    formula_limits(dir)?;
    Ok(())
}

pub(crate) fn properties(dir: &Path) -> Result {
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

pub(crate) fn values(dir: &Path) -> Result {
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

pub(crate) fn styles(dir: &Path) -> Result {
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

/// 57 distinct colours, all exact: the 57th through `XFExt`, the nearest of
/// the palette before Excel 2007 (spec §5.3).
pub(crate) fn palette(dir: &Path) -> Result {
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
            format!("{color} (57th: XFExt)")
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
    // What else an XFExt holds: every other colour and an indent above 15.
    let exact = w.add_style(style(|s| {
        s.font.color = Some(Color::rgb(201, 1, 1));
        let side = |green| {
            Some(Border::new(
                BorderStyle::Thick,
                Some(Color::rgb(1, green, 1)),
            ))
        };
        s.borders.top = side(201);
        s.borders.right = side(202);
        s.borders.bottom = side(203);
        s.borders.left = side(204);
        s.borders.diagonal = side(205).map(|border| Diagonal::new(DiagonalDirection::Both, border));
        s.h_align = Some(HAlign::Left);
        s.indent = Some(20);
    }))?;
    w.add_row(
        58,
        [
            (0, CellInput::new("font #C90101, borders, indent 20")),
            (1, CellInput::new("exact").with_style(exact)),
        ],
        None,
    )?;
    w.finish()?;
    Ok(())
}

/// The widths of the `column-widths-arial10` fixture (spec §5.4).
pub(crate) fn widths(dir: &Path) -> Result {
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

pub(crate) fn merged(dir: &Path) -> Result {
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
pub(crate) fn shared_strings(dir: &Path) -> Result {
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
pub(crate) fn tiny(dir: &Path) -> Result {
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
pub(crate) fn fat_of(path: &Path) -> Result<u32> {
    let file = std::fs::read(path)?;
    Ok(u32::from_le_bytes(file[0x2C..0x30].try_into()?))
}

/// The file of the FAT checks: `rows` rows of 20 numbers, the Cell at row
/// `r` and column `c` holding `r * 20 + c`.
pub(crate) fn write_rows(path: &Path, rows: u32) -> Result {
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

pub(crate) fn limits(dir: &Path) -> Result {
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

/// Phase 3: the sample of the compiler with its checks, the Sheet `Recalc`
/// and the Sheets the Formulas cite, after them
/// (`common/formulas.rs`).
pub(crate) fn formulas(dir: &Path) -> Result {
    let mut w = create(dir, "12-formulas.xls", WriteOptions::default())?;
    formulas::checked_sheet(&mut w, &formulas::samples())?;
    formulas::recalc_sheet(&mut w)?;
    formulas::data_sheets(&mut w)?;
    w.finish()?;
    Ok(())
}

/// Phase 3: the Cached Results of every type of `FormulaValue`, a String
/// result of 32,767 characters split in `Continue` records, and `fFill`.
pub(crate) fn formula_results(dir: &Path) -> Result {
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
pub(crate) fn formula_limits(dir: &Path) -> Result {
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
