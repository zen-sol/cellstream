//! The xls files of the phase 1 and phase 3 checklists, written again by
//! cellstream, against the `excel-NN-*.xls` fixtures that Excel desktop
//! resaved from them (README of the fixtures): what cellstream wrote reads
//! back from Excel's copy, but for the differences Excel makes, listed and
//! explained by each test.

use cellstream::{ReadOptions, Value, open_path};

#[path = "common/checklist.rs"]
mod checklist;
#[path = "common/dump.rs"]
mod dump;
#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures")]
mod files;
#[path = "../examples/common/formulas.rs"]
mod formulas;
#[expect(
    dead_code,
    reason = "the FAT files are written with their row count, not searched"
)]
#[path = "../examples/common/xls_checklist.rs"]
mod xls_checklist;
#[expect(dead_code, reason = "only what the xls files share with xlsx")]
#[path = "../examples/common/xlsx_checklist.rs"]
mod xlsx_checklist;

use checklist::{Checked, number_format, recalculated, report, unchanged};
use files::fixture;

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

// Spec §5–§9.2: the files of the phase 1 checklist, written by cellstream
// and resaved by Excel desktop, read back alike, but for the Document
// Properties Excel stamps and two Number Formats of `03-styles.xls`: Excel
// escapes the `-` of `mm-dd-yy`, and saves `dd/mm/yyyy` as the built-in
// format 14 (the short date of the Italian Excel), read as `m/d/yyyy` (as
// Excel defines it, spec §5.3.1).
#[test]
fn checklist_files_read_back_from_excel() {
    let styles = |lines: &mut [String]| {
        number_format(lines, 93, "mm-dd-yy", "mm\\-dd\\-yy");
        number_format(lines, 94, "dd/mm/yyyy", "m/d/yyyy");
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

// Spec §5.2, §9.2: the Formulas of the phase 3 checklist, written by
// cellstream and resaved by Excel desktop, read back alike, texts and
// Cached Results, but for the Sheet `Recalc` of `12-formulas.xls`, which
// Excel recalculated.
#[test]
fn formula_checklist_files_read_back_from_excel() {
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
