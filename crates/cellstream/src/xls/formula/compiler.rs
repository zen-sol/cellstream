//! The compiler of xls Formulas (spec §9.2): a Formula in Canonical Formula
//! Syntax to the `Rgce` of a `CellParsedFormula` ([MS-XLS] 2.5.198.3), the
//! Ptg tokens in reverse Polish order, in the form Excel writes.

use crate::formula::ast::{Constant, Expr, InfixOp, OperandKind, PrefixOp};
use crate::formula::parse;
use crate::xls::cell::{error_code, number};
use crate::xls::record::Chars;
use crate::{Error, ErrorKind, Result};

/// The first byte of each Ptg ([MS-XLS] 2.5.198.25).
mod ptg {
    /// 2.5.198.26 `PtgAdd`.
    pub(super) const ADD: u8 = 0x03;
    /// 2.5.198.97 `PtgSub`.
    pub(super) const SUB: u8 = 0x04;
    /// 2.5.198.75 `PtgMul`.
    pub(super) const MUL: u8 = 0x05;
    /// 2.5.198.45 `PtgDiv`.
    pub(super) const DIV: u8 = 0x06;
    /// 2.5.198.82 `PtgPower`.
    pub(super) const POWER: u8 = 0x07;
    /// 2.5.198.43 `PtgConcat`.
    pub(super) const CONCAT: u8 = 0x08;
    /// 2.5.198.69 `PtgLt`.
    pub(super) const LT: u8 = 0x09;
    /// 2.5.198.68 `PtgLe`.
    pub(super) const LE: u8 = 0x0A;
    /// 2.5.198.48 `PtgEq`.
    pub(super) const EQ: u8 = 0x0B;
    /// 2.5.198.63 `PtgGe`.
    pub(super) const GE: u8 = 0x0C;
    /// 2.5.198.64 `PtgGt`.
    pub(super) const GT: u8 = 0x0D;
    /// 2.5.198.78 `PtgNe`.
    pub(super) const NE: u8 = 0x0E;
    /// 2.5.198.93 `PtgUplus`.
    pub(super) const UPLUS: u8 = 0x12;
    /// 2.5.198.92 `PtgUminus`.
    pub(super) const UMINUS: u8 = 0x13;
    /// 2.5.198.81 `PtgPercent`.
    pub(super) const PERCENT: u8 = 0x14;
    /// 2.5.198.80 `PtgParen`.
    pub(super) const PAREN: u8 = 0x15;
    /// 2.5.198.88 `PtgStr`.
    pub(super) const STR: u8 = 0x17;
    /// 2.5.198.50 `PtgErr`.
    pub(super) const ERR: u8 = 0x1C;
    /// 2.5.198.41 `PtgBool`.
    pub(super) const BOOL: u8 = 0x1D;
    /// 2.5.198.65 `PtgInt`.
    pub(super) const INT: u8 = 0x1E;
    /// 2.5.198.79 `PtgNum`.
    pub(super) const NUM: u8 = 0x1F;
}

/// A compiled Formula.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::xls) struct Compiled {
    /// The `rgce` of the `CellParsedFormula`.
    pub(in crate::xls) rgce: Vec<u8>,
}

/// Compiles `text`, a Formula in Canonical Formula Syntax.
///
/// # Errors
///
/// The errors of [`parse`]; [`ErrorKind::InvalidValue`] for what xls cannot
/// hold (spec §9.2): a defined name, an array constant, a subnormal Number.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the writer uses it from sub-part 3.9b")
)]
pub(in crate::xls) fn compile(text: &str) -> Result<Compiled> {
    let formula = parse(text)?;
    let mut compiler = Compiler { rgce: Vec::new() };
    compiler.expr(&formula.expr)?;
    Ok(Compiled {
        rgce: compiler.rgce,
    })
}

struct Compiler {
    rgce: Vec<u8>,
}

impl Compiler {
    fn expr(&mut self, expr: &Expr) -> Result<()> {
        match expr {
            Expr::Operand(operand) => self.operand(&operand.kind),
            // [MS-XLS] 2.5.198.104 `unary-expression`: the operand, then the
            // operator.
            Expr::Prefix { op, expr, .. } => {
                self.expr(expr)?;
                self.rgce.push(match op {
                    PrefixOp::Plus => ptg::UPLUS,
                    PrefixOp::Minus => ptg::UMINUS,
                });
                Ok(())
            }
            Expr::Percent { expr, .. } => {
                self.expr(expr)?;
                self.rgce.push(ptg::PERCENT);
                Ok(())
            }
            // `binary-value-expression`: both operands, then the operator;
            // a chain of the same precedence goes left to right.
            Expr::Infix { first, rest } => {
                self.expr(first)?;
                for (op, operand) in rest {
                    self.expr(operand)?;
                    self.rgce.push(value_operator(*op)?);
                }
                Ok(())
            }
        }
    }

    fn operand(&mut self, kind: &OperandKind) -> Result<()> {
        match kind {
            OperandKind::Constant(constant) => self.constant(constant),
            OperandKind::Array(_) => Err(Error::new(
                ErrorKind::InvalidValue,
                "a formula in xls cannot hold an array constant",
            )),
            OperandKind::Name(name) => Err(Error::new(
                ErrorKind::InvalidValue,
                format!(
                    "a formula in xls cannot use the name {}: the Workbook has no defined names",
                    name.text
                ),
            )),
            OperandKind::StructuredReference(_) => Err(Error::new(
                ErrorKind::InvalidValue,
                "a formula cannot hold a structured reference: the Workbook has no tables",
            )),
            OperandKind::Reference(_) => Err(not_yet("references")),
            // Spec §9.2: a PtgParen for every parenthesis, as Excel writes.
            OperandKind::Paren(inner) => {
                self.expr(inner)?;
                self.rgce.push(ptg::PAREN);
                Ok(())
            }
            OperandKind::Call(_) => Err(not_yet("functions")),
        }
    }

    fn constant(&mut self, constant: &Constant) -> Result<()> {
        match constant {
            Constant::Number(value) => {
                let value = number(*value)?;
                // [MS-XLS] 2.5.198.65 PtgInt: Excel writes the integers it
                // can hold this way; 2.5.198.79 PtgNum: any other Xnum.
                if let Some(integer) = small_integer(value) {
                    self.rgce.push(ptg::INT);
                    self.rgce.extend(integer.to_le_bytes());
                } else {
                    self.rgce.push(ptg::NUM);
                    self.rgce.extend(value.to_le_bytes());
                }
            }
            // 2.5.198.88 PtgStr: a ShortXLUnicodeString (2.5.240), one byte
            // per character when they all fit, as Excel writes it.
            Constant::Text(text) => {
                let chars = Chars::new(text);
                // `parse` keeps text constants within 255 units (spec §5.2).
                let count = u8::try_from(chars.count).map_err(|_| {
                    Error::new(
                        ErrorKind::LimitExceeded,
                        "text constant longer than the 255 characters a formula allows",
                    )
                })?;
                self.rgce
                    .extend([ptg::STR, count, u8::from(chars.high_byte)]);
                self.rgce.extend(chars.bytes);
            }
            // 2.5.198.41 PtgBool.
            Constant::Bool(value) => self.rgce.extend([ptg::BOOL, u8::from(*value)]),
            // 2.5.198.50 PtgErr: a BErr.
            Constant::Error(value) => {
                let code = error_code(value)?;
                self.rgce.extend([ptg::ERR, code]);
            }
        }
        Ok(())
    }
}

/// The Ptg of a value operator ([MS-XLS] 2.5.198.104
/// `binary-value-operator`).
fn value_operator(op: InfixOp) -> Result<u8> {
    Ok(match op {
        InfixOp::Power => ptg::POWER,
        InfixOp::Multiply => ptg::MUL,
        InfixOp::Divide => ptg::DIV,
        InfixOp::Add => ptg::ADD,
        InfixOp::Subtract => ptg::SUB,
        InfixOp::Concat => ptg::CONCAT,
        InfixOp::Equal => ptg::EQ,
        InfixOp::NotEqual => ptg::NE,
        InfixOp::Less => ptg::LT,
        InfixOp::LessEqual => ptg::LE,
        InfixOp::Greater => ptg::GT,
        InfixOp::GreaterEqual => ptg::GE,
        InfixOp::Range | InfixOp::Union | InfixOp::Intersection => {
            return Err(not_yet("reference operators"));
        }
    })
}

/// `value` as an integer from 0 to 65,535, if it is one.
fn small_integer(value: f64) -> Option<u16> {
    if value.fract() != 0.0 || !(0.0..=f64::from(u16::MAX)).contains(&value) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an integer from 0 to 65,535"
    )]
    Some(value as u16)
}

/// The error for what a later sub-part of 3.7 compiles.
fn not_yet(what: &str) -> Error {
    Error::new(
        ErrorKind::InvalidValue,
        format!("the xls compiler does not handle {what} yet"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `rgce` of `text`, which must compile.
    fn rgce(text: &str) -> Vec<u8> {
        match compile(text) {
            Ok(compiled) => compiled.rgce,
            Err(error) => panic!("{text:?} should compile: {error}"),
        }
    }

    fn rejects(text: &str) -> Error {
        match compile(text) {
            Ok(compiled) => panic!("{text:?} should not compile, got {compiled:?}"),
            Err(error) => error,
        }
    }

    // [MS-XLS] 2.5.198.65 PtgInt and 2.5.198.79 PtgNum, with the bytes of
    // formula-probes.xls (`const-int-big`, `const-num`).
    #[test]
    fn numbers() {
        assert_eq!(rgce("=0"), [0x1E, 0, 0]);
        assert_eq!(rgce("=1"), [0x1E, 1, 0]);
        assert_eq!(rgce("=65535"), [0x1E, 0xFF, 0xFF]);
        assert_eq!(rgce("=1.5E3"), [0x1E, 0xDC, 0x05]);
        assert_eq!(rgce("=65536"), [0x1F, 0, 0, 0, 0, 0, 0, 0xF0, 0x40]);
        assert_eq!(rgce("=0.5"), [0x1F, 0, 0, 0, 0, 0, 0, 0xE0, 0x3F]);
    }

    // Spec §9.2: xls cannot store a subnormal Number, in a Formula too.
    #[test]
    fn a_subnormal_number_is_refused() {
        let error = rejects("=1E-310");
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("subnormal"), "{error}");
    }

    // [MS-XLS] 2.5.198.88 PtgStr: compressed when every unit fits a byte,
    // as in `op-concat` (`"abc"`), `result-empty-string` and
    // `result-long-wide` (`"€"`) of formula-probes.xls.
    #[test]
    fn text() {
        assert_eq!(rgce("=\"abc\""), [0x17, 3, 0, b'a', b'b', b'c']);
        assert_eq!(rgce("=\"\""), [0x17, 0, 0]);
        assert_eq!(rgce("=\"€\""), [0x17, 1, 1, 0xAC, 0x20]);
        assert_eq!(rgce("=\"a\"\"b\""), [0x17, 3, 0, b'a', b'"', b'b']);
        let long = format!("=\"{}\"", "€".repeat(255));
        assert_eq!(rgce(&long)[..3], [0x17, 255, 1]);
        assert_eq!(rgce(&long).len(), 3 + 2 * 255);
    }

    // [MS-XLS] 2.5.198.41 PtgBool and 2.5.198.50 PtgErr (`const-bool`,
    // `const-error`).
    #[test]
    fn booleans_and_errors() {
        assert_eq!(rgce("=TRUE"), [0x1D, 1]);
        assert_eq!(rgce("=false"), [0x1D, 0]);
        assert_eq!(rgce("=#N/A"), [0x1C, 0x2A]);
        assert_eq!(rgce("=#NULL!"), [0x1C, 0x00]);
        assert_eq!(rgce("=#GETTING_DATA"), [0x1C, 0x2B]);
    }

    // [MS-XLS] 2.5.198.104 `unary-expression` and `binary-value-expression`
    // in reverse Polish order, with the bytes of formula-probes.xls
    // (`op-unary`, `op-percent`, `op-plus`, `op-concat`, `op-compare`,
    // `const-int`).
    #[test]
    fn value_operators() {
        assert_eq!(rgce("=1+65535"), [0x1E, 1, 0, 0x1E, 0xFF, 0xFF, 0x03]);
        // The prefix operators bind tighter than `^` (ECMA-376-1 §18.17.2.2).
        assert_eq!(rgce("=-1^2"), [0x1E, 1, 0, 0x13, 0x1E, 2, 0, 0x07]);
        assert_eq!(rgce("=1%"), [0x1E, 1, 0, 0x14]);
        assert_eq!(rgce("=+1"), [0x1E, 1, 0, 0x12]);
        assert_eq!(rgce("=\"a\"&1"), [0x17, 1, 0, b'a', 0x1E, 1, 0, 0x08]);
        assert_eq!(
            rgce("=1-2-3"),
            [0x1E, 1, 0, 0x1E, 2, 0, 0x04, 0x1E, 3, 0, 0x04]
        );
        assert_eq!(
            rgce("=1+2*3"),
            [0x1E, 1, 0, 0x1E, 2, 0, 0x1E, 3, 0, 0x05, 0x03]
        );
        assert_eq!(rgce("=1/2"), [0x1E, 1, 0, 0x1E, 2, 0, 0x06]);
        for (op, ptg) in [
            ("<", 0x09),
            ("<=", 0x0A),
            ("=", 0x0B),
            (">=", 0x0C),
            (">", 0x0D),
            ("<>", 0x0E),
        ] {
            assert_eq!(
                rgce(&format!("=1{op}2")),
                [0x1E, 1, 0, 0x1E, 2, 0, ptg],
                "{op}"
            );
        }
    }

    // Spec §9.2: a PtgParen (2.5.198.80) for every parenthesis, even a
    // redundant one, so that reading the file back gives them again.
    #[test]
    fn parentheses() {
        assert_eq!(
            rgce("=(1+2)*3"),
            [0x1E, 1, 0, 0x1E, 2, 0, 0x03, 0x15, 0x1E, 3, 0, 0x05]
        );
        assert_eq!(rgce("=((1))"), [0x1E, 1, 0, 0x15, 0x15]);
        assert_eq!(rgce("=-(1)%"), [0x1E, 1, 0, 0x15, 0x13, 0x14]);
    }

    // Spec §9.2: what the xls compiler refuses, besides the common checks.
    #[test]
    fn refusals() {
        let error = rejects("={1,2}");
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("array constant"), "{error}");
        let error = rejects("=Total");
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("name Total"), "{error}");
        // The common checks of spec §5.2.
        assert_eq!(
            rejects(&format!("=\"{}\"", "x".repeat(256))).kind(),
            ErrorKind::LimitExceeded
        );
        assert_eq!(rejects("=[1]Sheet1!A1").kind(), ErrorKind::InvalidValue);
        assert_eq!(rejects("=1 +").kind(), ErrorKind::InvalidValue);
    }
}
