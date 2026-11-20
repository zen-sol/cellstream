//! The text of a Formula in Canonical Formula Syntax (spec §5.2): what the
//! parser reads, written back with its whitespace, uppercase function names
//! and references, and Numbers in the shortest form that reads back
//! identical.

use std::fmt::Write as _;

use super::ast::{
    Area, Argument, Call, CellRef, Column, Constant, Expr, Formula, Name, OperandKind, PrefixOp,
    Reference, Row, Scope, Sheets,
};
use crate::number_text::number_text;

/// The Formula with its leading `=`.
pub(crate) fn canonical(formula: &Formula) -> String {
    let mut out = String::from("=");
    expr(&mut out, &formula.expr);
    out
}

pub(crate) fn expr(out: &mut String, expr_: &Expr) {
    match expr_ {
        Expr::Operand(operand) => {
            out.push_str(&operand.before);
            kind(out, &operand.kind);
            out.push_str(&operand.after);
        }
        Expr::Prefix {
            space,
            op,
            expr: inner,
        } => {
            out.push_str(space);
            out.push(match op {
                PrefixOp::Plus => '+',
                PrefixOp::Minus => '-',
            });
            expr(out, inner);
        }
        Expr::Percent { expr: inner, space } => {
            expr(out, inner);
            out.push('%');
            out.push_str(space);
        }
        Expr::Infix { first, rest } => {
            expr(out, first);
            for (op, operand) in rest {
                out.push_str(op.text());
                expr(out, operand);
            }
        }
    }
}

fn kind(out: &mut String, kind: &OperandKind) {
    match kind {
        OperandKind::Constant(value) => constant(out, value),
        OperandKind::Array(rows) => {
            out.push('{');
            for (r, row) in rows.iter().enumerate() {
                if r > 0 {
                    out.push(';');
                }
                for (c, value) in row.iter().enumerate() {
                    if c > 0 {
                        out.push(',');
                    }
                    constant(out, value);
                }
            }
            out.push('}');
        }
        OperandKind::Reference(reference_) => reference(out, reference_),
        OperandKind::Name(name_) => name(out, name_),
        OperandKind::StructuredReference(text) => out.push_str(text),
        OperandKind::Paren(inner) => {
            out.push('(');
            expr(out, inner);
            out.push(')');
        }
        OperandKind::Call(call_) => call(out, call_, &call_.name),
    }
}

/// A call under `name`, which lets the xlsx emitter add a prefix.
pub(crate) fn call(out: &mut String, call: &Call, name: &str) {
    out.push_str(name);
    out.push('(');
    if call.args.is_empty() {
        out.push_str(&call.space);
    }
    for (i, argument) in call.args.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match argument {
            Argument::Empty(space) => out.push_str(space),
            Argument::Expr(inner) => expr(out, inner),
        }
    }
    out.push(')');
}

fn constant(out: &mut String, value: &Constant) {
    match value {
        Constant::Number(number) => out.push_str(&number_text(*number)),
        Constant::Text(text) => {
            out.push('"');
            out.push_str(&text.replace('"', "\"\""));
            out.push('"');
        }
        Constant::Bool(true) => out.push_str("TRUE"),
        Constant::Bool(false) => out.push_str("FALSE"),
        Constant::Error(code) => out.push_str(code.code()),
    }
}

fn reference(out: &mut String, reference: &Reference) {
    if let Some(prefix) = &reference.sheets {
        sheets(out, prefix);
    }
    match reference.area {
        Area::Cell(at) => cell(out, at),
        Area::Cells(first, last) => {
            cell(out, first);
            out.push(':');
            cell(out, last);
        }
        Area::Columns(first, last) => {
            column(out, first);
            out.push(':');
            column(out, last);
        }
        Area::Rows(first, last) => {
            row(out, first);
            out.push(':');
            row(out, last);
        }
        Area::Error => out.push_str("#REF!"),
    }
}

/// The prefix with its `!`.
fn sheets(out: &mut String, sheets: &Sheets) {
    let quote = if sheets.quoted { "'" } else { "" };
    out.push_str(quote);
    if let Some(workbook) = sheets.workbook {
        let _ = write!(out, "[{workbook}]");
    }
    let escape = |name: &str| {
        if sheets.quoted {
            name.replace('\'', "''")
        } else {
            name.to_owned()
        }
    };
    out.push_str(&escape(&sheets.first));
    if let Some(last) = &sheets.last {
        out.push(':');
        out.push_str(&escape(last));
    }
    out.push_str(quote);
    out.push('!');
}

fn name(out: &mut String, name: &Name) {
    match &name.scope {
        Scope::Workbook => {}
        Scope::Sheet(prefix) => sheets(out, prefix),
        Scope::Book(workbook) => {
            let _ = write!(out, "[{workbook}]!");
        }
    }
    out.push_str(&name.text);
}

fn cell(out: &mut String, at: CellRef) {
    column(out, at.column);
    row(out, at.row);
}

fn column(out: &mut String, column: Column) {
    if column.absolute {
        out.push('$');
    }
    out.push_str(&crate::error::column_name(column.index));
}

fn row(out: &mut String, row: Row) {
    if row.absolute {
        out.push('$');
    }
    let _ = write!(out, "{}", u64::from(row.index) + 1);
}
