//! Spec §12, the reader oracle of ods ([Grilling della Fase 6], Q16): each
//! ods that Excel saved (`tests/files/excel`) or that `LibreOffice`
//! converted (`tests/files/libreoffice`) reads as the xlsx it comes from,
//! read by the same facade, but for the differences in its `insta`
//! snapshot: an explicit list, each kind explained in the `README.md` of
//! the fixtures. The oracle of the Writer (Q17) runs the other way: an ods
//! that the Writer wrote, against its xlsx converted by `LibreOffice`.
//!
//! [Grilling della Fase 6]: https://github.com/zen-sol/cellstream/issues/348
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use cellstream::{
    ArrayKind, BorderStyle, Borders, CellInput, CellRange, Color, ColumnWidths, Date, DateTime,
    Diagonal, DiagonalDirection, DocumentProperties, Duration, ErrorValue, HAlign, ReadOptions,
    Script, SheetOptions, Style, Timestamp, Underline, VAlign, Value, WriteOptions, create_path,
    open_path,
};

#[path = "common/cells.rs"]
#[expect(dead_code, reason = "only the A1 reference here")]
mod cells;

use crate::soffice::Soffice;
use cells::a1;

/// Where a fact of a Workbook is: the Sheet by index, rows and columns
/// from 0.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Workbook,
    Sheet(usize),
    Column(usize, u16),
    Cell(usize, u32, u16),
}

/// A fact: its attribute (`value`, `font.bold`, `width`…), its place and
/// a detail (the name of a property, a merged range).
type Key = (&'static str, Place, String);

/// Every fact that the Reader gives of the Workbook at `path`, with its
/// value by `Debug`. A Style gives a fact for each field that is set; a
/// read that fails gives the fact `error`, after those read before it.
fn facts(path: &Path) -> BTreeMap<Key, String> {
    let mut facts = BTreeMap::new();
    if let Err(error) = read(path, &mut facts) {
        facts.insert(
            ("error", Place::Workbook, String::new()),
            format!("{:?}: {error}", error.kind()),
        );
    }
    facts
}

/// Adds to `facts` the `widths` of the Sheet `at`, in pixels.
fn width_facts(at: usize, widths: &ColumnWidths, facts: &mut BTreeMap<Key, String>) {
    if let Some(pixels) = widths.default_width_pixels() {
        let key = ("default width", Place::Sheet(at), String::new());
        facts.insert(key, pixels.to_string());
    }
    for (column, pixels) in widths.iter_pixels() {
        let key = ("width", Place::Column(at, column), String::new());
        facts.insert(key, pixels.to_string());
    }
}

/// Adds to `facts` the Document Properties `p`.
fn property_facts(p: DocumentProperties, facts: &mut BTreeMap<Key, String>) {
    for (name, value) in [
        ("title", format!("{:?}", p.title)),
        ("subject", format!("{:?}", p.subject)),
        ("author", format!("{:?}", p.author)),
        ("keywords", format!("{:?}", p.keywords)),
        ("description", format!("{:?}", p.description)),
        ("last_modified_by", format!("{:?}", p.last_modified_by)),
        ("created", format!("{:?}", p.created)),
        ("modified", format!("{:?}", p.modified)),
        ("category", format!("{:?}", p.category)),
        ("manager", format!("{:?}", p.manager)),
        ("company", format!("{:?}", p.company)),
        ("status", format!("{:?}", p.status)),
    ] {
        facts.insert(("property", Place::Workbook, name.to_owned()), value);
    }
    for (name, value) in p.custom {
        facts.insert(
            ("custom property", Place::Workbook, name),
            format!("{value:?}"),
        );
    }
}

fn read(path: &Path, facts: &mut BTreeMap<Key, String>) -> cellstream::Result<()> {
    let mut reader = open_path(path, ReadOptions::default())?;
    let sheets: Vec<_> = reader
        .sheets()?
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    property_facts(reader.properties()?, facts);
    for (at, (name, visibility)) in sheets.into_iter().enumerate() {
        facts.insert(
            ("sheet", Place::Sheet(at), String::new()),
            format!("{name:?} {visibility:?}"),
        );
        reader.select_sheet(at)?;
        width_facts(at, &reader.column_widths()?, facts);
        loop {
            // The Row borrows the Reader: its Cells are taken out before
            // their Styles are asked.
            let cells: Vec<_> = {
                let Some(row) = reader.next_row()? else {
                    break;
                };
                row.cells()
                    .map(|(column, cell)| {
                        (
                            Place::Cell(at, row.index(), column),
                            format!("{:?}", cell.value()),
                            cell.has_formula(),
                            cell.formula().map(std::borrow::Cow::into_owned),
                            cell.style(),
                        )
                    })
                    .collect()
            };
            for (place, value, has_formula, formula, style) in cells {
                facts.insert(("value", place, String::new()), value);
                if has_formula {
                    facts.insert(("formula", place, String::new()), format!("{formula:?}"));
                }
                let s = reader.style(style)?;
                let (f, b) = (&s.font, &s.borders);
                for (attribute, value) in [
                    ("font.name", format!("{:?}", f.name)),
                    ("font.size", format!("{:?}", f.size)),
                    ("font.bold", format!("{:?}", f.bold)),
                    ("font.italic", format!("{:?}", f.italic)),
                    ("font.underline", format!("{:?}", f.underline)),
                    ("font.strikethrough", format!("{:?}", f.strikethrough)),
                    ("font.color", format!("{:?}", f.color)),
                    ("font.script", format!("{:?}", f.script)),
                    ("fill", format!("{:?}", s.fill)),
                    ("borders.top", format!("{:?}", b.top)),
                    ("borders.right", format!("{:?}", b.right)),
                    ("borders.bottom", format!("{:?}", b.bottom)),
                    ("borders.left", format!("{:?}", b.left)),
                    ("borders.diagonal", format!("{:?}", b.diagonal)),
                    ("indent", format!("{:?}", s.indent)),
                    ("h_align", format!("{:?}", s.h_align)),
                    ("v_align", format!("{:?}", s.v_align)),
                    ("wrap_text", format!("{:?}", s.wrap_text)),
                    ("shrink_to_fit", format!("{:?}", s.shrink_to_fit)),
                    ("rotation", format!("{:?}", s.rotation)),
                    ("vertical_text", format!("{:?}", s.vertical_text)),
                    ("locked", format!("{:?}", s.locked)),
                    ("hidden", format!("{:?}", s.hidden)),
                    ("number_format", format!("{:?}", s.number_format)),
                ] {
                    if value != "None" {
                        facts.insert((attribute, place, String::new()), value);
                    }
                }
            }
        }
        for range in reader.merged_ranges()? {
            let range = format!(
                "{}:{}",
                a1(range.first_row(), range.first_column()),
                a1(range.last_row(), range.last_column())
            );
            facts.insert(("merge", Place::Sheet(at), range), String::new());
        }
    }
    Ok(())
}

/// The column letters of `column`, from 0.
fn letters(column: u16) -> String {
    a1(0, column).trim_end_matches('1').to_owned()
}

/// The differences between the facts of the xlsx and of the ods, one line
/// each, `- ` for the xlsx and `+ ` for the ods, grouped by attribute. A
/// run of adjacent columns with the same difference is one line: an ods
/// gives a width to all 16,384 columns.
fn differences(xlsx: &BTreeMap<Key, String>, ods: &BTreeMap<Key, String>) -> String {
    let mut keys: Vec<&Key> = xlsx.keys().chain(ods.keys()).collect();
    keys.sort();
    keys.dedup();
    // The keys sort by attribute first: each group is contiguous.
    let mut text = String::new();
    let mut group = "";
    // The run of columns being joined: Sheet, first and last column, and
    // its change.
    let mut run: Option<(usize, u16, u16, String)> = None;
    for key in keys {
        let (old, new) = (xlsx.get(key), ods.get(key));
        if old == new {
            continue;
        }
        let (attribute, place, detail) = key;
        let change = change(old, new);
        if let Place::Column(sheet, column) = *place {
            match &mut run {
                Some((s, _, last, c))
                    if *s == sheet && *c == change && last.checked_add(1) == Some(column) =>
                {
                    *last = column;
                    continue;
                }
                _ => end_run(&mut text, run.take()),
            }
        } else {
            end_run(&mut text, run.take());
        }
        if *attribute != group {
            group = attribute;
            let _ = writeln!(text, "[{attribute}]");
        }
        match *place {
            Place::Workbook => _ = writeln!(text, "{detail} {change}"),
            Place::Sheet(sheet) if detail.is_empty() => _ = writeln!(text, "{sheet} {change}"),
            Place::Sheet(sheet) => _ = writeln!(text, "{sheet} {detail} {change}"),
            Place::Column(sheet, column) => run = Some((sheet, column, column, change)),
            Place::Cell(sheet, row, column) => {
                _ = writeln!(text, "{sheet}!{} {change}", a1(row, column));
            }
        }
    }
    end_run(&mut text, run);
    text
}

/// Writes the line of `run`, a run of columns with the same change.
fn end_run(text: &mut String, run: Option<(usize, u16, u16, String)>) {
    if let Some((sheet, first, last, change)) = run {
        if first == last {
            _ = writeln!(text, "{sheet}!{} {change}", letters(first));
        } else {
            _ = writeln!(
                text,
                "{sheet}!{}:{} {change}",
                letters(first),
                letters(last)
            );
        }
    }
}

/// `old` → `new`, `-` for a fact that is missing.
fn change(old: Option<&String>, new: Option<&String>) -> String {
    let show = |value: Option<&String>| value.map_or("-", String::as_str).to_owned();
    format!("{} → {}", show(old), show(new))
}

#[test]
fn ods_read_as_their_xlsx() {
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path("snapshots/ods_oracle");
    settings.set_prepend_module_to_snapshot(false);
    settings.set_omit_expression(true);
    settings.bind(|| {
        insta::glob!("files", "{excel,libreoffice}/*.ods", |ods| {
            let name = ods.file_stem().unwrap().to_str().unwrap();
            // Written by cellstream and resaved by Excel: they have no xlsx,
            // and `ods_checklist.rs` compares them with what was written.
            // Those of `libreoffice/` are conversions of an xlsx.
            if name.starts_with("excel-") && ods.parent().unwrap().ends_with("excel") {
                return;
            }
            let xlsx = ods.parent().unwrap().join(format!("../excel/{name}.xlsx"));
            // Written by hand to see which font Excel measures: no xlsx says
            // the same, and `normal_font.rs` reads them. `wildcards-written`
            // is ours, and `ods_reader.rs` reads what Excel saved of it.
            if (name.starts_with("normal-font-") || name == "wildcards-written") && !xlsx.exists() {
                return;
            }
            assert!(xlsx.exists(), "{} has no xlsx", ods.display());
            insta::assert_snapshot!(differences(&facts(&xlsx), &facts(ods)));
        });
    });
}

/// One line for each label of the `ods-probes` file at `path` (column A),
/// with what its Cell (column B) reads as: Value, Number Format, left
/// border and Formula. A hidden column of the Sheet `columns` reads with
/// width 0.
fn probes(path: &Path) -> String {
    let facts = facts(path);
    let value = |attribute, place| {
        facts
            .get(&(attribute, place, String::new()))
            .map(String::as_str)
    };
    let mut text = String::new();
    for (&(attribute, _, _), sheet) in &facts {
        if attribute == "sheet" {
            let _ = writeln!(text, "[{sheet}]");
        }
    }
    for (&(attribute, place, _), label) in &facts {
        let Place::Cell(sheet, row, column) = place else {
            continue;
        };
        if attribute != "value" {
            continue;
        }
        // The Sheet `columns` has its labels across row 1.
        let columns = value("sheet", Place::Sheet(sheet)).is_some_and(|s| s.contains("columns"));
        if columns {
            let width = value("width", Place::Column(sheet, column)).unwrap_or("default");
            let _ = writeln!(text, "{sheet}!{}: {label} width {width}", letters(column));
        } else if column == 0 {
            let cell = Place::Cell(sheet, row, 1);
            let _ = write!(
                text,
                "{sheet}!{label}: {}",
                value("value", cell).unwrap_or("-")
            );
            for attribute in ["number_format", "borders.left", "formula"] {
                if let Some(fact) = value(attribute, cell) {
                    let _ = write!(text, " | {attribute} {fact}");
                }
            }
            text.push('\n');
        }
    }
    assert_eq!(value("error", Place::Workbook), None);
    text
}

/// What Excel and `LibreOffice` read in the ods written by hand by
/// `scripts/ods_probes.py`, each from the file it saved; the facts are in
/// the `README.md` of the two folders of fixtures.
#[test]
fn ods_probes_as_excel_and_libreoffice_read_them() {
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path("snapshots/ods_oracle");
    settings.set_prepend_module_to_snapshot(false);
    settings.set_omit_expression(true);
    settings.bind(|| {
        for (name, file) in [
            ("probes_excel", "excel/ods-probes.xlsx"),
            ("probes_libreoffice", "libreoffice/written/ods-probes.xlsx"),
            (
                "probes_libreoffice_ods",
                "libreoffice/written/ods-probes.ods",
            ),
        ] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/files")
                .join(file);
            insta::assert_snapshot!(name, probes(&path));
        }
    });
}

/// The profile of `LibreOffice` for the oracle of the Writer: en-US, and
/// every ods recalculated when it opens (`ODFRecalcMode` 0), so that the
/// Formulas show the results of `LibreOffice`, not the Cached Results we
/// wrote.
const PROFILE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Setup/L10N"><prop oor:name="ooSetupSystemLocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Setup/L10N"><prop oor:name="ooLocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Office.Linguistic/General"><prop oor:name="UILocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="ODFRecalcMode" oor:op="fuse"><value>0</value></prop></item>
</oor:items>
"#;

/// The Sheet `Values` of the oracle: every Value type, and a Formula with
/// each kind of result, written with a wrong Cached Result that
/// `LibreOffice` recalculates.
fn write_values(writer: &mut cellstream::Writer<std::fs::File>) {
    let date = |y, m, d| Date::new(y, m, d).unwrap();
    let moment = |d, h, m, s, us| DateTime::new(d, h, m, s, us).unwrap();
    let rows: [Vec<CellInput<'_>>; 7] = [
        vec![
            CellInput::new(1.25),
            CellInput::new(-0.0),
            CellInput::new(1e-310),
            CellInput::new(1.234_567_890_123_456_7e300),
            CellInput::new(9_007_199_254_740_993.0),
        ],
        vec![
            CellInput::new(true),
            CellInput::new(false),
            CellInput::new(""),
            CellInput::new("  two  spaces & <markup>"),
            CellInput::new("line\r\nbreak\ttab"),
            CellInput::new("è€日本 _x0041_"),
        ],
        vec![
            CellInput::new(date(2024, 2, 29)),
            CellInput::new(date(1, 1, 1)),
            CellInput::new(date(9999, 12, 31)),
            CellInput::new(moment(date(1899, 12, 30), 13, 5, 9, 0)),
            CellInput::new(moment(date(2024, 3, 1), 23, 59, 59, 120_000)),
        ],
        vec![
            CellInput::new(Duration::from_micros(0)),
            CellInput::new(Duration::from_micros(-90_000_000)),
            CellInput::new(Duration::from_micros(((36 * 60 + 30) * 60 + 5) * 1_000_000)),
        ],
        vec![
            CellInput::new(ErrorValue::Null),
            CellInput::new(ErrorValue::Div0),
            CellInput::new(ErrorValue::Value),
            CellInput::new(ErrorValue::Ref),
            CellInput::new(ErrorValue::Name),
            CellInput::new(ErrorValue::Num),
            CellInput::new(ErrorValue::Na),
        ],
        vec![
            CellInput::new(0.0).with_formula("=A1*2"),
            CellInput::new(Value::Empty).with_formula("=SUM(A1:E1)"),
            CellInput::new("x").with_formula("=B2&\"-\"&LEN(D2)"),
            CellInput::new(false).with_formula("=A1>1"),
            CellInput::new(0.0).with_formula("=1/0"),
            CellInput::new("wrong").with_formula("=\"\""),
            CellInput::new(0.0).with_formula("=A3+1"),
        ],
        vec![
            CellInput::new(0.0).with_formula("=Other!A1*10"),
            CellInput::new(0.0).with_formula("=SUM({1,2;3,4})"),
            CellInput::new(0.0).with_formula("=IF(ISNA(G5),1,2)"),
            CellInput::new(0.0).with_formula("=SUM(A1:C1 A1:A2)"),
            CellInput::new(0.0).with_formula("=SUM((A1,C1))"),
            CellInput::new(0.0).with_formula("=COUNTA(A:A)"),
            CellInput::new(0.0).with_formula("=ROUND(PI(),2)"),
        ],
    ];
    writer.start_sheet("Values", &[]).unwrap();
    for (index, row) in (0..).zip(rows) {
        writer.add_row(index, (0..).zip(row), None).unwrap();
    }
    writer.start_sheet("Other", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new(4.0))], None).unwrap();
}

/// Spec §12, the oracle of the Writer ([Grilling della Fase 6], Q17):
/// `LibreOffice` opens an ods that the Writer wrote, recalculates it and
/// converts it into xlsx; the snapshot holds the differences between the
/// facts of our ods and of that xlsx, both read by cellstream, each kind
/// explained in the `README.md` of the `LibreOffice` fixtures. A second
/// snapshot holds the Sheet `Formats` converted into csv, with the Values
/// as `LibreOffice` shows them through their Number Format. Runs only
/// with `CELLSTREAM_SOFFICE` set to the path of `soffice`.
#[test]
fn libreoffice_reads_what_the_writer_wrote() {
    let Some(soffice) = Soffice::from_env() else {
        return;
    };
    // Under `target/`: soffice does not load a file with a long path.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ods-oracle");
    let _ = std::fs::remove_dir_all(&dir);
    let soffice = soffice.with_profile(&dir.join("profile"), PROFILE);
    let ods = dir.join("written.ods");
    let mut writer = create_path(&ods, WriteOptions::default().properties(properties())).unwrap();
    write_values(&mut writer);
    write_styles(&mut writer);
    write_formats(&mut writer);
    write_layout(&mut writer);
    write_arrays(&mut writer);
    write_wildcards(&mut writer);
    writer.finish().unwrap();
    soffice.convert("xlsx:Calc Office Open XML", &ods, &dir);
    insta::assert_snapshot!(differences(&facts(&ods), &facts(&dir.join("written.xlsx"))));
    // The array Formulas keep their ranges; `LibreOffice` recalculates them
    // (the Values in the snapshot).
    assert_eq!(
        array_ranges(&dir.join("written.xlsx"), "Arrays"),
        ["C1", "E1:E3", "G1:G3", "I1:K1", "M1"].map(|range| range.parse().unwrap())
    );
    // Every Sheet in a csv of its own, `written-<Sheet>.csv`, with the
    // Values as shown.
    soffice.convert(
        "csv:Text - txt - csv (StarCalc):44,34,76,1,,1033,false,true,true,false,false,-1",
        &ods,
        &dir,
    );
    let shown = std::fs::read_to_string(dir.join("written-Formats.csv")).unwrap();
    insta::assert_snapshot!("formats_as_shown", shown);
}

/// The ranges of the array Formulas of the Sheet `sheet`.
fn array_ranges(path: &Path, sheet: &str) -> Vec<CellRange> {
    let mut reader = open_path(path, ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut ranges = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        ranges.extend(row.cells().filter_map(|(_, cell)| cell.array_range()));
    }
    ranges
}

/// The Sheet `Arrays` of the oracle: array Formulas of each kind and range,
/// every Cached Result the wrong 99 (as the example `written_arrays`, which
/// Excel recalculates).
fn write_arrays(writer: &mut cellstream::Writer<std::fs::File>) {
    use ArrayKind::{Classic, Dynamic};
    writer.start_sheet("Arrays", &[]).unwrap();
    let array = |formula, kind, range: &str| {
        CellInput::new(99.0)
            .with_formula(formula)
            .with_array_kind(kind)
            .with_array_range(range.parse().unwrap())
    };
    let cached = || CellInput::new(99.0);
    writer
        .add_row(
            0,
            [
                (0, CellInput::new(3.0)),
                (2, array("=SUM(A1:A3*A1:A3)", Classic, "C1")),
                (4, array("=A1:A3*2", Classic, "E1:E3")),
                (6, array("=A1:A3*3", Dynamic, "G1:G3")),
                (8, array("=TRANSPOSE(A1:A3)", Classic, "I1:K1")),
                (9, cached()),
                (10, cached()),
                (12, array("=A1:A3*2", Dynamic, "M1")),
            ],
            None,
        )
        .unwrap();
    for (row, value) in [(1, 1.0), (2, 2.0)] {
        writer
            .add_row(
                row,
                [(0, CellInput::new(value)), (4, cached()), (6, cached())],
                None,
            )
            .unwrap();
    }
}

/// The Sheet `Wildcards` of the oracle: `COUNTIF` and `MATCH` of `Ind*`,
/// both 2 only with `table:use-wildcards` (spec §9.3, #856).
fn write_wildcards(writer: &mut cellstream::Writer<std::fs::File>) {
    writer.start_sheet("Wildcards", &[]).unwrap();
    let formulas = [r#"=COUNTIF(A2:A7,"Ind*")"#, r#"=MATCH("Ind*",A2:A7,0)"#];
    let cells = (2..).zip(formulas.map(|formula| CellInput::new(99.0).with_formula(formula)));
    let first = [(0, CellInput::new("country"))];
    writer
        .add_row(0, first.into_iter().chain(cells), None)
        .unwrap();
    let names = ["Germany", "India", "Italy", "Indonesia", "France", "Spain"];
    for (row, name) in (1..).zip(names) {
        writer
            .add_row(row, [(0, CellInput::new(name))], None)
            .unwrap();
    }
}

/// The Sheet `Styles` of the oracle: one Cell for each attribute of a
/// Style.
fn write_styles(writer: &mut cellstream::Writer<std::fs::File>) {
    let red = Some(Color::rgb(0xC0, 0, 0));
    let mut styles: Vec<Style> = Vec::new();
    let mut add = |change: &dyn Fn(&mut Style)| {
        let mut style = Style::default();
        change(&mut style);
        styles.push(style);
    };
    add(&|s| s.font.name = Some("Arial".into()));
    add(&|s| s.font.size = Some(14.0));
    add(&|s| s.font.size = Some(10.5));
    add(&|s| s.font.bold = Some(true));
    add(&|s| s.font.italic = Some(true));
    add(&|s| s.font.underline = Some(Underline::Single));
    add(&|s| s.font.underline = Some(Underline::Double));
    add(&|s| s.font.strikethrough = Some(true));
    add(&|s| s.font.color = red);
    add(&|s| s.font.script = Some(Script::Superscript));
    add(&|s| s.font.script = Some(Script::Subscript));
    add(&|s| s.fill = Some(Color::rgb(0xFF, 0xFF, 0)));
    for border in [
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
    ] {
        add(&|s| s.borders = Borders::all(border, red));
    }
    add(&|s| s.borders.bottom = Some(cellstream::Border::new(BorderStyle::Thin, None)));
    for align in [
        HAlign::General,
        HAlign::Left,
        HAlign::Center,
        HAlign::Right,
        HAlign::Fill,
        HAlign::Justify,
        HAlign::CenterContinuous,
        HAlign::Distributed,
    ] {
        add(&|s| s.h_align = Some(align));
    }
    for align in [
        VAlign::Top,
        VAlign::Center,
        VAlign::Bottom,
        VAlign::Justify,
        VAlign::Distributed,
    ] {
        add(&|s| s.v_align = Some(align));
    }
    for direction in [
        DiagonalDirection::Up,
        DiagonalDirection::Down,
        DiagonalDirection::Both,
    ] {
        let border = cellstream::Border::new(BorderStyle::Thin, red);
        add(&|s| s.borders.diagonal = Some(Diagonal::new(direction, border)));
    }
    for (align, indent) in [(HAlign::Left, 1), (HAlign::Right, 2), (HAlign::Left, 15)] {
        add(&|s| {
            s.h_align = Some(align);
            s.indent = Some(indent);
        });
    }
    add(&|s| s.wrap_text = Some(true));
    add(&|s| s.shrink_to_fit = Some(true));
    add(&|s| s.rotation = Some(45));
    add(&|s| s.rotation = Some(-90));
    add(&|s| s.vertical_text = Some(true));
    add(&|s| s.locked = Some(false));
    add(&|s| s.hidden = Some(true));
    let ids: Vec<_> = styles
        .into_iter()
        .map(|style| writer.add_style(style).unwrap())
        .collect();
    writer.start_sheet("Styles", &[]).unwrap();
    for (row, id) in (0..).zip(ids) {
        writer
            .add_row(row, [(0, CellInput::new("text").with_style(id))], None)
            .unwrap();
    }
}

/// Every Document Property of the oracle.
fn properties() -> DocumentProperties {
    let mut properties = DocumentProperties::default();
    properties.title = Some("Oracle & <title>".into());
    properties.subject = Some("Subject".into());
    properties.author = Some("Author è".into());
    properties.keywords = Some("one two".into());
    properties.description = Some("line\nbreak".into());
    properties.last_modified_by = Some("Editor".into());
    properties.created = Some(Timestamp::from_unix_seconds(1_700_000_000));
    properties.modified = Some(Timestamp::from_unix_seconds(1_710_000_000));
    properties.category = Some("Category".into());
    properties.manager = Some("Manager".into());
    properties.company = Some("Company è".into());
    properties.status = Some("Draft".into());
    properties
}

/// The Sheet `Layout` of the oracle: widths, a hidden column and merged
/// ranges over written rows, over rows not written and past the last row.
fn write_layout(writer: &mut cellstream::Writer<std::fs::File>) {
    let range = |first_row, first_column, last_row, last_column| {
        CellRange::new(first_row, first_column, last_row, last_column).unwrap()
    };
    writer
        .start_sheet(
            "Layout",
            SheetOptions::default()
                .column_widths(&[
                    (0, 20.0),
                    (1, 0.0),
                    (2, 8.43),
                    (3, 50.0),
                    (5, 1.0),
                    (7, 255.0),
                ])
                .default_column_width(12.0),
        )
        .unwrap();
    for merged in [
        range(0, 0, 1, 1),
        range(0, 3, 0, 4),
        range(3, 0, 5, 2),
        range(8, 0, 9, 0),
        range(11, 6, 13, 7),
    ] {
        writer.merge_cells(merged).unwrap();
    }
    writer
        .add_row(
            0,
            [
                (0, CellInput::new("anchor")),
                (1, CellInput::new("covered")),
                (3, CellInput::new(1.0)),
            ],
            None,
        )
        .unwrap();
    writer
        .add_row(1, [(2, CellInput::new("beside"))], None)
        .unwrap();
    writer
        .add_row(8, [(0, CellInput::new("down"))], None)
        .unwrap();
    writer
        .add_row(10, [(7, CellInput::new("last"))], None)
        .unwrap();
}

/// The Sheet `Formats` of the oracle: a row for each Number Format, its
/// text and a Value with it.
fn write_formats(writer: &mut cellstream::Writer<std::fs::File>) {
    let date = Date::new(2024, 2, 29).unwrap();
    let moment = DateTime::new(date, 13, 5, 9, 0).unwrap();
    let hours = Duration::from_micros(((36 * 60 + 30) * 60 + 5) * 1_000_000);
    let formats: [(&str, Value<'_>); 22] = [
        ("General", Value::Number(0.1)),
        ("0", Value::Number(1234.5)),
        ("0.00", Value::Number(1234.567)),
        ("#,##0", Value::Number(1_234_567.0)),
        ("#,##0.00;[Red]-#,##0.00", Value::Number(-1234.5)),
        ("0%", Value::Number(0.256)),
        ("0.0%", Value::Number(0.125)),
        ("0.00E+00", Value::Number(12345.0)),
        ("# ?/?", Value::Number(1.5)),
        ("\"Total: \"0", Value::Number(3.0)),
        ("0.0,", Value::Number(1_234_567.0)),
        ("000-000", Value::Number(12345.0)),
        ("@", Value::String("text")),
        ("yyyy-mm-dd", Value::Date(date)),
        ("dd/mm/yyyy hh:mm:ss", Value::DateTime(moment)),
        ("d mmmm yyyy", Value::Date(date)),
        ("ddd dd mmm yy", Value::Date(date)),
        ("hh:mm AM/PM", Value::DateTime(moment)),
        ("[h]:mm:ss", Value::Duration(hours)),
        (
            "mm:ss.0",
            Value::Duration(Duration::from_micros(65_400_000)),
        ),
        ("[$€-410] #,##0.00", Value::Number(1234.5)),
        ("\"TRUE\";\"TRUE\";\"FALSE\"", Value::Bool(true)),
    ];
    let ids: Vec<_> = formats
        .iter()
        .map(|(format, _)| {
            let mut style = Style::default();
            style.number_format = Some((*format).into());
            writer.add_style(style).unwrap()
        })
        .collect();
    writer.start_sheet("Formats", &[]).unwrap();
    for ((row, (format, value)), id) in (0..).zip(formats).zip(ids) {
        writer
            .add_row(
                row,
                [
                    (0, CellInput::new(format)),
                    (1, CellInput::new(value).with_style(id)),
                ],
                None,
            )
            .unwrap();
    }
}
