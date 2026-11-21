//! The Formulas shared by the xls and xlsx checklists of phase 3: a
//! sample of the compiler with checks, a Formula with a wrong Cached
//! Result, and the Sheets they cite.

use std::error::Error;
use std::fs::File;

use cellstream::{CellInput, ErrorValue, Value, Writer};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// The Sheets `data`, `Altro foglio` and `S3` of the formula files: 1, 2, 3
/// in A1:A3 and 4, 5, 6 in B1:B3, as in formula-probes.xls.
pub(crate) fn data_sheets(w: &mut Writer<File>) -> Result {
    for name in ["data", "Altro foglio", "S3"] {
        w.start_sheet(name, &[])?;
        for row in 0..3 {
            let n = f64::from(row);
            w.add_row(
                row,
                [(0, CellInput::new(n + 1.0)), (1, CellInput::new(n + 4.0))],
                None,
            )?;
        }
    }
    Ok(())
}

/// A sample of the compiler: one Formula per kind of Ptg, class, operator
/// and control token (spec §9.2), with the result Excel must compute. The
/// local ones use F2:F4 of the same Sheet, which hold 1, 2, 3.
pub(crate) fn samples() -> Vec<(&'static str, Value<'static>)> {
    let n = Value::Number;
    vec![
        ("=data!A1", n(1.0)),
        ("=ABS(-data!A2)", n(2.0)),
        ("=SUM(data!A1:A3)", n(6.0)),
        ("=SUM(data!A1,data!A2,data!A3)", n(6.0)),
        ("=SUMPRODUCT(data!A1:A3,data!B1:B3)", n(32.0)),
        ("=SUMPRODUCT(data!A1:A3*data!B1:B3)", n(32.0)),
        ("=SUM(MMULT(data!A1:B2,data!A1:B2))", n(78.0)),
        ("=INDEX(data!A1:B3,2,1)", n(2.0)),
        ("=SUM(INDEX(data!A1:B3,0,1))", n(6.0)),
        ("=SUM(OFFSET(data!A1,0,0,3,1))", n(6.0)),
        ("=SUM(INDIRECT(\"data!A1:A3\"))", n(6.0)),
        ("=ROWS(data!A1:B3)", n(3.0)),
        ("=AREAS((data!A1,data!B1))", n(2.0)),
        ("=VLOOKUP(2,data!A1:B3,2,FALSE)", n(5.0)),
        ("=MATCH(2,data!A1:A3,0)", n(2.0)),
        ("=COUNTIF(data!A1:A3,\">1\")", n(2.0)),
        ("=SUMIF(data!A1:A3,\">1\",data!B1:B3)", n(11.0)),
        ("=SUM(data!A:A)", n(6.0)),
        ("=SUM(data!1:1)", n(5.0)),
        ("=SUM(data!B2:A1)", n(12.0)),
        ("=IF(data!A1>1,\"a\",\"b\")", Value::String("b")),
        ("=IF(data!A1>1,IF(data!A2>1,1,2),3)", n(3.0)),
        ("=IF(data!A1,,1)", n(0.0)),
        ("=CHOOSE(2,data!A1,data!A2,data!A3)", n(2.0)),
        ("=CHOOSE(2,\"x\",data!A1+1,SUM(data!A1:A3))", n(2.0)),
        ("=SUM(data!A1:A2 data!A2:A3)", n(2.0)),
        ("=SUM((data!A1,data!A3))", n(4.0)),
        ("=SUM(data!A1:INDEX(data!A1:A3,2))", n(3.0)),
        ("=SUM((data!A1,data!B1) data!A1)", n(1.0)),
        ("=data!A1:A2 data!A2:A3", n(2.0)),
        ("=-data!A1^2", n(1.0)),
        ("=data!A2%*100", n(2.0)),
        ("=\"abc\"&data!A1", Value::String("abc1")),
        ("=data!A1<>data!A2", Value::Bool(true)),
        ("=1+65535", n(65_536.0)),
        ("=0.5*4", n(2.0)),
        ("='Altro foglio'!A2", n(2.0)),
        ("=SUM(data:S3!A1)", n(3.0)),
        ("=SUM('data:Altro foglio'!B1)", n(8.0)),
        ("=SUMPRODUCT(ABS(data!A1:A3))", n(6.0)),
        ("=SUM(ABS(data!A1:A3))", Value::Error(ErrorValue::Value)),
        // The argument of TRANSPOSE has the value class: implicit
        // intersection, #VALUE! in Excel (phase 3 checklist, probe 102).
        (
            "=SUM(TRANSPOSE(data!A1:A3))",
            Value::Error(ErrorValue::Value),
        ),
        ("=MDETERM(data!A1:B2)", n(-3.0)),
        ("=SUMPRODUCT(INDEX(data!A1:B3,0,1))", n(6.0)),
        ("=SUMPRODUCT(SUM(data!A1:A3)*data!A1:A3)", n(36.0)),
        ("=SUM(IF(data!A1>1,data!A1:A3,data!B1:B3))", n(15.0)),
        ("=SUM(CHOOSE(1,data!A1:A3,data!B1:B3))", n(6.0)),
        ("=INDEX(data!A1:B3,2,2)+1", n(6.0)),
        ("=ROUND(2.5,)", n(3.0)),
        ("=IF(YEAR(NOW())>2000,1,0)", n(1.0)),
        ("=ISREF(data!A1)", Value::Bool(true)),
        ("=#REF!+1", Value::Error(ErrorValue::Ref)),
        ("='Altro foglio'!#REF!", Value::Error(ErrorValue::Ref)),
        ("=NA()", Value::Error(ErrorValue::Na)),
        ("=SUM($F$2:F3)", n(3.0)),
        ("=F2:F3 F3:F4", n(2.0)),
        ("=SUM(F2:F3 F3:F4)", n(2.0)),
    ]
}

/// A Sheet `Formulas`: in A the text of each Formula of `samples`, in B the
/// Formula with the expected result as Cached Result, in C that result as a
/// constant, in D a check that says `ok` while B and C agree. F2:F4 hold 1,
/// 2, 3 for the local references.
pub(crate) fn checked_sheet(w: &mut Writer<File>, samples: &[(&str, Value<'_>)]) -> Result {
    w.start_sheet("Formulas", &[(0, 45.0), (1, 12.0), (2, 12.0)])?;
    w.add_row(
        0,
        [
            (0, CellInput::new("Formula")),
            (1, CellInput::new("Result")),
            (2, CellInput::new("Expected")),
            (3, CellInput::new("Check")),
            (5, CellInput::new("Local")),
        ],
        None,
    )?;
    let checks: Vec<String> = (2..)
        .zip(samples)
        .map(|(line, (_, expected))| {
            if matches!(expected, Value::Error(_)) {
                format!("=IF(ERROR.TYPE(B{line})=ERROR.TYPE(C{line}),\"ok\",\"DIFF\")")
            } else {
                format!("=IF(B{line}=C{line},\"ok\",\"DIFF\")")
            }
        })
        .collect();
    for ((row, (text, expected)), check) in (1..).zip(samples).zip(&checks) {
        let mut cells = vec![
            (0, CellInput::new(*text)),
            (1, CellInput::new(expected.clone()).with_formula(text)),
            (2, CellInput::new(expected.clone())),
            (3, CellInput::new("ok").with_formula(check)),
        ];
        if row <= 3 {
            cells.push((5, CellInput::new(f64::from(row))));
        }
        w.add_row(row, cells, None)?;
    }
    Ok(())
}

/// A Sheet `Recalc` with `=1+1` written with the Cached Result 5, to see
/// whether Excel recalculates on opening (spec §5.2).
pub(crate) fn recalc_sheet(w: &mut Writer<File>) -> Result {
    w.start_sheet("Recalc", &[(0, 45.0)])?;
    w.add_row(
        0,
        [
            (0, CellInput::new("=1+1 written with the Cached Result 5")),
            (1, CellInput::new(5.0).with_formula("=1+1")),
        ],
        None,
    )?;
    Ok(())
}
