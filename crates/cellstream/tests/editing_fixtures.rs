//! The fixtures of Editing (spec §9.6, `tests/files/excel/editing/`), read
//! with the Readers: what each file holds, saved by Excel or LibreOffice or
//! changed by hand as an Editor would (#889 12.0b). What the two programs show
//! of them is in `generation-log-editing.json` and `editing/libreoffice.json`.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;

use cellstream::{ReadOptions, Reader, Value};

#[path = "common/cells.rs"]
#[expect(dead_code, reason = "only `a1`")]
mod cells;
#[path = "common/files.rs"]
#[expect(dead_code, reason = "only `fixture`")]
mod files;

use cells::a1;
use files::fixture;

/// The Cells of the first Sheet of `editing/<name>` that have a Value or a
/// Formula, as "value", with "=" after it for a Formula.
fn cells_of(name: &str) -> BTreeMap<String, String> {
    let file = std::fs::File::open(fixture("editing").join(name)).unwrap();
    let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut found = BTreeMap::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            let value = match cell.value() {
                Value::Empty if !cell.has_formula() => continue,
                Value::Empty => String::new(),
                Value::Number(number) => number.to_string(),
                Value::String(text) => text.to_owned(),
                other => format!("{other:?}"),
            };
            let formula = if cell.has_formula() { "=" } else { "" };
            found.insert(a1(row.index(), column), value + formula);
        }
    }
    found
}

fn check(name: &str, expected: &[(&str, &str)]) {
    let cells = cells_of(name);
    for &(at, value) in expected {
        let found = cells.get(at).map_or("", String::as_str);
        assert_eq!(found, value, "{name} {at}");
    }
}

#[test]
fn the_recalculation_files_hold_the_old_result_or_none() {
    let (new, old, result) = ("5234567.0078125", "1234567.0078125", "2469134.015625=");
    for name in [
        "recalc.xlsx",
        "recalc.xls",
        "recalc.ods",
        "recalc-libreoffice.xlsx",
        "recalc-libreoffice.xls",
        "recalc-libreoffice.ods",
        "strict.xlsx",
    ] {
        check(name, &[("A1", old), ("B1", result)]);
    }
    for name in [
        "recalc-excel-stale.xlsx",
        "recalc-excel-stale.xls",
        "recalc-excel-stale.ods",
        "recalc-excel-full.xlsx",
        "recalc-excel-nocalcpr.xlsx",
        "recalc-excel-recalc0.xls",
        "recalc-lo-stale.xlsx",
        "recalc-lo-stale.xls",
        "recalc-lo-stale.ods",
        "recalc-lo-full.xlsx",
        "recalc-lo-recalc0.xls",
    ] {
        check(name, &[("A1", new), ("B1", result)]);
    }
    for name in [
        "recalc-excel-novalue.xlsx",
        "recalc-excel-novalue.ods",
        "recalc-excel-edited.xlsx",
        "recalc-lo-novalue.xlsx",
        "recalc-lo-novalue.ods",
        "recalc-lo-edited.xlsx",
        "strict-changed.xlsx",
    ] {
        check(name, &[("A1", new), ("B1", "=")]);
    }
}

#[test]
fn the_table_files_differ_only_in_the_table() {
    for name in [
        "table.xlsx",
        "table-grow.xlsx",
        "table-grow-old-filter.xlsx",
        "table-grow-no-filter.xlsx",
        "sst-empty.xlsx",
    ] {
        check(name, &[("B1", "Totale"), ("A3", "y"), ("B3", "4")]);
    }
    check("table-header.xlsx", &[("B1", "Somma"), ("B3", "4")]);
    for name in ["table-totals.xlsx", "table-totals-grow.xlsx"] {
        check(name, &[("A3", "Totale"), ("B3", "3="), ("B4", "")]);
    }
}

#[test]
fn the_replaced_arrays_keep_only_the_value_of_their_first_cell() {
    check("arrays.xlsx", &[("C1", "2="), ("E1", "3="), ("H2", "100=")]);
    check(
        "arrays-classic.xlsx",
        &[("C1", "99"), ("C2", ""), ("C3", "")],
    );
    check(
        "arrays-dynamic.xlsx",
        &[("E1", "99"), ("E2", ""), ("E3", "")],
    );
    check(
        "arrays-data-table.xlsx",
        &[("H2", "99"), ("H3", ""), ("H4", "")],
    );
}

#[test]
fn the_formula_of_a_missing_workbook_and_the_parts_to_copy() {
    check("external.xlsx", &[("A1", "8=")]);
    check("external-novalue.xlsx", &[("A1", "=")]);
    check("external-full.xlsx", &[("A1", "=")]);
    check("parts.xlsx", &[("A1", "k"), ("B4", "3")]);
}
