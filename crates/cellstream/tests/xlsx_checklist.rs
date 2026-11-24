//! The xlsx files of the phase 2 and phase 3 checklists, written again by
//! cellstream, against the `excel-NN-*.xlsx` fixtures that Excel desktop
//! resaved from them (README of the fixtures): what cellstream wrote reads
//! back from Excel's copy, but for the differences Excel makes, listed and
//! explained by each test.

#[path = "common/checklist.rs"]
mod checklist;
#[path = "common/dump.rs"]
mod dump;
#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures")]
mod files;
#[path = "../examples/common/formulas.rs"]
mod formulas;
#[expect(dead_code, reason = "the tests write each file on its own")]
#[path = "../examples/common/xlsx_checklist.rs"]
mod xlsx_checklist;

use checklist::{Checked, number_format, recalculated, report, rewrite, unchanged};

// Spec §5–§9.1: the files of the phase 2 checklist, written by cellstream
// and resaved by Excel desktop, read back alike, but for what Excel changes
// (README of the fixtures): the Document Properties it stamps; `#GETTING_DATA`,
// which it saves as `#N/A` in xlsx; the two Number Formats of
// `03-styles.xlsx`, as in xls; the description of `10-carriage-return`,
// removed with the personal data before the commit.
#[test]
fn checklist_files_read_back_from_excel() {
    let values = |lines: &mut [String]| {
        rewrite(lines, "cell 0 25 1 ", "Error(GettingData)", "Error(Na)");
    };
    let styles = |lines: &mut [String]| {
        number_format(lines, 101, "mm-dd-yy", "mm\\-dd\\-yy");
        number_format(lines, 102, "dd/mm/yyyy", "mm-dd-yy");
    };
    let carriage_return = |lines: &mut [String]| {
        rewrite(
            lines,
            "property description ",
            "Some(\"before CR\\rafter CR\")",
            "None",
        );
    };
    let files: [Checked; 10] = [
        ("01-properties.xlsx", xlsx_checklist::properties, unchanged),
        ("02-values.xlsx", xlsx_checklist::values, values),
        ("03-styles.xlsx", xlsx_checklist::styles, styles),
        ("04-fonts-600.xlsx", xlsx_checklist::fonts, unchanged),
        ("05-widths.xlsx", xlsx_checklist::widths, unchanged),
        ("06-merged.xlsx", xlsx_checklist::merged, unchanged),
        (
            "07-shared-strings.xlsx",
            xlsx_checklist::shared_strings,
            unchanged,
        ),
        (
            "08-number-format-127.xlsx",
            xlsx_checklist::number_formats,
            unchanged,
        ),
        ("09-limits.xlsx", xlsx_checklist::limits, unchanged),
        (
            "10-carriage-return-entity.xlsx",
            xlsx_checklist::carriage_return,
            carriage_return,
        ),
    ];
    let report = report(&files).unwrap();
    assert!(report.is_empty(), "{report}");
}

// Spec §5.2, §9.1: the Formulas of the phase 3 checklist, written by
// cellstream and resaved by Excel desktop, read back alike, but for what
// Excel rewrites (README of the fixtures): it turns `data!B2:A1` the right
// way round, quotes `'data:S3'` (`S3` reads as a cell), drops the space
// before a `,`, gives `DATA!A1` the case of the Sheet, and recalculates the
// Sheet `Recalc`, the `=""` written without Cached Result and the copy with
// a constant of 256 characters.
#[test]
fn formula_checklist_files_read_back_from_excel() {
    let formulas = |lines: &mut [String]| {
        recalculated(lines);
        rewrite(lines, "cell 0 20 1 ", "data!B2:A1", "data!A1:B2");
        rewrite(lines, "cell 0 38 1 ", "(data:S3!A1)", "('data:S3'!A1)");
        rewrite(
            lines,
            "cell 0 58 1 ",
            "data!A1 , data!A2",
            "data!A1, data!A2",
        );
        rewrite(lines, "cell 0 62 1 ", "=DATA!A1", "=data!A1");
        rewrite(lines, "cell 0 70 1 ", "Empty", "String(\"\")");
    };
    let constant = |lines: &mut [String]| {
        rewrite(lines, "cell 0 0 1 ", "Number(255.0)", "Number(256.0)");
    };
    let files: [Checked; 8] = [
        ("11-formulas.xlsx", xlsx_checklist::formula_file, formulas),
        (
            "12-formula-8192-characters.xlsx",
            xlsx_checklist::formula_limits,
            unchanged,
        ),
        (
            "13-formula-64-levels.xlsx",
            xlsx_checklist::formula_limits,
            unchanged,
        ),
        (
            "13-formula-65-levels.xlsx",
            xlsx_checklist::formula_limits,
            unchanged,
        ),
        (
            "14-formula-255-arguments.xlsx",
            xlsx_checklist::formula_limits,
            unchanged,
        ),
        (
            "15-formula-255-character-constant.xlsx",
            xlsx_checklist::formula_limits,
            unchanged,
        ),
        (
            "15-formula-256-character-constant.xlsx",
            xlsx_checklist::formula_limits,
            constant,
        ),
        (
            "16-let-xlpm.xlsx",
            xlsx_checklist::formula_limits,
            unchanged,
        ),
    ];
    let report = report(&files).unwrap();
    assert!(report.is_empty(), "{report}");
}
