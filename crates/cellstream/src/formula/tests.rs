//! Tests of the parser and the emitter: [MS-XLSX] 2.2.2 production by
//! production, then the round-trip properties of spec §12.

use proptest::prelude::*;

use super::ast::{Area, Expr, InfixOp, OperandKind};
use super::emit::canonical;
use super::parser::{MAX_NESTING, parse};
use crate::{ErrorKind, FormulaErrorReason};

/// The canonical text of `text`, which must parse.
fn round(text: &str) -> String {
    match parse(text) {
        Ok(formula) => canonical(&formula),
        Err(error) => panic!("{text:?} should parse: {error}"),
    }
}

fn rejects(text: &str) -> String {
    match parse(text) {
        Ok(formula) => panic!("{text:?} should not parse, got {formula:?}"),
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text:?}: {error}");
            error.to_string()
        }
    }
}

// Spec §5.2: the text starts with `=`.
#[test]
fn needs_the_leading_equals_sign() {
    assert!(rejects("SUM(A1)").contains("must start with '='"));
    assert!(rejects("").contains("must start with '='"));
    assert!(rejects("=").contains("character 2: expected an operand"));
}

// [MS-XLSX] 2.2.2 `numerical-constant`, `string-constant`,
// `logical-constant`, `error-constant`; ABNF strings ignore case.
#[test]
fn constants() {
    assert_eq!(round("=1"), "=1");
    assert_eq!(round("=1.50"), "=1.5");
    assert_eq!(round("=.5"), "=0.5");
    assert_eq!(round("=1e3"), "=1000");
    assert_eq!(round("=1E+21"), "=1E+21");
    assert_eq!(round("=2.5E-7"), "=2.5E-7");
    assert_eq!(round("=\"a\"\"b\""), "=\"a\"\"b\"");
    assert_eq!(round("=\"\""), "=\"\"");
    assert_eq!(round("=true"), "=TRUE");
    assert_eq!(round("=False"), "=FALSE");
    assert_eq!(round("=#n/a"), "=#N/A");
    assert_eq!(round("=#GETTING_DATA"), "=#GETTING_DATA");
    assert_eq!(round("=#REF!"), "=#REF!");
    rejects("=1.");
    rejects("=1e");
    rejects("=1E400");
    rejects("=1A");
    rejects("=\"open");
    rejects("=\"a\u{1}b\"");
    rejects("=#SPILL!");
    rejects("=#FOO!");
}

// [MS-XLSX] 2.2.2 `array-constant`: no whitespace, rows of equal length,
// negative numbers allowed.
#[test]
fn array_constants() {
    assert_eq!(round("={1,2;3,4}"), "={1,2;3,4}");
    assert_eq!(round("={-1,\"x\",true,#N/A}"), "={-1,\"x\",TRUE,#N/A}");
    rejects("={1,2;3}");
    rejects("={1;2,3}");
    rejects("={1, 2}");
    rejects("={}");
    rejects("={{1}}");
    rejects("={A1}");
}

// [MS-XLSX] 2.2.2 `A1-reference`; columns up to XFD, rows up to 1,048,576.
#[test]
fn references() {
    assert_eq!(round("=a1"), "=A1");
    assert_eq!(round("=$a$1:b$2"), "=$A$1:B$2");
    assert_eq!(round("=XFD1048576"), "=XFD1048576");
    assert_eq!(round("=A:C"), "=A:C");
    assert_eq!(round("=$a:$c"), "=$A:$C");
    assert_eq!(round("=1:3"), "=1:3");
    assert_eq!(round("=$1:$3"), "=$1:$3");
    // Outside the grid the text is a name, not a reference.
    assert_eq!(round("=XFE1"), "=XFE1");
    assert_eq!(round("=a1048577"), "=a1048577");
    assert!(matches!(
        parse("=XFE1").map(|f| f.expr),
        Ok(Expr::Operand(operand)) if matches!(operand.kind, OperandKind::Name(_))
    ));
    // Not a cell (rows start at 1), so a name.
    assert_eq!(round("=A0"), "=A0");
    rejects("=0:1");
}

// Spec §5.2: Sheet names stay as written, apostrophes included.
#[test]
fn sheet_prefixes() {
    assert_eq!(round("=Sheet1!a1"), "=Sheet1!A1");
    assert_eq!(round("=sheet2!A1:B2"), "=sheet2!A1:B2");
    assert_eq!(round("='My Sheet'!A1"), "='My Sheet'!A1");
    assert_eq!(round("='It''s'!A1"), "='It''s'!A1");
    assert_eq!(round("=Sheet1:Sheet3!A1"), "=Sheet1:Sheet3!A1");
    assert_eq!(round("='Sheet 1:Sheet 3'!A:A"), "='Sheet 1:Sheet 3'!A:A");
    assert_eq!(round("=Sheet1!#ref!"), "=Sheet1!#REF!");
    assert_eq!(round("=[1]Sheet1!A1"), "=[1]Sheet1!A1");
    assert_eq!(round("='[1]My Sheet'!A1"), "='[1]My Sheet'!A1");
    assert_eq!(round("=Sheet1!Tax"), "=Sheet1!Tax");
    assert_eq!(round("=[1]!Tax"), "=[1]!Tax");
    assert_eq!(round("=SUM(Sheet1!A1)"), "=SUM(Sheet1!A1)");
    // Spec §5.2: a Sheet name with a space needs apostrophes. A name, a
    // space, then a reference on an unquoted Sheet is that mistake, not the
    // intersection of `My` with `Sheet!A1`; quotes or parentheses keep the
    // intersection.
    let message = rejects("=My Sheet!A1");
    assert!(message.contains("apostrophes"), "{message}");
    rejects("=My Big Sheet!A1");
    rejects("=SUM(My Sheet!A1:B2)");
    rejects("=My Sheet!Tax");
    assert_eq!(round("=Tax 'Sheet2'!A1"), "=Tax 'Sheet2'!A1");
    assert_eq!(round("=(Tax) Sheet2!A1"), "=(Tax) Sheet2!A1");
    assert_eq!(round("=A1:B2 Sheet2!A1"), "=A1:B2 Sheet2!A1");
    // The same with a range whose left end is a name: `nm_a:Sheet1!A1`
    // reads as a Sheet prefix (a proptest case); parentheses keep it.
    rejects("=nm_a nm_a:Sheet1!A1");
    assert_eq!(round("=nm_a (nm_a:Sheet1!A1)"), "=nm_a (nm_a:Sheet1!A1)");
    assert_eq!(round("=Tax Region"), "=Tax Region");
    rejects("='My Sheet!A1");
    rejects("=''It'!A1");
    rejects("='It'''!A1");
    rejects("='a*b'!A1");
    rejects("=Sheet1:Sheet3!#REF!");
    rejects("=!A1");
}

// [MS-XLSX] 2.2.2 `name` and its exclusions. Spec §5.2 (user decision
// 4.31f0): a function or command name not followed by `(` is a name, as
// Excel takes it (formula-names.xls: the defined name `Rate`, which is
// also RATE).
#[test]
fn names() {
    assert_eq!(round("=Tax*2"), "=Tax*2");
    assert_eq!(round("=_x.y?"), "=_x.y?");
    assert_eq!(round("=\\back"), "=\\back");
    assert_eq!(round("=città"), "=città");
    assert_eq!(round("=Rate*2"), "=Rate*2");
    assert_eq!(round("=sum"), "=sum");
    assert_eq!(round("=ALERT?"), "=ALERT?");
    assert_eq!(round("=SUM(Rate,Sheet1!rate)"), "=SUM(Rate,Sheet1!rate)");
    rejects("=R1C1");
    // `R5` is the cell in column R, not an R1C1 reference.
    assert_eq!(round("=R5"), "=R5");
    rejects("=c3r2");
    rejects("=_xlfn.XLOOKUP");
}

// [MS-XLSX] 2.2.2 `function-call` and spec §5.2 on prefixes.
#[test]
fn calls() {
    assert_eq!(round("=sum(a1:b2)"), "=SUM(A1:B2)");
    assert_eq!(round("=PI()"), "=PI()");
    assert_eq!(round("=PI( )"), "=PI( )");
    assert_eq!(round("=IF(A1,,B1)"), "=IF(A1,,B1)");
    assert_eq!(round("=IF(A1, ,B1 )"), "=IF(A1, ,B1 )");
    assert_eq!(round("=true()"), "=TRUE()");
    assert_eq!(round("=xlookup(1,A:A,B:B)"), "=XLOOKUP(1,A:A,B:B)");
    assert_eq!(round("=_xlfn.XLOOKUP(1,A:A,B:B)"), "=XLOOKUP(1,A:A,B:B)");
    assert_eq!(round("=_xlfn._xlws.filter(A:A,B:B)"), "=FILTER(A:A,B:B)");
    assert_eq!(round("=filter(A:A,B:B)"), "=FILTER(A:A,B:B)");
    assert_eq!(round("=ECMA.CEILING(1,2)"), "=ECMA.CEILING(1,2)");
    // A prefix the table does not give the function stays (spec §5.2).
    assert_eq!(
        round("=_xlfn.ECMA.CEILING(1,2)"),
        "=_xlfn.ECMA.CEILING(1,2)"
    );
    assert_eq!(round("=_xlfn.NEWFN(1)"), "=_xlfn.NEWFN(1)");
    assert_eq!(round("=myUdf(1)"), "=myUdf(1)");
    assert_eq!(round("=a1(2)"), "=A1(2)");
    assert_eq!(round("=SUM((A1,B1))"), "=SUM((A1,B1))");
    rejects("=SUM (A1)");
    rejects("=R1C1(2)");
    rejects("=SUM(A1");
    rejects("=SUM(A1;B1)");
}

// ECMA-376-1 §18.17.2.2 precedence, kept in the tree shape.
#[test]
fn precedence() {
    assert_eq!(round("=1+2*3^4%&\"x\"=-A1"), "=1+2*3^4%&\"x\"=-A1");
    let tree = |text: &str| parse(text).map(|formula| formula.expr);
    // `-` binds tighter than `^`: `-2^2` is `(-2)^2`.
    assert!(
        matches!(tree("=-2^2"), Ok(Expr::Infix { first, .. }) if matches!(*first, Expr::Prefix { .. }))
    );
    // `%` applies to `-x`.
    assert!(matches!(tree("=-1%"), Ok(Expr::Percent { .. })));
    // Left to right within a level, in one chain.
    assert!(matches!(tree("=1-2-3+4"), Ok(Expr::Infix { rest, .. }) if rest.len() == 3));
    assert_eq!(round("=--1"), "=--1");
    assert_eq!(round("=+A1"), "=+A1");
    assert_eq!(round("=1<>2"), "=1<>2");
    assert_eq!(round("=1<=2>=3"), "=1<=2>=3");
}

// [MS-XLSX] 2.2.2 `ref-infix-operator`: range, union, intersection, between
// references only.
#[test]
fn reference_operators() {
    assert_eq!(round("=A1:B2 B1:C3"), "=A1:B2 B1:C3");
    assert_eq!(round("=A1  B1"), "=A1  B1");
    assert_eq!(round("=(A1,B1)"), "=(A1,B1)");
    assert_eq!(round("=A1,B1"), "=A1,B1");
    assert_eq!(round("=A1 : B2"), "=A1 : B2");
    assert_eq!(round("=A1:INDEX(B:B,2)"), "=A1:INDEX(B:B,2)");
    assert_eq!(round("=Tax:B2"), "=Tax:B2");
    assert_eq!(round("=A1 (B1)"), "=A1 (B1)");
    // Spec §5.2 (#366): the union splits first, around the intersections.
    let union = |text: &str| {
        matches!(
            parse(text).map(|formula| formula.expr),
            Ok(Expr::Infix { rest, .. }) if matches!(rest.as_slice(), [(InfixOp::Union, _)])
        )
    };
    assert!(union("=A1 , B1 C1"));
    assert!(union("=A1 B1,C1"));
    assert!(!union("=(A1,B1) C1"));
    assert_eq!(round("=SUM((A1 , B1  C1))"), "=SUM((A1 , B1  C1))");
    rejects("=1 2");
    rejects("=A1,1 B1");
    rejects("=A1 1");
    rejects("=1:A1");
    rejects("=A1:SUM(B1)");
    rejects("=\"a\",B1");
    rejects("=A1\r\nB1");
}

// [MS-XLSX] 2.2.2 `whitespace`: spaces and CR LF, kept where they are.
#[test]
fn whitespace() {
    assert_eq!(round("= 1 + 2 "), "= 1 + 2 ");
    assert_eq!(round("=SUM( A1 , B1 )"), "=SUM( A1 , B1 )");
    assert_eq!(round("=1\r\n+2"), "=1\r\n+2");
    assert_eq!(round("=- 1 % "), "=- 1 % ");
    assert_eq!(round("=( 1 )"), "=( 1 )");
    rejects("=1\n+2");
    rejects("=1\r+2");
    rejects("=1\t+2");
}

// Spec §5.2: the position is in characters, the `=` being the first.
#[test]
fn error_messages_give_the_position() {
    let message = rejects("=SUM(A1,B1");
    assert!(
        message.contains("formula syntax error at character 11: expected ',' or ')'"),
        "{message}"
    );
    let message = rejects("=\"è\"+)");
    assert!(
        message.contains("at character 6: expected an operand"),
        "{message}"
    );
}

// Spec §5.2 (#575 Q2): `#` after a Cell or a name, `@` before an operand
// or a range, anything else between parentheses: the forms reading gives.
#[test]
fn spill_and_implicit_intersection() {
    for text in [
        "=A1#",
        "=SUM(F2#)",
        "='My Sheet'!$A$1#",
        "=Sheet1!Data#",
        "=data#",
        "=A1#:B2",
        "=@A1:A3",
        "=D2:D4+@F2:F4",
        "=@(A1+1)",
        "=@INDEX(A1:A2,1)",
        "=SEQUENCE(@D2:D4)",
        "=- @ A1 ",
    ] {
        assert_eq!(round(text), text);
    }
    for text in [
        "=A1:B2#",
        "=1#",
        "=SUM(A1)#",
        "=(A1)#",
        "=A1 #",
        "=@-A1",
        "=@1+",
        "=@",
    ] {
        rejects(text);
    }
}

// Prefix operators and `%` in a row are one node each, not one level per
// operator: a long run is not nesting, and it parses, emits and drops on a
// 1 MiB stack (the main thread of Windows) even in a debug build.
#[test]
fn runs_of_unary_operators_stay_shallow() {
    let long = format!("={}1{}", "- +".repeat(20_000), "% ".repeat(20_000));
    let handle = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let formula = parse(&long).map_err(|error| error.to_string())?;
            let text = canonical(&formula);
            let xlsx = super::xlsx_text(&long).map(|_| ()).map_err(|e| e.kind());
            let Ok(()) = super::walk(
                &formula.expr,
                &mut |_| Ok::<_, std::convert::Infallible>(()),
            );
            drop(formula);
            Ok::<_, String>((text == long, xlsx))
        })
        .unwrap();
    assert_eq!(
        handle.join().unwrap(),
        Ok((true, Err(ErrorKind::LimitExceeded)))
    );
    let tree = |text: &str| parse(text).map(|formula| formula.expr);
    assert!(
        matches!(tree("=- +1"), Ok(Expr::Prefix { ops, .. }) if ops.len() == 2),
        "{:?}",
        tree("=- +1")
    );
    assert!(matches!(tree("=1%%"), Ok(Expr::Percent { spaces, .. }) if spaces.len() == 2));
    assert_eq!(round("=- +1 % %"), "=- +1 % %");
}

#[test]
fn nesting_is_bounded() {
    let depth = usize::try_from(MAX_NESTING).unwrap_or(usize::MAX);
    let nested = |n: usize| format!("={}1{}", "(".repeat(n), ")".repeat(n));
    // The deepest accepted nesting, with calls, parses, emits and drops on a
    // 1 MiB stack (the main thread of Windows) even in a debug build.
    let deepest = format!("={}1{}", "SUM(-A1:B2%+".repeat(depth), ")".repeat(depth));
    let handle = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let formula = parse(&deepest).map_err(|error| error.to_string())?;
            let text = canonical(&formula);
            drop(formula);
            Ok::<_, String>(text == deepest)
        })
        .unwrap();
    assert_eq!(handle.join().unwrap(), Ok(true));
    let error = parse(&nested(depth + 1)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    let calls = format!("={}1{}", "ABS(".repeat(depth + 1), ")".repeat(depth + 1));
    assert_eq!(parse(&calls).unwrap_err().kind(), ErrorKind::LimitExceeded);
}

#[test]
fn long_chains_stay_shallow() {
    let text = format!("=1{}", "+1".repeat(4_000));
    assert_eq!(round(&text), text);
}

#[test]
fn reference_areas_are_zero_based() {
    let Ok(Expr::Operand(operand)) = parse("=$B$3").map(|f| f.expr) else {
        panic!("not an operand");
    };
    let OperandKind::Reference(reference) = operand.kind else {
        panic!("not a reference");
    };
    let Area::Cell(cell) = reference.area else {
        panic!("not a cell");
    };
    assert_eq!((cell.column.index, cell.row.index), (1, 2));
    assert!(cell.column.absolute && cell.row.absolute);
}

// ---- properties (spec §12) ----

/// Whitespace for a slot: never ending with CR LF, so that a space before it
/// still reads as an intersection.
fn space() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => Just(String::new()),
        1 => Just(" ".to_owned()),
        1 => Just("\r\n ".to_owned()),
        1 => Just("  ".to_owned()),
    ]
}

fn operand(text: impl Strategy<Value = String>) -> impl Strategy<Value = String> {
    (space(), text, space()).prop_map(|(before, text, after)| format!("{before}{text}{after}"))
}

/// Whether the reference text `text` starts with a Sheet prefix without
/// apostrophes, also after a name and `:` (`nm_a:Sheet1!A1`).
fn unquoted_sheet(text: &str) -> bool {
    let first = text
        .trim_start()
        .split([' ', '(', ','])
        .next()
        .unwrap_or("");
    first.contains('!') && !first.starts_with('\'')
}

/// A reference expression as text.
fn reference_text() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        "\\$?[A-Z]{1,2}\\$?[1-9][0-9]{0,3}",
        "[A-Z]{1,2}[1-9]:\\$?[A-Z]{1,2}[1-9][0-9]{0,2}",
        "\\$?[A-C]:\\$?[D-F]",
        "[1-9]:[1-9][0-9]",
        "nm_[a-z]{1,4}",
        "(Sheet1|'My Sheet'|'It''s'|S1:S3)![A-Z][1-9]",
    ];
    operand(leaf).prop_recursive(2, 6, 2, |inner| {
        prop_oneof![
            // `nm_a nm_a:Sheet1!A1` would read `nm_a nm_a:Sheet1` as a
            // Sheet prefix: an unquoted Sheet after `:` goes between
            // parentheses.
            (inner.clone(), inner.clone()).prop_map(|(a, b)| {
                if unquoted_sheet(&b) {
                    format!("{a}:({b})")
                } else {
                    format!("{a}:{b}")
                }
            }),
            // Spec §5.2: a name then a reference on an unquoted Sheet reads
            // as `My Sheet!A1` and is refused, also when the reference is
            // the end of a range that starts with a name (`nm_a:Sheet1!A1`
            // reads as a Sheet prefix); parentheses keep it an
            // intersection.
            (inner.clone(), inner.clone()).prop_map(|(a, b)| {
                if unquoted_sheet(&b) {
                    format!("{a} ({b})")
                } else {
                    format!("{a} {b}")
                }
            }),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a},{b})")),
            operand(inner.clone().prop_map(|a| format!("({a})"))),
            operand(inner.clone().prop_map(|a| format!("INDEX({a},1)"))),
            operand(inner.prop_map(|a| format!("({a})(1)( )"))),
        ]
    })
}

/// Any expression as text.
fn expression_text() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        reference_text(),
        operand("[0-9]{1,4}(\\.[0-9]{1,3})?(E[+-]?[0-9]{1,2})?".prop_map(String::from)),
        operand("\"([a-z ]|\"\"){0,4}\"".prop_map(String::from)),
        operand(
            prop_oneof![Just("TRUE"), Just("#N/A"), Just("{1,-2;\"a\",TRUE}")]
                .prop_map(String::from)
        ),
    ];
    leaf.prop_recursive(3, 16, 3, |inner| {
        let op = prop_oneof![
            Just("+"),
            Just("-"),
            Just("*"),
            Just("/"),
            Just("^"),
            Just("&"),
            Just("="),
            Just("<>"),
            Just("<="),
            Just(">"),
        ];
        prop_oneof![
            (inner.clone(), op, inner.clone()).prop_map(|(a, op, b)| format!("{a}{op}{b}")),
            (space(), inner.clone()).prop_map(|(s, a)| format!("{s}-{a}")),
            (inner.clone(), space()).prop_map(|(a, s)| format!("{a}%{s}")),
            operand(inner.clone().prop_map(|a| format!("({a})"))),
            operand(
                prop::collection::vec(prop_oneof![inner.clone(), space()], 0..4)
                    .prop_map(|args| format!("SUM({})", args.join(",")))
            ),
            operand(
                prop::collection::vec(inner.clone(), 1..3)
                    .prop_map(|args| format!("my_udf({})(1)", args.join(",")))
            ),
            operand(
                prop::collection::vec(inner.clone(), 1..3)
                    .prop_map(|args| format!("my_udf({})", args.join(",")))
            ),
            operand(
                prop::collection::vec(inner.clone(), 3..4)
                    .prop_map(|args| format!("XLOOKUP({})", args.join(",")))
            ),
            operand(
                (inner.clone(), inner).prop_map(|(body, argument)| format!(
                    "LAMBDA(nm_x, [nm_y],{body})({argument})"
                ))
            ),
        ]
    })
}

proptest! {
    // No input makes the parser panic.
    #[test]
    fn never_panics(text in "\\PC{0,60}") {
        let _ = parse(&text);
        let _ = parse(&format!("={text}"));
    }

    // No OpenFormula makes the translation panic.
    #[test]
    fn from_ods_never_panics(text in "=[A-Za-z0-9 ;:~!|()+\\-*/^&%$\"'.#{}<>=_\\[\\]\n€]{0,40}") {
        let _ = super::from_ods(&text);
    }

    // Formula-like noise: whatever parses emits text that parses to the same
    // tree.
    #[test]
    fn whatever_parses_round_trips(text in "=[A-Z0-9 ,:()+\\-*/^&%$!\"'.#{};<>=_\\[\\]]{0,40}") {
        if let Ok(formula) = parse(&text) {
            let emitted = canonical(&formula);
            prop_assert_eq!(parse(&emitted).ok(), Some(formula), "{:?} -> {:?}", text, emitted);
        }
    }

    // Generated formulas parse; `parse(emit(ast)) == ast` and the text is
    // stable.
    #[test]
    fn generated_formulas_round_trip(body in expression_text()) {
        let text = format!("={body}");
        let formula = parse(&text).map_err(|error| TestCaseError::fail(format!("{text:?}: {error}")))?;
        let emitted = canonical(&formula);
        let again = parse(&emitted).map_err(|error| TestCaseError::fail(format!("{emitted:?}: {error}")))?;
        prop_assert_eq!(&again, &formula);
        prop_assert_eq!(&canonical(&again), &emitted);
        // The xlsx text reads back as the same Formula, without the prefixes
        // the emitter adds.
        prop_assert_eq!(from_xlsx(&super::emit::xlsx(&formula)), Some(emitted));
    }
}

// ---- the xlsx text (spec §9.1) ----

// Spec §5.2 (#113): xlsx refuses exactly the numbers of arguments with which
// Excel does not open the File (`make-fixtures.ps1 -Only argument-counts`).
#[test]
fn xlsx_refuses_the_argument_counts_excel_does_not_open() {
    let verdicts = include_str!("../../tests/files/excel/argument-counts.txt");
    // Among them 109 names that Excel does not let type, refused with any
    // number (spec §5.2, user decision #827 11.11 R37).
    assert_argument_counts(verdicts, super::xlsx_text, 2440, 0);
}

// Spec §5.2 (#113): ods refuses the numbers of arguments with which Excel
// drops the Formula (`make-fixtures.ps1 -Only argument-counts-ods`).
#[test]
fn ods_refuses_the_argument_counts_excel_drops() {
    let verdicts = include_str!("../../tests/files/excel/argument-counts-ods.txt");
    // The 327 lines of the 109 names that Excel does not let type: it drops
    // those Formulas, and they pass all the same (#827 11.11 R37).
    assert_argument_counts(verdicts, super::ods_text, 2450, 327);
}

fn assert_argument_counts(
    verdicts: &str,
    translate: fn(&str) -> crate::Result<super::WrittenFormula>,
    lines: usize,
    refused_by_excel_alone: usize,
) {
    let mut wrong = Vec::new();
    let mut checked = 0;
    let mut alone = 0;
    for line in verdicts.lines() {
        let [name, _, count, verdict] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{line:?}");
        };
        let args = vec!["D1"; count.parse().unwrap()].join(",");
        let kind = translate(&format!("={name}({args})"))
            .err()
            .map(|error| error.kind());
        let expected = match verdict {
            "yes" => None,
            // A number these take, and ods does not hold (spec §5.2).
            "no" if count == "255"
                && ["MODE", "STDEV", "STDEVP", "VAR", "VARP"].contains(&name) =>
            {
                Some(ErrorKind::LimitExceeded)
            }
            "no" if refused_by_excel_alone > 0
                && super::functions::ARGUMENTS
                    .iter()
                    .all(|(known, ..)| *known != name) =>
            {
                alone += 1;
                None
            }
            "no" => Some(ErrorKind::InvalidValue),
            _ => panic!("{line:?}"),
        };
        if kind != expected {
            wrong.push(format!("{line} -> {kind:?}"));
        }
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
    assert_eq!((checked, alone), (lines, refused_by_excel_alone));
}

// Spec §5.2 (#113): an unknown function passes, and so does one that Excel
// does not let type in a Cell but takes in a File.
#[test]
fn xlsx_takes_any_number_of_arguments_of_functions_not_in_the_table() {
    for text in ["=PIPPO(1,2)", "=GET.FIELD(1,2,3)", "=_xlfn.NEWFN()"] {
        assert!(super::xlsx_text(text).is_ok(), "{text}");
    }
}

// Spec §5.2 (#827 11.11 R37): a macro function that Excel does not take in
// an xlsx, in any case, and inside another call.
#[test]
fn xlsx_refuses_the_functions_excel_does_not_open() {
    for text in ["=EVALUATE(1,2,3)", "=sum(1,call(A1))"] {
        let Err(error) = super::xlsx_text(text) else {
            panic!("{text} passes");
        };
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text}");
        assert_eq!(
            error.formula().map(crate::FormulaError::reason),
            Some(FormulaErrorReason::UnavailableFunction),
            "{text}"
        );
    }
}

fn xlsx(text: &str) -> String {
    match parse(text) {
        Ok(formula) => super::emit::xlsx(&formula),
        Err(error) => panic!("{text:?} should parse: {error}"),
    }
}

// [MS-XLSX] 2.2.3: the prefix comes from the future function table, also for
// functions the `function-list` names (CONCAT, IFS, ...).
#[test]
fn xlsx_adds_the_prefixes_of_the_table() {
    assert_eq!(xlsx("=SUM(A1:B2)"), "SUM(A1:B2)");
    assert_eq!(xlsx("=xlookup(1,A:A,B:B)"), "_xlfn.XLOOKUP(1,A:A,B:B)");
    assert_eq!(
        xlsx("=_xlfn.XLOOKUP(1,A:A,B:B)"),
        "_xlfn.XLOOKUP(1,A:A,B:B)"
    );
    assert_eq!(xlsx("=concat(\"a\",\"b\")"), "_xlfn.CONCAT(\"a\",\"b\")");
    assert_eq!(xlsx("=FILTER(A:A,B:B)"), "_xlfn._xlws.FILTER(A:A,B:B)");
    assert_eq!(
        xlsx("=FORECAST.ETS(1,A:A,B:B)"),
        "_xlfn.FORECAST.ETS(1,A:A,B:B)"
    );
    assert_eq!(xlsx("=ECMA.CEILING(1,2)"), "ECMA.CEILING(1,2)");
    assert_eq!(xlsx("=_xlfn.NEWFN(1)"), "_xlfn.NEWFN(1)");
    assert_eq!(xlsx("=myUdf(1)"), "myUdf(1)");
    assert_eq!(
        xlsx("=SUM(XLOOKUP(1,A:A,B:B))"),
        "SUM(_xlfn.XLOOKUP(1,A:A,B:B))"
    );
}

// [MS-XLSX] 2.2.3: the table names functions with `_`, such as PYTHON_STR.
#[test]
fn future_functions_with_underscores_take_the_prefix() {
    assert_eq!(xlsx("=python_str(A1)"), "_xlfn.PYTHON_STR(A1)");
    assert_eq!(
        from_xlsx("_xlfn.PYTHON_STR(A1)").as_deref(),
        Some("=PYTHON_STR(A1)")
    );
}

// Spec §5.2 (#523 8.17 R21, user decision): a user's `_xlfn.`, `_xlws.` or
// `_xlfn._xlws.` before a future function comes off, and the emitter puts
// back the prefix of the table; off the table, or in another order, it stays.
#[test]
fn any_prefix_on_a_future_function_gives_the_prefix_of_the_table() {
    for text in ["=_xlws.PYTHON_STR(A1)", "=_xlfn._xlws.python_str(A1)"] {
        assert_eq!(xlsx(text), "_xlfn.PYTHON_STR(A1)", "{text}");
    }
    for text in ["=_xlfn.FILTER(A:A,B:B)", "=_xlws.filter(A:A,B:B)"] {
        assert_eq!(xlsx(text), "_xlfn._xlws.FILTER(A:A,B:B)", "{text}");
    }
    assert_eq!(
        from_xlsx("_xlws.FILTER(A:A,B:B)").as_deref(),
        Some("=FILTER(A:A,B:B)")
    );
    assert_eq!(xlsx("=_xlws.NEWFN(1)"), "_xlws.NEWFN(1)");
    assert_eq!(xlsx("=_xlws._xlfn.FILTER(1)"), "_xlws._xlfn.FILTER(1)");
}

// The xlsx text keeps the whitespace and has no `=`.
#[test]
fn xlsx_keeps_whitespace() {
    assert_eq!(xlsx("= SUM( A1 ,\r\n B1 ) "), " SUM( A1 ,\r\n B1 ) ");
    assert_eq!(xlsx("='It''s'!A1 B1:C2"), "'It''s'!A1 B1:C2");
}

// Spec §9.1: the parameters of LET and LAMBDA take `_xlpm.` where they are
// in scope, and nowhere else, as Excel writes them (#790).
#[test]
fn xlsx_prefixes_let_and_lambda_parameters() {
    assert_eq!(xlsx("=LET(x,1,x+1)"), "_xlfn.LET(_xlpm.x,1,_xlpm.x+1)");
    // Spec §5.2: names ignore case beyond ASCII too, as Sheet names do.
    assert_eq!(xlsx("=LET(è,1,È+1)"), "_xlfn.LET(_xlpm.è,1,_xlpm.È+1)");
    assert_eq!(
        xlsx("=LET( x , 1 , X*2 )"),
        "_xlfn.LET( _xlpm.x , 1 , _xlpm.X*2 )"
    );
    // A value sees only the parameters before it.
    assert_eq!(xlsx("=LET(x,x,x)"), "_xlfn.LET(_xlpm.x,x,_xlpm.x)");
    assert_eq!(
        xlsx("=LET(x,1,y,x+1,y*x)"),
        "_xlfn.LET(_xlpm.x,1,_xlpm.y,_xlpm.x+1,_xlpm.y*_xlpm.x)"
    );
    // The scope ends with the call.
    assert_eq!(xlsx("=LET(x,1,x)+x"), "_xlfn.LET(_xlpm.x,1,_xlpm.x)+x");
    assert_eq!(
        xlsx("=LAMBDA(a,b,a+b+c)"),
        "_xlfn.LAMBDA(_xlpm.a,_xlpm.b,_xlpm.a+_xlpm.b+c)"
    );
    assert_eq!(
        xlsx("=LET(f,LAMBDA(k,k*2),SUM(k))"),
        "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.k,_xlpm.k*2),SUM(k))"
    );
    // A Sheet-scoped name is never a parameter.
    assert_eq!(xlsx("=LET(x,1,Sheet1!x)"), "_xlfn.LET(_xlpm.x,1,Sheet1!x)");
    // The scope takes the name of a call, but a known function stays the
    // function (#523 8.4b, #529).
    assert_eq!(
        xlsx("=LET(area,LAMBDA(x,y,x*y),AREA(D1,E1))"),
        "_xlfn.LET(_xlpm.area,_xlfn.LAMBDA(_xlpm.x,_xlpm.y,_xlpm.x*_xlpm.y),_xlpm.AREA(D1,E1))"
    );
    assert_eq!(xlsx("=LAMBDA(f,f(1))"), "_xlfn.LAMBDA(_xlpm.f,_xlpm.f(1))");
    assert_eq!(
        xlsx("=LET(f,1,f)+f(1)"),
        "_xlfn.LET(_xlpm.f,1,_xlpm.f)+f(1)"
    );
    assert_eq!(
        xlsx("=LET(sum,1,concat,2,SUM(A1)&CONCAT(sum))"),
        "_xlfn.LET(_xlpm.sum,1,_xlpm.concat,2,SUM(A1)&_xlfn.CONCAT(_xlpm.sum))"
    );
    // The canonical text has no prefix.
    assert_eq!(round("=LET(x,1,x+1)"), "=LET(x,1,x+1)");
}

// [MS-XLSX] 2.2.2 `let-params` and `lambda-params`.
#[test]
fn let_and_lambda_need_names() {
    rejects("=LET(x,1)");
    rejects("=LET(A1,1,2)");
    rejects("=LET(,1,2)");
    rejects("=LET(Sheet1!x,1,2)");
    rejects("=LET()");
    rejects("=LAMBDA()");
    rejects("=LAMBDA(1,2)");
    assert_eq!(round("=LAMBDA(1)"), "=LAMBDA(1)");
    assert_eq!(round("=LET(x,,x)"), "=LET(x,,x)");
}

// Spec §5.2 (#575 X2, X3): a parameter cannot start with `xlpm.` or
// `_xlpm.`, in any case, as Excel refuses it; nor can a name or a call in
// the scope of P be `xlpm.P`, which would read back as P. Anywhere else the
// prefix is part of the name.
#[test]
fn parameter_prefixes_are_refused_where_they_would_not_read_back() {
    let refuses = |text: &str| match super::parse(text) {
        Ok(formula) => panic!("{text:?} should not parse, got {formula:?}"),
        Err(error) => assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text:?}: {error}"),
    };
    refuses("=LAMBDA(xlpm.x,1)");
    refuses("=LET(_XLPM.x,1,2)");
    refuses("=LET(x,1,xlpm.x)");
    refuses("=LET(x,1,_xlpm.X+1)");
    refuses("=LAMBDA(f,xlpm.f(1))");
    refuses("=LET(x,1,y,2,LAMBDA(z,_xlpm.y))");
    for text in [
        "=xlpm.x",
        "=_xlpm.x",
        "=_xlpm.",
        "=xlpm.f(1)",
        // Out of scope: before its value, after the call, Sheet-scoped.
        "=LET(x,xlpm.x,x)",
        "=LET(x,1,x)+xlpm.x",
        "=LET(x,1,Sheet1!xlpm.x)",
        // A known function stays the function (#529).
        "=LET(sum,1,xlpm.sum(1))",
    ] {
        let formula = super::parse(text).unwrap_or_else(|error| panic!("{text:?}: {error}"));
        assert_eq!(canonical(&formula), text);
    }
}

// Spec §5.2, §9.1 (#575 Q2): `#` and `@` are `_xlfn.ANCHORARRAY` and
// `_xlfn.SINGLE` in xlsx, as Excel writes them (`rich-errors.xlsx`), and
// read back as written. A `_xlfn.ANCHORARRAY` or `_xlfn.SINGLE` the user
// writes becomes `#` or `@` where reading would make it one (user decision,
// fuzz/regressions/formula/r6-single).
#[test]
fn xlsx_spill_and_implicit_intersection() {
    for (text, xlsx, read) in [
        ("=SUM(F2#)", "SUM(_xlfn.ANCHORARRAY(F2))", "=SUM(F2#)"),
        (
            "='My Sheet'!$A$1#",
            "_xlfn.ANCHORARRAY('My Sheet'!$A$1)",
            "='My Sheet'!$A$1#",
        ),
        (
            "=D2:D4+@F2:F4",
            "D2:D4+_xlfn.SINGLE(F2:F4)",
            "=D2:D4+@F2:F4",
        ),
        ("=@(A1+1)", "_xlfn.SINGLE((A1+1))", "=@(A1+1)"),
        ("= @ A1 ", " _xlfn.SINGLE( A1 )", "= @ A1 "),
        (
            "=LET(x,A1,x#)",
            "_xlfn.LET(_xlpm.x,A1,_xlfn.ANCHORARRAY(_xlpm.x))",
            "=LET(x,A1,x#)",
        ),
        ("=_xlfn.SINGLE(H)", "_xlfn.SINGLE(H)", "=@H"),
        ("=_xlfn.single(A1+1) ", "_xlfn.SINGLE((A1+1) )", "=@(A1+1) "),
        ("=_xlfn.ANCHORARRAY(A1)", "_xlfn.ANCHORARRAY(A1)", "=A1#"),
        (
            "=_xlfn.SINGLE(1,2)",
            "_xlfn.SINGLE(1,2)",
            "=_xlfn.SINGLE(1,2)",
        ),
        (
            "=_xlfn.ANCHORARRAY(A1:B2)",
            "_xlfn.ANCHORARRAY(A1:B2)",
            "=_xlfn.ANCHORARRAY(A1:B2)",
        ),
        // User decision (#523 8.17 R22): not after a 3D reference, so the
        // call stays.
        (
            "=_xlfn.ANCHORARRAY(Sheet1:Sheet2!A1)",
            "_xlfn.ANCHORARRAY(Sheet1:Sheet2!A1)",
            "=_xlfn.ANCHORARRAY(Sheet1:Sheet2!A1)",
        ),
    ] {
        assert_xlsx_round_trip(text, xlsx, read);
    }
    assert_eq!(
        super::xlsx_text("=Sheet1:Sheet2!A1#")
            .map(|_| ())
            .map_err(|e| e.kind()),
        Err(ErrorKind::InvalidValue)
    );
    // `#` and `@` are calls in the file, so a level of nesting each.
    let nested = |depth: u32, inner: &str| {
        let depth = depth as usize;
        format!("={}{inner}{}", "(".repeat(depth), ")".repeat(depth))
    };
    for inner in ["A1#", "@A1"] {
        assert!(super::xlsx_text(&nested(MAX_NESTING - 1, inner)).is_ok());
        assert_eq!(
            super::xlsx_text(&nested(MAX_NESTING, inner))
                .map(|_| ())
                .map_err(|e| e.kind()),
            Err(ErrorKind::LimitExceeded)
        );
    }
}

// Spec §9.1 (#575 Q3): a text constant beyond 255 UTF-16 units is
// `_xlfn._LONGTEXT` of chunks of 255, as Excel opens it (`xlpm-probes`),
// and reads back as the constant.
#[test]
fn xlsx_long_text_constants() {
    let a = "a".repeat(255);
    let quotes = "\"\"".repeat(255);
    let a254 = "a".repeat(254);
    for (text, xlsx) in [
        (format!("=\"{a}\""), format!("\"{a}\"")),
        (
            format!("=\"{a}b\""),
            format!("_xlfn._LONGTEXT(\"{a}\",\"b\")"),
        ),
        (
            format!("=LEN( \"{a}{a}c\" )"),
            format!("LEN( _xlfn._LONGTEXT(\"{a}\",\"{a}\",\"c\") )"),
        ),
        // A `"` is one unit, written twice.
        (
            format!("=\"{quotes}b\""),
            format!("_xlfn._LONGTEXT(\"{quotes}\",\"b\")"),
        ),
        // User decision (575.5): a surrogate pair on the boundary opens the
        // next chunk, which keeps whole characters.
        (
            format!("=\"{a254}😀b\""),
            format!("_xlfn._LONGTEXT(\"{a254}\",\"😀b\")"),
        ),
    ] {
        let written = super::xlsx_text(&text).unwrap_or_else(|error| panic!("{text:?}: {error}"));
        assert_eq!(written.text, xlsx, "{text:?}");
        assert_eq!(from_xlsx(&written.text).as_deref(), Some(text.as_str()));
    }
    // A call in the file, so a level of nesting, as `#` and `@`.
    let nested = |depth: u32, inner: &str| {
        let depth = depth as usize;
        format!("={}{inner}{}", "(".repeat(depth), ")".repeat(depth))
    };
    let long = format!("\"{a}b\"");
    let written = super::xlsx_text(&nested(MAX_NESTING - 1, &long)).map(|written| written.text);
    assert!(from_xlsx(&written.unwrap()).is_some());
    assert_eq!(
        super::xlsx_text(&nested(MAX_NESTING, &long))
            .map(|_| ())
            .map_err(|e| e.kind()),
        Err(ErrorKind::LimitExceeded)
    );
    assert!(super::xlsx_text(&nested(MAX_NESTING, &format!("\"{a}\""))).is_ok());
    // User decision (#523 8.17 R22): a `_xlfn._LONGTEXT` the user writes is
    // its joined constant, as it reads back; with another argument it stays.
    for (text, xlsx, read) in [
        ("=_xlfn._LONGTEXT(\"a\",\"b\")", "\"ab\"", "=\"ab\""),
        (
            "=LEN(_xlfn._longtext( \"a\" ))",
            "LEN( \"a\" )",
            "=LEN( \"a\" )",
        ),
        (
            "=_xlfn._LONGTEXT(\"a\",A1)",
            "_xlfn._LONGTEXT(\"a\",A1)",
            "=_xlfn._LONGTEXT(\"a\",A1)",
        ),
    ] {
        assert_xlsx_round_trip(text, xlsx, read);
    }
    assert_eq!(
        super::xlsx_text(&format!("=_xlfn._LONGTEXT(\"{a254}\",\"bc\")"))
            .unwrap()
            .text,
        format!("_xlfn._LONGTEXT(\"{a254}b\",\"c\")")
    );
    // User decision (575.5): an array constant cannot hold a call.
    assert_eq!(
        super::xlsx_text(&format!("={{\"{a}b\"}}"))
            .map(|_| ())
            .map_err(|e| e.kind()),
        Err(ErrorKind::LimitExceeded)
    );
}

// Spec §5.2 (#807): the 8,192 characters also hold for what is written,
// which is longer than the text received: the `<f>` of xlsx, with its
// prefixes, and the canonical text for ods, with its numbers in full.
#[test]
fn written_formulas_fit_in_8192_characters() {
    let kind =
        |written: crate::Result<super::WrittenFormula>| written.map(|_| ()).map_err(|e| e.kind());
    // `4E17` is written `400000000000000000`: 8,188 characters and the tail.
    let grown = |tail: &str| format!("=4E17{}+{tail}", "+4E17".repeat(430));
    assert_eq!(kind(super::xlsx_text(&grown("111"))), Ok(()));
    // In ods Excel keeps one character less: 8,191.
    assert_eq!(kind(super::ods_text(&grown("11"))), Ok(()));
    assert_eq!(
        kind(super::ods_text(&grown("111"))),
        Err(ErrorKind::LimitExceeded)
    );
    let too_long = Err(ErrorKind::LimitExceeded);
    assert_eq!(kind(super::xlsx_text(&grown("1111"))), too_long);
    assert_eq!(kind(super::ods_text(&grown("1111"))), too_long);
    // `_xlfn.XOR` in `<f>`: 8,189 characters and the tail, in ods 4,409.
    let prefixed = |tail: &str| format!("=XOR(1){}+{tail}", "+XOR(1)".repeat(629));
    assert_eq!(kind(super::xlsx_text(&prefixed("11"))), Ok(()));
    assert_eq!(kind(super::xlsx_text(&prefixed("111"))), too_long);
    assert_eq!(kind(super::ods_text(&prefixed("111"))), Ok(()));
}

// ---- the ods text (spec §9.3) ----

// Spec §5.2 (#523 8.17 R23): the 255 arguments of Excel in every File
// Format, not only in xlsx.
#[test]
fn ods_refuses_more_than_255_arguments() {
    let call = |n: usize| format!("=SUM({})", vec!["1"; n].join(","));
    assert!(super::ods_text(&call(255)).is_ok());
    assert_eq!(
        super::ods_text(&call(256))
            .map(|_| ())
            .map_err(|e| e.kind()),
        Err(ErrorKind::LimitExceeded)
    );
}

fn ods(text: &str) -> String {
    match super::ods_text(text) {
        Ok(formula) => formula.text,
        Err(error) => panic!("{text:?} should translate: {error}"),
    }
}

// Spec §5.2 (#575 Q3): ods has no `_xlfn._LONGTEXT`.
#[test]
fn ods_refuses_long_text_constants() {
    let a = "a".repeat(255);
    assert_eq!(ods(&format!("=\"{a}\"")), format!("of:=\"{a}\""));
    // #523 8.17 R22: a `_xlfn._LONGTEXT` the user writes is its constant.
    assert_eq!(ods("=_xlfn._LONGTEXT(\"a\",\"b\")"), "of:=\"ab\"");
    for text in [
        format!("=\"{a}b\""),
        format!("={{\"{a}b\"}}"),
        format!("=_xlfn._LONGTEXT(\"{a}\",\"b\")"),
    ] {
        assert_eq!(
            super::ods_text(&text).map(|_| ()).map_err(|e| e.kind()),
            Err(ErrorKind::LimitExceeded)
        );
    }
}

// Spec §9.3: `of:=`, references between brackets, `;` between arguments.
#[test]
fn ods_references_on_the_same_sheet() {
    assert_eq!(ods("=SUM(A1:A5,$B$2)"), "of:=SUM([.A1:.A5];[.$B$2])");
    assert_eq!(ods("=A:B"), "of:=[.A:.B]");
    assert_eq!(ods("=$1:3"), "of:=[.$1:.3]");
}

// Spec §9.3: `[$Sheet2.A1]`, apostrophes when the name needs them (ODF 1.4
// Part 4 §5.8 `SheetName`; here, unless it is letters, digits and `_` not
// starting with a digit), 3D as two Sheet locators.
#[test]
fn ods_references_to_other_sheets() {
    assert_eq!(ods("=Sheet2!A1"), "of:=[$Sheet2.A1]");
    assert_eq!(ods("='Foglio_è'!A1"), "of:=[$Foglio_è.A1]");
    assert_eq!(ods("='My Sheet'!A1:B2"), "of:=[$'My Sheet'.A1:.B2]");
    assert_eq!(ods("='It''s'!A1"), "of:=[$'It''s'.A1]");
    assert_eq!(ods("='2024'!A1"), "of:=[$'2024'.A1]");
    assert_eq!(ods("='a.b'!A1"), "of:=[$'a.b'.A1]");
    assert_eq!(ods("='a-b'!A1"), "of:=[$'a-b'.A1]");
    assert_eq!(ods("=Sheet2!A:B"), "of:=[$Sheet2.A:.B]");
    assert_eq!(ods("=S1:S3!A1:B2"), "of:=[$S1.A1:$S3.B2]");
    assert_eq!(ods("=S1:S3!A1"), "of:=[$S1.A1:$S3.A1]");
    assert_eq!(ods("='S 1:S3'!1:2"), "of:=[$'S 1'.1:$S3.2]");
    // Part 4 §5.8 `ReferenceError` has no Sheet.
    assert_eq!(ods("=Sheet2!#REF!+1"), "of:=[#REF!]+1");
}

// Spec §9.3: union `~`, intersection `!`, arrays `{1;2|3;4}`, CR LF → LF
// (Part 4 §5.14); Bool as `TRUE()` and `FALSE()`, since OpenFormula has no
// logical constant (Part 4 §5.6, user decision 6.5), but `TRUE` and `FALSE`
// in an array.
#[test]
fn ods_operators_and_constants() {
    assert_eq!(ods("=SUM((A1,B1:B2))"), "of:=SUM(([.A1]~[.B1:.B2]))");
    assert_eq!(ods("=SUM(A1:B2 B1:C3)"), "of:=SUM([.A1:.B2]![.B1:.C3])");
    assert_eq!(ods("=A1:INDEX(B:B,2)"), "of:=[.A1]:INDEX([.B:.B];2)");
    assert_eq!(ods("={1,2;3,4}"), "of:={1;2|3;4}");
    assert_eq!(
        ods("={-1.5,\"a\"\"b\";TRUE,#N/A}"),
        "of:={-1.5;\"a\"\"b\"|TRUE;#N/A}"
    );
    // #615: an array holds only constants (Part 4 §5.13), and Excel drops a
    // Formula with `{TRUE();1}`.
    assert_eq!(ods("={TRUE,0;FALSE,1}"), "of:={TRUE;0|FALSE;1}");
    assert_eq!(from_ods("={TRUE;0|FALSE;1}"), "={TRUE,0;FALSE,1}");
    assert_eq!(ods("=IF(FALSE,TRUE)"), "of:=IF(FALSE();TRUE())");
    assert_eq!(
        ods("=-(1+2)%^2&\"x\"<>#DIV/0!"),
        "of:=-(1+2)%^2&\"x\"<>#DIV/0!"
    );
    assert_eq!(ods("= SUM( A1 ,\r\n B1 ) "), "of:= SUM( [.A1] ;\n [.B1] ) ");
    assert_eq!(ods("=IF(A1,,B1)"), "of:=IF([.A1];;[.B1])");
}

// Spec §9.3: the names of the table generated from the fixture
// `function-names`; a function outside it keeps its name. The parameters of
// LET and LAMBDA take `_xlpm.`, as Excel and LibreOffice write them (user
// decision 6.5).
#[test]
fn ods_function_names() {
    assert_eq!(
        ods("=xlookup(1,A:A,B:B)"),
        "of:=COM.MICROSOFT.XLOOKUP(1;[.A:.A];[.B:.B])"
    );
    assert_eq!(ods("=CEILING.MATH(1)"), "of:=CEILING(1)");
    assert_eq!(ods("=CEILING(1,2)"), "of:=COM.MICROSOFT.CEILING(1;2)");
    assert_eq!(ods("=CHISQ.DIST.RT(1,2)"), "of:=LEGACY.CHIDIST(1;2)");
    assert_eq!(
        ods("=BETA.DIST(1,1,1,TRUE)"),
        "of:=COM.MICROSOFT.BETA.DIST(1;1;1;TRUE())"
    );
    assert_eq!(ods("=SUM(ABS(-1))"), "of:=SUM(ABS(-1))");
    assert_eq!(ods("=myUdf(1)"), "of:=myUdf(1)");
    assert_eq!(
        ods("=LET(x,1,x+1)"),
        "of:=COM.MICROSOFT.LET(_xlpm.x;1;_xlpm.x+1)"
    );
    assert_eq!(
        ods("=LAMBDA(a,a+b)"),
        "of:=COM.MICROSOFT.LAMBDA(_xlpm.a;_xlpm.a+b)"
    );
    assert_eq!(
        ods("=LAMBDA(f,f(1))"),
        "of:=COM.MICROSOFT.LAMBDA(_xlpm.f;_xlpm.f(1))"
    );
}

// ODF 1.4 Part 4 §5.11 (user decision 6.5): an `Identifier` as it is,
// anything else as `$$'…'`; a Sheet-scoped name after `'Sheet'.`, always
// quoted.
#[test]
fn ods_names() {
    assert_eq!(ods("=Tax*2"), "of:=Tax*2");
    assert_eq!(ods("=città_2"), "of:=città_2");
    assert_eq!(ods("=_x.y?"), "of:=$$'_x.y?'");
    assert_eq!(ods("=\\back"), "of:=$$'\\back'");
    assert_eq!(ods("=Rate.2"), "of:=$$'Rate.2'");
    // Part 4 excludes what looks like a cell, also beyond the grid of Excel.
    assert_eq!(ods("=ABCD1"), "of:=$$'ABCD1'");
    assert_eq!(ods("=SUM(Sheet1!rate)"), "of:=SUM('Sheet1'.rate)");
    assert_eq!(ods("='It''s'!a.b"), "of:='It''s'.$$'a.b'");
}

// Spec §9.3 (user decision 8.18 R17): LibreOffice reads `TRUE` and `FALSE`
// in any case as Bools, even with a name `true`. The parser never gives such
// a name, so the tree is built by hand.
#[test]
fn ods_names_that_read_as_bools_are_quoted() {
    for text in ["true", "True", "false"] {
        let mut formula = parse("=Tax").unwrap();
        let Expr::Operand(operand) = &mut formula.expr else {
            panic!("a name is an operand");
        };
        let OperandKind::Name(name) = &mut operand.kind else {
            panic!("Tax is a name");
        };
        name.text = text.to_owned();
        assert_eq!(super::emit::ods(&formula), format!("of:=$$'{text}'"));
    }
}

// The oracle of Excel: every Formula of the fixtures `function-names` and
// `formulas`, read from the xlsx, gives the `table:formula` Excel wrote in
// the ods, but for the choices of spec §9.3 listed here.
#[test]
fn ods_text_matches_excel() {
    let dump = include_str!("../../tests/files/excel/ods-formulas-dump.txt");
    let mut checked = 0;
    for line in dump.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<&str> = line.split('\t').collect();
        let [_, _, _, _, xlsx, excel] = fields.as_slice() else {
            panic!("malformed line {line:?}");
        };
        let expected = match *xlsx {
            // User decision 6.5: only the name changes.
            "_xlfn.BETA.DIST(1,1,1,1)" => "of:=COM.MICROSOFT.BETA.DIST(1;1;1;1)".to_owned(),
            // Excel renames the Sheet `Altro_foglio` and omits the `$`.
            "'Altro foglio'!A1+1" => "of:=[$'Altro foglio'.A1]+1".to_owned(),
            // User decision 6.5: `FALSE()`, where Excel writes `FALSE`.
            _ => excel.replace("IF(FALSE;", "IF(FALSE();"),
        };
        let Some(canonical) = super::from_xlsx(xlsx, crate::row::Shift::default()) else {
            panic!("{xlsx:?} should read");
        };
        assert_eq!(ods(&canonical), expected, "from {xlsx:?}");
        checked += 1;
    }
    assert_eq!(checked, 537);
}

/// The functions `text` calls, in order, in capitals and without the
/// prefixes of xlsx: each name before `(` outside a text constant.
fn called_functions(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut name = String::new();
    let mut in_text = false;
    for c in text.chars() {
        match c {
            '"' => in_text = !in_text,
            _ if in_text => {}
            '(' if !name.is_empty() => {
                let bare = name
                    .trim_start_matches("_xlfn.")
                    .trim_start_matches("_xlws.");
                names.push(bare.to_uppercase());
            }
            c if c.is_alphanumeric() || c == '.' || c == '_' => {
                name.push(c);
                continue;
            }
            _ => {}
        }
        name.clear();
    }
    names
}

/// The functions of Excel that `LibreOffice` reads under another name in
/// the ods cellstream writes: OpenFormula has one name for the old function
/// and the new one (spec §9.3, Excel's table), and `LibreOffice` gives the
/// old one back. `JIS` is `DBCS` (ODF 1.4 Part 4 §6.20.11); `B` is the name
/// `LibreOffice` gives in xlsx to `BINOM.DIST.RANGE` (Part 4 §6.18.9), which
/// it reads.
const OLD_NAMES_IN_LIBREOFFICE: &[(&str, &str)] = &[
    ("BETA.INV", "BETAINV"),
    ("BINOM.DIST", "BINOMDIST"),
    ("BINOM.DIST.RANGE", "B"),
    ("BINOM.INV", "CRITBINOM"),
    ("CHISQ.DIST", "CHISQDIST"),
    ("CHISQ.DIST.RT", "CHIDIST"),
    ("CHISQ.INV", "CHISQINV"),
    ("CHISQ.INV.RT", "CHIINV"),
    ("CHISQ.TEST", "CHITEST"),
    ("CONFIDENCE.NORM", "CONFIDENCE"),
    ("COVARIANCE.P", "COVAR"),
    ("DBCS", "JIS"),
    ("ERFC.PRECISE", "ERFC"),
    ("EXPON.DIST", "EXPONDIST"),
    ("F.DIST.RT", "FDIST"),
    ("F.INV.RT", "FINV"),
    ("GAMMA.DIST", "GAMMADIST"),
    ("GAMMA.INV", "GAMMAINV"),
    ("GAMMALN.PRECISE", "GAMMALN"),
    ("LOGNORM.INV", "LOGINV"),
    ("MODE.SNGL", "MODE"),
    ("NORM.DIST", "NORMDIST"),
    ("NORM.INV", "NORMINV"),
    ("NORM.S.INV", "NORMSINV"),
    ("PERCENTILE.INC", "PERCENTILE"),
    ("PERCENTRANK.INC", "PERCENTRANK"),
    ("POISSON.DIST", "POISSON"),
    ("QUARTILE.INC", "QUARTILE"),
    ("RANK.EQ", "RANK"),
    ("STDEV.P", "STDEVP"),
    ("STDEV.S", "STDEV"),
    ("T.INV.2T", "TINV"),
    ("VAR.P", "VARP"),
    ("VAR.S", "VAR"),
    ("WEIBULL.DIST", "WEIBULL"),
    ("Z.TEST", "ZTEST"),
];

/// The functions of Excel that `LibreOffice` 26.8.3.1 does not have: it
/// keeps the name cellstream writes, `COM.MICROSOFT.X`, as an unknown name,
/// as it does with the xlsx of Excel.
const UNKNOWN_TO_LIBREOFFICE: &[&str] = &[
    "BYCOL",
    "BYROW",
    "CUBEKPIMEMBER",
    "CUBEMEMBER",
    "CUBEMEMBERPROPERTY",
    "CUBERANKEDMEMBER",
    "CUBESET",
    "CUBESETCOUNT",
    "CUBEVALUE",
    "DATESTRING",
    "ECMA.CEILING",
    "FIELDVALUE",
    "ISOMITTED",
    "ISTHAIDIGIT",
    "LAMBDA",
    "MAKEARRAY",
    "MAP",
    "NUMBERSTRING",
    "PHONETIC",
    "REDUCE",
    "ROUNDBAHTDOWN",
    "ROUNDBAHTUP",
    "RTD",
    "SCAN",
    "THAIDAYOFWEEK",
    "THAIDIGIT",
    "THAIMONTHOFYEAR",
    "THAINUMSOUND",
    "THAINUMSTRING",
    "THAISTRINGLENGTH",
    "THAIYEAR",
    "USDOLLAR",
];

/// Old functions that `LibreOffice` has under the bare name, which
/// OpenFormula gives to the new function (`HYPGEOM.DIST` is `HYPGEOMDIST`):
/// cellstream writes `COM.MICROSOFT.X`, as Excel, and `LibreOffice` does not
/// know it (spec §9.3, user decision 6.18).
const EXCEL_NAMES_UNKNOWN_TO_LIBREOFFICE: &[&str] = &["BETADIST", "HYPGEOMDIST", "LOGNORMDIST"];

// The oracle of LibreOffice (6.18): every Formula of the fixtures
// `function-names` and `formulas`, written by cellstream and converted into
// xlsx by LibreOffice 26.8.3.1 (`cargo xtask libreoffice written-formulas`),
// calls the functions of the xlsx of Excel, but for the facts listed above;
// `TRUE()` and `FALSE()` are the Bools of user decision 6.5.
#[test]
fn ods_text_is_read_by_libreoffice() {
    let dump = include_str!("../../tests/files/libreoffice/written/formulas-dump.txt");
    let mut differences = Vec::new();
    let mut used = std::collections::BTreeSet::new();
    let mut checked = 0;
    for line in dump.lines().filter(|line| !line.starts_with('#')) {
        assert!(!line.contains('\\'), "escaped field in {line:?}");
        let fields: Vec<&str> = line.split('\t').collect();
        let [_, _, _, _, excel, ours, libreoffice] = fields.as_slice() else {
            panic!("malformed line {line:?}");
        };
        let Some(canonical) = super::from_xlsx(excel, crate::row::Shift::default()) else {
            panic!("{excel:?} should read");
        };
        assert_eq!(ods(&canonical), *ours, "the dump is older than the emitter");
        let functions = |text: &str| -> Vec<String> {
            called_functions(text)
                .into_iter()
                .filter(|name| name != "TRUE" && name != "FALSE")
                .collect()
        };
        let (mine, theirs) = (functions(excel), functions(libreoffice));
        assert_eq!(
            mine.len(),
            theirs.len(),
            "{excel:?} against {libreoffice:?}"
        );
        for (excel_name, their_name) in mine.into_iter().zip(theirs) {
            if excel_name == their_name {
                continue;
            }
            let known = if their_name == format!("COM.MICROSOFT.{excel_name}") {
                UNKNOWN_TO_LIBREOFFICE.contains(&excel_name.as_str())
                    || EXCEL_NAMES_UNKNOWN_TO_LIBREOFFICE.contains(&excel_name.as_str())
            } else {
                OLD_NAMES_IN_LIBREOFFICE.contains(&(excel_name.as_str(), their_name.as_str()))
            };
            if known {
                used.insert(excel_name);
            } else {
                differences.push(format!("{excel_name} -> {their_name}"));
            }
        }
        checked += 1;
    }
    assert_eq!(differences, Vec::<String>::new());
    let listed = OLD_NAMES_IN_LIBREOFFICE.len()
        + UNKNOWN_TO_LIBREOFFICE.len()
        + EXCEL_NAMES_UNKNOWN_TO_LIBREOFFICE.len();
    assert_eq!(used.len(), listed, "a listed function no longer differs");
    assert_eq!(checked, 537);
}

// ---- reading OpenFormula (spec §9.3) ----

fn from_ods(text: &str) -> String {
    match super::from_ods(text) {
        Some(formula) => formula,
        None => panic!("{text:?} should translate"),
    }
}

// Spec §9.3, Part 4 §5.2: the `=` is optional, a second `=` (forced
// recalculation, which Excel does not have) is dropped; a LF is CR LF.
#[test]
fn from_ods_intro_and_line_feeds() {
    assert_eq!(from_ods("SUM(1)"), "=SUM(1)");
    assert_eq!(from_ods("==NOW()"), "=NOW()");
    assert_eq!(from_ods("=1+\n2"), "=1+\r\n2");
}

// Spec §9.3, Part 4 §5.14: TAB and CR are whitespace too; between tokens a
// TAB is a space and a lone CR is CR LF, inside a string they stay.
#[test]
fn from_ods_tabs_and_carriage_returns_between_tokens() {
    assert_eq!(from_ods("=1+\t2"), "=1+ 2");
    assert_eq!(from_ods("=1+\r2"), "=1+\r\n2");
    assert_eq!(from_ods("=1+\r\n2"), "=1+\r\n2");
    assert_eq!(from_ods("=SUM(\t[.A1]\r)"), "=SUM( A1\r\n)");
    assert_eq!(from_ods("=\"a\tb\"&\t1"), "=\"a\tb\"& 1");
}

// Spec §9.3: the references between brackets lose them, `;` is `,`.
#[test]
fn from_ods_references_on_the_same_sheet() {
    assert_eq!(from_ods("=[.A1]"), "=A1");
    assert_eq!(from_ods("=SUM([.A1:.A5];[.$B$2])"), "=SUM(A1:A5,$B$2)");
    assert_eq!(from_ods("=[.A:.B]+[.$1:.3]"), "=A:B+$1:3");
}

// Spec §9.3, ODF 1.4 Part 4 §5.8: the Sheet locator, with or without `$`
// and apostrophes, before `!`, between apostrophes where the Canonical
// Formula Syntax needs them; two locators are a 3D reference; one Sheet
// twice is that Sheet.
#[test]
fn from_ods_references_to_other_sheets() {
    assert_eq!(from_ods("=[$Sheet2.A1]"), "=Sheet2!A1");
    assert_eq!(from_ods("=[data.A1:.B2]"), "=data!A1:B2");
    assert_eq!(from_ods("=[$'My Sheet'.A1]"), "='My Sheet'!A1");
    assert_eq!(from_ods("=['It''s'.A1]"), "='It''s'!A1");
    assert_eq!(from_ods("=['a.b:c'.A1]"), "='a.b:c'!A1");
    assert_eq!(from_ods("=[$S1.A1:$S3.B2]"), "='S1:S3'!A1:B2");
    assert_eq!(from_ods("=['data'.A1:'S3'.B2]"), "='data:S3'!A1:B2");
    assert_eq!(from_ods("=[$S1.A1:$S1.B2]"), "='S1'!A1:B2");
    assert_eq!(from_ods("=[$S1.A1:$S3.A1]"), "='S1:S3'!A1");
    // Only a Cell: one column or row of a 3D reference keeps both ends
    // (found by the round trip, 6.21).
    assert_eq!(from_ods("=[$S1.A:$S3.A]"), "='S1:S3'!A:A");
    assert_eq!(from_ods("=[$S1.$A:$S3.$A]"), "='S1:S3'!$A:$A");
    assert_eq!(from_ods("=[$S1.3:$S3.3]"), "='S1:S3'!3:3");
    assert_eq!(from_ods("=[.A1:.A1]"), "=A1:A1");
    assert_eq!(from_ods("=[data.A:.B]"), "=data!A:B");
}

// Spec §9.3, Part 4 §5.14: between apostrophes TAB, CR and LF are data,
// as in a string (user decision, 24.5, #626).
#[test]
fn from_ods_sheet_names_keep_tabs_and_line_breaks() {
    for c in ['\t', '\r', '\n'] {
        assert_eq!(from_ods(&format!("=['a{c}b'.A1]")), format!("='a{c}b'!A1"));
        assert_eq!(
            from_ods(&format!("=[$'a{c}b'.A1:.B2]")),
            format!("='a{c}b'!A1:B2")
        );
        assert_eq!(
            from_ods(&format!("='a{c}b'.Local")),
            format!("='a{c}b'!Local")
        );
        // No name of Excel holds them.
        assert_eq!(super::from_ods(&format!("=$$'a{c}b'")), None);
    }
    // A string keeps TAB and CR; its LF is the CR LF of the grammar.
    assert_eq!(
        from_ods("=\"a\nb\r\nc\rd\"&['\n'.A1]"),
        "=\"a\r\nb\r\nc\rd\"&'\n'!A1"
    );
}

// Spec §9.3: `[#REF!]` and the forms Excel writes, `[.#REF!]` and
// `[Sheet.#REF!]` (fixture ods-reopened).
#[test]
fn from_ods_reference_errors() {
    assert_eq!(from_ods("=[#REF!]+1"), "=#REF!+1");
    assert_eq!(from_ods("=[.#REF!]+1"), "=#REF!+1");
    assert_eq!(from_ods("=[Altro_foglio.#REF!]"), "=Altro_foglio!#REF!");
    assert_eq!(from_ods("=SUM([.A1]:[.#REF!])"), "=SUM(A1:#REF!)");
}

// Spec §9.3: `:` between two references on the same Sheet joins them; on
// two different Sheets it has no counterpart in Excel.
#[test]
fn from_ods_range_operator() {
    assert_eq!(from_ods("=[.A1]:[.B2]"), "=A1:B2");
    assert_eq!(from_ods("=[data.A1] : [data.B2]"), "=data!A1 : B2");
    assert_eq!(
        from_ods("=SUM([data.A1]:INDEX([data.A1:.A3];2))"),
        "=SUM(data!A1:INDEX(data!A1:A3,2))"
    );
    assert_eq!(super::from_ods("=[data.A1]:[.B2]"), None);
    assert_eq!(super::from_ods("=[S1.A1]:[S2.B2]"), None);
    assert_eq!(super::from_ods("=[.A1]:[S2.B2]"), None);
}

// A reference with more than one `:` has no counterpart (Part 4 §5.8); a
// long run of them is refused on a 1 MiB stack (the main thread of Windows)
// even in a debug build.
#[test]
fn from_ods_long_runs_of_colons_stay_shallow() {
    assert_eq!(super::from_ods("=[.A1:.B2:.C3]"), None);
    let long = format!("=[.A1{}]", ":".repeat(500_000));
    let handle = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || super::from_ods(&long))
        .unwrap();
    assert_eq!(handle.join().unwrap(), None);
}

// Spec §9.3, Part 4 §5.11: a name with or without `$$`, between
// apostrophes after `$$`, local to a Sheet after `'Sheet'.`.
#[test]
fn from_ods_names() {
    assert_eq!(from_ods("=Rate*2"), "=Rate*2");
    assert_eq!(from_ods("=$$Rate*2"), "=Rate*2");
    assert_eq!(from_ods("=$$my.rate"), "=my.rate");
    assert_eq!(from_ods("=$$'Rate'"), "=Rate");
    assert_eq!(from_ods("='data'.$$Local"), "=data!Local");
    assert_eq!(from_ods("='My Sheet'.Local"), "='My Sheet'!Local");
}

// Spec §9.3 (user decision, Fase 11 11.1d, #799): the prefixes of xlsx read
// as in xlsx, in any case; LibreOffice writes in lowercase what it does not
// know.
#[test]
fn from_ods_prefixes_of_xlsx_in_any_case() {
    for (ods, canonical) in [
        ("=SUM(_xlfn.anchorarray([.E1]))", "=SUM(E1#)"),
        ("=_XLFN.SINGLE([.D1:.D3])+1", "=@D1:D3+1"),
        ("=_xlfn._longtext(\"ab\";\"c\")", "=\"abc\""),
        ("=_xlfn.lambda(_xlpm.x;_xlpm.x+1)", "=LAMBDA(x,x+1)"),
        ("=COM.MICROSOFT.LET(_XLPM.x;1;_xlpm.x)", "=LET(x,1,x)"),
        (
            "=_xlfn._xlws.filter([.A1:.A2];[.B1:.B2])",
            "=FILTER(A1:A2,B1:B2)",
        ),
        ("=_XLWS.filter([.A1:.A2];1)", "=FILTER(A1:A2,1)"),
        // Outside the future function table the name stays, as in xlsx.
        ("=_xlfn.myfunction(1)", "=_xlfn.myfunction(1)"),
    ] {
        assert_eq!(from_ods(ods), canonical, "{ods}");
    }
}

// Spec §9.3 (user decision, Fase 11 11.1d R1, #799): between plain
// parentheses a `;` is the `~` of a union, as LibreOffice writes one with a
// function it does not know.
#[test]
fn from_ods_semicolon_between_parentheses_is_a_union() {
    for (ods, canonical) in [
        ("=SUM(([.D1];_xlfn.anchorarray([.E1])))", "=SUM((D1,E1#))"),
        ("=([.A1];[.A3])", "=(A1,A3)"),
        ("=SUM(([.A1];[.A3]);2)", "=SUM((A1,A3),2)"),
    ] {
        assert_eq!(from_ods(ods), canonical, "{ods}");
    }
    // Outside any parentheses it has no meaning, as before.
    assert_eq!(super::from_ods("=[.A1];[.A3]"), None);
}

// Spec §9.3 (user decision, 10.1d, #768): a text between apostrophes that is
// no name of the Canonical Formula Syntax is not read as something else; the
// names cellstream writes that way come back.
#[test]
fn from_ods_quoted_names_that_are_no_name() {
    for text in ["a b", "a-b", "A1", "R1C1", "true", "FALSE", "1", "a''b", ""] {
        assert_eq!(super::from_ods(&format!("=$$'{text}'")), None, "{text}");
        assert_eq!(super::from_ods(&format!("='S'.$$'{text}'")), None, "{text}");
    }
    for text in ["=_x.y?", "=\\back", "=Rate.2", "=ABCD1", "='It''s'!a.b"] {
        assert_eq!(from_ods(ods(text).strip_prefix("of:").unwrap()), text);
    }
}

// Spec §9.3, Part 4 §5.12: an error constant ends where its grammar does,
// after one letter or a digit and `!` or `?` past its `/`, so an operator
// and a Number can follow it (found by the round trip, 6.21).
#[test]
fn from_ods_error_constants_end_with_their_grammar() {
    assert_eq!(from_ods("=#N/A/1.5"), "=#N/A/1.5");
    assert_eq!(from_ods("=#N/A/[.A1]"), "=#N/A/A1");
    assert_eq!(from_ods("=#DIV/0!/2"), "=#DIV/0!/2");
    assert_eq!(from_ods("=#NULL!/#N/A"), "=#NULL!/#N/A");
    // `[A-Z0-9]+`: no `_`, so Excel's `#GETTING_DATA` is not one (8.18 R17).
    assert_eq!(super::from_ods("=#GETTING_DATA"), None);
}

// Spec §9.3: `~` is `,`, between parentheses where it would be an argument
// separator; `!` is the space; arrays `{1;2|3;4}` are `{1,2;3,4}`; strings
// and errors as they are.
#[test]
fn from_ods_operators_and_constants() {
    assert_eq!(from_ods("=SUM(([.A1]~[.A3]))"), "=SUM((A1,A3))");
    assert_eq!(from_ods("=SUM([.A1]~[.A3];1)"), "=SUM((A1,A3),1)");
    assert_eq!(from_ods("=[.A1]~[.B1]"), "=A1,B1");
    // Part 4 §5.5: `!` binds tighter than `~`, as in Excel (#366).
    assert_eq!(from_ods("=[.A1]~[.B1]![.C1]"), "=A1,B1 C1");
    assert_eq!(from_ods("=SUM([.A1]~[.B1]![.C1];1)"), "=SUM((A1,B1 C1),1)");
    assert_eq!(from_ods("=([.A1]~[.B1])![.C1]"), "=(A1,B1) C1");
    assert_eq!(super::from_ods("=1;2"), None);
    assert_eq!(from_ods("=SUM([.A1:.A2]![.A2:.A3])"), "=SUM(A1:A2 A2:A3)");
    assert_eq!(from_ods("=SUM({1;2|3;4})"), "=SUM({1,2;3,4})");
    assert_eq!(
        from_ods("=INDEX({1;\"a;|\"|TRUE;#N/A};2;2)"),
        "=INDEX({1,\"a;|\";TRUE,#N/A},2,2)"
    );
    assert_eq!(
        from_ods("=\"a\"\"b\"&#DIV/0!&#NAME?"),
        "=\"a\"\"b\"&#DIV/0!&#NAME?"
    );
    assert_eq!(from_ods("=-2^2%+.5e-1"), "=-2^2%+0.05");
    assert_eq!(from_ods("=[.A1]<>1"), "=A1<>1");
}

/// `text` is written to xlsx as `xlsx`, which reads back as `read`, which
/// is written as `xlsx` again.
fn assert_xlsx_round_trip(text: &str, xlsx: &str, read: &str) {
    let written = super::xlsx_text(text).unwrap_or_else(|error| panic!("{text:?}: {error}"));
    assert_eq!(written.text, xlsx, "{text:?}");
    let canonical = super::from_xlsx(&written.text, crate::row::Shift::default());
    assert_eq!(canonical.as_deref(), Some(read), "{text:?}");
    assert_eq!(
        super::xlsx_text(read)
            .map(|again| again.text)
            .ok()
            .as_deref(),
        Some(xlsx)
    );
}

// Spec §5.2, §9.1 (#203, #792 10.1e): an immediate call, as Excel saves it
// (README of the fixtures, "Chiamate immediate").
#[test]
fn xlsx_immediate_calls() {
    for (text, xlsx) in [
        ("=LAMBDA(x,x+1)(1)", "_xlfn.LAMBDA(_xlpm.x,_xlpm.x+1)(1)"),
        ("=(LAMBDA(x,x))(1)", "(_xlfn.LAMBDA(_xlpm.x,_xlpm.x))(1)"),
        ("=LAMBDA(1)()", "_xlfn.LAMBDA(1)()"),
        ("=LAMBDA(x,x)( 1 )%", "_xlfn.LAMBDA(_xlpm.x,_xlpm.x)( 1 )%"),
        (
            "=LAMBDA(x,y,x)(1,)",
            "_xlfn.LAMBDA(_xlpm.x,_xlpm.y,_xlpm.x)(1,)",
        ),
        // The scope of the parameters ends before the second parentheses.
        (
            "=LAMBDA(x,LAMBDA(y,x+y))(x)(y)",
            "_xlfn.LAMBDA(_xlpm.x,_xlfn.LAMBDA(_xlpm.y,_xlpm.x+_xlpm.y))(x)(y)",
        ),
        (
            "=LET(f,LAMBDA(x,x),f)(1)",
            "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.x,_xlpm.x),_xlpm.f)(1)",
        ),
        (
            "=LET(x,1,LAMBDA(y,x+y)(x))",
            "_xlfn.LET(_xlpm.x,1,_xlfn.LAMBDA(_xlpm.y,_xlpm.x+_xlpm.y)(_xlpm.x))",
        ),
        // A call of a parameter, and the parentheses around one.
        (
            "=LET(f,LAMBDA(x,LAMBDA(y,x+y)),f(1)(2)+(F(1))(2))",
            "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.x,_xlfn.LAMBDA(_xlpm.y,_xlpm.x+_xlpm.y)),\
             _xlpm.f(1)(2)+(_xlpm.F(1))(2))",
        ),
        ("=LAMBDA(f,f(1)(2))", "_xlfn.LAMBDA(_xlpm.f,_xlpm.f(1)(2))"),
        // A call of a name that is no known function (#793), also out of the
        // scope of a parameter `f`.
        ("=f(1)(2)", "f(1)(2)"),
        ("=myUdf(1)(1)()", "myUdf(1)(1)()"),
        ("=(myUdf(1))(1)#", "_xlfn.ANCHORARRAY((myUdf(1))(1))"),
        ("=_xlfn.MYFUNCTION(1)(1)", "_xlfn.MYFUNCTION(1)(1)"),
        (
            "=LET(f,LAMBDA(x,x),1)+f(1)(1)",
            "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.x,_xlpm.x),1)+f(1)(1)",
        ),
        ("=LET(f,f(1)(1),1)", "_xlfn.LET(_xlpm.f,f(1)(1),1)"),
        // Whatever the grammar takes as a reference.
        (
            "=IF(TRUE,LAMBDA(x,x),1)(1)",
            "IF(TRUE,_xlfn.LAMBDA(_xlpm.x,_xlpm.x),1)(1)",
        ),
        ("=INDEX(B1:B2,1)(1)", "INDEX(B1:B2,1)(1)"),
        ("=B1(1)(2)", "B1(1)(2)"),
        ("=(B1)(1)", "(B1)(1)"),
        ("=(B1,B2)(1)", "(B1,B2)(1)"),
        ("=B1:B2(1)", "B1:B2(1)"),
        ("='S1'!B1(1)", "'S1'!B1(1)"),
        ("=Data!g(1)", "Data!g(1)"),
        ("=#REF!(1)", "#REF!(1)"),
        ("=B1#(1)", "_xlfn.ANCHORARRAY(B1)(1)"),
        // The result is a reference.
        (
            "=LAMBDA(x,B1:B2)(1):B3",
            "_xlfn.LAMBDA(_xlpm.x,B1:B2)(1):B3",
        ),
        (
            "=LAMBDA(x,B1:B2)(1) B2:B3",
            "_xlfn.LAMBDA(_xlpm.x,B1:B2)(1) B2:B3",
        ),
        (
            "=SUM((LAMBDA(x,B1)(1),B2))",
            "SUM((_xlfn.LAMBDA(_xlpm.x,B1)(1),B2))",
        ),
        (
            "=LAMBDA(x,B1)(1)#",
            "_xlfn.ANCHORARRAY(_xlfn.LAMBDA(_xlpm.x,B1)(1))",
        ),
        ("=B1#(1)#", "_xlfn.ANCHORARRAY(_xlfn.ANCHORARRAY(B1)(1))"),
        (
            "=@LAMBDA(x,x)(1)",
            "_xlfn.SINGLE(_xlfn.LAMBDA(_xlpm.x,_xlpm.x)(1))",
        ),
        // `#` and `@` inside the called expression and the arguments.
        (
            "=LAMBDA(x,@x)(B1#)#",
            "_xlfn.ANCHORARRAY(_xlfn.LAMBDA(_xlpm.x,_xlfn.SINGLE(_xlpm.x))(_xlfn.ANCHORARRAY(B1)))",
        ),
    ] {
        assert_xlsx_round_trip(text, xlsx, text);
    }
}

// Spec §5.2 (#616): an optional parameter of LAMBDA is `[b]`, and in xlsx
// `_xlop.` where it is declared and `_xlpm.` in the body, as Excel saves it
// (`optional-parameters.xlsx`).
#[test]
fn xlsx_optional_parameters() {
    for (text, xlsx) in [
        (
            "=LAMBDA(a,[b],IF(ISOMITTED(b),a,a+B))(5)",
            "_xlfn.LAMBDA(_xlpm.a,_xlop.b,IF(_xlfn.ISOMITTED(_xlpm.b),_xlpm.a,_xlpm.a+_xlpm.B))(5)",
        ),
        ("=LAMBDA([a],[b],1)()", "_xlfn.LAMBDA(_xlop.a,_xlop.b,1)()"),
        (
            "=LAMBDA(a, [b] ,b)(1)",
            "_xlfn.LAMBDA(_xlpm.a, _xlop.b ,_xlpm.b)(1)",
        ),
        (
            "=LAMBDA([f],f(2))(LAMBDA([y],1))",
            "_xlfn.LAMBDA(_xlop.f,_xlpm.f(2))(_xlfn.LAMBDA(_xlop.y,1))",
        ),
        // `_xlop.` in the body is part of the name, as Excel shows it.
        (
            "=LAMBDA([b],_xlop.b)(1)",
            "_xlfn.LAMBDA(_xlop.b,_xlop.b)(1)",
        ),
    ] {
        assert_xlsx_round_trip(text, xlsx, text);
    }
    assert_eq!(
        from_xlsx("_xlfn.LAMBDA(_XLOP.b,_xlpm.b)").as_deref(),
        Some("=LAMBDA([b],b)")
    );
    // `xlop.` of [MS-XLSX] 2.2.2 reads too; in the body it is part of the name.
    assert_eq!(
        from_xlsx("_xlfn.LAMBDA(XLOP.b,xlop.b)").as_deref(),
        Some("=LAMBDA([b],xlop.b)")
    );
}

// Spec §5.2 (#616): the forms that Excel takes or refuses typed, and those it
// opens in a File, against `generation-log-optional-parameters.json`, with the
// differences declared.
#[test]
fn what_is_no_optional_parameter() {
    let log = include_str!("../../tests/files/excel/generation-log-optional-parameters.json");
    let log: serde_json::Value = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let verdicts = |key: &str| log["optionalParameters"][key].as_object().unwrap();
    let written = |text: &str| super::xlsx_text(text).map(|_| ()).map_err(|e| e.kind());

    let typed = verdicts("typed");
    assert_eq!(typed.len(), 25);
    for (text, verdict) in typed {
        // Excel takes these: a parameter is a name, and `A1` is none (spec
        // §9.1); `_xlpm.` in the body would read back as the parameter.
        let refused_here = [
            "=LAMBDA([A1],1)(1)",
            "=LAMBDA(A1,1)(1)",
            "=LAMBDA([b],_xlpm.b)(1)",
        ];
        // And Excel does not take `a.b` typed, but opens it in a File (below).
        let taken_here = ["=LAMBDA([a.b],1)(1)", "=LAMBDA(a.b,1)(1)"];
        let refused = verdict == "refused" && !taken_here.contains(&text.as_str());
        let expected = if refused || refused_here.contains(&text.as_str()) {
            Err(ErrorKind::InvalidValue)
        } else {
            Ok(())
        };
        assert_eq!(written(text), expected, "{text}: {verdict}");
    }
    // Forms that the probes do not have.
    for text in [
        "=SUM([b],1)",
        "=[b]",
        "=LAMBDA(XLOP.b,1)(1)",
        "=LET(_XLOP.x,1,2)",
    ] {
        assert_eq!(written(text), Err(ErrorKind::InvalidValue), "{text}");
    }

    let opened = verdicts("opened");
    assert_eq!(opened.len(), 19);
    let differences: Vec<_> = opened
        .iter()
        .filter_map(|(file, verdict)| {
            let shown = verdict
                .as_str()
                .unwrap()
                .strip_prefix("HasFormula True: ")
                .and_then(|rest| rest.rsplit_once(" = "))
                .map(|(formula, _)| formula.to_owned());
            let read = from_xlsx(file);
            (read != shown).then_some((file.as_str(), read))
        })
        .collect();
    let some = |text: &str| Some(text.to_owned());
    assert_eq!(
        differences,
        [
            // Without its prefix the parameter is no name (spec §5.2, §9.1).
            ("_xlfn.LAMBDA(_xlop.A1,1)(1)", None),
            ("_xlfn.LAMBDA(_xlop._xlop.b,1)(1)", None),
            ("_xlfn.LAMBDA(_xlpm.A1,1)(1)", None),
            // The spaces stay, where Excel takes them off.
            (
                "_xlfn.LAMBDA(_xlpm.a, _xlop.b ,_xlpm.b)(1,2)",
                some("=LAMBDA(a, [b] ,b)(1,2)")
            ),
            ("_xlfn.LAMBDA(_xlpm.a,_xlop._xlpm.b,1)(1,2)", None),
            // Excel does not open these: `xlop.` of [MS-XLSX] 2.2.2 reads
            // (user decision, 11.1e R1), and so does a `_xlop.` in a `LET`,
            // which is part of the name.
            (
                "_xlfn.LAMBDA(_xlpm.a,xlop.b,_xlpm.b)(1,2)",
                some("=LAMBDA(a,[b],b)(1,2)")
            ),
            (
                "_xlfn.LAMBDA(_xlpm.a,xlop.b,xlpm.b)(1,2)",
                some("=LAMBDA(a,[b],b)(1,2)")
            ),
            (
                "_xlfn.LET(_xlop.x,1,_xlpm.x)",
                some("=LET(_xlop.x,1,_xlpm.x)")
            ),
        ]
    );
    assert_eq!(from_xlsx("_xlfn.LAMBDA(_xlop.xlop.b,1)(1)"), None);
}

// Spec §5.2 (#616): ods reads `_xlop.` as xlsx, as Excel writes it inside
// `MAP`, and does not write it: Excel drops the other Formulas.
#[test]
fn ods_optional_parameters() {
    assert_eq!(
        from_ods("=COM.MICROSOFT.LAMBDA(_xlpm.x;_xlop.y;_xlpm.x*_xlpm.y)"),
        "=LAMBDA(x,[y],x*y)"
    );
    assert_eq!(
        from_ods("=_xlfn.lambda(_xlop.y;_xlfn.isomitted(_xlpm.y))"),
        "=LAMBDA([y],ISOMITTED(y))"
    );
    assert_eq!(
        super::ods_text("=SUM(MAP(B1:B3,LAMBDA(x,[y],x*2)))")
            .map(|_| ())
            .map_err(|e| e.kind()),
        Err(ErrorKind::InvalidValue)
    );
}

// Spec §5.2 (#203): what Excel does not call, and a space before the `(`.
#[test]
fn what_cannot_be_called_at_once() {
    for text in [
        "=SUM(1)(1)",
        "=ABS(1)(1)",
        "=LOG10(1)(1)",
        "=(SUM(1))(1)",
        "=1(1)",
        "=\"a\"(1)",
        "={1,2}(1)",
        "=(1+A1)(1)",
        "=(@A1)(1)",
        "=LAMBDA(x,x) (1)",
        "=LAMBDA(x,x)(1) (1)",
        "=Data!SUM(1)",
        "=myUdf(1) (1)",
        "=xlookup(1,A:A,B:B)(1)",
        // `@` and a text constant, which these calls read as.
        "=_xlfn.SINGLE(A1)(1)",
        "=(_xlfn.single(A1))(1)",
        "=_xlfn._LONGTEXT(\"a\")(1)",
        // A known function, not the parameter (#529).
        "=LET(sum,LAMBDA(x,x),sum(1)(1))",
        "=LAMBDA(x,x)(1",
    ] {
        rejects(text);
    }
}

// Spec §5.2 (#203): the parentheses of an immediate call are a level of
// nesting as those of a call, and a run of them is not deeper than one: it
// parses, emits and drops on a 1 MiB stack even in a debug build. A `#` on
// the result is one more level around all of it, as the call of the file.
#[test]
fn immediate_calls_and_nesting() {
    let depth = usize::try_from(MAX_NESTING).unwrap_or(usize::MAX);
    let kind = |text: &str| super::xlsx_text(text).map(|_| ()).map_err(|e| e.kind());
    let run = format!("=B1{}", "(1)".repeat(2_500));
    let deepest = format!("=B1{}1{}", "(-B1:B2%+B1".repeat(depth), ")".repeat(depth));
    let spills = format!("=B1{}", "#(1)".repeat(depth));
    for text in [run, deepest, spills] {
        let handle = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let written = super::xlsx_text(&text).map_err(|error| error.to_string())?;
                Ok::<_, String>(from_xlsx(&written.text) == Some(text))
            })
            .unwrap();
        assert_eq!(handle.join().unwrap(), Ok(true));
    }
    let nested = |n: usize| format!("=B1{}1{}", "(".repeat(n), ")".repeat(n));
    assert_eq!(kind(&nested(depth)), Ok(()));
    assert_eq!(kind(&nested(depth + 1)), Err(ErrorKind::LimitExceeded));
    assert_eq!(
        kind(&format!("{}#", nested(depth))),
        Err(ErrorKind::LimitExceeded)
    );
    let spills = format!("=B1{}#", "#(1)".repeat(depth));
    assert_eq!(kind(&spills), Err(ErrorKind::LimitExceeded));
    let call = |n: usize| format!("=B1({})", vec!["1"; n].join(","));
    assert_eq!(kind(&call(255)), Ok(()));
    assert_eq!(kind(&call(256)), Err(ErrorKind::LimitExceeded));
}

// Spec §5.2 (#203): only xlsx has the immediate call, as `@` and `#`; an ods
// with one gives no Formula, `$$'x'(1)` included, which is not the call of a
// function `x`.
#[test]
fn ods_has_no_immediate_calls() {
    for text in [
        "=LAMBDA(x,x)(1)",
        "=LET(f,LAMBDA(x,LAMBDA(y,x)),f(1)(2))",
        "=B1(1)",
        "=SUM(INDEX(A1:A2,1)(1))",
        "=myUdf(1)(1)",
    ] {
        assert_eq!(
            super::ods_text(text).map(|_| ()).map_err(|e| e.kind()),
            Err(ErrorKind::InvalidValue),
            "{text}"
        );
    }
    for text in [
        "=COM.MICROSOFT.LAMBDA(_xlpm.x;_xlpm.x)(1)",
        "=(COM.MICROSOFT.LAMBDA(_xlpm.x;_xlpm.x))(1)",
        "=INDEX([.A1:.A2];1)(1)",
        "=[.B1](1)",
        "=[.B1:.B2](1)",
        "=[#REF!](1)",
        "=$$'x'(1)",
        "=$$x(1)",
        "='Data'.g(1)",
        "='Data'.$$'g'(1)",
        "=myUdf(1)(1)",
        "=foo1(1)(1)",
    ] {
        assert_eq!(super::from_ods(text), None, "{text}");
    }
    // A function with the name of a cell, as before.
    assert_eq!(from_ods("=foo1(1)+(2)*(3)"), "=FOO1(1)+(2)*(3)");
}

// Spec §5.2: the relative references of a shared Formula move in the called
// expression too; after `:` a `#` that would join the operand before stays a
// call, also when it is called; `[0]` is the Workbook itself.
#[test]
fn immediate_calls_as_read() {
    let shift = crate::row::Shift {
        rows: 1,
        columns: 1,
    };
    for (f, canonical) in [
        ("B1(B$1)", Some("=C2(C$1)")),
        ("LOG10(A1)", Some("=LOG10(B2)")),
        ("_xlfn.ANCHORARRAY(B1(A1))(A1)", Some("=C2(B2)#(B2)")),
        (
            "D1:_xlfn.ANCHORARRAY(E1)(1)",
            Some("=E2:_xlfn.ANCHORARRAY(F2)(1)"),
        ),
        ("[1]Sheet1!A1(1)", None),
        ("[1]!f(1)", None),
        ("[0]!f(1)", Some("=f(1)")),
        ("A1(1)#", None),
    ] {
        assert_eq!(super::from_xlsx(f, shift).as_deref(), canonical, "{f}");
    }
    // `My Sheet!B1` needs its apostrophes (§5.2) also when it is called.
    rejects("=My Sheet!B1(1)");
}

// Spec §5.2 (#523 8.16, spill-probes): `#` is an operand of `:`, `,` and
// the intersection, as Excel writes it (fuzz/regressions/formula/r7 to
// r11). After `:` the call stays where `#` would join the operand before
// it (user decision).
#[test]
fn xlsx_spill_as_reference_operand() {
    for (text, xlsx, read) in [
        (
            "=SUM(E1#:F5)",
            "SUM(_xlfn.ANCHORARRAY(E1):F5)",
            "=SUM(E1#:F5)",
        ),
        (
            "=SUM((E1#,D1))",
            "SUM((_xlfn.ANCHORARRAY(E1),D1))",
            "=SUM((E1#,D1))",
        ),
        (
            "=SUM(E1# E2:F2)",
            "SUM(_xlfn.ANCHORARRAY(E1) E2:F2)",
            "=SUM(E1# E2:F2)",
        ),
        ("=x,l#", "x,_xlfn.ANCHORARRAY(l)", "=x,l#"),
        ("=DEG:REES#", "DEG:_xlfn.ANCHORARRAY(REES)", "=DEG:REES#"),
        ("=D1:(E1#)", "D1:(_xlfn.ANCHORARRAY(E1))", "=D1:(E1#)"),
        ("=x:E1#", "x:_xlfn.ANCHORARRAY(E1)", "=x:E1#"),
        (
            "=D1 :_xlfn.ANCHORARRAY(E1)",
            "D1 :_xlfn.ANCHORARRAY(E1)",
            "=D1 :E1#",
        ),
        // `D1:E1#` would be `(D1:E1)#`.
        (
            "=D1:_xlfn.ANCHORARRAY(E1)",
            "D1:_xlfn.ANCHORARRAY(E1)",
            "=D1:_xlfn.ANCHORARRAY(E1)",
        ),
        (
            "=Sheet1!D1:_xlfn.ANCHORARRAY($E$1)",
            "Sheet1!D1:_xlfn.ANCHORARRAY($E$1)",
            "=Sheet1!D1:_xlfn.ANCHORARRAY($E$1)",
        ),
        // `D1:Sheet1!E1#` and `x:Sheet1!E1#` would be references across
        // Sheets.
        (
            "=D1:_xlfn.ANCHORARRAY(Sheet1!E1)",
            "D1:_xlfn.ANCHORARRAY(Sheet1!E1)",
            "=D1:_xlfn.ANCHORARRAY(Sheet1!E1)",
        ),
        (
            "=x:_xlfn.ANCHORARRAY(Sheet1!E1)",
            "x:_xlfn.ANCHORARRAY(Sheet1!E1)",
            "=x:_xlfn.ANCHORARRAY(Sheet1!E1)",
        ),
    ] {
        assert_xlsx_round_trip(text, xlsx, read);
    }
}

// Spec §5.2: a Formula that refers to another Workbook does not translate,
// even inside the `@` or the `#` that reading makes of `_xlfn.SINGLE` and
// `_xlfn.ANCHORARRAY`.
#[test]
fn another_workbook_inside_single_or_spill() {
    let shift = crate::row::Shift::default();
    assert_eq!(super::from_xlsx("_xlfn.SINGLE([1]Sheet1!A1)", shift), None);
    assert_eq!(
        super::from_xlsx("_xlfn.SINGLE([1]Sheet1!A1+1)", shift),
        None
    );
    assert_eq!(super::from_xlsx("_xlfn.ANCHORARRAY([1]!Tax)", shift), None);
    assert_eq!(
        super::from_xlsx("_xlfn.ANCHORARRAY([1]Sheet1!A1)", shift),
        None
    );
}

// Spec §5.2: `#` and `@` are not in the grammar of the files, which have
// `_xlfn.ANCHORARRAY` and `_xlfn.SINGLE` instead; a shared Formula moves
// the references inside them.
#[test]
fn files_have_calls_for_spill_and_single() {
    let shift = crate::row::Shift {
        rows: 1,
        columns: 1,
    };
    assert_eq!(
        super::from_xlsx("_xlfn.ANCHORARRAY(A1)+_xlfn.SINGLE(A1:B2)", shift).as_deref(),
        Some("=B2#+@B2:C3")
    );
    for text in ["=[.A1]#", "=data#"] {
        assert_eq!(super::from_ods(text), None, "{text}");
    }
    for text in ["A1#", "@A1:B2", "SUM(F2#)"] {
        assert_eq!(super::from_xlsx(text, shift), None, "{text}");
    }
}

/// The canonical text of `text`, an xlsx `<f>`; `None` if it does not
/// translate.
fn from_xlsx(text: &str) -> Option<String> {
    super::from_xlsx(text, crate::row::Shift::default())
}

// Spec §5.2 (#575 X1): `xlpm.` and `_xlpm.` come off a parameter of LET or
// LAMBDA in its scope only, the scope of the emitter (§9.1); anywhere else
// the prefix is part of the name.
#[test]
fn parameter_prefixes_come_off_in_scope_only() {
    for (f, canonical) in [
        ("xlpm.x", "=xlpm.x"),
        ("xlpm.f(1)", "=xlpm.f(1)"),
        ("_xlpm.", "=_xlpm."),
        ("_xlpm.8", "=_xlpm.8"),
        ("_xlfn.LET(_xlpm.x,1,_xlpm.x+1)", "=LET(x,1,x+1)"),
        (
            "_xlfn.LAMBDA(xlpm.a,_XLPM.b,xlpm.a*_XLPM.B)",
            "=LAMBDA(a,b,a*B)",
        ),
        // A value sees only the parameters before it; the scope ends with
        // the call.
        ("_xlfn.LET(_xlpm.x,_xlpm.x,_xlpm.x)", "=LET(x,_xlpm.x,x)"),
        (
            "_xlfn.LET(_xlpm.x,1,_xlpm.x)+_xlpm.x",
            "=LET(x,1,x)+_xlpm.x",
        ),
        // A Sheet-scoped name is never a parameter.
        (
            "_xlfn.LET(_xlpm.x,1,Sheet1!_xlpm.x)",
            "=LET(x,1,Sheet1!_xlpm.x)",
        ),
        // The scope takes the name of a call, but a known function stays
        // the function (#529).
        (
            "_xlfn.LET(_xlpm.area,_xlfn.LAMBDA(_xlpm.x,_xlpm.y,_xlpm.x*_xlpm.y),_xlpm.area(D1,E1))",
            "=LET(area,LAMBDA(x,y,x*y),area(D1,E1))",
        ),
        (
            "_xlfn.LET(_xlpm.sum,1,_xlpm.sum(1))",
            "=LET(sum,1,_xlpm.sum(1))",
        ),
        (
            "_xlfn.LET(_xlpm.f,1,1)+_xlpm.f(1)",
            "=LET(f,1,1)+_xlpm.f(1)",
        ),
        // X5, a declared loss: a parameter with the prefix, used without.
        ("_xlfn.LET(_xlpm.x,1,x)", "=LET(x,1,x)"),
        // Inside `#`, which reading makes of `_xlfn.ANCHORARRAY`.
        (
            "_xlfn.LET(_xlpm.x,A1,_xlfn.ANCHORARRAY(_xlpm.x))",
            "=LET(x,A1,x#)",
        ),
    ] {
        assert_eq!(from_xlsx(f).as_deref(), Some(canonical), "{f}");
    }
}

// Spec §5.2 (#575 X4): a parameter that is not a name once its prefix is
// off: the Cell has no Formula.
#[test]
fn a_parameter_must_stay_a_name() {
    for f in [
        "_xlfn.LET(_xlpm.8,1,_xlpm.8)",
        "_xlfn.LAMBDA(_xlpm.,1)",
        "_xlfn.LAMBDA(xlpm.TRUE,1)",
    ] {
        assert_eq!(from_xlsx(f), None, "{f}");
    }
}

// Spec §9.3, user decision 6.6 (fixture ods-reopened): the inverse of the
// table, with the modern name where two Excel names share an OpenFormula
// name; `COM.MICROSOFT.X` is `X` for a function of the lists of §9.1, and
// `ANCHORARRAY` and `SINGLE` are `#` and `@`; the names of others stay.
#[test]
fn from_ods_function_names() {
    assert_eq!(from_ods("=LEGACY.CHIDIST(1;1)"), "=CHISQ.DIST.RT(1,1)");
    assert_eq!(from_ods("=legacy.normsinv(1)"), "=NORM.S.INV(1)");
    assert_eq!(from_ods("=NORMDIST(1;1;1;1)"), "=NORM.DIST(1,1,1,1)");
    assert_eq!(
        from_ods("=CEILING(1)+FDIST(1;1;1)"),
        "=CEILING.MATH(1)+F.DIST(1,1,1)"
    );
    assert_eq!(from_ods("=COM.MICROSOFT.CEILING(1;1)"), "=CEILING(1,1)");
    assert_eq!(
        from_ods("=COM.MICROSOFT.NORM.DIST(1;1;1;1)"),
        "=NORM.DIST(1,1,1,1)"
    );
    assert_eq!(
        from_ods("=COM.MICROSOFT.FILTER([.A1:.A2];1)"),
        "=FILTER(A1:A2,1)"
    );
    assert_eq!(
        from_ods("=SUM(COM.MICROSOFT.ANCHORARRAY([.E1]))"),
        "=SUM(E1#)"
    );
    assert_eq!(from_ods("=COM.MICROSOFT.SINGLE([.A1:.A3])"), "=@A1:A3");
    assert_eq!(
        from_ods("=COM.MICROSOFT.LET(_xlpm.x;1;_xlpm.x+1)"),
        "=LET(x,1,x+1)"
    );
    assert_eq!(
        from_ods("=COM.MICROSOFT.LAMBDA(_xlpm.f;_xlpm.f(1))"),
        "=LAMBDA(f,f(1))"
    );
    assert_eq!(
        from_ods("=ORG.LIBREOFFICE.WEEKNUM_OOO(1)"),
        "=ORG.LIBREOFFICE.WEEKNUM_OOO(1)"
    );
    assert_eq!(from_ods("=ACOT(1)+abs(1)"), "=ACOT(1)+ABS(1)");
}

// Spec §9.3 (user decision, #827 11.7c): a function of Excel outside the lists
// of §9.1 has `_xlfn.` in the Canonical Formula Syntax and `COM.MICROSOFT.` in
// ods, as Excel saves `XMATCH`, and comes back the same.
#[test]
fn ods_functions_newer_than_the_table() {
    for (canonical, open_formula) in [
        (
            "=_xlfn.XMATCH(1,A1:A2)",
            "=COM.MICROSOFT.XMATCH(1;[.A1:.A2])",
        ),
        ("=1+_xlfn.newFn()", "=1+COM.MICROSOFT.newFn()"),
        ("=_xlfn._xlws.NEWFN(1)", "=COM.MICROSOFT._xlws.NEWFN(1)"),
        ("=_xlfn.SINGLE(1,2)", "=COM.MICROSOFT.SINGLE(1;2)"),
        // `COPY` is a command, no function of the lists.
        ("=_xlfn.COPY(1)", "=COM.MICROSOFT.COPY(1)"),
        // A function of the lists, which `COM.MICROSOFT.` would change.
        ("=_xlfn.ABS(1)", "=_xlfn.ABS(1)"),
    ] {
        assert_eq!(ods(canonical), format!("of:{open_formula}"));
        assert_eq!(from_ods(open_formula), canonical);
    }
    // Both prefixes in any case.
    assert_eq!(ods("=_XLFN.XMATCH(1)"), "of:=COM.MICROSOFT.XMATCH(1)");
    assert_eq!(from_ods("=com.microsoft.xmatch(1)"), "=_xlfn.xmatch(1)");
}

// Spec §9.3, user decision 6.6: `BETADIST` with the cumulative argument is
// `BETA.DIST` with it fourth, as Excel reads it; `TRUE()` and `FALSE()`
// stay calls, as Excel reads them.
#[test]
fn from_ods_rewritten_calls() {
    assert_eq!(
        from_ods("=BETADIST(1;2;3;0;1;[.A1])"),
        "=BETA.DIST(1,2,3,A1,0,1)"
    );
    assert_eq!(from_ods("=BETADIST(1;2;3)"), "=BETADIST(1,2,3)");
    assert_eq!(
        from_ods("=COM.MICROSOFT.BETADIST(1;2;3)"),
        "=BETADIST(1,2,3)"
    );
    assert_eq!(
        from_ods("=IF(TRUE();FALSE( );TRUE)"),
        "=IF(TRUE(),FALSE( ),TRUE)"
    );
}

// The oracle of Excel (fixture ods-reopened): every Formula of the ods
// Excel saved reads as the `<f>` Excel writes when it opens that ods again.
#[test]
fn from_ods_matches_excel() {
    let dump = include_str!("../../tests/files/excel/ods-reopened-dump.txt");
    let unescape = |field: &str| field.replace("\\n", "\n").replace("\\\\", "\\");
    let mut checked = 0;
    for line in dump.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<&str> = line.split('\t').collect();
        let [_, _, _, _, ods, excel] = fields.as_slice() else {
            panic!("malformed line {line:?}");
        };
        let Some(open_formula) = ods.strip_prefix("of:") else {
            panic!("{ods:?} has no of: prefix");
        };
        let expected = match *ods {
            // The implicit intersection: Excel leaves it implicit in the
            // xlsx of a Formula that does not spill, the reading of
            // `_xlfn.SINGLE` gives `@` (spec §5.2).
            "of:=COM.MICROSOFT.SINGLE([.A1:.A3])" => Some("=@A1:A3".to_owned()),
            _ => crate::xlsx::read_formula(&unescape(excel), crate::row::Shift::default()),
        };
        assert!(expected.is_some(), "{excel:?} should read");
        assert_eq!(
            super::from_ods(&unescape(open_formula)),
            expected,
            "from {ods:?}"
        );
        checked += 1;
    }
    assert_eq!(checked, 593);
}

// Spec §9.3: a reference or a name in another file (`'file'#`, Part 4
// §5.8) has no counterpart, nor has a quoted label (§5.10).
#[test]
fn from_ods_refuses_what_excel_cannot_hold() {
    assert_eq!(super::from_ods("=['file:///b.ods'#$Sheet1.A1]"), None);
    assert_eq!(super::from_ods("='file:///b.ods'#$$Rate"), None);
    assert_eq!(super::from_ods("='label'"), None);
    assert_eq!(super::from_ods("=$Rate"), None);
}
