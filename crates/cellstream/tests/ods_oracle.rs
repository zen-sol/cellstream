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
    CellInput, Date, DateTime, Duration, ErrorValue, ReadOptions, Value, WriteOptions, create_path,
    open_path,
};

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

fn read(path: &Path, facts: &mut BTreeMap<Key, String>) -> cellstream::Result<()> {
    let mut reader = open_path(path, ReadOptions::default())?;
    let sheets: Vec<_> = reader
        .sheets()?
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    let p = reader.properties()?;
    for (name, value) in [
        ("title", format!("{:?}", p.title)),
        ("subject", format!("{:?}", p.subject)),
        ("author", format!("{:?}", p.author)),
        ("keywords", format!("{:?}", p.keywords)),
        ("description", format!("{:?}", p.description)),
        ("last_modified_by", format!("{:?}", p.last_modified_by)),
        ("created", format!("{:?}", p.created)),
        ("modified", format!("{:?}", p.modified)),
    ] {
        facts.insert(("property", Place::Workbook, name.to_owned()), value);
    }
    for (at, (name, visibility)) in sheets.into_iter().enumerate() {
        facts.insert(
            ("sheet", Place::Sheet(at), String::new()),
            format!("{name:?} {visibility:?}"),
        );
        reader.select_sheet(at)?;
        for (column, pixels) in reader.column_widths()?.iter_pixels() {
            facts.insert(
                ("width", Place::Column(at, column), String::new()),
                pixels.to_string(),
            );
        }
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
                let s = reader.style(style);
                let (f, b) = (&s.font, &s.borders);
                for (attribute, value) in [
                    ("font.name", format!("{:?}", f.name)),
                    ("font.size", format!("{:?}", f.size)),
                    ("font.bold", format!("{:?}", f.bold)),
                    ("font.italic", format!("{:?}", f.italic)),
                    ("font.underline", format!("{:?}", f.underline)),
                    ("font.strikethrough", format!("{:?}", f.strikethrough)),
                    ("font.color", format!("{:?}", f.color)),
                    ("fill", format!("{:?}", s.fill)),
                    ("borders.top", format!("{:?}", b.top)),
                    ("borders.right", format!("{:?}", b.right)),
                    ("borders.bottom", format!("{:?}", b.bottom)),
                    ("borders.left", format!("{:?}", b.left)),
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

/// The A1 reference of `row`, `column`, from 0.
fn a1(row: u32, column: u16) -> String {
    let mut letters = Vec::new();
    let mut n = usize::from(column) + 1;
    while n > 0 {
        n -= 1;
        letters.push(char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ"[n % 26]));
        n /= 26;
    }
    letters.iter().rev().collect::<String>() + &(row + 1).to_string()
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
            let xlsx = ods.parent().unwrap().join(format!("../excel/{name}.xlsx"));
            assert!(xlsx.exists(), "{} has no xlsx", ods.display());
            insta::assert_snapshot!(differences(&facts(&xlsx), &facts(ods)));
        });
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
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="ODFRecalcMode" oor:op="fuse"><value>0</value></prop></item>
</oor:items>
"#;

/// The `file:` URL of the absolute `path`, as `soffice` takes it.
fn file_url(path: &Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

/// Converts `ods` into `<stem>.<extension>` next to it with the export
/// `filter` of `soffice`, through the profile in `dir`.
fn convert(soffice: &str, dir: &Path, filter: &str, ods: &Path) {
    let status = std::process::Command::new(soffice)
        .arg(format!(
            "-env:UserInstallation={}",
            file_url(&dir.join("profile"))
        ))
        .args(["--headless", "--convert-to", filter, "--outdir"])
        .arg(file_url(dir))
        .arg(file_url(ods))
        .status()
        .unwrap();
    assert!(status.success(), "soffice: {status}");
}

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
/// explained in the `README.md` of the `LibreOffice` fixtures. Runs only
/// with `CELLSTREAM_SOFFICE` set to the path of `soffice`.
#[test]
fn libreoffice_reads_what_the_writer_wrote() {
    let Ok(soffice) = std::env::var("CELLSTREAM_SOFFICE") else {
        eprintln!("CELLSTREAM_SOFFICE not set: skipped");
        return;
    };
    // Under `target/`: soffice does not load a file with a long path.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ods-oracle");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("profile/user")).unwrap();
    std::fs::write(dir.join("profile/user/registrymodifications.xcu"), PROFILE).unwrap();
    let ods = dir.join("written.ods");
    let mut writer = create_path(&ods, WriteOptions::default()).unwrap();
    write_values(&mut writer);
    writer.finish().unwrap();
    convert(&soffice, &dir, "xlsx:Calc Office Open XML", &ods);
    insta::assert_snapshot!(differences(&facts(&ods), &facts(&dir.join("written.xlsx"))));
}
