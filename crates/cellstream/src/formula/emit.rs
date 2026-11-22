//! The text of a Formula: in Canonical Formula Syntax (spec §5.2), as the
//! parser reads it, or as xlsx stores it in `<f>` (spec §9.1). Both keep the
//! whitespace, uppercase function names and references, and write Numbers in
//! the shortest form that reads back identical.

use std::fmt::Write as _;

use super::ast::{
    Area, Argument, Call, CellRef, Column, Constant, Expr, Formula, Name, OperandKind, PrefixOp,
    Reference, Row, Scope, Sheets,
};
use super::{Prefix, future_function};
use crate::number_text::number_text;

/// The prefix of a `LET` or `LAMBDA` parameter in xlsx, as [MS-XLSX] 2.2.2
/// `parameter-name` writes it. Excel opens it without repair, while it
/// repairs `_xlpm.`, which it writes itself only with a `calcFeatures`
/// declaration (spec §9.1, checklist of phase 3).
const PARAMETER_PREFIX: &str = "xlpm.";

/// The Formula with its leading `=`.
pub(crate) fn canonical(formula: &Formula) -> String {
    let mut emitter = Emitter {
        out: String::from("="),
        xlsx: false,
        parameters: Vec::new(),
    };
    emitter.expr(&formula.expr);
    emitter.out
}

/// The text of `<f>` in xlsx (spec §9.1): without `=`, with the prefixes of
/// the future function table ([MS-XLSX] 2.2.3) and `xlpm.` on the
/// parameters of `LET` and `LAMBDA` where they are in scope.
pub(crate) fn xlsx(formula: &Formula) -> String {
    let mut emitter = Emitter {
        out: String::new(),
        xlsx: true,
        parameters: Vec::new(),
    };
    emitter.expr(&formula.expr);
    emitter.out
}

struct Emitter {
    out: String,
    xlsx: bool,
    /// The `LET` and `LAMBDA` parameters in scope, uppercase: names ignore
    /// case.
    parameters: Vec<String>,
}

impl Emitter {
    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Operand(operand) => {
                self.out.push_str(&operand.before);
                self.kind(&operand.kind);
                self.out.push_str(&operand.after);
            }
            Expr::Prefix { ops, expr } => {
                for (space, op) in ops {
                    self.out.push_str(space);
                    self.out.push(match op {
                        PrefixOp::Plus => '+',
                        PrefixOp::Minus => '-',
                    });
                }
                self.expr(expr);
            }
            Expr::Percent { expr, spaces } => {
                self.expr(expr);
                for space in spaces {
                    self.out.push('%');
                    self.out.push_str(space);
                }
            }
            Expr::Infix { first, rest } => {
                self.expr(first);
                for (op, operand) in rest {
                    self.out.push_str(op.text());
                    self.expr(operand);
                }
            }
        }
    }

    fn kind(&mut self, kind: &OperandKind) {
        match kind {
            OperandKind::Constant(value) => constant(&mut self.out, value),
            OperandKind::Array(rows) => {
                let out = &mut self.out;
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
            OperandKind::Reference(reference_) => reference(&mut self.out, reference_),
            OperandKind::Name(name_) => {
                let parameter = self.xlsx
                    && name_.scope == Scope::Workbook
                    && self.parameters.contains(&name_.text.to_uppercase());
                if parameter {
                    self.out.push_str(PARAMETER_PREFIX);
                }
                name(&mut self.out, name_);
            }
            OperandKind::StructuredReference(text) => self.out.push_str(text),
            OperandKind::Paren(inner) => {
                self.out.push('(');
                self.expr(inner);
                self.out.push(')');
            }
            OperandKind::Call(call) => self.call(call),
            OperandKind::Spill(inner) => {
                self.kind(inner);
                self.out.push('#');
            }
            OperandKind::Single(inner) => {
                self.out.push('@');
                self.expr(inner);
            }
        }
    }

    fn call(&mut self, call: &Call) {
        if self.xlsx
            && let Some(&(_, prefix)) = future_function(&call.name)
        {
            self.out.push_str(match prefix {
                Prefix::None => "",
                Prefix::Xlfn => "_xlfn.",
                Prefix::XlfnXlws => "_xlfn._xlws.",
            });
        }
        self.out.push_str(&call.name);
        self.out.push('(');
        if call.args.is_empty() {
            self.out.push_str(&call.space);
        }
        // The parser checked that the parameters are names (spec §5.2). A
        // `LET` parameter is in scope after its value, a `LAMBDA` parameter
        // in the body.
        let scoped = self.parameters.len();
        let last = call.args.len().saturating_sub(1);
        let mut pending = None;
        for (i, argument) in call.args.iter().enumerate() {
            if i > 0 {
                self.out.push(',');
            }
            let is_parameter = match call.name.as_str() {
                "LET" => i % 2 == 0 && i < last,
                "LAMBDA" => i < last,
                _ => false,
            };
            match argument {
                Argument::Empty(space) => self.out.push_str(space),
                Argument::Expr(inner) => match parameter_name(inner).filter(|_| is_parameter) {
                    Some(text) => {
                        self.parameter(inner);
                        if call.name == "LET" {
                            pending = Some(text);
                        } else {
                            self.parameters.push(text);
                        }
                    }
                    None => self.expr(inner),
                },
            }
            if i % 2 == 1
                && let Some(text) = pending.take()
            {
                self.parameters.push(text);
            }
        }
        self.parameters.truncate(scoped);
        self.out.push(')');
    }
}

impl Emitter {
    /// A parameter where it is declared, with its prefix in xlsx.
    fn parameter(&mut self, expr: &Expr) {
        if let Expr::Operand(operand) = expr
            && let OperandKind::Name(name) = &operand.kind
            && self.xlsx
        {
            self.out.push_str(&operand.before);
            self.out.push_str(PARAMETER_PREFIX);
            self.out.push_str(&name.text);
            self.out.push_str(&operand.after);
        } else {
            self.expr(expr);
        }
    }
}

/// The uppercase name of a parameter: a plain name.
fn parameter_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Operand(operand) => match &operand.kind {
            OperandKind::Name(name) if name.scope == Scope::Workbook => {
                Some(name.text.to_uppercase())
            }
            _ => None,
        },
        _ => None,
    }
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
