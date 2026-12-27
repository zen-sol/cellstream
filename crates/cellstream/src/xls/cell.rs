//! Values as BIFF8 cells: numbers, error codes and the records of a Cell
//! with a Formula.

use super::formula::PTG_EXP;
use super::record::{Chars, MAX_DATA, Record, kind};
use crate::error::fit;
use crate::value::{check_finite, check_normal};
use crate::{CellRange, Error, ErrorKind, ErrorValue, Result};

/// [MS-XLS] 2.5.10 Bes: the `bBoolErr` of each Error Value of BIFF8.
const ERROR_CODES: [(ErrorValue, u8); 8] = [
    (ErrorValue::Null, 0x00),
    (ErrorValue::Div0, 0x07),
    (ErrorValue::Value, 0x0F),
    (ErrorValue::Ref, 0x17),
    (ErrorValue::Name, 0x1D),
    (ErrorValue::Num, 0x24),
    (ErrorValue::Na, 0x2A),
    (ErrorValue::GettingData, 0x2B),
];

/// [MS-XLS] 2.4.127 Formula: `fAlwaysCalc`, `fFill`, `fClearErrors`.
const ALWAYS_CALC: u16 = 0x0001;
const FILL: u16 = 0x0004;
const CLEAR_ERRORS: u16 = 0x0020;

/// [MS-XLS] 2.5.133 `FormulaValue`: the `fExprO` of a value that is not a
/// number, and the types in `byte1`.
pub(super) const NOT_A_NUMBER: [u8; 2] = [0xFF, 0xFF];
pub(super) const STRING_RESULT: u8 = 0x00;
pub(super) const BOOL_RESULT: u8 = 0x01;
pub(super) const ERROR_RESULT: u8 = 0x02;
pub(super) const BLANK_RESULT: u8 = 0x03;

/// The `fX100` bit of an [MS-XLS] 2.5.217 `RkNumber`: divided by 100.
pub(super) const RK_X100: u32 = 0x01;
/// The `fInt` bit of an `RkNumber`: a signed 30-bit integer.
pub(super) const RK_INT: u32 = 0x02;

/// A Number as an `Xnum` ([MS-XLS] 2.5.342): never infinite, NaN,
/// subnormal or negative zero. Negative zero becomes zero, the same Number
/// (spec §9.2).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for NaN, an infinity or a subnormal number.
pub(crate) fn number(value: f64) -> Result<f64> {
    check_finite(value)?;
    check_normal(value, "which xls cannot store")?;
    Ok(if value == 0.0 { 0.0 } else { value })
}

/// `value` as an [MS-XLS] 2.5.217 `RkNumber`: an integer of 30 bits, the 30
/// high bits of a double, or 100 times the value as such an integer. `None`
/// if none reads back with the same bits.
pub(crate) fn rk_number(value: f64) -> Option<u32> {
    let int = |number: f64| {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "saturates, and an integer other than the number is refused"
        )]
        let int = number.round() as i32;
        (-(1 << 29)..1 << 29).contains(&int).then_some(int)
    };
    let same = |other: f64| other.to_bits() == value.to_bits();
    if let Some(n) = int(value).filter(|&n| same(f64::from(n))) {
        return Some(n.cast_unsigned() << 2 | RK_INT);
    }
    let bits = value.to_bits();
    if bits.trailing_zeros() >= 34 {
        return u32::try_from(bits >> 32).ok();
    }
    int(value * 100.0)
        .filter(|&n| same(f64::from(n) / 100.0))
        .map(|n| n.cast_unsigned() << 2 | RK_INT | RK_X100)
}

/// The `bBoolErr` of an Error Value ([MS-XLS] 2.5.10 Bes), after the common
/// rules of [`ErrorValue::for_writing`] (spec §5.1).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for a code that BIFF8 cannot store, such as
/// `#SPILL!`, or an [`ErrorValue::Other`] not shaped like a code.
pub(crate) fn error_code(value: &ErrorValue) -> Result<u8> {
    let value = value.for_writing()?;
    ERROR_CODES
        .iter()
        .find(|(known, _)| *known == value)
        .map(|&(_, code)| code)
        .ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidValue,
                format!("error value {} cannot be written to xls", value.code()),
            )
        })
}

/// The Error Value of an [MS-XLS] 2.5.198.2 `BErr`, the inverse of
/// [`error_code`].
pub(crate) fn error_value(code: u8) -> Option<ErrorValue> {
    ERROR_CODES
        .iter()
        .find(|&&(_, known)| known == code)
        .map(|(value, _)| value.clone())
}

/// The Cached Result of a Formula, checked (spec §5.2, §9.2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CachedResult<'a> {
    /// No result. xls has no form of its own for it: like the empty String
    /// it becomes the "blank string" of [MS-XLS] 2.5.133 (spec §9.2).
    Empty,
    /// A String, in a `String` record after the `Formula`; the empty String
    /// is a "blank string", as Excel writes `=""` (`formula-probes.xls`).
    String(&'a str),
    /// A Number checked by [`number`].
    Number(f64),
    Bool(bool),
    /// A `BErr` from [`error_code`].
    Error(u8),
}

/// A Cell with a Formula, as [`formula_records`] writes it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FormulaCell<'a> {
    pub(crate) row: u16,
    pub(crate) column: u16,
    pub(crate) xf: u16,
    pub(crate) result: CachedResult<'a>,
    /// The compiled Formula.
    pub(crate) rgce: &'a [u8],
    /// Its `RgbExtra` and the units of it, as [`with_rgb_extra`] takes
    /// them.
    pub(crate) extra: &'a [u8],
    pub(crate) units: &'a [Unit],
    /// Whether the cell format has a fill or center-across-selection
    /// alignment.
    pub(crate) fill: bool,
    /// Whether the Formula calls a volatile function (spec §9.2).
    pub(crate) always_calc: bool,
}

/// A header or value of an `RgbExtra`: a record goes on in a `Continue`
/// only between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unit {
    /// Where it ends in the `RgbExtra`.
    pub(crate) end: usize,
    /// The room a record must have to take it.
    pub(crate) space: usize,
}

/// The `rgce` of every Cell of an array Formula: a [MS-XLS] 2.5.198.58
/// `PtgExp` to its first Cell.
pub(crate) fn ptg_exp(row: u16, column: u16) -> [u8; 5] {
    let [r0, r1] = row.to_le_bytes();
    let [c0, c1] = column.to_le_bytes();
    [PTG_EXP, r0, r1, c0, c1]
}

/// [MS-XLS] 2.4.4 `Array`, after the `Formula` of the first Cell of `range`:
/// `ref`, `fAlwaysCalc`, 4 unused bytes and the `ArrayParsedFormula`
/// (2.5.198.1), with its `RgbExtra`. It never goes on in a `Continue`:
/// Excel does not open such a File, not even one it saved itself (spec §9.2).
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a range or a Formula beyond its field,
/// which the limits checked before prevent.
pub(crate) fn array_record(
    range: CellRange,
    rgce: &[u8],
    extra: &[u8],
    always_calc: bool,
) -> Result<Record> {
    let flags = if always_calc { ALWAYS_CALC } else { 0 };
    Ok(Record::new(kind::ARRAY)
        .u16(fit(range.first_row(), "rwFirst")?)
        .u16(fit(range.last_row(), "rwLast")?)
        .u8(fit(range.first_column(), "colFirst")?)
        .u8(fit(range.last_column(), "colLast")?)
        .u16(flags)
        .u32(0)
        .u16(fit(rgce.len(), "cce")?)
        .bytes(rgce)
        .bytes(extra))
}

/// The bytes of an [`array_record`] before its `rgce`.
pub(crate) const ARRAY_HEAD: usize = 14;

/// `record`, which ends with the `rgce` of a Formula, then its `RgbExtra`,
/// going on in `Continue` records. As Excel (array-constants.xls), a record
/// holds whole headers and values of the array constants, the `units`.
fn with_rgb_extra(mut record: Record, extra: &[u8], units: &[Unit]) -> Vec<Record> {
    let mut records = Vec::new();
    let mut start = 0;
    for &Unit { end, space } in units {
        // Excel keeps the record within 8,220 of the 8,224 it can hold.
        if record.data.len() + space > MAX_DATA - 4 {
            records.push(std::mem::replace(&mut record, Record::new(kind::CONTINUE)));
        }
        record = record.bytes(&extra[start..end]);
        start = end;
    }
    records.push(record);
    records
}

/// The records of a Cell with a Formula ([MS-XLS] 2.1.7.20.6 `FORMULA`):
/// `Formula`, then for a non-empty String result `String` and its
/// `Continue` records.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a Formula or a String longer than its
/// field, which the limits checked before prevent.
pub(crate) fn formula_records(cell: FormulaCell<'_>) -> Result<Vec<Record>> {
    let FormulaCell {
        row,
        column,
        xf,
        result,
        rgce,
        extra,
        units,
        fill,
        always_calc,
    } = cell;
    // [MS-XLS] 2.4.127 Formula: cell, val, flags, chn, then the
    // CellParsedFormula (2.5.198.3). Spec §9.2: `fClearErrors` always and
    // `fAlwaysCalc` with a volatile function, as Excel writes them.
    let mut flags = CLEAR_ERRORS;
    if fill {
        flags |= FILL;
    }
    if always_calc {
        flags |= ALWAYS_CALC;
    }
    // Spec §9.2: Excel writes `=""` as a blank string, without `String`.
    let result = match result {
        CachedResult::String("") => CachedResult::Empty,
        other => other,
    };
    let cce: u16 = fit(rgce.len(), "cce")?;
    let formula = Record::new(kind::FORMULA)
        .u16(row)
        .u16(column)
        .u16(xf)
        .bytes(&formula_value(result))
        .u16(flags)
        .u32(0)
        .u16(cce)
        .bytes(rgce);
    let mut records = with_rgb_extra(formula, extra, units);
    if let CachedResult::String(text) = result {
        records.extend(string_records(text)?);
    }
    Ok(records)
}

/// [MS-XLS] 2.5.133 `FormulaValue`: an `Xnum`, or a type in `byte1`, the
/// value in `byte3` and `fExprO` = 0xFFFF.
fn formula_value(result: CachedResult<'_>) -> [u8; 8] {
    let [expr_o_low, expr_o_high] = NOT_A_NUMBER;
    let typed = |kind: u8, value: u8| [kind, 0, value, 0, 0, 0, expr_o_low, expr_o_high];
    match result {
        CachedResult::Number(value) => value.to_le_bytes(),
        CachedResult::String(_) => typed(STRING_RESULT, 0),
        CachedResult::Bool(value) => typed(BOOL_RESULT, u8::from(value)),
        CachedResult::Error(code) => typed(ERROR_RESULT, code),
        CachedResult::Empty => typed(BLANK_RESULT, 0),
    }
}

/// [MS-XLS] 2.4.268 String with an `XLUnicodeString` (2.5.294), split
/// into `Continue` records when it is longer than a record. As in the SST
/// (spec §9.2) and in `CrErr` (2.4.64), each `Continue` starts with the
/// `fHighByte` of the string and splits only between characters.
fn string_records(text: &str) -> Result<Vec<Record>> {
    let chars = Chars::new(text);
    let width = chars.width();
    let high_byte = u8::from(chars.high_byte);
    let cch: u16 = fit(chars.count, "cch")?;
    let mut records = Vec::new();
    let mut record = Record::new(kind::STRING).u16(cch).u8(high_byte);
    for char in chars.bytes.chunks(width) {
        if record.data.len() + width > MAX_DATA {
            records.push(record);
            record = Record::new(kind::CONTINUE).u8(high_byte);
        }
        record = record.bytes(char);
    }
    records.push(record);
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    // [MS-XLS] 2.5.133 FormulaValue.
    #[test]
    fn formula_values() {
        assert_eq!(
            formula_value(CachedResult::Number(1.5)),
            1.5_f64.to_le_bytes()
        );
        assert_eq!(
            formula_value(CachedResult::String("x")),
            [0, 0, 0, 0, 0, 0, 0xFF, 0xFF]
        );
        assert_eq!(
            formula_value(CachedResult::Bool(true)),
            [1, 0, 1, 0, 0, 0, 0xFF, 0xFF]
        );
        assert_eq!(
            formula_value(CachedResult::Error(0x2A)),
            [2, 0, 0x2A, 0, 0, 0, 0xFF, 0xFF]
        );
        assert_eq!(
            formula_value(CachedResult::Empty),
            [3, 0, 0, 0, 0, 0, 0xFF, 0xFF]
        );
    }

    /// A Formula Cell at A1 with XF 0 and no flag.
    fn formula_cell<'a>(result: CachedResult<'a>, rgce: &'a [u8]) -> FormulaCell<'a> {
        FormulaCell {
            row: 0,
            column: 0,
            xf: 0,
            result,
            rgce,
            extra: &[],
            units: &[],
            fill: false,
            always_calc: false,
        }
    }

    // [MS-XLS] 2.4.127 Formula, with the String record of 2.4.268 after a
    // String result (spec §5.2: the empty String too).
    #[test]
    fn formula_record_layout() {
        let rgce = [0x1E, 0x01, 0x00];
        let records = formula_records(FormulaCell {
            row: 2,
            column: 3,
            xf: 15,
            ..formula_cell(CachedResult::Number(1.0), &rgce)
        })
        .unwrap();
        assert_eq!(records.len(), 1);
        let formula = &records[0];
        assert_eq!(formula.kind, kind::FORMULA);
        let mut expected = vec![2, 0, 3, 0, 15, 0];
        expected.extend(1.0_f64.to_le_bytes());
        // `fClearErrors` set, as in every Formula of formula-probes.xls.
        expected.extend([0x20, 0, 0, 0, 0, 0, 3, 0, 0x1E, 0x01, 0x00]);
        assert_eq!(formula.data, expected);
        let filled = formula_records(FormulaCell {
            fill: true,
            ..formula_cell(CachedResult::Empty, &rgce)
        })
        .unwrap();
        assert_eq!(&filled[0].data[14..16], &[0x24, 0]);
        // `fAlwaysCalc` for a volatile function, as `volatile-now`.
        let volatile = formula_records(FormulaCell {
            always_calc: true,
            ..formula_cell(CachedResult::Empty, &rgce)
        })
        .unwrap();
        assert_eq!(&volatile[0].data[14..16], &[0x21, 0]);
        // The empty String is a blank string without String record, as
        // Excel writes `=""`, the same as no result (spec §9.2).
        let empty = formula_records(formula_cell(CachedResult::String(""), &rgce)).unwrap();
        assert_eq!(empty.len(), 1);
        assert_eq!(&empty[0].data[6..14], &[3, 0, 0, 0, 0, 0, 0xFF, 0xFF]);
        assert_eq!(
            empty,
            formula_records(formula_cell(CachedResult::Empty, &rgce)).unwrap()
        );
        let text = formula_records(formula_cell(CachedResult::String("a\u{e8}"), &rgce)).unwrap();
        assert_eq!(text[1].data, [2, 0, 0, b'a', 0xE8]);
        let text = formula_records(formula_cell(CachedResult::String("a\u{20ac}"), &rgce)).unwrap();
        assert_eq!(text[1].data, [2, 0, 1, b'a', 0, 0xAC, 0x20]);
    }

    // [MS-XLS] 2.4.268 String and 2.1.4: a String of 32,767 characters
    // spans Continue records that repeat fHighByte and never split a
    // character (spec §9.2).
    #[test]
    fn long_strings_continue() {
        for (text, high, width) in [
            ("x".repeat(32_767), 0, 1),
            ("\u{20ac}".repeat(32_767), 1, 2),
        ] {
            let records = string_records(&text).unwrap();
            assert_eq!(records[0].kind, kind::STRING);
            assert!(records.len() > 1);
            assert!(records.iter().all(|record| record.data.len() <= MAX_DATA));
            assert!(
                records[1..]
                    .iter()
                    .all(|record| record.kind == kind::CONTINUE && record.data[0] == high)
            );
            let bytes: Vec<usize> = std::iter::once(records[0].data.len() - 3)
                .chain(records[1..].iter().map(|record| record.data.len() - 1))
                .collect();
            assert!(bytes.iter().all(|n| n % width == 0));
            assert_eq!(bytes.iter().sum::<usize>(), width * 32_767);
        }
    }

    // [MS-XLS] 2.5.342 Xnum.
    #[test]
    fn numbers_that_xnum_forbids() {
        for value in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            5e-324,
            f64::MIN_POSITIVE / 2.0,
        ] {
            assert_eq!(
                number(value).unwrap_err().kind(),
                ErrorKind::InvalidValue,
                "{value}"
            );
        }
        assert_eq!(number(-0.0).unwrap().to_bits(), 0.0_f64.to_bits());
        assert_eq!(number(f64::MIN_POSITIVE).unwrap(), f64::MIN_POSITIVE);
        assert_eq!(number(f64::MAX).unwrap(), f64::MAX);
    }

    // [MS-XLS] 2.5.10 Bes.
    #[test]
    fn error_codes() {
        let codes = [
            (ErrorValue::Null, 0x00),
            (ErrorValue::Div0, 0x07),
            (ErrorValue::Value, 0x0F),
            (ErrorValue::Ref, 0x17),
            (ErrorValue::Name, 0x1D),
            (ErrorValue::Num, 0x24),
            (ErrorValue::Na, 0x2A),
            (ErrorValue::GettingData, 0x2B),
        ];
        for (value, code) in codes {
            assert_eq!(error_code(&value).unwrap(), code);
        }
        assert_eq!(error_code(&ErrorValue::Other("#N/A".into())).unwrap(), 0x2A);
        for value in [
            ErrorValue::Spill,
            ErrorValue::Other("#NEW!".into()),
            ErrorValue::Other(String::new()),
            ErrorValue::Other("abc".into()),
        ] {
            assert_eq!(
                error_code(&value).unwrap_err().kind(),
                ErrorKind::InvalidValue
            );
        }
    }
}
