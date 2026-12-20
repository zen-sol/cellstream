//! The ods files of the phase 6 checklist, written again by cellstream,
//! against the `excel-NN-*.ods` fixtures that Excel desktop resaved from
//! them (README of the fixtures, Q18 of the phase 6 grilling): what
//! cellstream wrote reads back from Excel's copy, but for the differences
//! Excel makes, listed and explained by the test.

#[expect(dead_code, reason = "the helpers of the xls and xlsx tests")]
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
#[path = "../examples/common/ods_checklist.rs"]
mod ods_checklist;
#[expect(dead_code, reason = "only what the ods files share with xlsx")]
#[path = "../examples/common/xlsx_checklist.rs"]
mod xlsx_checklist;

use checklist::{Checked, recalculated, report_adding, rewrite, unchanged};

/// Excel gives every column without a width, up to the end of the grid,
/// its default width: 64 px with Calibri 11.
fn default_width(line: &str) -> bool {
    line.starts_with("width ") && line.ends_with(" 64")
}

/// Excel writes a border without colour as black.
fn black_borders(lines: &mut [String]) {
    for line in lines.iter_mut() {
        *line = line.replace(
            ", color: None })",
            ", color: Some(Color { r: 0, g: 0, b: 0 }) })",
        );
    }
}

/// Replaces `from` with `to` in the Number Format of the sample in column C
/// of row `row`: Excel gives a Date with a Number Format that is not a date
/// its own date format.
fn date_format(lines: &mut [String], row: u32, from: &str) {
    rewrite(
        lines,
        &format!("cell 0 {row} 2 Date("),
        &format!("number_format: Some({from:?})"),
        "number_format: Some(\"dd/mm/yyyy\")",
    );
}

// Spec §5–§9.3: the files of the phase 6 checklist, written by cellstream
// and resaved by Excel desktop, read back alike, but for what Excel changes
// (README of the fixtures): the Document Properties it stamps and the
// default widths it adds; a TAB, which it reads as a space; a negative
// Duration, which it reads as #VALUE! (#433); the default data styles of a
// Date and a DateTime, which it writes as the ECMA-376 strings of the IDs 14
// and 22 (`mm-dd-yy`, `m/d/yy h:mm`; §5.3.1); the black of a border without
// colour; a font of 10.3 points, which it reads as 10; `bottom`, which it
// writes as `automatic`; a Date with a Number Format that is not a date,
// which gets the date format of Excel, or becomes a Duration with
// `[h]:mm:ss`; the spaces in Sheet names, which it writes as `_`, also in
// the Formulas; `data!B2:A1`, which it turns the right way round; an
// implicit intersection, which it writes as `COM.MICROSOFT.SINGLE` (`@`);
// and the Sheet `Recalc`, which it recalculates.
#[test]
fn checklist_files_read_back_from_excel() {
    let values = |lines: &mut [String]| {
        rewrite(lines, "cell 0 5 1 ", "a\\tb", "a b");
        rewrite(
            lines,
            "cell 0 31 1 ",
            "Duration(Duration { micros: -3600000000 }) None",
            "Error(Value) Some(\"=#VALUE!\")",
        );
        black_borders(lines);
        for row in 25..=28 {
            rewrite(
                lines,
                &format!("cell 0 {row} 1 "),
                "Some(\"m/d/yyyy\")",
                "Some(\"mm-dd-yy\")",
            );
        }
        rewrite(
            lines,
            "cell 0 29 1 ",
            "Some(\"m/d/yyyy h:mm\")",
            "Some(\"m/d/yy h:mm\")",
        );
    };
    let styles = |lines: &mut [String]| {
        rewrite(
            lines,
            "cell 0 12 1 ",
            "size: Some(10.3)",
            "size: Some(10.0)",
        );
        rewrite(
            lines,
            "cell 0 74 1 ",
            "v_align: Some(Bottom)",
            "v_align: None",
        );
        black_borders(lines);
        date_format(lines, 94, "0.00");
        date_format(lines, 95, "#,##0.00");
        date_format(lines, 96, "0.00%");
        date_format(lines, 97, "0.00E+00");
        date_format(lines, 98, "# ?/?");
        date_format(lines, 100, "@");
        date_format(lines, 103, "#,##0.00 [$€-410]");
        date_format(lines, 105, "#,##0.00;[Red]-#,##0.00;\"zero\";\"text: \"@");
        // 2024-03-01 is the serial 45352: 1,088,448 hours.
        rewrite(
            lines,
            "cell 0 99 2 ",
            "Date(Date { year: 2024, month: 3, day: 1 })",
            "Duration(Duration { micros: 3918412800000000 })",
        );
    };
    let merged = |lines: &mut [String]| {
        rewrite(lines, "sheet 1 ", "Many merges", "Many_merges");
    };
    let formulas = |lines: &mut [String]| {
        recalculated(lines);
        rewrite(lines, "cell 0 20 1 ", "data!B2:A1", "data!A1:B2");
        rewrite(lines, "cell 0 37 1 ", "'Altro foglio'", "Altro_foglio");
        rewrite(
            lines,
            "cell 0 39 1 ",
            "'data:Altro foglio'",
            "data:Altro_foglio",
        );
        rewrite(lines, "cell 0 56 1 ", "=F2:F3 F3:F4", "=@(F2:F3 F3:F4)");
        rewrite(lines, "sheet 3 ", "Altro foglio", "Altro_foglio");
    };
    let files: [Checked; 6] = [
        ("01-properties.ods", ods_checklist::properties, unchanged),
        ("02-values.ods", ods_checklist::values, values),
        ("03-styles.ods", ods_checklist::styles, styles),
        ("05-widths.ods", ods_checklist::widths, unchanged),
        ("06-merged.ods", ods_checklist::merged, merged),
        ("11-formulas.ods", ods_checklist::formula_file, formulas),
    ];
    let report = report_adding(&files, default_width).unwrap();
    assert!(report.is_empty(), "{report}");
}
