//! The text of a Formula: in Canonical Formula Syntax (spec §5.2), as the
//! parser reads it, or as xlsx stores it in `<f>` (spec §9.1). Both keep the
//! whitespace, uppercase function names and references, and write Numbers in
//! the shortest form that reads back identical.

use std::fmt::Write as _;

use super::ast::{
    Area, Argument, Call, CellRef, Column, Constant, Expr, Formula, InfixOp, Name, OperandKind,
    PrefixOp, Reference, Row, Scope, Sheets,
};
use super::scope::{self, Arguments, Parameters};
use super::{
    ANCHOR_ARRAY, COM_MICROSOFT, FunctionPrefix, LONG_TEXT, MAX_TEXT_CONSTANT_UNITS, SINGLE,
    future_function, is_listed_function, ods_function_name, strip_prefix_ignore_case,
};
use crate::number_text::number_text;

/// The Formula with its leading `=`.
pub(crate) fn canonical(formula: &Formula) -> String {
    emit(formula, "=", Dialect::Canonical)
}

/// The text of `<f>` in xlsx (spec §9.1): without `=`, with the prefixes of
/// the future function table ([MS-XLSX] 2.2.3) and `_xlpm.` on the
/// parameters of `LET` and `LAMBDA` where they are in scope.
pub(crate) fn xlsx(formula: &Formula) -> String {
    emit(formula, "", Dialect::Xlsx)
}

/// The value of `table:formula` in ods (spec §9.3): OpenFormula (ODF 1.4
/// Part 4) after `of:=`.
pub(crate) fn ods(formula: &Formula) -> String {
    emit(formula, "of:=", Dialect::Ods)
}

fn emit(formula: &Formula, start: &str, dialect: Dialect) -> String {
    let mut emitter = Emitter {
        out: String::from(start),
        dialect,
        parameters: Parameters::default(),
    };
    emitter.expr(&formula.expr);
    emitter.out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Canonical,
    Xlsx,
    Ods,
}

impl Dialect {
    /// The prefix of the parameters of `LET` and `LAMBDA`.
    fn parameter_prefix(self) -> Option<&'static str> {
        match self {
            Self::Canonical => None,
            Self::Xlsx | Self::Ods => Some(scope::PREFIX),
        }
    }

    /// The text of an infix operator; OpenFormula writes the union `~` and
    /// the intersection `!` (ODF 1.4 Part 4 §6.4.12, §6.4.13).
    fn infix(self, op: InfixOp) -> &'static str {
        match (self, op) {
            (Self::Ods, InfixOp::Union) => "~",
            (Self::Ods, InfixOp::Intersection) => "!",
            _ => op.text(),
        }
    }

    /// The separator of the arguments of a call and of the columns of an
    /// array.
    fn list_separator(self) -> char {
        if self == Self::Ods { ';' } else { ',' }
    }

    /// The separator of the rows of an array.
    fn row_separator(self) -> char {
        if self == Self::Ods { '|' } else { ';' }
    }

    /// Whitespace; OpenFormula has LF where the Canonical Formula Syntax has
    /// CR LF (ODF 1.4 Part 4 §5.14).
    fn space(self, out: &mut String, space: &str) {
        if self == Self::Ods {
            out.push_str(&space.replace("\r\n", "\n"));
        } else {
            out.push_str(space);
        }
    }

    /// A constant; in OpenFormula a Bool outside an array is the call
    /// `TRUE()` or `FALSE()` (ODF 1.4 Part 4 §5.6, user decision 6.5).
    fn constant(self, out: &mut String, value: &Constant) {
        match value {
            Constant::Number(number) => out.push_str(&number_text(*number)),
            // Spec §9.1 (#575 Q3): beyond 255 units, chunks of 255.
            Constant::Text(text)
                if self == Self::Xlsx && text.encode_utf16().count() > MAX_TEXT_CONSTANT_UNITS =>
            {
                out.push_str(LONG_TEXT);
                out.push('(');
                let mut rest = text.as_str();
                while !rest.is_empty() {
                    if rest.len() < text.len() {
                        out.push(',');
                    }
                    let mut units = 0;
                    let end = rest
                        .char_indices()
                        .find(|(_, c)| {
                            units += c.len_utf16();
                            units > MAX_TEXT_CONSTANT_UNITS
                        })
                        .map_or(rest.len(), |(at, _)| at);
                    let (chunk, after) = rest.split_at(end);
                    self.constant(out, &Constant::Text(chunk.to_owned()));
                    rest = after;
                }
                out.push(')');
            }
            Constant::Text(text) => {
                out.push('"');
                out.push_str(&text.replace('"', "\"\""));
                out.push('"');
            }
            Constant::Bool(value) => {
                out.push_str(if *value { "TRUE" } else { "FALSE" });
                if self == Self::Ods {
                    out.push_str("()");
                }
            }
            Constant::Error(code) => out.push_str(code.code()),
        }
    }

    fn reference(self, out: &mut String, cited: &Reference) {
        if self == Self::Ods {
            ods_reference(out, cited);
        } else {
            reference(out, cited);
        }
    }

    /// A name that is not a parameter in scope.
    fn name(self, out: &mut String, defined: &Name) {
        if self == Self::Ods {
            ods_name(out, defined);
        } else {
            name(out, defined);
        }
    }

    /// The name of a function as the dialect writes it: in xlsx with the
    /// prefix of the future function table ([MS-XLSX] 2.2.3), in ods with
    /// its OpenFormula name (spec §9.3).
    fn function(self, out: &mut String, name: &str) {
        match self {
            Self::Canonical => out.push_str(name),
            Self::Xlsx => {
                if let Some(&(_, prefix)) = future_function(name) {
                    out.push_str(prefix.text());
                }
                out.push_str(name);
            }
            Self::Ods => {
                // A function newer than the lists (user decision, #827 11.7c).
                let newer = strip_prefix_ignore_case(name, FunctionPrefix::Xlfn.text())
                    .filter(|bare| !is_listed_function(bare));
                if let Some(bare) = newer {
                    out.push_str(COM_MICROSOFT);
                    out.push_str(bare);
                } else {
                    out.push_str(ods_function_name(name).unwrap_or(name));
                }
            }
        }
    }
}

struct Emitter {
    out: String,
    dialect: Dialect,
    /// The `LET` and `LAMBDA` parameters in scope.
    parameters: Parameters,
}

impl Emitter {
    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Operand(operand) => {
                self.space(&operand.before);
                self.kind(&operand.kind);
                self.space(&operand.after);
            }
            Expr::Prefix { ops, expr } => {
                for (space, op) in ops {
                    self.space(space);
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
                    self.space(space);
                }
            }
            Expr::Infix { first, rest } => {
                self.expr(first);
                for (op, operand) in rest {
                    self.out.push_str(self.dialect.infix(*op));
                    self.expr(operand);
                }
            }
        }
    }

    fn space(&mut self, space: &str) {
        self.dialect.space(&mut self.out, space);
    }

    fn kind(&mut self, kind: &OperandKind) {
        let dialect = self.dialect;
        match kind {
            OperandKind::Constant(value) => dialect.constant(&mut self.out, value),
            OperandKind::Array(rows) => {
                let out = &mut self.out;
                out.push('{');
                for (r, row) in rows.iter().enumerate() {
                    if r > 0 {
                        out.push(dialect.row_separator());
                    }
                    for (c, value) in row.iter().enumerate() {
                        if c > 0 {
                            out.push(dialect.list_separator());
                        }
                        // Spec §9.3 (#615): `TRUE` without the parentheses.
                        match value {
                            Constant::Bool(_) => Dialect::Canonical.constant(out, value),
                            _ => dialect.constant(out, value),
                        }
                    }
                }
                out.push('}');
            }
            OperandKind::Reference(cited) => dialect.reference(&mut self.out, cited),
            OperandKind::Name(defined) => match dialect.parameter_prefix() {
                Some(prefix)
                    if defined.scope == Scope::Workbook
                        && self.parameters.has_name(&defined.text) =>
                {
                    self.out.push_str(prefix);
                    self.out.push_str(&defined.text);
                }
                _ => dialect.name(&mut self.out, defined),
            },
            OperandKind::StructuredReference(text) => self.out.push_str(text),
            // Ods refuses it before emitting (spec §5.2).
            OperandKind::OptionalParameter(name) => {
                if dialect == Dialect::Canonical {
                    let _ = write!(self.out, "[{name}]");
                } else {
                    self.out.push_str(scope::OPTIONAL_PREFIX);
                    self.out.push_str(name);
                }
            }
            OperandKind::Paren(inner) => {
                self.out.push('(');
                self.expr(inner);
                self.out.push(')');
            }
            OperandKind::Call(call) => self.call(call),
            // Ods refuses it before emitting (spec §5.2).
            OperandKind::ImmediateCall(immediate) => {
                self.expr(&immediate.called);
                for (args, space) in &immediate.calls {
                    self.arguments("", args, space);
                }
            }
            // Spec §9.1: calls in xlsx, as Excel writes them; ods refuses
            // them before emitting (spec §5.2).
            OperandKind::Spill(inner) if dialect == Dialect::Xlsx => {
                self.out.push_str(ANCHOR_ARRAY);
                self.out.push('(');
                self.kind(inner);
                self.out.push(')');
            }
            OperandKind::Single(inner) if dialect == Dialect::Xlsx => {
                self.out.push_str(SINGLE);
                self.out.push('(');
                self.expr(inner);
                self.out.push(')');
            }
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
        // Spec §9.1: a parameter in scope called as a function, unless a
        // known function has its name (#529).
        match self.dialect.parameter_prefix() {
            Some(prefix) if self.parameters.has_call(&call.name) => {
                self.out.push_str(prefix);
                self.out.push_str(&call.name);
            }
            _ => self.dialect.function(&mut self.out, &call.name),
        }
        self.arguments(&call.name, &call.args, &call.space);
    }

    /// The arguments of a call of `name`, empty for an immediate call, with
    /// their parentheses.
    fn arguments(&mut self, name: &str, args: &[Argument], space: &str) {
        self.out.push('(');
        if args.is_empty() {
            self.space(space);
        }
        // The parser checked that the parameters are names (spec §5.2).
        let mut scope = Arguments::new(name, args.len(), &self.parameters);
        for (i, argument) in args.iter().enumerate() {
            if i > 0 {
                self.out.push(self.dialect.list_separator());
            }
            let declared = match argument {
                Argument::Empty(space) => {
                    self.space(space);
                    None
                }
                Argument::Expr(inner) => {
                    let declared = inner.parameter_name().filter(|_| scope.declares(i));
                    if declared.is_some() {
                        self.parameter(inner);
                    } else {
                        self.expr(inner);
                    }
                    declared
                }
            };
            scope.after(i, declared, &mut self.parameters);
        }
        scope.end(&mut self.parameters);
        self.out.push(')');
    }
}

impl Emitter {
    /// A parameter where it is declared, with its prefix in xlsx and ods.
    fn parameter(&mut self, expr: &Expr) {
        if let Expr::Operand(operand) = expr
            && let OperandKind::Name(name) = &operand.kind
            && let Some(prefix) = self.dialect.parameter_prefix()
        {
            self.space(&operand.before);
            self.out.push_str(prefix);
            self.out.push_str(&name.text);
            self.space(&operand.after);
        } else {
            self.expr(expr);
        }
    }
}

fn reference(out: &mut String, reference: &Reference) {
    if let Some(prefix) = &reference.sheets {
        sheets(out, prefix);
    }
    area(out, reference.area);
}

pub(super) fn area(out: &mut String, area: Area) {
    match area {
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

/// A reference in OpenFormula (ODF 1.4 Part 4 §5.8): `[.A1:.B2]`,
/// `[$Sheet2.A1]`, `[$S1.A1:$S3.B2]`; a 3D reference to one Cell repeats it.
fn ods_reference(out: &mut String, reference: &Reference) {
    let (first, last) = match reference.area {
        Area::Error => {
            out.push_str("[#REF!]");
            return;
        }
        Area::Cell(at) => match &reference.sheets {
            Some(Sheets { last: Some(_), .. }) => (Area::Cell(at), Some(Area::Cell(at))),
            _ => (Area::Cell(at), None),
        },
        Area::Cells(first, last) => (Area::Cell(first), Some(Area::Cell(last))),
        Area::Columns(first, last) => {
            (Area::Columns(first, first), Some(Area::Columns(last, last)))
        }
        Area::Rows(first, last) => (Area::Rows(first, first), Some(Area::Rows(last, last))),
    };
    let (first_sheet, last_sheet) = match &reference.sheets {
        Some(prefix) => (Some(prefix.first.as_str()), prefix.last.as_deref()),
        None => (None, None),
    };
    out.push('[');
    ods_locator(out, first_sheet, first);
    if let Some(last) = last {
        out.push(':');
        ods_locator(out, last_sheet, last);
    }
    out.push(']');
}

/// `$Sheet.A1`, or `.A1` without a Sheet; for columns and rows, the first
/// of the pair.
fn ods_locator(out: &mut String, sheet: Option<&str>, at: Area) {
    if let Some(name) = sheet {
        out.push('$');
        ods_sheet(out, name);
    }
    out.push('.');
    match at {
        Area::Cell(at) => cell(out, at),
        Area::Columns(at, _) => column(out, at),
        Area::Rows(at, _) => row(out, at),
        Area::Cells(..) | Area::Error => {}
    }
}

/// The Sheet `name` in a reference of ods, between apostrophes if it wants
/// them.
pub(super) fn ods_sheet(out: &mut String, name: &str) {
    if is_plain_sheet_name(name) {
        out.push_str(name);
    } else {
        out.push('\'');
        out.push_str(&name.replace('\'', "''"));
        out.push('\'');
    }
}

/// Whether a Sheet name goes without apostrophes in OpenFormula: letters,
/// digits and `_`, not starting with a digit. Part 4 §5.8 `SheetName` allows
/// more; quoting the rest is always valid.
fn is_plain_sheet_name(name: &str) -> bool {
    name.chars().next().is_some_and(|first| !first.is_numeric())
        && name
            .chars()
            .all(|letter| letter.is_alphanumeric() || letter == '_')
}

/// The prefix with its `!`.
pub(super) fn sheets(out: &mut String, sheets: &Sheets) {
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

/// A name in OpenFormula (ODF 1.4 Part 4 §5.11): `x`, `$$'a.b'` when it is
/// not an `Identifier`, after `'Sheet1'.` when the Sheet scopes it. The
/// parser rejects names of other Workbooks.
fn ods_name(out: &mut String, name: &Name) {
    if let Scope::Sheet(prefix) = &name.scope {
        out.push('\'');
        out.push_str(&prefix.first.replace('\'', "''"));
        out.push_str("'.");
    }
    if is_identifier(&name.text) {
        out.push_str(&name.text);
    } else {
        out.push_str("$$'");
        out.push_str(&name.text.replace('\'', "''"));
        out.push('\'');
    }
}

/// Whether `text` is an `Identifier` of Part 4 §5.11: a letter, then
/// letters, digits and `_`, neither a cell such as `AB12` nor `TRUE` or
/// `FALSE`. Combining characters, which the rule also allows, are left to
/// the quoted form, always valid.
fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    let plain = chars.next().is_some_and(char::is_alphabetic)
        && chars.all(|letter| letter.is_alphanumeric() || letter == '_');
    let letters = text.trim_end_matches(|letter: char| letter.is_ascii_digit());
    let cell_like = letters.len() < text.len()
        && !letters.is_empty()
        && letters.chars().all(|letter| letter.is_ascii_alphabetic());
    plain && !cell_like && !text.eq_ignore_ascii_case("TRUE") && !text.eq_ignore_ascii_case("FALSE")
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
