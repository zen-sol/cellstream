//! Formulas: the format-neutral AST (ADR 0004), the parser of the Canonical
//! Formula Syntax and its emitter (spec §4.4, §5.2).

pub(crate) mod ast;
mod emit;
#[rustfmt::skip]
mod functions;
mod parser;
#[cfg(test)]
mod tests;

use self::ast::{Argument, Constant, Expr, Formula, Name, OperandKind, Reference, Scope, Sheets};
use crate::{Error, ErrorKind, Result};

/// The prefix a file gives a future function ([MS-XLSX] 2.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prefix {
    /// No prefix: the function is in the file as named.
    None,
    /// `_xlfn.`
    Xlfn,
    /// `_xlfn._xlws.`
    XlfnXlws,
}

/// The entry of the future function table for `upper`, an uppercase name
/// without prefix.
fn future_function(upper: &str) -> Option<&'static (&'static str, Prefix)> {
    functions::FUTURE
        .binary_search_by(|(name, _)| (*name).cmp(upper))
        .ok()
        .and_then(|index| functions::FUTURE.get(index))
}

/// The most UTF-16 code units of a Formula after its `=`, of a text constant
/// in it and of the arguments of a call (spec §9.1, "Excel specifications and
/// limits").
const MAX_FORMULA_UNITS: usize = 8_192;
const MAX_TEXT_CONSTANT_UNITS: usize = 255;
const MAX_ARGUMENTS: usize = 255;

/// The text of `<f>` and the Sheets cited by `text`, a Formula in
/// Canonical Formula Syntax
/// (spec §5.2, §9.1).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for text outside the grammar, a reference to
/// another Workbook or a structured reference; [`ErrorKind::LimitExceeded`]
/// beyond the limits of Excel: 8,192 characters, 64 levels of nesting, 255
/// arguments, text constants of 255 characters.
pub(crate) fn xlsx_text(text: &str) -> Result<XlsxFormula> {
    let formula = parse(text)?;
    walk(&formula.expr, &mut |kind| match kind {
        OperandKind::Call(call) if call.args.len() > MAX_ARGUMENTS => Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("{} has more than the 255 arguments of Excel", call.name),
        )),
        _ => Ok(()),
    })?;
    Ok(XlsxFormula {
        text: emit::xlsx(&formula),
        sheets: cited_sheets(&formula),
    })
}

/// Parses `text`, a Formula in Canonical Formula Syntax, with the checks
/// every File Format shares (spec §5.2).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for text outside the grammar, a reference to
/// another Workbook or a structured reference; [`ErrorKind::LimitExceeded`]
/// beyond 8,192 characters, 64 levels of nesting or for a text constant of
/// more than 255 characters.
pub(crate) fn parse(text: &str) -> Result<Formula> {
    // Spec §5.2: checked before parsing, so the tree never grows with a
    // longer text, whatever the File Format.
    let body = text.strip_prefix('=').unwrap_or(text);
    if body.encode_utf16().count() > MAX_FORMULA_UNITS {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            "formula longer than the 8,192 characters of Excel",
        ));
    }
    let formula = parser::parse(text)?;
    check_common(&formula)?;
    walk(&formula.expr, &mut |kind| match kind {
        OperandKind::Reference(Reference {
            sheets: Some(Sheets {
                workbook: Some(_), ..
            }),
            ..
        })
        | OperandKind::Name(Name {
            scope:
                Scope::Book(_)
                | Scope::Sheet(Sheets {
                    workbook: Some(_), ..
                }),
            ..
        }) => Err(Error::new(
            ErrorKind::InvalidValue,
            "a formula cannot refer to another Workbook: the Workbook has no external links",
        )),
        OperandKind::StructuredReference(_) => Err(Error::new(
            ErrorKind::InvalidValue,
            "a formula cannot hold a structured reference: the Workbook has no tables",
        )),
        _ => Ok(()),
    })?;
    Ok(formula)
}

/// A Formula ready for `<f>`.
pub(crate) struct XlsxFormula {
    /// The text of `<f>`.
    pub(crate) text: String,
    /// The Sheets it cites, possibly repeated, to check at `finish` (spec
    /// §5.2).
    pub(crate) sheets: Vec<String>,
}

/// The names of the Sheets of this Workbook that `formula` cites: both ends
/// of a 3D reference, and the Sheet of a Sheet-scoped name.
pub(crate) fn cited_sheets(formula: &Formula) -> Vec<String> {
    let mut sheets = Vec::new();
    let mut add = |prefix: &Sheets| {
        if prefix.workbook.is_none() {
            sheets.push(prefix.first.clone());
            sheets.extend(prefix.last.clone());
        }
    };
    let _ = walk(&formula.expr, &mut |kind| {
        match kind {
            OperandKind::Reference(Reference {
                sheets: Some(prefix),
                ..
            })
            | OperandKind::Name(Name {
                scope: Scope::Sheet(prefix),
                ..
            }) => add(prefix),
            _ => {}
        }
        Ok(())
    });
    sheets
}

/// The limits every File Format shares (spec §5.2): text constants of at
/// most 255 characters.
fn check_common(formula: &Formula) -> Result<()> {
    let long = |text: &str| text.encode_utf16().count() > MAX_TEXT_CONSTANT_UNITS;
    walk(&formula.expr, &mut |kind| {
        let too_long = match kind {
            OperandKind::Constant(Constant::Text(text)) => long(text),
            OperandKind::Array(rows) => rows
                .iter()
                .flatten()
                .any(|value| matches!(value, Constant::Text(text) if long(text))),
            _ => false,
        };
        if too_long {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "text constant longer than the 255 characters a formula allows",
            ));
        }
        Ok(())
    })
}

/// Calls `visit` on every operand of `expr`, depth first.
pub(crate) fn walk(expr: &Expr, visit: &mut impl FnMut(&OperandKind) -> Result<()>) -> Result<()> {
    match expr {
        Expr::Operand(operand) => {
            visit(&operand.kind)?;
            match &operand.kind {
                OperandKind::Paren(inner) => walk(inner, visit),
                OperandKind::Call(call) => {
                    call.args.iter().try_for_each(|argument| match argument {
                        Argument::Expr(inner) => walk(inner, visit),
                        Argument::Empty(_) => Ok(()),
                    })
                }
                _ => Ok(()),
            }
        }
        Expr::Prefix { expr, .. } | Expr::Percent { expr, .. } => walk(expr, visit),
        Expr::Infix { first, rest } => {
            walk(first, visit)?;
            rest.iter()
                .try_for_each(|(_, operand)| walk(operand, visit))
        }
    }
}
