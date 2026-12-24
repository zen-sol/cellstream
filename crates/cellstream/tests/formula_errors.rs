//! The reason and the position of the errors of a Formula (spec §8.1, #114)
//! through the public API, in every File Format that writes Formulas.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{
    CellInput, Error, ErrorKind, Format, FormulaErrorReason as Reason, Value, WriteOptions, Writer,
};

const WORKBOOKS: [Format; 3] = [Format::Xls, Format::Xlsx, Format::Ods];

/// The error of writing `formula` in B3 of the only Sheet, `S`, of a
/// Workbook, with its Cell.
fn error_of(format: Format, formula: &str) -> Error {
    let write = || {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default())?;
        writer.start_sheet("S", &[])?;
        writer.add_row(2, [(1, CellInput::new(1.0).with_formula(formula))], None)?;
        writer.finish()
    };
    let error = write().unwrap_err();
    let location = error.location();
    assert_eq!(
        (location.sheet(), location.row(), location.column()),
        (Some("S"), Some(2), Some(1)),
        "{format:?} {formula}: {error}"
    );
    error
}

/// Checks the kind, the reason and the 0-based position of the error of
/// `formula` in each of `formats`.
fn check(
    formats: &[Format],
    formula: &str,
    kind: ErrorKind,
    reason: Reason,
    position: Option<u32>,
) {
    for &format in formats {
        let error = error_of(format, formula);
        let detail = error.formula().unwrap();
        assert_eq!(
            (error.kind(), detail.reason(), detail.position()),
            (kind, reason, position),
            "{format:?} {formula}: {error}"
        );
    }
}

fn invalid(formats: &[Format], formula: &str, reason: Reason, position: u32) {
    check(
        formats,
        formula,
        ErrorKind::InvalidValue,
        reason,
        Some(position),
    );
}

// The position is in characters, not in bytes, and the `=` is character 0.
#[test]
fn a_syntax_error_has_the_position_of_what_is_not_expected() {
    invalid(&WORKBOOKS, "SUM(A1)", Reason::Syntax, 0);
    invalid(&WORKBOOKS, "=SUM(A1,B1", Reason::Syntax, 10);
    invalid(&WORKBOOKS, "=\"è😀\"+)", Reason::Syntax, 6);
    invalid(&WORKBOOKS, "=LET(1,2,3)", Reason::Syntax, 4);
    // What would read back as another name (#575).
    invalid(&WORKBOOKS, "=1+LET(xlpm.a,1,xlpm.a)", Reason::Syntax, 7);
}

// The operand that is refused, without the whitespace before it.
#[test]
fn a_refused_operand_has_its_position() {
    use Format::{Ods, Xls, Xlsx};
    invalid(
        &[Xlsx, Ods, Xls],
        "=\"è\"&  ABS()",
        Reason::ArgumentCount,
        7,
    );
    invalid(&[Xls], "=1+(2*SORT(A1:A3))", Reason::UnavailableFunction, 6);
    invalid(&[Xls], "=1+Total", Reason::UnsupportedReference, 3);
    invalid(
        &WORKBOOKS,
        "=A1+[1]Data!A1",
        Reason::UnsupportedReference,
        4,
    );
    invalid(
        &WORKBOOKS,
        "=SUM(Table1[Col])",
        Reason::UnsupportedReference,
        5,
    );
    invalid(&[Xls, Ods], "=1+A1#", Reason::Unsupported, 3);
    invalid(&[Xls, Ods], "=1+@A1:A3", Reason::Unsupported, 3);
    invalid(&[Ods], "=1+LAMBDA(a,a)(1)", Reason::Unsupported, 3);
    invalid(&[Ods], "={1,#GETTING_DATA}", Reason::Unsupported, 1);
    // Inside the operand called, and in its arguments.
    invalid(&[Xlsx], "=LAMBDA(a,ABS())(1)", Reason::ArgumentCount, 10);
    invalid(&[Xlsx], "=LAMBDA(a,a)(ABS())", Reason::ArgumentCount, 13);
}

// Spec §5.2: found at `finish`, for the first Formula that cites the Sheet.
#[test]
fn a_missing_sheet_has_the_position_of_its_reference() {
    invalid(&WORKBOOKS, "=S!A1+ Missing!A1", Reason::MissingSheet, 7);
}

// The limits stay LimitExceeded; one of the whole Formula has no position.
#[test]
fn a_limit_has_a_position_only_where_it_has_a_place() {
    let limit = |formats: &[Format], formula: &str, position| {
        check(
            formats,
            formula,
            ErrorKind::LimitExceeded,
            Reason::Limit,
            position,
        );
    };
    limit(&WORKBOOKS, &format!("=\"{}\"", "a".repeat(8_192)), None);
    limit(
        &WORKBOOKS,
        &format!("={}1{}", "(".repeat(65), ")".repeat(65)),
        Some(65),
    );
    let long = "a".repeat(256);
    limit(&WORKBOOKS, &format!("=1&{{\"{long}\"}}"), Some(3));
    limit(
        &[Format::Xls, Format::Ods],
        &format!("=1&\"{long}\""),
        Some(3),
    );
    limit(&[Format::Xls], "=1+A65537", Some(3));
    limit(&[Format::Xls], "=1+ A1 : IW2", Some(4));
    limit(&[Format::Xls], &format!("=1{}", "+A1".repeat(400)), None);
}

// Spec §8.3: the message shows the position from 1; that of a syntax error
// is in the text §5.2 gives it.
#[test]
fn the_message_shows_the_position_from_one() {
    assert_eq!(
        error_of(Format::Xls, "=1+Total").to_string(),
        "a formula in xls cannot use the name Total: the Workbook has no defined names \
         (sheet 'S', cell B3, character 4 of the formula)"
    );
    let syntax = error_of(Format::Xlsx, "=1+)").to_string();
    assert_eq!(
        syntax,
        "formula syntax error at character 4: expected an operand (sheet 'S', cell B3)"
    );
}

// An error of the Cell but not of the text of its Formula has none.
#[test]
fn other_errors_have_no_formula_detail() {
    for format in WORKBOOKS {
        let error = Writer::create(Vec::new(), format, WriteOptions::default())
            .and_then(|mut writer| {
                writer.start_sheet("S", &[])?;
                let nan = CellInput::new(Value::Number(f64::NAN)).with_formula("=A1");
                writer.add_row(0, [(0, nan)], None)
            })
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.formula().is_none(), "{format:?}");
    }
}
