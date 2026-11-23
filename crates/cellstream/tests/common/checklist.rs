//! The comparison of a checklist file written again by cellstream with the
//! `excel-NN-*` fixture that Excel desktop resaved from it (README of the
//! fixtures), shared by the xls and xlsx tests: both are read in full, one
//! line per fact, and the lines must match once the changes Excel makes are
//! applied to what cellstream wrote.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use cellstream::{ReadOptions, open_path};

pub(crate) type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// A file of a checklist: its name, how it is written into a folder, and
/// the changes Excel makes to what it reads.
pub(crate) type Checked = (&'static str, fn(&Path) -> Result, fn(&mut [String]));

pub(crate) fn fixture(name: &str) -> PathBuf {
    PathBuf::from(format!(
        "{}/tests/files/excel/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

/// Everything the Reader gives of the Workbook at `path`, one line per
/// fact: the Document Properties, the Sheets, each Cell with its Value,
/// Formula and Style, the column widths and the merged ranges.
fn dump(path: &Path) -> cellstream::Result<Vec<String>> {
    let mut reader = open_path(path, ReadOptions::default())?;
    let sheets: Vec<_> = reader
        .sheets()?
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    let p = reader.properties()?;
    let mut lines = vec![
        format!("property title {:?}", p.title),
        format!("property subject {:?}", p.subject),
        format!("property author {:?}", p.author),
        format!("property keywords {:?}", p.keywords),
        format!("property description {:?}", p.description),
        format!("property last_modified_by {:?}", p.last_modified_by),
        format!("property created {:?}", p.created),
        format!("property modified {:?}", p.modified),
    ];
    for (at, (name, visibility)) in sheets.iter().enumerate() {
        lines.push(format!("sheet {at} {name} {visibility:?}"));
        reader.select_sheet(at)?;
        for (column, pixels) in reader.column_widths()?.iter_pixels() {
            lines.push(format!("width {at} {column} {pixels}"));
        }
        let mut cells = Vec::new();
        while let Some(row) = reader.next_row()? {
            for (column, cell) in row.cells() {
                cells.push((
                    row.index(),
                    column,
                    format!("{:?}", cell.value()),
                    cell.style(),
                    cell.formula().map(std::borrow::Cow::into_owned),
                ));
            }
        }
        for (row, column, value, style, formula) in cells {
            let style = reader.style(style);
            lines.push(format!(
                "cell {at} {row} {column} {value} {formula:?} {style:?}"
            ));
        }
        for range in reader.merged_ranges()? {
            lines.push(format!("merge {at} {range:?}"));
        }
    }
    Ok(lines)
}

/// The lines only in `written` and the lines only in `excel`.
fn differences(written: &[String], excel: &[String]) -> (Vec<String>, Vec<String>) {
    let written_set: BTreeSet<_> = written.iter().collect();
    let excel_set: BTreeSet<_> = excel.iter().collect();
    (
        written
            .iter()
            .filter(|line| !excel_set.contains(line))
            .cloned()
            .collect(),
        excel
            .iter()
            .filter(|line| !written_set.contains(line))
            .cloned()
            .collect(),
    )
}

/// What Excel changes in the Document Properties when it saves, made in
/// `written` too: `modified` becomes the time of the save, `created` too if
/// missing; in `01-properties`, the only file whose personal data were
/// kept, `last_modified_by` becomes the user who saved, `cellstream` (README
/// of the fixtures). The times of `excel` are kept.
fn as_excel_saves(written: &mut [String], excel: &[String]) {
    let saved_by = "property last_modified_by Some(\"cellstream\")".to_owned();
    let excel_line = |key: &str| {
        excel
            .iter()
            .find(|line| line.starts_with(key))
            .cloned()
            .unwrap_or_default()
    };
    for line in written.iter_mut() {
        let stamped = line.starts_with("property modified ")
            || line == "property created None"
            || (line.starts_with("property last_modified_by ") && excel.contains(&saved_by));
        if stamped {
            let key: String = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
            *line = excel_line(&key);
        }
    }
    assert!(!excel.contains(&"property modified None".to_owned()));
}

/// Replaces in `lines` the Number Format `from` of the two samples (columns
/// B and C) of row `row` of the first Sheet with `to`.
pub(crate) fn number_format(lines: &mut [String], row: u32, from: &str, to: &str) {
    let samples = [format!("cell 0 {row} 1 "), format!("cell 0 {row} 2 ")];
    let from = format!("number_format: Some({from:?})");
    let to = format!("number_format: Some({to:?})");
    let mut replaced = 0;
    for line in lines
        .iter_mut()
        .filter(|line| samples.iter().any(|sample| line.starts_with(sample)))
    {
        assert!(line.contains(&from), "{line}");
        *line = line.replace(&from, &to);
        replaced += 1;
    }
    assert_eq!(replaced, 2, "row {row}");
}

/// The Sheet `Recalc` of the phase 3 Formulas: its `=1+1`, written with the
/// wrong Cached Result 5, Excel recalculated to 2 (README of the fixtures).
pub(crate) fn recalculated(lines: &mut [String]) {
    rewrite(
        lines,
        "cell 1 0 1 Number(5.0) Some(\"=1+1\") ",
        "Number(5.0)",
        "Number(2.0)",
    );
}

pub(crate) fn unchanged(_: &mut [String]) {}

/// Replaces `from` with `to` in the one line of `lines` that starts with
/// `start`, which must contain it.
pub(crate) fn rewrite(lines: &mut [String], start: &str, from: &str, to: &str) {
    let mut found = lines
        .iter_mut()
        .filter(|line| line.starts_with(start) && line.contains(from));
    let line = found.next();
    assert!(line.is_some(), "no line {start}… with {from}");
    if let Some(line) = line {
        *line = line.replace(from, to);
    }
    assert!(found.next().is_none(), "more lines {start}… with {from}");
}

/// Writes the file `name` of a checklist with `write` into a temporary
/// folder, applies to what it reads the changes Excel makes, and compares
/// it with the fixture `excel-{name}`.
fn compare(
    name: &str,
    write: fn(&Path) -> Result,
    excel_changes: fn(&mut [String]),
) -> Result<(Vec<String>, Vec<String>)> {
    let dir = tempfile::tempdir()?;
    write(dir.path())?;
    let mut written = dump(&dir.path().join(name))?;
    let excel = dump(&fixture(&format!("excel-{name}")))?;
    assert!(
        written.iter().any(|line| line.starts_with("cell ")),
        "{name}"
    );
    as_excel_saves(&mut written, &excel);
    excel_changes(&mut written);
    Ok(differences(&written, &excel))
}

/// The differences between each file of `files` and its fixture, after the
/// changes Excel makes; empty if they read alike.
pub(crate) fn report(files: &[Checked]) -> Result<String> {
    let mut report = String::new();
    for &(name, write, excel_changes) in files {
        let (written, excel) = compare(name, write, excel_changes)?;
        if !written.is_empty() || !excel.is_empty() {
            writeln!(
                report,
                "== {name}\nwritten only:\n  {}\nexcel only:\n  {}",
                written.join("\n  "),
                excel.join("\n  ")
            )?;
        }
    }
    Ok(report)
}
