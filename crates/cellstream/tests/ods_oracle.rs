//! Spec §12, the reader oracle of ods ([Grilling della Fase 6], Q16): each
//! ods that Excel saved (`tests/files/excel`) or that `LibreOffice`
//! converted (`tests/files/libreoffice`) reads as the xlsx it comes from,
//! read by the same facade, but for the differences in its `insta`
//! snapshot: an explicit list, each kind explained in the `README.md` of
//! the fixtures.
//!
//! [Grilling della Fase 6]: https://github.com/zen-sol/cellstream/issues/348

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use cellstream::{ReadOptions, open_path};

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
