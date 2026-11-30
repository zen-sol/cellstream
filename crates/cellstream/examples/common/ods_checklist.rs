//! The ods files of the phase 6 checklist, which Excel desktop opens and
//! resaves as the `excel-NN-*.ods` fixtures (Q18 of the phase 6 grilling):
//! written by the `ods_checklist` example, and again by the tests that
//! compare them with the fixtures. Needs the `formulas` and `xlsx_checklist`
//! modules next to it: the Document Properties, the Styles, the widths and
//! the merged cells are those of the xlsx checklist.
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`.

use std::path::Path;

use cellstream::{
    BorderStyle, Borders, CellInput, Date, DateTime, Duration, ErrorValue, Value, WriteOptions,
};

use super::formulas;
use super::xlsx_checklist::{self, Result, create, labelled};

/// Writes every file of the checklist into `dir`.
pub(crate) fn write_all(dir: &Path) -> Result {
    std::fs::create_dir_all(dir)?;
    properties(dir)?;
    values(dir)?;
    styles(dir)?;
    widths(dir)?;
    merged(dir)?;
    formula_file(dir)?;
    Ok(())
}

pub(crate) fn properties(dir: &Path) -> Result {
    xlsx_checklist::properties_in(dir, "01-properties.ods")
}

/// The Values of the xlsx checklist that ods can hold: no `#GETTING_DATA`
/// and no character that XML 1.0 refuses, which give `InvalidValue` (spec
/// §9.3); in their place a TAB and repeated spaces, which ods writes as
/// elements.
pub(crate) fn values(dir: &Path) -> Result {
    let mut w = create(dir, "02-values.ods", WriteOptions::default())?;
    let bordered = w.add_style({
        let mut s = cellstream::Style::default();
        s.borders = Borders::all(BorderStyle::Thin, None);
        s
    })?;
    w.start_sheet("Values", &[(0, 40.0), (1, 30.0)])?;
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
        ("String with a TAB between a and b", CellInput::new("a\tb")),
        (
            "String with three spaces between a and b",
            CellInput::new("a   b"),
        ),
        ("String _x0041_ (literal, not A)", CellInput::new("_x0041_")),
        ("String a & b <c>", CellInput::new("a & b <c>")),
        ("Number 0.1", CellInput::new(0.1)),
        ("Number 1E308", CellInput::new(1e308)),
        (
            "Number 2^53+1 (shown 9007199254740992)",
            CellInput::new(9_007_199_254_740_993.0),
        ),
        ("Number smallest normal", CellInput::new(f64::MIN_POSITIVE)),
        ("Number -7.25", CellInput::new(-7.25)),
        ("Number -0 (written as 0)", CellInput::new(-0.0)),
        ("Number 1E-7 (exponent form)", CellInput::new(1e-7)),
        ("Bool TRUE", CellInput::new(true)),
        ("Bool FALSE", CellInput::new(false)),
        ("#NULL!", CellInput::new(ErrorValue::Null)),
        ("#DIV/0!", CellInput::new(ErrorValue::Div0)),
        ("#VALUE!", CellInput::new(ErrorValue::Value)),
        ("#REF!", CellInput::new(ErrorValue::Ref)),
        ("#NAME?", CellInput::new(ErrorValue::Name)),
        ("#NUM!", CellInput::new(ErrorValue::Num)),
        ("#N/A", CellInput::new(ErrorValue::Na)),
        ("Date 1900-01-01", CellInput::new(date(1900, 1, 1)?)),
        ("Date 1900-03-01", CellInput::new(date(1900, 3, 1)?)),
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
            "Duration -1:00:00",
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

pub(crate) fn styles(dir: &Path) -> Result {
    xlsx_checklist::styles_in(dir, "03-styles.ods")
}

pub(crate) fn widths(dir: &Path) -> Result {
    xlsx_checklist::widths_in(dir, "05-widths.ods")
}

pub(crate) fn merged(dir: &Path) -> Result {
    xlsx_checklist::merged_in(dir, "06-merged.ods")
}

/// The sample of the compiler, shared with xls and xlsx, and what the
/// translation to OpenFormula changes (spec §9.3), each with its check; the
/// Sheet `Recalc`; the Sheets the Formulas cite, after them.
pub(crate) fn formula_file(dir: &Path) -> Result {
    let mut w = create(dir, "11-formulas.ods", WriteOptions::default())?;
    let mut samples = formulas::samples();
    samples.extend([
        // A matrix constant: `{1;2|3;4}` in OpenFormula.
        ("=SUM({1,2;3,4})", Value::Number(10.0)),
        // Union `~` and intersection `!`, which binds tighter.
        ("=SUM((data!A1:B2,data!B2:C3 data!B2))", Value::Number(17.0)),
        // Functions with a prefix in OpenFormula: `COM.MICROSOFT.`.
        ("=CONCAT(\"a\",\"b\")", Value::String("ab")),
        ("=XLOOKUP(2,data!A1:A3,data!B1:B3)", Value::Number(5.0)),
        // The empty String as Cached Result.
        ("=\"\"", Value::String("")),
    ]);
    formulas::checked_sheet(&mut w, &samples)?;
    formulas::recalc_sheet(&mut w)?;
    formulas::data_sheets(&mut w)?;
    w.finish()?;
    Ok(())
}
