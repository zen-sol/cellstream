//! The xls files of the phase 1 and phase 3 checklists, written again by
//! cellstream, against the `excel-NN-*.xls` fixtures that Excel desktop
//! resaved from them (README of the fixtures): what cellstream wrote reads
//! back from Excel's copy, but for the differences Excel makes, listed and
//! explained by each test.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use cellstream::{ReadOptions, Value, open_path};

#[path = "../examples/common/formulas.rs"]
mod formulas;
#[expect(
    dead_code,
    reason = "the FAT files are written with their row count, not searched"
)]
#[path = "../examples/common/xls_checklist.rs"]
mod xls_checklist;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(format!(
        "{}/tests/files/excel/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

/// Everything the Reader gives of the xls at `path`, one line per fact:
/// the Sheets, each Cell with its Value, Style and Formula, the column
/// widths, the merged ranges and the Document Properties.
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
/// missing; in `01-properties.xls`, the only file whose personal data were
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
/// B and C) of row `row` with `to`.
fn number_format(lines: &mut [String], row: u32, from: &str, to: &str) {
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

/// Writes the file `name` of the checklist with `write` into a temporary
/// folder, applies to what it reads the changes Excel makes, and compares
/// it with the fixture `excel-{name}`.
fn compare(
    name: &str,
    write: fn(&Path) -> xls_checklist::Result,
    excel_changes: fn(&mut [String]),
) -> xls_checklist::Result<(Vec<String>, Vec<String>)> {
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

// [MS-CFB] 2.2, 2.5: `09-fat-109.xls` and `10-fat-110.xls`, written by
// `write_rows` with the most rows of 20 numbers that fit in 109 FAT sectors
// (the last in the header) and in 110 (with a DIFAT sector), resaved by
// Excel desktop, read back as written: the Cell at row `r` and column `c`
// holds `r * 20 + c`, with no row missing. Writing them again, with the
// search of the example, is too slow for a test.
#[test]
fn fat_files_read_back_from_excel() {
    // The rows of each fixture, counted from its Cell records.
    for (name, rows) in [("09-fat-109.xls", 18_530), ("10-fat-110.xls", 18_699)] {
        let mut excel =
            open_path(fixture(&format!("excel-{name}")), ReadOptions::default()).unwrap();
        excel.select_sheet(0).unwrap();
        let mut count = 0;
        while let Some(row) = excel.next_row().unwrap() {
            let r = row.index();
            assert_eq!(r, count, "{name}");
            let cells: Vec<_> = row.cells().map(|(c, cell)| (c, cell.value())).collect();
            let expected: Vec<_> = (0..20_u16)
                .map(|c| (c, Value::Number(f64::from(r) * 20.0 + f64::from(c))))
                .collect();
            assert_eq!(cells, expected, "{name} row {r}");
            count += 1;
        }
        assert_eq!(count, rows, "{name}");
    }
}

fn unchanged(_: &mut [String]) {}

/// A file of the checklist: its name, how it is written, and the changes
/// Excel makes to what it reads.
type Checked = (
    &'static str,
    fn(&Path) -> xls_checklist::Result,
    fn(&mut [String]),
);

// Spec §5–§9.2: the files of the phase 1 checklist, written by cellstream
// and resaved by Excel desktop, read back alike, but for the Document
// Properties Excel stamps and two Number Formats of `03-styles.xls`: Excel
// escapes the `-` of `mm-dd-yy`, and saves `dd/mm/yyyy` as the built-in
// format 14 (the short date of the Italian Excel), read as `mm-dd-yy` (ECMA
// table, spec §5.3.1).
#[test]
fn checklist_files_read_back_from_excel() {
    let styles = |lines: &mut [String]| {
        number_format(lines, 93, "mm-dd-yy", "mm\\-dd\\-yy");
        number_format(lines, 94, "dd/mm/yyyy", "mm-dd-yy");
    };
    let files: [Checked; 9] = [
        ("01-properties.xls", xls_checklist::properties, unchanged),
        ("02-values.xls", xls_checklist::values, unchanged),
        ("03-styles.xls", xls_checklist::styles, styles),
        ("04-palette-57.xls", xls_checklist::palette, unchanged),
        ("05-widths.xls", xls_checklist::widths, unchanged),
        ("06-merged.xls", xls_checklist::merged, unchanged),
        (
            "07-sst-continue.xls",
            xls_checklist::shared_strings,
            unchanged,
        ),
        ("08-tiny-ministream.xls", xls_checklist::tiny, unchanged),
        ("11-limits.xls", xls_checklist::limits, unchanged),
    ];
    let report = report(&files).unwrap();
    assert!(report.is_empty(), "{report}");
}

/// The differences between each file of `files` and its fixture, after the
/// changes Excel makes; empty if they read alike.
fn report(files: &[Checked]) -> xls_checklist::Result<String> {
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

// Spec §5.2, §9.2: the Formulas of the phase 3 checklist, written by
// cellstream and resaved by Excel desktop, read back alike, texts and
// Cached Results, but for the Sheet `Recalc` of `12-formulas.xls`: its
// `=1+1`, written with the wrong Cached Result 5, Excel recalculated to 2
// (README of the fixtures).
#[test]
fn formula_checklist_files_read_back_from_excel() {
    let recalculated = |lines: &mut [String]| {
        let wrong = "cell 1 0 1 Number(5.0) Some(\"=1+1\") ";
        let line = lines.iter_mut().find(|line| line.starts_with(wrong));
        let line = line.expect("the Formula of Recalc");
        *line = line.replace("Number(5.0)", "Number(2.0)");
    };
    let files: [Checked; 3] = [
        ("12-formulas.xls", xls_checklist::formulas, recalculated),
        (
            "13-formula-results.xls",
            xls_checklist::formula_results,
            unchanged,
        ),
        (
            "14-formula-limits.xls",
            xls_checklist::formula_limits,
            unchanged,
        ),
    ];
    let report = report(&files).unwrap();
    assert!(report.is_empty(), "{report}");
}
