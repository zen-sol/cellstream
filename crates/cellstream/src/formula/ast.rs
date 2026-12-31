//! The format-neutral AST of a Formula (ADR 0004, spec §4.4).
//!
//! The tree keeps the whitespace of the text ([MS-XLSX] 2.2.2 `whitespace`:
//! spaces and CR LF pairs), so the xlsx text can be written back as the user
//! wrote it (spec §9.1). Whitespace has fixed slots: before and after an
//! [`Operand`], before a prefix operator and after a `%`. The parser always
//! gives a run of whitespace to the innermost node next to it, so text that
//! parses has exactly one tree.

use crate::ErrorValue;

/// Whitespace between tokens: spaces and CR LF pairs only.
pub(crate) type Space = String;

/// A parsed Formula, without its leading `=`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Formula {
    pub(crate) expr: Expr,
}

/// An expression.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    /// A constant, a reference, a name, a call or a parenthesised expression.
    Operand(Operand),
    /// `-x`, `+x` or a run of them such as `- +x`: the operators in the
    /// order of the text, each with the whitespace before it. A run is one
    /// node, so its length does not make the tree deeper.
    Prefix {
        ops: Vec<(Space, PrefixOp)>,
        expr: Box<Expr>,
    },
    /// `x%` or a run such as `x% %`: the whitespace after each `%`. One node
    /// for the run, as for [`Expr::Prefix`].
    Percent { expr: Box<Expr>, spaces: Vec<Space> },
    /// Operators of the same precedence, left to right: `first op1 e1 op2
    /// e2`. A chain instead of nested pairs keeps the tree shallow for long
    /// sums.
    Infix {
        first: Box<Expr>,
        rest: Vec<(InfixOp, Expr)>,
    },
}

/// An operand with the whitespace around it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Operand {
    pub(crate) before: Space,
    /// Where `kind` starts.
    pub(crate) at: At,
    pub(crate) kind: OperandKind,
    pub(crate) after: Space,
}

/// The byte where an operand starts in the text it was parsed from, for the
/// errors (spec §8.1); 0 if it was not parsed. Two are always equal: a tree
/// is what it holds, not where it was.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct At(pub(crate) usize);

impl PartialEq for At {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl At {
    /// The 0-based character of `text`, the text parsed.
    pub(crate) fn character(self, text: &str) -> u32 {
        let characters = text
            .get(..self.0)
            .map_or(0, |before| before.chars().count());
        u32::try_from(characters).unwrap_or(u32::MAX)
    }
}

/// What an [`Operand`] is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OperandKind {
    Constant(Constant),
    /// `{1,2;3,4}`: rows of the same length.
    Array(Vec<Vec<Constant>>),
    Reference(Reference),
    Name(Name),
    /// A structured reference such as `Table1[Col]`, kept as written.
    StructuredReference(String),
    /// `[b]` where `LAMBDA` declares the optional parameter `b`; `_xlop.b`
    /// in xlsx (spec §5.2, #616).
    OptionalParameter(String),
    Paren(Box<Expr>),
    Call(Call),
    /// `LAMBDA(x,x)(1)`: an immediate call (spec §5.2, #203).
    ImmediateCall(ImmediateCall),
    /// `A1#`: the spilled range of a Cell, a name or an immediate call;
    /// `_xlfn.ANCHORARRAY` in xlsx (spec §5.2).
    Spill(Box<OperandKind>),
    /// `@x`: the implicit intersection of an operand or a range;
    /// `_xlfn.SINGLE` in xlsx (spec §5.2).
    Single(Box<Expr>),
}

/// A constant. A Number is never negative outside an array constant: in an
/// expression the sign is a [`PrefixOp`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Constant {
    Number(f64),
    Text(String),
    Bool(bool),
    Error(ErrorValue),
}

/// A reference to cells, optionally on other Sheets.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reference {
    pub(crate) sheets: Option<Sheets>,
    pub(crate) area: Area,
}

/// The Sheet prefix of a reference: `Sheet1!`, `Sheet1:Sheet3!`, `[1]Sheet1!`
/// or the quoted forms. The names are unescaped (`''` read as `'`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sheets {
    pub(crate) workbook: Option<u32>,
    pub(crate) first: String,
    pub(crate) last: Option<String>,
    /// Whether the user wrote the prefix between apostrophes.
    pub(crate) quoted: bool,
}

/// The cells a reference points to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Area {
    Cell(CellRef),
    Cells(CellRef, CellRef),
    Columns(Column, Column),
    Rows(Row, Row),
    /// `Sheet1!#REF!`.
    Error,
}

impl Area {
    /// The rows it says, one or two.
    pub(crate) fn rows(&mut self) -> impl Iterator<Item = &mut Row> {
        let rows = match self {
            Self::Cell(cell) => [Some(&mut cell.row), None],
            Self::Cells(first, last) => [Some(&mut first.row), Some(&mut last.row)],
            Self::Rows(first, last) => [Some(first), Some(last)],
            Self::Columns(..) | Self::Error => [None, None],
        };
        rows.into_iter().flatten()
    }

    /// The columns it says, one or two.
    pub(crate) fn columns(&mut self) -> impl Iterator<Item = &mut Column> {
        let columns = match self {
            Self::Cell(cell) => [Some(&mut cell.column), None],
            Self::Cells(first, last) => [Some(&mut first.column), Some(&mut last.column)],
            Self::Columns(first, last) => [Some(first), Some(last)],
            Self::Rows(..) | Self::Error => [None, None],
        };
        columns.into_iter().flatten()
    }
}

/// A cell, such as `$A1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellRef {
    pub(crate) column: Column,
    pub(crate) row: Row,
}

/// A column, 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Column {
    pub(crate) index: u16,
    pub(crate) absolute: bool,
}

/// A row, 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) index: u32,
    pub(crate) absolute: bool,
}

/// A defined name, as the user wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Name {
    pub(crate) scope: Scope,
    pub(crate) text: String,
}

/// Where a [`Name`] is looked up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    Workbook,
    /// `Sheet1!Name`: a single Sheet.
    Sheet(Sheets),
    /// `[1]!Name`: another Workbook.
    Book(u32),
}

/// A function call. `name` is uppercase for a known function and without the
/// `_xlfn.`/`_xlws.` prefix the future function table gives it (spec §5.2);
/// any other name stays as written.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Call {
    pub(crate) name: String,
    pub(crate) args: Vec<Argument>,
    /// The whitespace between the parentheses of a call without arguments.
    pub(crate) space: Space,
}

/// A call of what an expression gives, one or more times in a row. The run
/// `f(1)(2)` is one node, as for [`Expr::Prefix`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ImmediateCall {
    /// An [`Expr::Operand`] without whitespace.
    pub(crate) called: Box<Expr>,
    /// The arguments of each call, and the whitespace between the
    /// parentheses without arguments.
    pub(crate) calls: Vec<(Vec<Argument>, Space)>,
}

/// One argument of a [`Call`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Argument {
    /// A missing argument, such as the second of `IF(A1,,B1)`, with its
    /// whitespace.
    Empty(Space),
    Expr(Expr),
}

/// A prefix operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrefixOp {
    Plus,
    Minus,
}

/// An infix operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InfixOp {
    Range,
    Union,
    Intersection,
    Power,
    Multiply,
    Divide,
    Add,
    Subtract,
    Concat,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

/// The precedence levels of the infix operators, lowest first
/// (ECMA-376-1 §18.17.2.2), but the intersection above the union, as in
/// Excel (spec §5.2, #366). The prefix operators and `%` sit between
/// [`POWER`] and [`UNION`], the lowest of the reference operators.
pub(crate) const COMPARISON: u8 = 0;
pub(crate) const CONCAT: u8 = 1;
pub(crate) const ADDITIVE: u8 = 2;
pub(crate) const MULTIPLICATIVE: u8 = 3;
pub(crate) const POWER: u8 = 4;
pub(crate) const UNION: u8 = 5;
pub(crate) const INTERSECTION: u8 = 6;
pub(crate) const RANGE: u8 = 7;

impl InfixOp {
    /// The precedence level.
    pub(crate) fn level(self) -> u8 {
        match self {
            Self::Range => RANGE,
            Self::Union => UNION,
            Self::Intersection => INTERSECTION,
            Self::Power => POWER,
            Self::Multiply | Self::Divide => MULTIPLICATIVE,
            Self::Add | Self::Subtract => ADDITIVE,
            Self::Concat => CONCAT,
            Self::Equal
            | Self::NotEqual
            | Self::Less
            | Self::LessEqual
            | Self::Greater
            | Self::GreaterEqual => COMPARISON,
        }
    }

    /// The text of the operator; the intersection is a single space.
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Range => ":",
            Self::Union => ",",
            Self::Intersection => " ",
            Self::Power => "^",
            Self::Multiply => "*",
            Self::Divide => "/",
            Self::Add => "+",
            Self::Subtract => "-",
            Self::Concat => "&",
            Self::Equal => "=",
            Self::NotEqual => "<>",
            Self::Less => "<",
            Self::LessEqual => "<=",
            Self::Greater => ">",
            Self::GreaterEqual => ">=",
        }
    }
}

/// The functions that can return a reference ([MS-XLSX] 2.2.2
/// `ref-function-call`); in xls of class reference where a reference is
/// expected.
pub(crate) const REFERENCE_FUNCTIONS: [&str; 5] = ["CHOOSE", "IF", "INDEX", "INDIRECT", "OFFSET"];

impl OperandKind {
    /// [`Expr::is_reference`] of an operand.
    pub(crate) fn is_reference(&self) -> bool {
        match self {
            Self::Reference(_)
            | Self::Name(_)
            | Self::StructuredReference(_)
            | Self::Spill(_)
            | Self::ImmediateCall(_)
            | Self::Constant(Constant::Error(ErrorValue::Ref)) => true,
            Self::Paren(inner) => inner.is_reference(),
            // `_xlfn.ANCHORARRAY` is `#`, which Excel writes as an operand
            // of `:`, `,` and the intersection (spill-probes).
            Self::Call(call) => {
                REFERENCE_FUNCTIONS.contains(&call.name.as_str())
                    || call.name.eq_ignore_ascii_case(super::ANCHOR_ARRAY)
            }
            Self::Constant(_) | Self::Array(_) | Self::OptionalParameter(_) | Self::Single(_) => {
                false
            }
        }
    }
}

impl Expr {
    /// Whether the grammar lets this expression be an operand of `:`, `,`
    /// or the intersection ([MS-XLSX] 2.2.2 `ref-expression`).
    pub(crate) fn is_reference(&self) -> bool {
        match self {
            Self::Operand(operand) => operand.kind.is_reference(),
            Self::Infix { rest, .. } => rest.first().is_some_and(|(op, _)| op.level() >= UNION),
            Self::Prefix { .. } | Self::Percent { .. } => false,
        }
    }

    /// The text of the expression where `LET` or `LAMBDA` declares a
    /// parameter: a plain name, or an optional parameter.
    pub(crate) fn parameter_name(&self) -> Option<&str> {
        match self {
            Self::Operand(operand) => match &operand.kind {
                OperandKind::OptionalParameter(name) => Some(name),
                OperandKind::Name(name) if name.scope == Scope::Workbook => Some(&name.text),
                _ => None,
            },
            _ => None,
        }
    }

    /// The whitespace after the last operand or `%` of the expression.
    pub(crate) fn trailing(&self) -> &Space {
        match self {
            Self::Operand(operand) => &operand.after,
            Self::Percent { expr, spaces } => spaces.last().unwrap_or_else(|| expr.trailing()),
            Self::Prefix { expr, .. } => expr.trailing(),
            Self::Infix { first, rest } => rest
                .last()
                .map_or_else(|| first.trailing(), |(_, last)| last.trailing()),
        }
    }

    /// The whitespace slot at the end of the expression.
    pub(crate) fn trailing_space(&mut self) -> &mut Space {
        match self {
            Self::Operand(operand) => &mut operand.after,
            Self::Percent { expr, spaces } => match spaces.last_mut() {
                Some(space) => space,
                None => expr.trailing_space(),
            },
            Self::Prefix { expr, .. } => expr.trailing_space(),
            Self::Infix { first, rest } => match rest.last_mut() {
                Some((_, last)) => last.trailing_space(),
                None => first.trailing_space(),
            },
        }
    }
}
