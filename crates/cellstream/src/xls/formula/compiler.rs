//! The compiler of xls Formulas (spec §9.2): a Formula in Canonical Formula
//! Syntax to the `Rgce` of a `CellParsedFormula` ([MS-XLS] 2.5.198.3), the
//! Ptg tokens in reverse Polish order, in the form Excel writes.

use super::ptg::{SER_BOOL, SER_ERR, SER_NUM, SER_STR};
use super::ptg::{SPACE_BEFORE as BEFORE, SPACE_CLOSE as CLOSE, SPACE_OPEN as OPEN};
use super::{Param, function, ptg};
use crate::cited_sheets::CitedSheet;
use crate::error::fit;
use crate::formula::ast::{
    Area, Argument, Call, CellRef, Column, Constant, Expr, InfixOp, Operand, OperandKind, PrefixOp,
    Reference, Row, Space,
};
use crate::formula::ast::{REFERENCE_FUNCTIONS, UNION};
use crate::formula::{cited_sheets, parse, walk};
use crate::memory::MemoryBudget;
use crate::xls::cell::{ARRAY_HEAD, error_code, number};
use crate::xls::links::Links;
use crate::xls::record::{Chars, MAX_DATA, xl_unicode_string};
use crate::{Error, ErrorKind, ErrorValue, FormulaErrorReason, Result};
use std::convert::Infallible;

/// The class of a Ptg that has one ([MS-XLS] 2.5.198.44 `PtgDataType`).
/// [MS-XLS] only constrains it (2.5.198.104 `VALUE_TYPE`); spec §9.2 follows
/// what Excel writes (formula-probes.xls, README of the fixtures): each
/// position of an operand expects a class, and the operand takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Reference,
    Value,
    Array,
}

impl Class {
    /// The bits of the class in the first byte of the Ptg.
    fn bits(self) -> u8 {
        match self {
            Self::Reference => ptg::CLASS_REFERENCE,
            Self::Value => ptg::CLASS_VALUE,
            Self::Array => ptg::CLASS_ARRAY,
        }
    }

    /// The class of the operands of a value operator in this position:
    /// array in an array context, value otherwise.
    fn of_values(self) -> Self {
        if self == Self::Array {
            Self::Array
        } else {
            Self::Value
        }
    }
}

/// The functions that return an array: of class array where a reference is
/// expected, as `class-mmult` and the `return-array-*` probes of
/// formula-probes.xls.
const RETURN_ARRAY: [&str; 8] = [
    "FREQUENCY",
    "GROWTH",
    "LINEST",
    "LOGEST",
    "MINVERSE",
    "MMULT",
    "TRANSPOSE",
    "TREND",
];

/// Whether argument `position` (from 0) of `function` takes an array: the
/// `val` parameters of class array in the `array-*` probes of
/// formula-probes.xls (20 of the 24 that ECMA-376-1 §18.17.2 lets take a
/// range; VALUE, TRANSPOSE, TYPE and TRUNC take a value).
fn takes_array(function: &str, position: usize) -> bool {
    match function {
        "MODE" | "SUMPRODUCT" => true,
        "MDETERM" | "MINVERSE" => position == 0,
        "FORECAST" => (1..=2).contains(&position),
        "CHITEST" | "CORREL" | "COVAR" | "FTEST" | "INTERCEPT" | "MMULT" | "PEARSON" | "PROB"
        | "RSQ" | "SLOPE" | "STEYX" | "SUMX2MY2" | "SUMX2PY2" | "SUMXMY2" | "TTEST" => {
            position <= 1
        }
        _ => false,
    }
}

/// The volatile functions (spec §9.2, Q39).
const VOLATILE: [&str; 7] = ["NOW", "RAND", "OFFSET", "CELL", "INDIRECT", "TODAY", "INFO"];

/// The limits of [MS-XLS] 2.5.198.104 (spec §9.2): the weighted size of
/// the Ptgs (`ACTUAL_EXPRESSION_SIZE`), the functions nested on the path to
/// any Ptg (`NESTING_DEPTH`) and the `OPERAND_COUNT` of the root.
const MAX_WEIGHTED_SIZE: usize = 1_800;
const MAX_FUNCTION_NESTING: usize = 8;
const MAX_OPERANDS: usize = 40;

/// The bytes of a `SerStr` of 255 wide characters: its type, `cch`, the
/// flags and the characters.
const LONGEST_SER_STR: usize = 1 + 2 + 1 + 2 * 255;

/// The rows and columns of the xls grid ([MS-XLS] 2.5.198.84: a 16-bit row
/// and an 8-bit column).
pub(super) const ROWS: u32 = crate::xls::sheet::MAX_ROW + 1;
pub(super) const COLUMNS: u16 = 256;

/// A compiled Formula.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::xls) struct Compiled {
    /// The `rgce` of the `CellParsedFormula`.
    pub(in crate::xls) rgce: Vec<u8>,
    /// The `RgbExtra` after it: a `PtgExtraArray` for each `PtgArray`.
    pub(in crate::xls) extra: Vec<u8>,
    /// For each header and value of `extra`, where it ends and the room a
    /// record must have to take it: it goes on in a `Continue` only between
    /// them.
    pub(in crate::xls) units: Vec<(usize, usize)>,
    /// The Sheets it cites, possibly repeated, to check at `finish` (spec
    /// §5.2).
    pub(in crate::xls) sheets: Vec<CitedSheet>,
    /// Whether it calls a volatile function, for `fAlwaysCalc` (spec §9.2).
    pub(in crate::xls) volatile: bool,
}

impl Compiled {
    /// The heap bytes it holds, for the row buffer of the Writer (spec §10).
    pub(in crate::xls) fn bytes(&self) -> usize {
        self.rgce
            .capacity()
            .saturating_add(self.extra.capacity())
            .saturating_add(
                self.units
                    .capacity()
                    .saturating_mul(size_of::<(usize, usize)>()),
            )
            .saturating_add(crate::cited_sheets::bytes(&self.sheets))
    }
}

/// What holds the Formula: a `Formula` record or an `Array` one, whose
/// `ArrayParsedFormula` ([MS-XLS] 2.5.198.1) has Ptgs of other classes
/// (spec §9.2).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::xls) enum Holder {
    Cell,
    Array,
}

/// Compiles `text`, a Formula in Canonical Formula Syntax, for `holder`. A
/// reference to other Sheets gets the index of its `XTI` from `links`, which
/// may grow even if the Formula is then refused.
///
/// # Errors
///
/// The errors of [`parse`] and [`Links::xti`];
/// [`ErrorKind::InvalidValue`] for what xls cannot hold (spec §9.2): a
/// defined name, a subnormal Number;
/// [`ErrorKind::LimitExceeded`] for a reference beyond 65,536 × 256, an
/// array constant of more than 256 columns and a text constant of more than
/// 255 characters.
pub(in crate::xls) fn compile(
    text: &str,
    links: &mut Links,
    budget: &mut MemoryBudget,
    holder: Holder,
) -> Result<Compiled> {
    let formula = parse(text)?;
    if operand_count(&formula.expr) > MAX_OPERANDS {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            "formula keeps more than the 40 operands xls allows pending at once",
        )
        .in_formula(None));
    }
    // Spec §9.2 (user decision 10.8c): if the Formula is too large with its
    // spaces, it is written without them.
    let mut tokens = assemble((text, &formula.expr), links, budget, true, holder)?;
    if tokens.weight > MAX_WEIGHTED_SIZE {
        tokens = assemble((text, &formula.expr), links, budget, false, holder)?;
    }
    let Tokens {
        rgce,
        extra,
        units,
        volatile,
        weight,
    } = tokens;
    if weight > MAX_WEIGHTED_SIZE {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("formula of {weight} weighted bytes, beyond the 1,800 of xls"),
        )
        .in_formula(None));
    }
    // Spec §9.2: an `Array` cannot go on in a `Continue`.
    if holder == Holder::Array && ARRAY_HEAD + rgce.len() + extra.len() > MAX_DATA {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            "the array constants of an array formula do not fit the 8,224 bytes of its record in xls",
        )
        .in_formula(None));
    }
    Ok(Compiled {
        rgce,
        extra,
        units,
        sheets: cited_sheets(text, &formula),
        volatile,
    })
}

/// The Ptgs of a Formula and their weighted size.
struct Tokens {
    rgce: Vec<u8>,
    extra: Vec<u8>,
    units: Vec<(usize, usize)>,
    volatile: bool,
    weight: usize,
}

/// The Ptgs of `expr`, parsed from `text`, with or without the
/// `PtgAttrSpace` of its whitespace.
fn assemble<'a>(
    (text, expr): (&'a str, &'a Expr),
    links: &'a mut Links,
    budget: &'a mut MemoryBudget,
    spaces: bool,
    holder: Holder,
) -> Result<Tokens> {
    let mut compiler = Compiler {
        text,
        holder,
        rgce: Vec::new(),
        extra: Vec::new(),
        units: Vec::new(),
        array_constants: false,
        links,
        budget,
        in_reference_expression: false,
        volatile: false,
        depth: 0,
        extra_weight: 0,
        spaces,
        close: None,
    };
    // [MS-XLS] 2.5.198.3: the result of a cell formula is a value.
    compiler.expr(expr, Class::Value)?;
    let mut rgce = compiler.rgce;
    let (extra, units) = (compiler.extra, compiler.units);
    let volatile = compiler.volatile;
    let mut weight = rgce.len() + compiler.extra_weight;
    // 2.5.198.104 `rgce`: a Formula with a volatile function starts with a
    // PtgAttrSemi (2.5.198.37), or its first PtgAttrSpace becomes a
    // PtgAttrSpaceSemi (2.5.198.39), as Excel writes it. The offsets in the
    // tokens are relative, so nothing else moves.
    if volatile {
        match rgce.as_mut_slice() {
            [ptg::ATTR, kind, ..] if *kind == ptg::ATTR_SPACE => *kind = ptg::ATTR_SPACE_SEMI,
            _ => {
                rgce.splice(0..0, [ptg::ATTR, ptg::ATTR_SEMI, 0, 0]);
                weight += 4;
            }
        }
    }
    Ok(Tokens {
        rgce,
        extra,
        units,
        volatile,
        weight,
    })
}

/// The reference `A1 : B2` with whitespace around the `:`, which Excel takes
/// as the area `A1:B2`, with its first operand and the whitespace after it
/// (spec §9.2).
fn spaced_area<'a>(
    first: &'a Expr,
    rest: &'a [(InfixOp, Expr)],
) -> Option<(Reference, &'a Operand, &'a Space)> {
    let [(InfixOp::Range, Expr::Operand(last))] = rest else {
        return None;
    };
    let Expr::Operand(first) = first else {
        return None;
    };
    match (&first.kind, &last.kind) {
        (
            OperandKind::Reference(Reference {
                sheets,
                area: Area::Cell(from),
            }),
            OperandKind::Reference(Reference {
                sheets: None,
                area: Area::Cell(to),
            }),
        ) => {
            let area = Reference {
                sheets: sheets.clone(),
                area: Area::Cells(*from, *to),
            };
            Some((area, first, &last.after))
        }
        _ => None,
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about the place of the operand being compiled"
)]
struct Compiler<'a> {
    /// The text of the Formula, for the position of an error.
    text: &'a str,
    /// In an `Array` a value in the position of a reference is an array, and
    /// so are the condition of IF and the index of CHOOSE (spec §9.2).
    holder: Holder,
    rgce: Vec<u8>,
    extra: Vec<u8>,
    units: Vec<(usize, usize)>,
    /// Whether an array constant here is of class array even where a value
    /// is expected, as Excel writes it (array-constants.xls): under an
    /// operator or a function in the position of a reference that cannot
    /// return one, in the condition of IF, the index of CHOOSE and
    /// TRANSPOSE.
    array_constants: bool,
    links: &'a mut Links,
    budget: &'a mut MemoryBudget,
    /// Whether the compiler is inside the operands of `:`, `,` or the
    /// intersection, which get a single mem token around them all.
    in_reference_expression: bool,
    /// Whether a volatile function has been called.
    volatile: bool,
    /// The function calls around the current operand.
    depth: usize,
    /// What the weighted size of [MS-XLS] 2.5.198.104 adds to the bytes:
    /// references and compressed strings weigh more than they take.
    extra_weight: usize,
    /// Whether to write the whitespace of the text.
    spaces: bool,
    /// The whitespace before the `)` of the call around, which goes right
    /// after the operand or `%` it follows, before the pending operators.
    close: Option<&'a Space>,
}

impl<'a> Compiler<'a> {
    /// The `PtgAttrSpace` tokens (2.5.198.38) of `space` in the position
    /// `kind`: the line breaks, then the spaces after the last one (the other
    /// way round before `(`), each at most 255 (spec §9.2).
    fn space(&mut self, kind: u8, space: &str) {
        if !self.spaces || space.is_empty() {
            return;
        }
        let lines = space.matches("\r\n").count();
        let spaces = space.rsplit("\r\n").next().map_or(0, str::len);
        let mut tokens = [(kind + 1, lines), (kind, spaces)];
        if kind == OPEN {
            tokens.reverse();
        }
        for (kind, count) in tokens {
            if count > 0 {
                let count = u8::try_from(count).unwrap_or(u8::MAX);
                self.rgce.extend([ptg::ATTR, ptg::ATTR_SPACE, kind, count]);
            }
        }
    }

    /// Writes `space` if it is the one before the `)` of the call around.
    fn closing(&mut self, space: &Space) {
        if self.close.is_some_and(|close| std::ptr::eq(close, space)) {
            self.space(CLOSE, space);
        }
    }

    /// The class of the operands of a value operator in the position of
    /// `class`.
    fn of_values(&self, class: Class) -> Class {
        if self.holder == Holder::Array && class == Class::Reference {
            Class::Array
        } else {
            class.of_values()
        }
    }

    /// `expr`, in the position of an operand of class `class`.
    fn expr(&mut self, expr: &'a Expr, class: Class) -> Result<()> {
        let outer = self.array_constants;
        self.array_constants |= class == Class::Reference && !matches!(expr, Expr::Operand(_));
        let result = self.tokens(expr, class);
        self.array_constants = outer;
        result
    }

    fn tokens(&mut self, expr: &'a Expr, class: Class) -> Result<()> {
        match expr {
            Expr::Operand(operand) => self.operand(operand, class),
            // [MS-XLS] 2.5.198.104 `unary-expression`: the operand, then the
            // operators from the innermost, the last one written.
            Expr::Prefix { ops, expr } => {
                self.expr(expr, self.of_values(class))?;
                for (space, op) in ops.iter().rev() {
                    self.space(BEFORE, space);
                    self.rgce.push(match op {
                        PrefixOp::Plus => ptg::UPLUS,
                        PrefixOp::Minus => ptg::UMINUS,
                    });
                }
                Ok(())
            }
            Expr::Percent { expr, spaces } => {
                self.expr(expr, self.of_values(class))?;
                let mut before = expr.trailing();
                for space in spaces {
                    self.space(BEFORE, before);
                    self.rgce.push(ptg::PERCENT);
                    before = space;
                }
                self.closing(before);
                Ok(())
            }
            // A chain of operators of the same precedence, left to right.
            Expr::Infix { first, rest } => {
                if rest.first().is_some_and(|(op, _)| op.level() >= UNION) {
                    return self.reference_expression(expr, first, rest, class);
                }
                // `binary-value-expression`: both operands, then the
                // operator.
                self.expr(first, self.of_values(class))?;
                let mut before = first.trailing();
                for (op, operand) in rest {
                    self.expr(operand, self.of_values(class))?;
                    self.space(BEFORE, before);
                    before = operand.trailing();
                    // The operators of a chain share their precedence, so a
                    // chain that starts with a value operator has only them.
                    let ptg = value_operator(*op).ok_or_else(|| {
                        Error::new(
                            ErrorKind::InvalidValue,
                            "a chain of value operators holds a reference operator",
                        )
                    })?;
                    self.rgce.push(ptg);
                }
                Ok(())
            }
        }
    }

    /// [MS-XLS] 2.5.198.104 `binary-reference-expression`: operands of
    /// class reference, then `PtgRange`, `PtgUnion` or `PtgIsect`. Spec
    /// §9.2: as Excel writes it, a `mem-area-expression` with a single mem
    /// token around the outermost one: `PtgMemErr` (2.5.198.71) with
    /// `#REF!` when it holds a `#REF!` (Q43), unless it holds a function or
    /// a 3D reference, which only `PtgMemFunc` (2.5.198.72) allows.
    fn reference_expression(
        &mut self,
        expr: &'a Expr,
        first: &'a Expr,
        rest: &'a [(InfixOp, Expr)],
        class: Class,
    ) -> Result<()> {
        if let Some((area, first, after)) = spaced_area(first, rest) {
            self.space(BEFORE, &first.before);
            self.reference(&area, class)
                .map_err(|error| error.in_formula(Some(first.at.character(self.text))))?;
            self.closing(after);
            return Ok(());
        }
        let mem = if self.in_reference_expression {
            None
        } else {
            let (error, function) = contents(expr);
            if error && !function {
                self.rgce.extend([
                    ptg::MEM_ERR | class.bits(),
                    error_code(&ErrorValue::Ref)?,
                    0,
                    0,
                    0,
                ]);
            } else {
                self.rgce.push(ptg::MEM_FUNC | class.bits());
            }
            // `cce`, written when the subexpression is known.
            self.rgce.extend([0, 0]);
            Some(self.rgce.len())
        };
        self.in_reference_expression = true;
        self.expr(first, Class::Reference)?;
        let mut before = first.trailing();
        for (op, operand) in rest {
            self.expr(operand, Class::Reference)?;
            self.space(BEFORE, before);
            before = operand.trailing();
            self.rgce.push(match op {
                InfixOp::Range => ptg::RANGE,
                InfixOp::Union => ptg::UNION,
                _ => ptg::ISECT,
            });
        }
        if let Some(start) = mem {
            self.in_reference_expression = false;
            // The weighted limit of 1,800 keeps the size far below 65,535.
            let cce: u16 = fit(self.rgce.len() - start, "cce")?;
            if let Some(slot) = self.rgce.get_mut(start - 2..start) {
                slot.copy_from_slice(&cce.to_le_bytes());
            }
        }
        Ok(())
    }

    /// An operand with its whitespace. An error gets its position, unless
    /// it has that of an operand inside (spec §8.1).
    fn operand(&mut self, operand: &'a Operand, class: Class) -> Result<()> {
        self.operand_tokens(operand, class)
            .map_err(|error| error.in_formula(Some(operand.at.character(self.text))))
    }

    /// The whitespace goes before the Ptg, or before the `(` of a
    /// parenthesis and the name of a function, which follow what is inside.
    fn operand_tokens(&mut self, operand: &'a Operand, class: Class) -> Result<()> {
        match &operand.kind {
            // Spec §9.2: a PtgParen for every parenthesis, as Excel writes.
            OperandKind::Paren(inner) => {
                self.expr(inner, class)?;
                self.space(OPEN, &operand.before);
                self.space(CLOSE, inner.trailing());
                self.rgce.push(ptg::PAREN);
            }
            OperandKind::Call(call) => self.call(call, &operand.before, class)?,
            kind => {
                self.space(BEFORE, &operand.before);
                self.leaf(kind, class)?;
            }
        }
        self.closing(&operand.after);
        Ok(())
    }

    /// An operand with no expression inside.
    fn leaf(&mut self, kind: &OperandKind, class: Class) -> Result<()> {
        match kind {
            // Spec §9.2 (Q42): `#REF!` without a Sheet is a PtgRefErr
            // (2.5.198.86), as Excel writes `=#REF!`, with four unused bytes.
            OperandKind::Constant(Constant::Error(ErrorValue::Ref)) => {
                self.rgce.extend([ptg::REF_ERR | class.bits(), 0, 0, 0, 0]);
                // ACTUAL_PTG_SIZE 7.
                self.extra_weight += 2;
                Ok(())
            }
            OperandKind::Constant(constant) => self.constant(constant),
            OperandKind::Array(rows) => self.array(rows, class),
            OperandKind::Name(name) => Err(Error::invalid_formula(
                FormulaErrorReason::UnsupportedReference,
                format!(
                    "a formula in xls cannot use the name {}: the Workbook has no defined names",
                    name.text
                ),
            )),
            OperandKind::StructuredReference(_) => Err(Error::invalid_formula(
                FormulaErrorReason::UnsupportedReference,
                "a formula cannot hold a structured reference: the Workbook has no tables",
            )),
            OperandKind::Reference(reference) => self.reference(reference, class),
            // `operand` compiles them.
            OperandKind::Paren(_) | OperandKind::Call(_) => Err(Error::new(
                ErrorKind::InvalidValue,
                "a parenthesis or a call is no leaf",
            )),
            // Spec §5.2 (#575 Q2): xlsx only.
            OperandKind::Spill(_) | OperandKind::Single(_) => Err(Error::new(
                ErrorKind::InvalidValue,
                "a formula in xls cannot hold `#` or `@`",
            )),
            // `call` refuses LAMBDA, the only call that has one (#616).
            OperandKind::OptionalParameter(_) => Err(Error::new(
                ErrorKind::InvalidValue,
                "a formula in xls cannot hold an optional parameter of LAMBDA",
            )),
            // Spec §5.2 (#203): Excel itself loses it.
            OperandKind::ImmediateCall(_) => Err(Error::new(
                ErrorKind::InvalidValue,
                "a formula in xls cannot hold an immediate call such as LAMBDA(x,x)(1)",
            )),
        }
    }

    /// [MS-XLS] 2.5.198.32 `PtgArray` and, in the `RgbExtra`, the
    /// 2.5.198.59 `PtgExtraArray` with its values row by row. The seven
    /// bytes of `PtgArray` are unused: the size, as Excel writes them.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] beyond the 256 columns of xls, where
    /// Excel writes `#VALUE!` instead.
    fn array(&mut self, rows: &[Vec<Constant>], class: Class) -> Result<()> {
        let columns = rows.first().map_or(0, Vec::len);
        let columns = u8::try_from(columns.saturating_sub(1)).map_err(|_| {
            Error::new(
                ErrorKind::LimitExceeded,
                "an array constant has more than the 256 columns of xls",
            )
        })?;
        let last_row: u16 = fit(rows.len().saturating_sub(1), "rows of an array constant")?;
        let class = match class {
            Class::Value if !self.array_constants => Class::Value,
            _ => Class::Array,
        };
        let [low, high] = last_row.to_le_bytes();
        self.rgce
            .extend([ptg::ARRAY | class.bits(), columns, low, high, high, 0, 0, 0]);
        // ACTUAL_PTG_SIZE 15.
        self.extra_weight += 7;
        self.extra.extend([columns, low, high]);
        self.units.push((self.extra.len(), 3));
        for constant in rows.iter().flatten() {
            let start = self.extra.len();
            match constant {
                Constant::Number(value) => {
                    self.extra.push(SER_NUM);
                    self.extra.extend(number(*value)?.to_le_bytes());
                }
                Constant::Text(text) => {
                    self.extra.push(SER_STR);
                    self.extra.extend(xl_unicode_string(text)?);
                }
                // `SerBool` and `SerErr`: the byte and seven unused.
                Constant::Bool(value) => {
                    self.extra
                        .extend([SER_BOOL, u8::from(*value), 0, 0, 0, 0, 0, 0, 0]);
                }
                Constant::Error(value) => {
                    let code = error_code(value)?;
                    self.extra.extend([SER_ERR, code, 0, 0, 0, 0, 0, 0, 0]);
                }
            }
            // Excel keeps for any string the room of the longest one, 255
            // wide characters (array-constants.xls).
            let room = match constant {
                Constant::Text(_) => LONGEST_SER_STR,
                _ => self.extra.len() - start,
            };
            self.units.push((self.extra.len(), room));
        }
        Ok(())
    }

    /// [MS-XLS] 2.5.198.84 `PtgRef`, 2.5.198.27 `PtgArea` and 2.5.198.86
    /// `PtgRefErr`; with a Sheet prefix, their 3D forms (2.5.198.85,
    /// 2.5.198.28, 2.5.198.87), which start with the `ixti` of the `XTI`
    /// from the first Sheet to the last (the same for a single Sheet).
    fn reference(&mut self, reference: &Reference, class: Class) -> Result<()> {
        let ixti = match &reference.sheets {
            Some(sheets) => {
                let last = sheets.last.as_deref().unwrap_or(&sheets.first);
                Some(self.links.xti(&sheets.first, last, self.budget)?)
            }
            None => None,
        };
        let (local, three_d) = match reference.area {
            Area::Cell(_) => (ptg::REF, ptg::REF_3D),
            Area::Error => (ptg::REF_ERR, ptg::REF_ERR_3D),
            Area::Cells(..) | Area::Columns(..) | Area::Rows(..) => (ptg::AREA, ptg::AREA_3D),
        };
        match ixti {
            Some(ixti) => {
                self.rgce.push(three_d | class.bits());
                self.rgce.extend(ixti.to_le_bytes());
            }
            None => self.rgce.push(local | class.bits()),
        }
        // ACTUAL_PTG_SIZE: 7 for PtgRef and PtgRefErr, 9 for their 3D
        // forms, 13 for PtgArea and 15 for PtgArea3d, 2 or 4 more than
        // their bytes.
        self.extra_weight += match reference.area {
            Area::Cell(_) | Area::Error => 2,
            Area::Cells(..) | Area::Columns(..) | Area::Rows(..) => 4,
        };
        match reference.area {
            // A `RgceLoc` (2.5.198.109).
            Area::Cell(cell) => {
                let (row, column) = location(cell.row, cell.column)?;
                self.rgce.extend(row.to_le_bytes());
                self.rgce.extend(column.to_le_bytes());
            }
            // Spec §9.2 (Q38): `Sheet1!#REF!`, with four unused bytes, 0.
            Area::Error => self.rgce.extend([0; 4]),
            // A `RgceArea` (2.5.198.105). Whole columns cover the 65,536
            // rows and whole rows the 256 columns, with the missing part
            // absolute, as in `class-columns` and `class-rows-range` of
            // formula-probes.xls.
            Area::Cells(first, last) => self.area(first, last)?,
            Area::Columns(first, last) => self.area(
                cell(first, row_absolute(0)),
                cell(last, row_absolute(ROWS - 1)),
            )?,
            Area::Rows(first, last) => self.area(
                cell(column_absolute(0), first),
                cell(column_absolute(COLUMNS - 1), last),
            )?,
        }
        Ok(())
    }

    /// The `RgceArea` ([MS-XLS] 2.5.198.105) from `first` to `last`. Spec
    /// §9.2: the ends are put in order, each with its own `$`, as Excel does
    /// (`B2:A1` is `A1:B2`).
    fn area(&mut self, first: CellRef, last: CellRef) -> Result<()> {
        let (row_first, row_last) = if first.row.index <= last.row.index {
            (first.row, last.row)
        } else {
            (last.row, first.row)
        };
        let (column_first, column_last) = if first.column.index <= last.column.index {
            (first.column, last.column)
        } else {
            (last.column, first.column)
        };
        let start = location(row_first, column_first)?;
        let end = location(row_last, column_last)?;
        for bytes in [start.0, end.0, start.1, end.1] {
            self.rgce.extend(bytes.to_le_bytes());
        }
        Ok(())
    }

    /// A function call, within the `NESTING_DEPTH` of [MS-XLS]
    /// 2.5.198.104: IF, CHOOSE and SUM with `PtgAttrSum` count too.
    fn call(&mut self, call: &'a Call, name: &Space, class: Class) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_FUNCTION_NESTING {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "formula nests functions deeper than the 8 levels of xls",
            ));
        }
        let outer = self.close.take();
        let result = self.function_call(call, name, class);
        self.close = outer;
        self.depth -= 1;
        result
    }

    /// [MS-XLS] 2.5.198.104 `function-call`: the arguments, then a
    /// `PtgFunc` (2.5.198.62) for a function with a fixed number of
    /// arguments or a `PtgFuncVar` (2.5.198.63) with the count, in a
    /// position that expects `class`.
    ///
    /// The function takes that class, except where a reference is expected:
    /// there it is a reference only if it can return one, an array if it
    /// returns an array, a value otherwise. An argument is a reference for a
    /// `ref` or `ref / val` parameter of Ftab; for a `val` parameter, an
    /// array if the parameter takes an array or the call is in an array
    /// context, a value otherwise. The condition of IF and the index of
    /// CHOOSE stay values in an array context (`array-ctx-if`,
    /// `array-ctx-choose-index`).
    fn function_call(&mut self, call: &'a Call, name: &Space, class: Class) -> Result<()> {
        let outer = self.array_constants;
        self.array_constants |=
            class == Class::Reference && !REFERENCE_FUNCTIONS.contains(&call.name.as_str());
        let result = self.arguments_and_function(call, name, class);
        self.array_constants = outer;
        result
    }

    fn arguments_and_function(&mut self, call: &'a Call, name: &Space, class: Class) -> Result<()> {
        if let Some(Argument::Expr(last)) = call.args.last() {
            self.close = Some(last.trailing());
        }
        // Spec §9.2: the functions of Ftab that ECMA-376-1 defines.
        let Some(function) = function(&call.name) else {
            return Err(Error::invalid_formula(
                FormulaErrorReason::UnavailableFunction,
                format!("the function {} is not available in xls", call.name),
            ));
        };
        function.check_arguments(call.args.len())?;
        if VOLATILE.contains(&function.name) {
            self.volatile = true;
        }
        // In an array Formula, only a function that can return a reference
        // stays in a position of reference.
        let array = self.holder == Holder::Array;
        let class = if array
            && class == Class::Reference
            && !REFERENCE_FUNCTIONS.contains(&function.name)
        {
            Class::Array
        } else {
            class
        };
        let own = match class {
            Class::Reference if REFERENCE_FUNCTIONS.contains(&function.name) => Class::Reference,
            Class::Reference if RETURN_ARRAY.contains(&function.name) => Class::Array,
            Class::Reference => Class::Value,
            other => other,
        };
        let lazy = matches!(function.name, "IF" | "CHOOSE");
        let classes: Vec<Class> = (0..call.args.len())
            .map(|position| match function.params.get(position) {
                _ if array && lazy && position == 0 => Class::Array,
                Some(Param::R | Param::RV) => Class::Reference,
                // In an array Formula the `val` parameter of TRANSPOSE takes
                // an array, and those of the other two stay values
                // (array-classes.xls).
                _ if array && function.name == "TRANSPOSE" => Class::Array,
                _ if array && matches!(function.name, "VLOOKUP" | "HLOOKUP") => Class::Value,
                _ if takes_array(function.name, position) => Class::Array,
                _ if class == Class::Array && !(lazy && position == 0) => Class::Array,
                _ => Class::Value,
            })
            .collect();
        match function.name {
            "IF" => return self.if_expression(&call.args, name, &classes, own, function.index),
            "CHOOSE" => {
                return self.choose_expression(&call.args, name, &classes, own, function.index);
            }
            _ => {}
        }
        // `function_call` restores it.
        self.array_constants |= function.name == "TRANSPOSE";
        for (argument, &class) in call.args.iter().zip(&classes) {
            self.argument(argument, class)?;
        }
        // The whitespace of a call without arguments, then that of the name.
        self.space(CLOSE, &call.space);
        self.space(BEFORE, name);
        // 2.5.198.104 `expression PtgAttrSum`: Excel writes SUM with one
        // argument as a PtgAttrSum (2.5.198.41) instead of a PtgFuncVar.
        if function.name == "SUM" && call.args.len() == 1 {
            self.rgce.extend([ptg::ATTR, ptg::ATTR_SUM, 0, 0]);
            return Ok(());
        }
        if function.fixed {
            self.rgce.push(ptg::FUNC | own.bits());
        } else {
            // `check_arguments` keeps the count within the 30 of Ftab.
            let count: u8 = fit(call.args.len(), "cparams")?;
            self.rgce.extend([ptg::FUNC_VAR | own.bits(), count]);
        }
        // `iftab`, or `tab` with `fCeFunc` 0.
        self.rgce.extend(function.index.to_le_bytes());
        Ok(())
    }

    /// The condition of IF and the index of CHOOSE.
    fn lazy_argument(&mut self, argument: &'a Argument, class: Class) -> Result<()> {
        let outer = std::mem::replace(&mut self.array_constants, true);
        let result = self.argument(argument, class);
        self.array_constants = outer;
        result
    }

    /// An argument of a function: an expression, or a `PtgMissArg`
    /// (2.5.198.74) if left out.
    fn argument(&mut self, argument: &'a Argument, class: Class) -> Result<()> {
        match argument {
            Argument::Expr(expr) => self.expr(expr, class),
            Argument::Empty(space) => {
                self.space(BEFORE, space);
                self.rgce.push(ptg::MISS_ARG);
                Ok(())
            }
        }
    }

    /// [MS-XLS] 2.5.198.104 `if-expression`, as Excel writes IF (spec
    /// §9.2): the condition, a `PtgAttrIf` (2.5.198.36) that skips to the
    /// second branch, each branch followed by a `PtgAttrGoto` (2.5.198.35)
    /// that skips to the end, then the `PtgFuncVar` of IF. `args` holds 2 or
    /// 3 arguments, as [`super::Function::check_arguments`] checked; `iftab`
    /// is the one of IF. The whitespace of `name` goes before the last
    /// `PtgAttrGoto`.
    fn if_expression(
        &mut self,
        args: &'a [Argument],
        name: &Space,
        classes: &[Class],
        class: Class,
        iftab: u16,
    ) -> Result<()> {
        let Some((condition, branches)) = args.split_first() else {
            return Ok(());
        };
        let mut classes = classes.iter().copied();
        self.lazy_argument(condition, classes.next().unwrap_or(Class::Value))?;
        self.rgce.extend([ptg::ATTR, ptg::ATTR_IF, 0, 0]);
        let attr_if = self.rgce.len();
        let mut gotos = Vec::with_capacity(branches.len());
        for (n, branch) in branches.iter().enumerate() {
            self.argument(branch, classes.next().unwrap_or(Class::Reference))?;
            if n + 1 == branches.len() {
                self.space(BEFORE, name);
            }
            self.rgce.extend([ptg::ATTR, ptg::ATTR_GOTO, 0, 0]);
            gotos.push(self.rgce.len());
        }
        let count: u8 = fit(args.len(), "cparams")?;
        self.rgce.push(ptg::FUNC_VAR | class.bits());
        self.rgce.push(count);
        self.rgce.extend(iftab.to_le_bytes());
        // The `offset` of PtgAttrIf: the bytes through the first
        // PtgAttrGoto; of each PtgAttrGoto: one less than the bytes left.
        let end = self.rgce.len();
        if let Some(&first) = gotos.first() {
            self.patch_offset(attr_if, first - attr_if)?;
        }
        for goto in gotos {
            self.patch_offset(goto, end - goto - 1)?;
        }
        Ok(())
    }

    /// [MS-XLS] 2.5.198.104 `choose-expression`, as Excel writes CHOOSE
    /// (spec §9.2): the index, a `PtgAttrChoose` (2.5.198.34) with one
    /// offset per choice plus one, each choice followed by a `PtgAttrGoto`
    /// that skips to the end, then the `PtgFuncVar` of CHOOSE. The offsets
    /// count from the start of `rgOffset`, as in `attr-choose` of
    /// formula-probes.xls: the first is the size of `rgOffset`, the one after
    /// choice n reaches past its `PtgAttrGoto`. `args` holds 2 to 30
    /// arguments, as [`super::Function::check_arguments`] checked; `iftab`
    /// is the one of CHOOSE.
    fn choose_expression(
        &mut self,
        args: &'a [Argument],
        name: &Space,
        classes: &[Class],
        class: Class,
        iftab: u16,
    ) -> Result<()> {
        let Some((index, choices)) = args.split_first() else {
            return Ok(());
        };
        let mut classes = classes.iter().copied();
        self.lazy_argument(index, classes.next().unwrap_or(Class::Value))?;
        // At most 29 choices: `cOffset` and the offsets fit in a u16.
        let count: u16 = fit(choices.len(), "cOffset")?;
        self.rgce.extend([ptg::ATTR, ptg::ATTR_CHOOSE]);
        self.rgce.extend(count.to_le_bytes());
        let offsets = self.rgce.len();
        self.rgce.resize(offsets + 2 * (choices.len() + 1), 0);
        let mut gotos = Vec::with_capacity(choices.len());
        for (n, choice) in choices.iter().enumerate() {
            self.argument(choice, classes.next().unwrap_or(Class::Reference))?;
            if n + 1 == choices.len() {
                self.space(BEFORE, name);
            }
            self.rgce.extend([ptg::ATTR, ptg::ATTR_GOTO, 0, 0]);
            gotos.push(self.rgce.len());
        }
        let count: u8 = fit(args.len(), "cparams")?;
        self.rgce.push(ptg::FUNC_VAR | class.bits());
        self.rgce.push(count);
        self.rgce.extend(iftab.to_le_bytes());
        let end = self.rgce.len();
        let first = offsets + 2 * (choices.len() + 1);
        self.patch_offset(offsets + 2, first - offsets)?;
        for (n, &goto) in gotos.iter().enumerate() {
            self.patch_offset(offsets + 2 * (n + 2), goto - offsets)?;
            self.patch_offset(goto, end - goto - 1)?;
        }
        Ok(())
    }

    /// Writes `offset` in the two bytes before `at`, the `offset` field of
    /// the `PtgAttr` that ends there.
    fn patch_offset(&mut self, at: usize, offset: usize) -> Result<()> {
        // The weighted limit of 1,800 keeps the offsets far below 65,535.
        let offset: u16 = fit(offset, "offset")?;
        if let Some(slot) = at
            .checked_sub(2)
            .and_then(|start| self.rgce.get_mut(start..at))
        {
            slot.copy_from_slice(&offset.to_le_bytes());
        }
        Ok(())
    }

    fn constant(&mut self, constant: &Constant) -> Result<()> {
        match constant {
            Constant::Number(value) => {
                let value = number(*value)?;
                // [MS-XLS] 2.5.198.66 PtgInt: Excel writes the integers it
                // can hold this way; 2.5.198.79 PtgNum: any other Xnum.
                if let Some(integer) = small_integer(value) {
                    self.rgce.push(ptg::INT);
                    self.rgce.extend(integer.to_le_bytes());
                } else {
                    self.rgce.push(ptg::NUM);
                    self.rgce.extend(value.to_le_bytes());
                }
            }
            // 2.5.198.89 PtgStr: a ShortXLUnicodeString (2.5.240), one byte
            // per character when they all fit, as Excel writes it.
            Constant::Text(text) => {
                let chars = Chars::new(text);
                // Spec §5.2 (#575 Q3): xls has no `_xlfn._LONGTEXT`.
                let count = u8::try_from(chars.count).map_err(|_| {
                    Error::new(
                        ErrorKind::LimitExceeded,
                        "text constant longer than the 255 characters a formula allows",
                    )
                })?;
                self.rgce
                    .extend([ptg::STR, count, u8::from(chars.high_byte)]);
                self.rgce.extend(chars.bytes);
                // ACTUAL_PTG_SIZE 1 + (cch + 1) * 2, as if double-byte.
                if !chars.high_byte {
                    self.extra_weight += chars.count;
                }
            }
            // 2.5.198.42 PtgBool.
            Constant::Bool(value) => self.rgce.extend([ptg::BOOL, u8::from(*value)]),
            // 2.5.198.57 PtgErr: a `BErr` (2.5.198.2).
            Constant::Error(value) => {
                let code = error_code(value)?;
                self.rgce.extend([ptg::ERR, code]);
            }
        }
        Ok(())
    }
}

/// The `rw` and `column` of a `RgceLoc` ([MS-XLS] 2.5.198.109, with
/// `ColRelU` 2.5.51): the column in bits 0–13, `colRelative` in bit 14,
/// `rowRelative` in bit 15, both set for a relative reference.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] beyond the 65,536 rows and 256 columns of
/// xls (spec §9.2).
fn location(row: Row, column: Column) -> Result<(u16, u16)> {
    let rw = u16::try_from(row.index)
        .ok()
        .filter(|_| row.index < ROWS)
        .ok_or_else(|| {
            Error::new(
                ErrorKind::LimitExceeded,
                format!(
                    "row {} is beyond the 65,536 rows of xls",
                    u64::from(row.index) + 1
                ),
            )
        })?;
    if column.index >= COLUMNS {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!(
                "column {} is beyond the 256 columns of xls",
                u32::from(column.index) + 1
            ),
        ));
    }
    Ok((rw, col_rel(column.index, column.absolute, row.absolute)))
}

/// A `ColRelU`: the column, `colRelative` and `rowRelative`.
fn col_rel(column: u16, column_absolute: bool, row_absolute: bool) -> u16 {
    let mut bits = column;
    if !column_absolute {
        bits |= ptg::COLUMN_RELATIVE;
    }
    if !row_absolute {
        bits |= ptg::ROW_RELATIVE;
    }
    bits
}

fn cell(column: Column, row: Row) -> CellRef {
    CellRef { column, row }
}

fn row_absolute(index: u32) -> Row {
    Row {
        index,
        absolute: true,
    }
}

fn column_absolute(index: u16) -> Column {
    Column {
        index,
        absolute: true,
    }
}

/// The `OPERAND_COUNT` of `expr` in the parse tree of [MS-XLS]
/// 2.5.198.104: 1 for an operand Ptg, and for a node the largest, over its
/// children with a count, of the count of the nth plus n - 1. Function
/// Ptgs, operators, mem tokens and `PtgAttr` count 0.
fn operand_count(expr: &Expr) -> usize {
    match expr {
        Expr::Operand(operand) => match &operand.kind {
            OperandKind::Paren(inner) => operand_count(inner),
            OperandKind::Call(call) => stacked(call.args.iter().map(|argument| match argument {
                Argument::Expr(expr) => operand_count(expr),
                // PtgMissArg is an operand.
                Argument::Empty(_) => 1,
            })),
            _ => 1,
        },
        Expr::Prefix { expr, .. } | Expr::Percent { expr, .. } => operand_count(expr),
        Expr::Infix { first, rest } => rest
            .iter()
            .fold(operand_count(first), |count, (_, operand)| {
                stacked([count, operand_count(operand)])
            }),
    }
}

/// The `OPERAND_COUNT` of a node whose children have `counts`.
fn stacked(counts: impl IntoIterator<Item = usize>) -> usize {
    counts
        .into_iter()
        .filter(|&count| count > 0)
        .enumerate()
        .map(|(n, count)| n + count)
        .max()
        .unwrap_or(0)
}

/// Whether `expr` holds a `#REF!` and whether it holds a function call or a
/// reference to other Sheets.
fn contents(expr: &Expr) -> (bool, bool) {
    let (mut error, mut function) = (false, false);
    let Ok(()) = walk(expr, &mut |kind| {
        match kind {
            OperandKind::Constant(Constant::Error(ErrorValue::Ref))
            | OperandKind::Reference(Reference {
                sheets: None,
                area: Area::Error,
            }) => error = true,
            OperandKind::Call(_)
            | OperandKind::Reference(Reference {
                sheets: Some(_), ..
            }) => function = true,
            _ => {}
        }
        Ok::<_, Infallible>(())
    });
    (error, function)
}

/// The Ptg of a value operator ([MS-XLS] 2.5.198.104
/// `binary-value-operator`), or `None` for a reference operator.
fn value_operator(op: InfixOp) -> Option<u8> {
    Some(match op {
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
        InfixOp::Range | InfixOp::Union | InfixOp::Intersection => return None,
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

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{DUMP, excel};
    use super::*;

    /// The Sheets of formula-probes.xls, with the `XTI` of its
    /// `ExternSheet` already given in the same order.
    fn probe_links(budget: &mut MemoryBudget) -> Links {
        let mut links = Links::default();
        for (first, last) in [
            ("data", "data"),
            ("Altro foglio", "Altro foglio"),
            ("data", "S3"),
            ("data", "Altro foglio"),
        ] {
            links.xti(first, last, budget).unwrap();
        }
        links
    }

    fn compile_probe(text: &str) -> Result<Compiled> {
        let mut budget = crate::memory::budget();
        let mut links = probe_links(&mut budget);
        compile(text, &mut links, &mut budget, Holder::Cell)
    }

    /// The `rgce` of `text`, which must compile.
    fn rgce(text: &str) -> Vec<u8> {
        match compile_probe(text) {
            Ok(compiled) => compiled.rgce,
            Err(error) => panic!("{text:?} should compile: {error}"),
        }
    }

    fn rejects(text: &str) -> Error {
        match compile_probe(text) {
            Ok(compiled) => panic!("{text:?} should not compile, got {compiled:?}"),
            Err(error) => error,
        }
    }

    /// The probes of `Build-FormulaProbes` in make-fixtures.ps1 that the
    /// compiler writes as Excel does, by their index in the dump: all but
    /// the array constants (refused, #122) and `mem-local-top`
    /// (`PtgMemArea`, Q47).
    pub(in crate::xls::formula) const PROBES: &[(usize, &str, &str)] = &[
        (0, "class-cell-ref", "=data!A1"),
        (1, "class-ref-in-val", "=ABS(data!A1)"),
        (2, "class-area-in-val", "=ABS(data!A1:A3)"),
        (3, "class-area-in-refval", "=SUM(data!A1:A3)"),
        (4, "class-sum-three", "=SUM(data!A1,data!A2,data!A3)"),
        (5, "class-array-param", "=SUMPRODUCT(data!A1:A3,data!B1:B3)"),
        (6, "class-array-op", "=SUMPRODUCT(data!A1:A3*data!B1:B3)"),
        (7, "class-mmult", "=SUM(MMULT(data!A1:B2,data!A1:B2))"),
        (8, "class-index-ref", "=INDEX(data!A1:B3,2,1)"),
        (9, "class-index-in-sum", "=SUM(INDEX(data!A1:B3,0,1))"),
        (10, "class-offset", "=SUM(OFFSET(data!A1,0,0,3,1))"),
        (11, "class-indirect", "=SUM(INDIRECT(\"data!A1:A3\"))"),
        (12, "class-isref", "=ISREF(data!A1)"),
        (13, "class-rows", "=ROWS(data!A1:B3)"),
        (14, "class-areas-union", "=AREAS((data!A1,data!B1))"),
        (15, "class-vlookup", "=VLOOKUP(2,data!A1:B3,2,FALSE)"),
        (16, "class-match", "=MATCH(2,data!A1:A3,0)"),
        (17, "class-countif", "=COUNTIF(data!A1:A3,\">1\")"),
        (18, "class-sumif", "=SUMIF(data!A1:A3,\">1\",data!B1:B3)"),
        (19, "class-op-on-area", "=SUM(data!A1:A3*2)"),
        (20, "class-columns", "=SUM(data!A:A)"),
        (21, "class-rows-range", "=SUM(data!1:1)"),
        (22, "local-ref", "=A1"),
        (23, "local-area", "=SUM(A1:A2)"),
        (24, "attr-if", "=IF(data!A1>1,\"a\",\"b\")"),
        (25, "attr-if-two", "=IF(data!A1>1,data!A2)"),
        (26, "attr-if-nested", "=IF(data!A1>1,IF(data!A2>1,1,2),3)"),
        (27, "attr-choose", "=CHOOSE(2,data!A1,data!A2,data!A3)"),
        (
            28,
            "attr-choose-mixed",
            "=CHOOSE(2,\"x\",data!A1+1,SUM(data!A1:A3))",
        ),
        (29, "attr-sum-single", "=SUM(data!A1)"),
        (30, "mem-intersection", "=SUM(data!A1:A2 data!A2:A3)"),
        (31, "mem-union", "=SUM((data!A1,data!A3))"),
        (32, "mem-range-op", "=SUM(data!A1:INDEX(data!A1:A3,2))"),
        (33, "volatile-now", "=NOW()"),
        (34, "volatile-rand", "=RAND()"),
        (35, "volatile-offset", "=OFFSET(data!A1,1,0)"),
        (36, "op-unary", "=-data!A1^2"),
        (37, "op-percent", "=data!A1%"),
        (38, "op-plus", "=+data!A1"),
        (39, "op-concat", "=\"abc\"&data!A1"),
        (40, "op-compare", "=data!A1<>data!A2"),
        (41, "const-int", "=1+65535"),
        (42, "const-int-big", "=65536"),
        (43, "const-num", "=0.5"),
        (44, "const-bool", "=TRUE"),
        (45, "const-error", "=#N/A"),
        (46, "const-array", "=SUM({1,2;3,4})"),
        (47, "const-array-mixed", "=INDEX({1,\"a\";TRUE,#N/A},2,2)"),
        (48, "const-missing-arg", "=IF(data!A1,,1)"),
        (49, "space", "=SUM( data!A1 , data!A2 )"),
        (50, "sheet-quoted", "='Altro foglio'!A1"),
        (51, "sheet-3d", "=SUM(data:S3!A1)"),
        (52, "sheet-3d-quoted", "=SUM('data:Altro foglio'!A1)"),
        (53, "result-empty-string", "=\"\""),
        (54, "result-bool", "=1<2"),
        (55, "result-error", "=NA()"),
        (56, "result-long-compressed", "=REPT(\"x\",32767)"),
        (57, "result-long-wide", "=REPT(\"€\",20000)"),
        (58, "nest-8", "=ABS(ABS(ABS(ABS(ABS(ABS(ABS(ABS(1))))))))"),
        (
            59,
            "nest-9",
            "=ABS(ABS(ABS(ABS(ABS(ABS(ABS(ABS(ABS(1)))))))))",
        ),
        (
            60,
            "args-30",
            "=SUM(1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30)",
        ),
        (
            61,
            "args-31",
            "=SUM(1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31)",
        ),
        (62, "class-nested-in-array", "=SUMPRODUCT(ABS(data!A1:A3))"),
        (63, "class-value-in-refval", "=SUM(ABS(data!A1:A3))"),
        (
            64,
            "class-if-in-refval",
            "=SUM(IF(data!A1>1,data!A1:A3,data!B1:B3))",
        ),
        (
            65,
            "class-choose-in-refval",
            "=SUM(CHOOSE(1,data!A1:A3,data!B1:B3))",
        ),
        (66, "class-ref-func-op", "=INDEX(data!A1:B3,2,1)+1"),
        (67, "class-op-on-area-top", "=-data!A1:A3"),
        (68, "array-value", "=VALUE(data!A1:A3)"),
        (69, "array-transpose", "=TRANSPOSE(data!A1:A3)"),
        (70, "array-type", "=TYPE(data!A1:A3)"),
        (71, "array-mdeterm", "=MDETERM(data!A1:B2)"),
        (72, "array-minverse", "=MINVERSE(data!A1:B2)"),
        (73, "array-mmult-top", "=MMULT(data!A1:B2,data!A1:B2)"),
        (74, "array-trunc", "=TRUNC(data!A1:A3)"),
        (75, "array-sumxmy2", "=SUMXMY2(data!A1:A3,data!B1:B3)"),
        (76, "array-sumx2my2", "=SUMX2MY2(data!A1:A3,data!B1:B3)"),
        (77, "array-sumx2py2", "=SUMX2PY2(data!A1:A3,data!B1:B3)"),
        (78, "array-chitest", "=CHITEST(data!A1:A3,data!B1:B3)"),
        (79, "array-correl", "=CORREL(data!A1:A3,data!B1:B3)"),
        (80, "array-covar", "=COVAR(data!A1:A3,data!B1:B3)"),
        (
            81,
            "array-forecast",
            "=FORECAST(data!A1:A3,data!A1:A3,data!B1:B3)",
        ),
        (82, "array-ftest", "=FTEST(data!A1:A3,data!B1:B3)"),
        (83, "array-intercept", "=INTERCEPT(data!A1:A3,data!B1:B3)"),
        (84, "array-pearson", "=PEARSON(data!A1:A3,data!B1:B3)"),
        (85, "array-rsq", "=RSQ(data!A1:A3,data!B1:B3)"),
        (86, "array-steyx", "=STEYX(data!A1:A3,data!B1:B3)"),
        (87, "array-slope", "=SLOPE(data!A1:A3,data!B1:B3)"),
        (
            88,
            "array-ttest",
            "=TTEST(data!A1:A3,data!B1:B3,data!A1:A3,data!A1:A3)",
        ),
        (
            89,
            "array-prob",
            "=PROB(data!A1:A3,data!B1:B3,data!A1:A3,data!A1:A3)",
        ),
        (90, "array-mode", "=MODE(data!A1:A3)"),
        (91, "order-cells", "=SUM(data!B2:A1)"),
        (92, "order-mixed", "=SUM(data!$B2:A$1)"),
        (93, "order-columns", "=SUM(data!C:A)"),
        (94, "order-rows", "=SUM(data!3:1)"),
        (95, "order-local", "=SUM(B2:A1)"),
        (96, "ref-error-sheet", "='Altro foglio'!#REF!"),
        (97, "ref-error-range", "=SUM(A1:#REF!)"),
        (98, "ref-error-const", "=#REF!"),
        (99, "volatile-today", "=TODAY()"),
        (100, "volatile-cell", "=CELL(\"row\",data!A1)"),
        (101, "volatile-info", "=INFO(\"numfile\")"),
        (102, "return-array-transpose", "=SUM(TRANSPOSE(data!A1:A3))"),
        (103, "return-array-minverse", "=SUM(MINVERSE(data!A1:B2))"),
        (
            104,
            "return-array-frequency",
            "=SUM(FREQUENCY(data!A1:A3,data!B1:B3))",
        ),
        (105, "return-array-linest", "=SUM(LINEST(data!A1:A3))"),
        (106, "return-array-logest", "=SUM(LOGEST(data!A1:A3))"),
        (107, "return-array-trend", "=SUM(TREND(data!A1:A3))"),
        (108, "return-array-growth", "=SUM(GROWTH(data!A1:A3))"),
        (109, "array-ctx-index", "=SUMPRODUCT(INDEX(data!A1:B3,0,1))"),
        (
            110,
            "array-ctx-if",
            "=SUMPRODUCT(IF(data!A1:A3>1,data!A1:A3,0))",
        ),
        (
            111,
            "array-ctx-refval",
            "=SUMPRODUCT(SUM(data!A1:A3)*data!A1:A3)",
        ),
        (112, "array-ctx-choose", "=SUMPRODUCT(CHOOSE(1,data!A1:A3))"),
        (113, "ref-error-op", "=#REF!+1"),
        (114, "ref-error-val", "=ABS(#REF!)"),
        (115, "ref-error-refval", "=SUM(#REF!)"),
        (116, "if-top-area", "=IF(data!A1>1,data!A1:A3)"),
        (
            117,
            "array-ctx-choose-index",
            "=SUMPRODUCT(CHOOSE(data!A1:A3,data!A1:A3,data!B1:B3,data!B1:B3))",
        ),
        (
            118,
            "array-ctx-choose-op",
            "=SUMPRODUCT(CHOOSE(data!A1:A3*1,data!A1:A3,data!B1:B3,data!B1:B3))",
        ),
        (119, "mem-top-isect", "=data!A1:A2 data!A2:A3"),
        (120, "mem-top-union", "=(data!A1,data!B1)"),
        (121, "mem-top-range-op", "=data!A1:INDEX(data!A1:A3,2)"),
        (122, "mem-in-val", "=ABS(data!A1:A2 data!A2:A3)"),
        (123, "mem-in-array", "=SUMPRODUCT(data!A1:A3 data!A1:B3)"),
        (124, "mem-nested", "=SUM((data!A1,data!B1) data!A1)"),
    ];

    // The bytes Excel wrote in formula-probes.xls ([#106]). Beyond a limit
    // of [MS-XLS] 2.5.198.104 Excel writes `#VALUE!` instead (`nest-9`,
    // `args-31`); cellstream refuses the Formula (spec §9.2).
    #[test]
    fn probes_compile_as_excel_writes_them() {
        for &(index, name, text) in PROBES {
            let saved = excel(index);
            if saved == [0x1C, 0x0F] && !text.contains("#VALUE!") {
                assert_eq!(
                    rejects(text).kind(),
                    ErrorKind::LimitExceeded,
                    "{name}: {text}"
                );
            } else {
                assert_eq!(rgce(text), saved, "{name}: {text}");
            }
        }
    }

    /// The probes of `Build-ArrayClasses` in make-fixtures.ps1, in order.
    const ARRAY_PROBES: [&str; 66] = [
        "=data!A1:A3",
        "=data!A1:A3*2",
        "=ABS(data!A1:A3)",
        "=SUM(data!A1:A3)",
        "=SUM(data!A1:A3*data!B1:B3)",
        "=SUM(ABS(data!A1:A3-2))",
        "=SUM(LEN(data!A1:A3))",
        "=SUM(-data!A1:A3)",
        "=SUM(data!A1:A3%)",
        "=SUM((data!A1:A3))",
        "=SUM((data!A1:A3*2))",
        "=SUM(ROUND(data!A1:A3/2,0))",
        "=MAX(IF(data!A1:A3>1,data!A1:A3,0))",
        "=SUM(IF(data!A1:A3>1,data!A1:A3))",
        "=IF(data!A1:A3>1,data!A1:A3,0)",
        "=SUM(CHOOSE(1,data!A1:A3)*2)",
        "=CHOOSE(1,data!A1:A3)",
        "=SUM(INDEX(data!A1:A3*2,0))",
        "=INDEX(data!A1:B3,0,1)",
        "=SUM(OFFSET(data!A1,0,0,3)*2)",
        "=SUM(SUM(data!A1:A3)*data!A1:A3)",
        "=SUMPRODUCT((data!A1:A3>1)*data!A1:A3)",
        "=SUM(--(data!A1:A3>1))",
        "=SUM(LEN(data!A1:A3&\"x\"))",
        "=TRANSPOSE(data!A1:A3)",
        "=SUM(MMULT(data!A1:B3,data!A1:B2))",
        "=SUM((data!A1,data!A2))",
        "=SUM(data!A1:A2 data!A2:A3)",
        "=SUM(data!A1:INDEX(data!A1:A3,2)*2)",
        "=SUM(ROW(data!A1:A3))",
        "=SUM(COUNTIF(data!A1:A3,data!A1:A3))",
        "=SUM(VLOOKUP(data!A1:A3,data!A1:B3,2,FALSE))",
        "=AND(data!A1:A3>0)",
        "=SUM(A1:A2*2)",
        "=ABS(data!A1:A3*2)",
        "=ABS(ABS(data!A1:A3))",
        "=ROUND(data!A1:A3*2,0)",
        "=-data!A1:A3",
        "=IF(data!A1:A3,1,2)",
        "=SUM(IF(data!A1:A3,1))",
        "=SUM(IF(ABS(data!A1:A3),1))",
        "=CHOOSE(data!A1:A3,1,2,3)",
        "=SUM(CHOOSE(data!A1:A3*1,1,2,3))",
        "=SUM(IF(data!A1:A3>1,data!A1:A3*2,-data!A1:A3))",
        "=SUM(VLOOKUP(data!A1:A3*1,data!A1:B3,2,FALSE))",
        "=SUM(COUNTIF(data!A1:A3,data!A1:A3*1))",
        "=ABS(SUM(data!A1:A3*2))",
        "=SUM(INDEX(data!A1:A3,data!A1:A3))",
        "=INDEX(data!A1:A3*2,1)",
        "=SUM(ABS(data!A1))",
        "=SUM(1,2*3,ABS(4))",
        "=SUM(data!A1,data!A1:A3*2,PI())",
        "=IF(data!A1>1,data!A1:A3*2,SUM(data!A1:A3*2))",
        "=SUM(--ISREF(data!A1:A3))",
        "=SUM(MATCH(data!A1:A3,data!A1:A3,0))",
        "=SUM(MATCH(1,data!A1:A3,data!A1:A3))",
        "=SUM(LOOKUP(data!A1:A3,data!A1:A3))",
        "=SUM(HLOOKUP(data!A1:A3,data!A1:B3,2,FALSE))",
        "=SUM(VLOOKUP(1,data!A1:B3,data!A1:A3,data!A1:A3))",
        "=SUM(HLOOKUP(1,data!A1:B3,data!A1:A3,data!A1:A3))",
        "=VLOOKUP(data!A1:A3*1,data!A1:B3,2,FALSE)",
        "=SUM(RANK(data!A1:A3,data!A1:A3,data!A1:A3))",
        "=SUM(SMALL(data!A1:A3,data!A1:A3))",
        "=SUM(SUMIF(data!A1:A3,data!A1:A3,data!B1:B3))",
        "=SUM(LEN(LEFT(data!A1:A3,data!B1:B3)))",
        "=SUM(PERCENTILE(data!A1:A3,data!A1:A3/10))",
    ];

    // Spec §9.2 (#176): the classes of the Ptgs of an array Formula are
    // those of the `Array` records of array-classes.xls.
    #[test]
    fn array_formulas_compile_as_excel_writes_them() {
        let dump = include_str!("../../../tests/files/excel/array-classes-dump.txt");
        let saved: Vec<Vec<u8>> = dump
            .lines()
            .filter_map(|line| line.strip_prefix("  Array "))
            // ref, flags, unused and cce are 14 bytes.
            .map(|hex| crate::hex::bytes(&hex.trim()[28..]).unwrap())
            .collect();
        assert_eq!(saved.len(), ARRAY_PROBES.len());
        let mut budget = crate::memory::budget();
        let mut links = Links::default();
        links.xti("data", "data", &mut budget).unwrap();
        for (text, saved) in ARRAY_PROBES.into_iter().zip(saved) {
            let compiled = compile(text, &mut links, &mut budget, Holder::Array).unwrap();
            assert_eq!(compiled.rgce, saved, "{text}");
        }
    }

    /// The probes of the dump that the compiler writes otherwise than
    /// Excel, on purpose (spec §9.2).
    pub(in crate::xls::formula) const DEPARTURES: &[(usize, &str, &str)] =
        &[(125, "mem-local-top", "=A1:A2 A2:A3")];

    // Every probe of formula-probes.xls is either written as Excel writes it
    // or departs from it for a reason of spec §9.2 (sub-part 3.7l).
    #[test]
    fn every_probe_of_the_dump_is_covered() {
        let count = DUMP.lines().filter(|line| line.starts_with("F r")).count();
        let mut covered: Vec<usize> = PROBES
            .iter()
            .chain(DEPARTURES)
            .map(|&(index, _, _)| index)
            .collect();
        covered.sort_unstable();
        assert_eq!(covered, (0..count).collect::<Vec<_>>());
        for &(index, name, text) in DEPARTURES {
            // PtgMemFunc instead of PtgMemArea (Q47, #142): the same
            // subexpression, without the areas in RgbExtra.
            let saved = excel(index);
            let ours = rgce(text);
            let value = ptg::CLASS_VALUE;
            assert_eq!(saved[0], ptg::MEM_AREA | value, "{name}: PtgMemArea");
            assert_eq!(ours[0], ptg::MEM_FUNC | value, "{name}: PtgMemFunc");
            assert_eq!(ours[1..], saved[5..], "{name}: cce and subexpression");
        }
    }

    /// The `rgce` of `hex`, with a leading `PtgMemArea` written as the
    /// `PtgMemFunc` of cellstream (Q47): without its four unused bytes.
    fn as_mem_func(hex: &str) -> Vec<u8> {
        let mut rgce = crate::hex::bytes(hex).unwrap();
        if rgce[0] & ptg::TYPE == ptg::MEM_AREA && rgce[0] & ptg::CLASS != 0 {
            rgce[0] = rgce[0] & ptg::CLASS | ptg::MEM_FUNC;
            rgce.drain(1..5);
        }
        rgce
    }

    // Spec §9.2 (#99, user decision 10.8c): the Formulas of the sheet
    // `probes` of formula-spaces.xls, compiled from the text typed, give the
    // bytes Excel wrote, but for those listed here.
    #[test]
    fn spaces_are_written_as_excel_writes_them() {
        let mut checked = 0;
        let (mut refused, mut different) = (Vec::new(), Vec::new());
        let probes = crate::xls::formula::tests::spaces_dump();
        for probe in probes.iter().filter(|p| p.address.starts_with("probes!")) {
            // The `XTI` of `data:S3` is the fourth of the file.
            let mut budget = crate::memory::budget();
            let mut links = Links::default();
            for (first, last) in [("data", "data"), ("a", "a"), ("b", "b"), ("data", "S3")] {
                links.xti(first, last, &mut budget).unwrap();
            }
            match compile(&probe.typed, &mut links, &mut budget, Holder::Cell) {
                Ok(compiled) if compiled.rgce == as_mem_func(probe.rgce) => {}
                Ok(_) => different.push(probe.id),
                Err(_) => refused.push(probe.id),
            }
            checked += 1;
        }
        // What xls refuses (spec §5.2, §9.2): a function newer than BIFF8
        // or of an add-in, a defined name, an array constant, an immediate
        // call, `data!  A1` and an intersection of a line break alone.
        refused.retain(|id| {
            !["future-", "add-in", "array-", "unknown-"]
                .iter()
                .any(|prefix| id.starts_with(prefix))
        });
        assert_eq!(
            refused,
            [
                "intersect-lf",
                "intersect-space-lf",
                "intersect-paren-only",
                "intersect-name",
                "sheet-after-bang",
                "name",
            ]
        );
        // Excel adds spaces before the `:` of a range with a function, and
        // drops or wraps a count beyond 255: cellstream writes the count of
        // the text, at most 255.
        assert_eq!(
            different,
            [
                "range-operator",
                "range-operator-lf",
                "count-256",
                "count-600",
                "count-lf-256",
                "count-paren-300",
                "range-operator-after",
            ]
        );
        assert!(checked > 150, "{checked}");
    }

    // Spec §9.2 (user decision 10.8c): at most 255 spaces or line breaks in
    // a token; the count of the text before the `:` of a range.
    #[test]
    fn spaces_where_excel_changes_the_count() {
        let long = format!("=1+{}2", " ".repeat(600));
        assert_eq!(rgce(&long)[3..7], [0x19, 0x40, 0, 255]);
        let long = format!("=1+{}2", "\r\n".repeat(256));
        assert_eq!(rgce(&long)[3..7], [0x19, 0x40, 1, 255]);
        let range = rgce("=A1  :   INDEX(A1:A3,2)");
        assert_eq!(range[range.len() - 5..], [0x19, 0x40, 0, 2, ptg::RANGE]);
    }

    // Spec §9.2: the whitespace Excel drops has no token, here at the end,
    // before the `,` of a call, before a line break and around the `:` of
    // two cells, which are an area.
    #[test]
    fn spaces_excel_drops() {
        assert_eq!(rgce("=A1  "), rgce("=A1"));
        assert_eq!(rgce("=SUM(A1 \r\n ,A2)"), rgce("=SUM(A1,A2)"));
        assert_eq!(rgce("=1+ \r\n2"), rgce("=1+\r\n2"));
        assert_eq!(rgce("=A1 \r\n :  B2"), rgce("=A1:B2"));
        assert_eq!(rgce("=data!A1 : B2"), rgce("=data!A1:B2"));
    }

    // Spec §9.2 (user decision 10.8c): a Formula too large with its spaces
    // is written without them.
    #[test]
    fn a_formula_too_large_with_its_spaces_drops_them() {
        // 1,199 bytes of Ptgs, and 1,196 more with a space before each `+`.
        let spaced = format!("=1{}", " +1".repeat(299));
        let plain = format!("=1{}", "+1".repeat(299));
        assert_eq!(rgce(&spaced).len(), 1_199);
        assert_eq!(rgce(&spaced), rgce(&plain));
    }

    // [MS-XLS] 2.5.198.85 PtgRef3d and 2.5.198.28 PtgArea3d: the `ixti` of
    // the pair of Sheets, then the local reference; names ignore case.
    #[test]
    fn references_to_other_sheets() {
        assert_eq!(rgce("=DATA!A1"), excel(0));
        assert_eq!(rgce("=data!$B$2"), [0x5A, 0, 0, 1, 0, 1, 0]);
        assert_eq!(
            rgce("=data:S3!A1:B2"),
            [0x5B, 2, 0, 0, 0, 1, 0, 0, 0xC0, 1, 0xC0]
        );
        assert_eq!(rgce("='data:Altro foglio'!A:A")[..3], [0x5B, 3, 0]);
        // A new pair gets the next index.
        assert_eq!(rgce("=Other!A1")[..3], [0x5A, 4, 0]);
        assert_eq!(rejects("=data!A70000").kind(), ErrorKind::LimitExceeded);
    }

    // Spec §9.2 (Q38): `Sheet1!#REF!` is a PtgRefErr3d (2.5.198.87) with
    // four unused bytes.
    #[test]
    fn a_ref_error_on_a_sheet() {
        assert_eq!(rgce("='Altro foglio'!#REF!"), [0x5C, 1, 0, 0, 0, 0, 0]);
    }

    // Spec §5.2: the Sheets a Formula cites, both ends of a 3D reference.
    #[test]
    fn cited_sheets_are_returned() {
        let compiled = compile_probe("=data!A1+'Altro foglio'!A1+data:S3!A1").unwrap();
        let names: Vec<&str> = compiled.sheets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["data", "Altro foglio", "data", "S3"]);
        assert_eq!(compile_probe("=A1").unwrap().sheets, []);
    }

    // [MS-XLS] 2.5.198.66 PtgInt and 2.5.198.79 PtgNum, with the bytes of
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

    // [MS-XLS] 2.5.198.89 PtgStr: compressed when every unit fits a byte,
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

    // [MS-XLS] 2.5.198.42 PtgBool and 2.5.198.57 PtgErr (`const-bool`,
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

    // [MS-XLS] 2.5.198.84 PtgRef with a `RgceLoc`, as `local-ref` of
    // formula-probes.xls: both relative flags set for `A1`.
    #[test]
    fn cell_references() {
        assert_eq!(rgce("=A1"), [0x44, 0, 0, 0, 0xC0]);
        assert_eq!(rgce("=$A$1"), [0x44, 0, 0, 0, 0]);
        assert_eq!(rgce("=$A1"), [0x44, 0, 0, 0, 0x80]);
        assert_eq!(rgce("=A$1"), [0x44, 0, 0, 0, 0x40]);
        assert_eq!(rgce("=IV65536"), [0x44, 0xFF, 0xFF, 0xFF, 0xC0]);
        assert_eq!(rgce("=b3+1"), [0x44, 2, 0, 1, 0xC0, 0x1E, 1, 0, 0x03]);
    }

    // [MS-XLS] 2.5.198.27 PtgArea with a `RgceArea`; whole columns and rows
    // as `class-columns` and `class-rows-range` of formula-probes.xls.
    #[test]
    fn area_references() {
        assert_eq!(rgce("=A1:B2"), [0x45, 0, 0, 1, 0, 0, 0xC0, 1, 0xC0]);
        assert_eq!(rgce("=A1:A1"), [0x45, 0, 0, 0, 0, 0, 0xC0, 0, 0xC0]);
        assert_eq!(rgce("=A:A"), [0x45, 0, 0, 0xFF, 0xFF, 0, 0x40, 0, 0x40]);
        assert_eq!(rgce("=$A:$B"), [0x45, 0, 0, 0xFF, 0xFF, 0, 0, 1, 0]);
        assert_eq!(rgce("=1:1"), [0x45, 0, 0, 0, 0, 0, 0x80, 0xFF, 0x80]);
        assert_eq!(rgce("=$1:$3"), [0x45, 0, 0, 2, 0, 0, 0, 0xFF, 0]);
    }

    // Spec §9.2 (Q37): an area written backwards is put in order, each end
    // with its own `$`.
    #[test]
    fn areas_are_put_in_order() {
        assert_eq!(rgce("=B2:A1"), rgce("=A1:B2"));
        assert_eq!(rgce("=B1:A2"), rgce("=A1:B2"));
        assert_eq!(rgce("=C:A"), rgce("=A:C"));
        assert_eq!(rgce("=3:1"), rgce("=1:3"));
        // Rows from `A$1` (absolute) and `$B2` (relative), columns from `A`
        // (relative) and `$B` (absolute).
        assert_eq!(rgce("=$B2:A$1"), [0x45, 0, 0, 1, 0, 0, 0x40, 1, 0x80]);
    }

    // Spec §9.2: a reference beyond 65,536 × 256, valid in the grammar of
    // xlsx, exceeds a limit of xls.
    #[test]
    fn references_beyond_the_grid() {
        for text in [
            "=A65537",
            "=IW1",
            "=A1:IW1",
            "=A:IW",
            "=1:65537",
            "=XFD1048576",
        ] {
            let error = rejects(text);
            assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{text}: {error}");
        }
        assert!(
            rejects("=A70000")
                .to_string()
                .contains("row 70000 is beyond")
        );
        assert!(rejects("=IW1").to_string().contains("column 257 is beyond"));
    }

    // [MS-XLS] 2.5.198.62 PtgFunc and 2.5.198.63 PtgFuncVar, with the
    // index of Ftab (2.5.198.17); 2.5.198.74 PtgMissArg.
    #[test]
    fn functions() {
        assert_eq!(rgce("=PI()"), [0x41, 19, 0]);
        assert_eq!(rgce("=pi( )"), [0x19, 0x40, 4, 1, 0x41, 19, 0]);
        assert_eq!(rgce("=ABS(-1)"), [0x1E, 1, 0, 0x13, 0x41, 24, 0]);
        assert_eq!(rgce("=ROUND(1,)"), [0x1E, 1, 0, 0x16, 0x41, 27, 0]);
        assert_eq!(
            rgce("=AVERAGE(1,2)"),
            [0x1E, 1, 0, 0x1E, 2, 0, 0x42, 2, 5, 0]
        );
        assert_eq!(
            rgce("=INDEX(A1:B2,,1)"),
            [
                0x25, 0, 0, 1, 0, 0, 0xC0, 1, 0xC0, 0x16, 0x1E, 1, 0, 0x42, 3, 29, 0
            ]
        );
        // Spec §5.2: the prefix stays on a function outside the table of
        // future functions, and goes from one inside it.
        assert!(rejects("=_xlfn.ABS(1)").to_string().contains("_xlfn.ABS"));
        assert!(
            rejects("=_xlfn.CONCAT(1)")
                .to_string()
                .contains("function CONCAT ")
        );
    }

    // Spec §9.2: functions outside the table, and the number of arguments
    // (`args-31` of formula-probes.xls).
    #[test]
    fn functions_xls_cannot_call() {
        for name in [
            "XLOOKUP",
            "CONCAT",
            "EDATE",
            "NETWORKDAYS",
            "GET.CELL",
            "MyFunction",
        ] {
            let error = rejects(&format!("={name}(1)"));
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{name}: {error}");
            assert!(
                error
                    .to_string()
                    .contains(&format!("the function {name} is not available in xls")),
                "{error}"
            );
        }
        let args = (1..=31)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            rejects(&format!("=SUM({args})")).kind(),
            ErrorKind::LimitExceeded
        );
        assert_eq!(rejects("=ABS()").kind(), ErrorKind::InvalidValue);
        assert_eq!(rejects("=ABS(1,2)").kind(), ErrorKind::LimitExceeded);
        // Spec §5.2 (#523 8.17 R23): the 255 arguments of every File Format
        // come before the 40 pending operands of xls.
        let udf = rejects(&format!("=MyFunction({})", vec!["1"; 256].join(",")));
        assert_eq!(udf.kind(), ErrorKind::LimitExceeded);
        assert!(
            udf.to_string().contains("more than the 255 arguments"),
            "{udf}"
        );
    }

    // [MS-XLS] 2.5.198.104 `if-expression`: PtgAttrIf with the bytes of the
    // first branch and its PtgAttrGoto, each PtgAttrGoto with one less than
    // the bytes left, as `attr-if`, `attr-if-two` and `attr-if-nested` of
    // formula-probes.xls.
    #[test]
    fn if_expressions() {
        assert_eq!(
            rgce("=IF(TRUE,1)"),
            [
                0x1D, 1, 0x19, 0x02, 7, 0, 0x1E, 1, 0, 0x19, 0x08, 3, 0, 0x42, 2, 1, 0
            ]
        );
        assert_eq!(
            rgce("=IF(TRUE,1,2)"),
            [
                0x1D, 1, 0x19, 0x02, 7, 0, 0x1E, 1, 0, 0x19, 0x08, 10, 0, 0x1E, 2, 0, 0x19, 0x08,
                3, 0, 0x42, 3, 1, 0
            ]
        );
        assert_eq!(rgce("=IF(data!A1>1,data!A2)"), excel(25), "attr-if-two");
        // A nested IF has its own tokens; the outer offsets count them.
        assert_eq!(
            rgce("=IF(data!A1>1,IF(data!A2>1,1,2),3)"),
            excel(26),
            "attr-if-nested"
        );
    }

    // [MS-XLS] 2.5.198.41 PtgAttrSum for SUM with one argument, as
    // `attr-sum-single` of formula-probes.xls; with more, a PtgFuncVar.
    #[test]
    fn sum_with_one_argument() {
        assert_eq!(rgce("=SUM(1)"), [0x1E, 1, 0, 0x19, 0x10, 0, 0]);
        assert_eq!(rgce("=SUM(1,2)")[6..], [0x42, 2, 4, 0]);
        assert_eq!(
            rgce("=SUM(SUM(1))"),
            [0x1E, 1, 0, 0x19, 0x10, 0, 0, 0x19, 0x10, 0, 0]
        );
        assert_eq!(rgce("=SUM(data!A1)"), excel(29), "attr-sum-single");
    }

    // Spec §9.2 (Q39): a Formula calling a volatile function starts with a
    // PtgAttrSemi (2.5.198.37) and asks for `fAlwaysCalc`.
    #[test]
    fn volatile_functions() {
        let now = compile_probe("=NOW()+1").unwrap();
        assert_eq!(now.rgce, [0x19, 0x01, 0, 0, 0x41, 74, 0, 0x1E, 1, 0, 0x03]);
        assert!(now.volatile);
        for text in [
            "=RAND()",
            "=TODAY()",
            "=INFO(\"numfile\")",
            "=OFFSET(A1,1,1)",
            "=INDIRECT(\"A1\")",
            "=CELL(\"row\",A1)",
            "=1+ABS(NOW())",
        ] {
            let compiled = compile_probe(text).unwrap();
            assert!(compiled.volatile, "{text}");
            assert_eq!(compiled.rgce[..4], [0x19, 0x01, 0, 0], "{text}");
        }
        let plain = compile_probe("=ABS(1)").unwrap();
        assert!(!plain.volatile);
        assert_eq!(plain.rgce[0], 0x1E);
    }

    // [MS-XLS] 2.5.198.104 `unary-expression`: the operand, then the
    // operators from the innermost. A long run of them compiles on a 1 MiB
    // stack (the main thread of Windows) up to the weight limit.
    #[test]
    fn runs_of_unary_operators() {
        assert_eq!(rgce("=-+1"), [0x1E, 0x01, 0x00, 0x12, 0x13]);
        assert_eq!(rgce("=1%%"), [0x1E, 0x01, 0x00, 0x14, 0x14]);
        assert_eq!(rgce("=-1%"), [0x1E, 0x01, 0x00, 0x13, 0x14]);
        let long = format!("={}1{}", "-".repeat(50_000), "%".repeat(50_000));
        let handle = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || compile_probe(&long).map(|_| ()).map_err(|e| e.kind()))
            .unwrap();
        assert_eq!(handle.join().unwrap(), Err(ErrorKind::LimitExceeded));
    }

    // Spec §5.2: 8,192 characters after the `=` in every File Format,
    // checked before parsing, so the tree never grows with a longer text.
    // Spaces, which xls drops, still count.
    #[test]
    fn text_beyond_8192_characters() {
        let text = |n: usize| format!("=1{}", " ".repeat(n - 1));
        assert!(compile_probe(&text(8_192)).is_ok());
        let error = rejects(&text(8_193));
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(error.to_string().contains("8,192"), "{error}");
        // Rejected before parsing: a text outside the grammar gives the
        // limit, not a syntax error.
        let long = format!("=){}", "x".repeat(10_000));
        assert_eq!(rejects(&long).kind(), ErrorKind::LimitExceeded);
    }

    // [MS-XLS] 2.5.198.104 `NESTING_DEPTH`: at most 8 function calls on the
    // path to any Ptg, IF and CHOOSE included (`nest-8`, `nest-9`).
    #[test]
    fn nesting_depth() {
        let nest =
            |n: usize, open: &str, close: &str| format!("={}1{}", open.repeat(n), close.repeat(n));
        assert!(compile_probe(&nest(8, "ABS(", ")")).is_ok());
        let error = rejects(&nest(9, "ABS(", ")"));
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(error.to_string().contains("8 levels"), "{error}");
        assert!(compile_probe(&nest(8, "IF(1,", ")")).is_ok());
        assert_eq!(
            rejects(&nest(9, "IF(1,", ")")).kind(),
            ErrorKind::LimitExceeded
        );
        assert_eq!(
            rejects(&nest(9, "CHOOSE(1,", ")")).kind(),
            ErrorKind::LimitExceeded
        );
        assert_eq!(
            rejects(&nest(9, "SUM(", ")")).kind(),
            ErrorKind::LimitExceeded
        );
        // Parentheses are not function calls; siblings do not add up.
        assert!(compile_probe(&nest(20, "(", ")")).is_ok());
        let siblings = format!(
            "={}",
            vec![nest(8, "ABS(", ")")[1..].to_owned(); 3].join("+")
        );
        assert!(compile_probe(&siblings).is_ok());
    }

    // [MS-XLS] 2.5.198.104 `OPERAND_COUNT` of the root: at most 40.
    #[test]
    fn operand_count_of_the_root() {
        let chain = |n: usize| format!("={}1{}", "1+(".repeat(n), ")".repeat(n));
        // `1+(1+(…(1)…))` with n `+` keeps n + 1 operands pending.
        assert_eq!(operand_count(&parse(&chain(39)).unwrap().expr), 40);
        assert!(compile_probe(&chain(39)).is_ok());
        let error = rejects(&chain(40));
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(error.to_string().contains("40 operands"), "{error}");
        // A left-to-right chain keeps only two.
        let long = format!("={}", vec!["1"; 200].join("+"));
        assert_eq!(operand_count(&parse(&long).unwrap().expr), 2);
        // Function arguments stack; a PtgFunc without arguments is no operand.
        assert_eq!(operand_count(&parse("=SUM(1,2,3)").unwrap().expr), 3);
        assert_eq!(operand_count(&parse("=NOW()+1").unwrap().expr), 1);
        assert_eq!(operand_count(&parse("=IF(A1,,1)").unwrap().expr), 3);
    }

    // [MS-XLS] 2.5.198.104 `ACTUAL_EXPRESSION_SIZE`: at most 1,800, with
    // references and strings weighted beyond their bytes.
    #[test]
    fn weighted_size() {
        let text = |n: usize| format!("={}", vec![format!("\"{}\"", "x".repeat(255)); n].join("&"));
        // Three strings of 255 characters weigh 3 × 513 + 2 bytes.
        assert!(compile_probe(&text(3)).is_ok());
        let error = rejects(&text(4));
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(error.to_string().contains("2055 weighted bytes"), "{error}");
        // 230 PtgRef take 1,379 bytes but weigh 1,839.
        let references = |n: usize| format!("={}", vec!["A1"; n].join("+"));
        assert!(compile_probe(&references(200)).is_ok());
        let error = rejects(&references(230));
        assert!(error.to_string().contains("1839 weighted bytes"), "{error}");
    }

    // [MS-XLS] 2.5.198.104 `choose-expression`, with the offsets of
    // `attr-choose` in formula-probes.xls.
    #[test]
    fn choose_expressions() {
        assert_eq!(
            rgce("=CHOOSE(1,TRUE)"),
            [
                0x1E, 1, 0, 0x19, 0x04, 1, 0, 4, 0, 10, 0, 0x1D, 1, 0x19, 0x08, 3, 0, 0x42, 2,
                0x64, 0
            ]
        );
        assert_eq!(
            rgce("=CHOOSE(2,data!A1,data!A2,data!A3)"),
            excel(27),
            "attr-choose"
        );
        // A choice left out is a PtgMissArg.
        assert_eq!(rgce("=CHOOSE(1,,2)")[13], 0x16);
    }

    // [MS-XLS] 2.5.198.104 `mem-area-expression`: a PtgMemFunc
    // (2.5.198.72) with the size of the subexpression, whose operands are of
    // class reference, as `mem-intersection`, `mem-union` and `mem-range-op`
    // of formula-probes.xls.
    #[test]
    fn reference_operators() {
        let a1 = [0x24, 0, 0, 0, 0xC0];
        let b1 = [0x24, 0, 0, 1, 0xC0];
        let mut union = vec![0x49, 11, 0];
        union.extend(a1);
        union.extend(b1);
        union.extend([0x10, 0x15]);
        assert_eq!(rgce("=(A1,B1)"), union);
        let mut isect = vec![0x49, 19, 0, 0x25, 0, 0, 1, 0, 0, 0xC0, 0, 0xC0];
        isect.extend([0x25, 1, 0, 2, 0, 0, 0xC0, 0, 0xC0, 0x0F]);
        assert_eq!(rgce("=A1:A2 A2:A3"), isect);
        // `:` between a reference and a function: INDEX of class reference.
        let range = rgce("=A1:INDEX(A1:A3,2)");
        assert_eq!(range[..3], [0x49, 22, 0]);
        assert_eq!(range[3..8], a1);
        assert_eq!(range[range.len() - 5..], [0x22, 2, 29, 0, 0x11]);
        // A single mem token for nested reference expressions.
        let nested = rgce("=(A1,B1) C1");
        assert_eq!(nested[..3], [0x49, 18, 0]);
        assert_eq!(nested[3..].iter().position(|&byte| byte == 0x49), None);
        assert_eq!(nested[nested.len() - 1], 0x0F);
        // Spec §5.2 (#366): the intersection first, then the union, as A1
        // and A3 of `reference-operators.xls`; a prefix operator last.
        let c1 = [0x24, 0, 0, 2, 0xC0];
        let last: Vec<u8> = [&[0x49, 17, 0][..], &a1, &b1, &c1, &[0x0F, 0x10]].concat();
        assert_eq!(rgce("=A1,B1 C1"), last);
        let first: Vec<u8> = [&[0x49, 17, 0][..], &a1, &b1, &[0x0F], &c1, &[0x10]].concat();
        assert_eq!(rgce("=A1 B1,C1"), first);
        assert_eq!(rgce("=-A1,B1 C1"), [&last[..], &[0x13]].concat());
        // 3D references: the subexpression of `mem-union` with local cells.
        let mut sheets = vec![0x49, 15, 0, 0x3A, 0, 0, 0, 0, 0, 0xC0];
        sheets.extend([0x3A, 0, 0, 2, 0, 0, 0xC0, 0x10, 0x15]);
        assert_eq!(rgce("=(data!A1,data!A3)"), sheets);
        // In SUM (`mem-union`) the mem token is of class reference.
        assert_eq!(excel(31)[1..18], sheets[1..18], "mem-union");
    }

    // Spec §9.2 (Q42, Q43): `#REF!` without a Sheet is a PtgRefErr, and a
    // reference expression holding it gets a PtgMemErr (2.5.198.71), as
    // `ref-error-range` of formula-probes.xls; with a function or a 3D
    // reference, [MS-XLS] 2.5.198.104 only allows a PtgMemFunc.
    #[test]
    fn ref_errors() {
        assert_eq!(rgce("=#REF!"), [0x4A, 0, 0, 0, 0]);
        assert_eq!(rgce("=#REF!+1"), [0x4A, 0, 0, 0, 0, 0x1E, 1, 0, 0x03]);
        let range = rgce("=A1:#REF!");
        assert_eq!(
            range,
            [
                0x47, 0x17, 0, 0, 0, 11, 0, 0x24, 0, 0, 0, 0xC0, 0x2A, 0, 0, 0, 0, 0x11
            ]
        );
        // In SUM (`ref-error-range`) the mem token is of class reference.
        assert_eq!(range[1..], excel(97)[1..18], "ref-error-range");
        assert_eq!(rgce("=data!A1:#REF!")[0], 0x49);
        assert_eq!(rgce("=A1:INDEX(#REF!,1)")[0], 0x49);
    }

    /// The Formulas of `Build-ArrayConstants` in make-fixtures.ps1, by their
    /// row in array-constants.xls; the CSE ones come after those of the
    /// Cells.
    pub(in crate::xls::formula) fn array_constant_probes() -> (Vec<String>, [&'static str; 5]) {
        let joined = |item: &str, n: usize, separator: &str| vec![item; n].join(separator);
        let sum_of = |array: String| format!("=SUM({array})");
        let ones = |n| sum_of(format!("{{{}}}", joined("1", n, ",")));
        let column = |n| format!("{{{}}}", joined("1", n, ";"));
        let weight = |n| format!("={}", joined("{1}", n, "+"));
        let strings = |item: &str, n: usize| format!("{{{}}}", joined(item, n, ","));
        let wide = format!("\"{}\"", "\u{20ac}".repeat(255));
        let narrow = format!("\"{}\"", "a".repeat(255));
        let mut probes: Vec<String> = [
            "=SUM({1,2,3})",
            "=SUM({1;2;3})",
            "=SUM({1,2,3;4,5,6})",
            "=COUNTA({FALSE,#DIV/0!,#REF!,#NULL!,#VALUE!,#NAME?,#NUM!,#N/A})",
            "=COUNTA({\"a\",\"\"})",
            "=COUNTA({\"\u{e8}\",\"\u{20ac}\"})",
            // Typed with `+2`, which the grammar of §5.2 has not.
            "=SUM({-1,2,1E+300})",
            // Typed with spaces inside the braces too, which Excel drops.
            "=SUM( {1,2;3,4} )",
            "=SUM({1},{2,3},{\"a\"})",
            "={1,2}",
            "=-{1,2}",
            "={1,2}%",
            "={1,2}+1",
            "=({1,2})",
            "=SUM(({1,2}))",
            "=SUM({1,2}*2)",
            "=ABS({1,2})",
            "=ABS(ABS({1,2}))",
            "=ABS({1,2}+1)",
            "=MATCH(1,{1,2},0)",
            "=VLOOKUP(1,{1,2},2)",
            "=LOOKUP(1,{1,2},{3,4})",
            "=IF({1,0},1,2)",
            "=IF(1,{1,2},{3,4})",
            "=CHOOSE({1,2},3,4)",
            "=CHOOSE(1,{1,2})",
            "=SUMPRODUCT({1,2},{3,4})",
            "=ROWS({1,2})",
            "=INDEX({1,2},1)",
            "=AND({1,2})",
            "=SUM(MMULT({1,2},{3;4}))",
            "=SUM(TRANSPOSE({1,2}))",
        ]
        .map(String::from)
        .into();
        probes.extend([ones(256), ones(257)]);
        probes.extend([900, 920, 4_000].map(|n| sum_of(column(n))));
        probes.extend([weight(112), weight(113)]);
        probes.extend(
            [
                "=IF({1,0}+1,1,2)",
                "=IF(({1,0}),1,2)",
                "=IF(ABS({1,0}),1,2)",
                "=SUM(TRANSPOSE({1,2}*2))",
                "=SUM(ABS({1,2}))",
                "=SUMPRODUCT(ABS({1,2}))",
                "=MATCH({1,2},{1,2},0)",
                "=ROUND({1.5,2},{0})",
                "=INDEX({1,2},{1})",
            ]
            .map(String::from),
        );
        probes.extend([
            format!("=COUNTA({})", strings(&wide, 31)),
            format!("=INDEX({},1)", strings(&narrow, 31)),
            format!("=COUNTA({})", strings("\"abc\"", 1_300)),
            format!(
                "=COUNTA({{{}}})",
                joined("TRUE,#N/A,\"\u{20ac}xyz\",1", 400, ";")
            ),
            format!("=SUM({},{})", column(600), column(600)),
        ]);
        probes.extend(NESTED_PROBES.map(String::from));
        let arrays = [
            "={1,2}*2",
            "=SUM({1,2}*A1)",
            "=ABS({1,2})",
            "=MATCH(1,{1,2},0)",
            "=IF({1,0},1,2)",
        ];
        (probes, arrays)
    }

    /// The third series of `Build-ArrayConstants`: the class under other
    /// calls.
    const NESTED_PROBES: [&str; 20] = [
        "=SUM(MATCH({1,2},{1,2},0))",
        "=SUM(ROUND(ABS({1,2}),0))",
        "=SUM(ABS({1,2})+1)",
        "=ABS(SUM(ABS({1,2})))",
        "=IF(1,ABS({1,2}))",
        "=CHOOSE(1,ABS({1,2}))",
        "=ABS(IF(1,{1,2}))",
        "=ABS(INDEX({1,2},1))",
        "=INDEX(A1:B2,ABS({1}))",
        "=SUM(INDEX(A1:B2,ABS({1})))",
        "=SUM((ABS({1,2})))",
        "=IF({1,0},ABS({1,2}),ABS({3,4}))",
        "=IF(ABS(ABS({1,0})+1),1,2)",
        "=CHOOSE(ABS({1,2}),3,4)",
        "=SUM(TRANSPOSE(ABS({1,2})))",
        "=SUMPRODUCT(ABS(ABS({1,2})))",
        "=SUMPRODUCT(SUM(ABS({1,2})))",
        "=SUM(MMULT(ABS({1,2}),ABS({3;4})))",
        "=SUM(IF(ABS({1,0}),ABS({2}),3))",
        "=ABS(IF(ABS({1}),1,2))",
    ];

    /// For each Formula of array-constants.xls, the bytes after `cce` of its
    /// records, from the dump.
    fn saved_array_constants() -> Vec<Vec<Vec<u8>>> {
        let dump = include_str!("../../../tests/files/excel/array-constants-dump.txt");
        let mut saved: Vec<Vec<Vec<u8>>> = Vec::new();
        let hex = |text: &str| crate::hex::bytes(text).unwrap_or_default();
        for line in dump.lines() {
            if let Some((_, fields)) = line.split_once(" rgce=") {
                let (rgce, extra) = fields.split_once(" extra=").unwrap();
                saved.push(vec![[hex(rgce), hex(extra)].concat()]);
            } else if let Some(array) = line.strip_prefix("  Array ") {
                // The Array record instead: ref, flags, unused and cce are
                // 14 bytes.
                *saved.last_mut().unwrap() = vec![hex(array)[14..].to_vec()];
            } else if let Some(more) = line.strip_prefix("  Continue ") {
                saved.last_mut().unwrap().push(hex(more));
            }
        }
        // In r51 Excel leaves, in the unused bytes of each `SerBool` and
        // `SerErr`, the end of the Number before it.
        for record in &mut saved[51] {
            for at in 0..record.len().saturating_sub(8) {
                if matches!(record[at], 0x04 | 0x10)
                    && record[at + 2..at + 9] == [0, 0, 0, 0, 0, 0xF0, 0x3F]
                {
                    record[at + 7..at + 9].fill(0);
                }
            }
        }
        saved
    }

    // Spec §9.2 (#122): the Ptgs, the RgbExtra and the Continue records of
    // every array constant are those Excel writes.
    #[test]
    fn array_constants_are_written_as_excel_writes_them() {
        let saved = saved_array_constants();
        let (cells, arrays) = array_constant_probes();
        assert_eq!(saved.len(), cells.len() + arrays.len());
        let holders = cells
            .iter()
            .map(|text| (text.as_str(), Holder::Cell))
            .chain(arrays.iter().map(|&text| (text, Holder::Array)));
        for (row, ((text, holder), excel)) in holders.zip(saved).enumerate() {
            let mut budget = crate::memory::budget();
            let compiled = compile(text, &mut Links::default(), &mut budget, holder);
            let Compiled {
                mut rgce,
                extra,
                units,
                ..
            } = match compiled {
                Ok(compiled) => compiled,
                // Excel writes `#VALUE!` instead of what xls cannot hold:
                // 257 columns, a weight of 1,807, 1,300 columns.
                Err(error) => {
                    assert!([33, 38, 50].contains(&row), "r{row}: {error}");
                    assert_eq!(error.kind(), ErrorKind::LimitExceeded, "r{row}");
                    assert_eq!(excel, [[0x1C, 0x0F]], "r{row}");
                    continue;
                }
            };
            // `SUM` under `SUMPRODUCT`: Excel writes its ABS of class array.
            if row == 69 {
                let abs = rgce.iter().position(|&byte| byte == 0x41).unwrap();
                rgce[abs] = 0x61;
            }
            let records = if holder == Holder::Array {
                let range = crate::CellRange::new(0, 0, 0, 0).unwrap();
                crate::xls::cell::array_record(range, &rgce, &extra, false)
                    .map(|record| vec![record])
            } else {
                crate::xls::cell::formula_records(crate::xls::cell::FormulaCell {
                    row: 0,
                    column: 0,
                    xf: 0,
                    result: crate::xls::cell::CachedResult::Number(0.0),
                    rgce: &rgce,
                    extra: &extra,
                    units: &units,
                    fill: false,
                    always_calc: false,
                })
            }
            .unwrap();
            let head = if holder == Holder::Array { 14 } else { 22 };
            let ours: Vec<&[u8]> = records
                .iter()
                .enumerate()
                .map(|(n, record)| &record.data[if n == 0 { head } else { 0 }..])
                .collect();
            let lengths = |records: &[&[u8]]| records.iter().map(|r| r.len()).collect::<Vec<_>>();
            let theirs: Vec<&[u8]> = excel.iter().map(Vec::as_slice).collect();
            assert_eq!(lengths(&ours), lengths(&theirs), "r{row}: {text:.60}");
            assert_eq!(ours, excel, "r{row}: {text:.60}");
        }
    }

    // Spec §9.2: what the xls compiler refuses, besides the common checks.
    #[test]
    fn refusals() {
        let error = rejects("=Total");
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("name Total"), "{error}");
        // Spec §5.2 (#575 Q2): `#` and `@`, also as `_xlfn.SINGLE`.
        for text in ["=A1#", "=@A1:A2", "=_xlfn.SINGLE(A1)"] {
            let error = rejects(text);
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text}");
            assert!(error.to_string().contains("`#` or `@`"), "{error}");
        }
        // Spec §5.2 (#203).
        for text in [
            "=INDEX(A1:A2,1)(1)",
            "=A1(1)",
            "=LAMBDA(1)()",
            "=myUdf(1)(1)",
        ] {
            let error = rejects(text);
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text}");
            assert!(error.to_string().contains("immediate call"), "{error}");
        }
        // Spec §5.2 (#616).
        for text in ["=LAMBDA([y],1)", "=SUM(MAP(B1:B3,LAMBDA([y],1)))"] {
            assert_eq!(rejects(text).kind(), ErrorKind::InvalidValue, "{text}");
        }
        // The common checks of spec §5.2.
        assert_eq!(
            rejects(&format!("=\"{}\"", "x".repeat(256))).kind(),
            ErrorKind::LimitExceeded
        );
        // #523 8.17 R22: a `_xlfn._LONGTEXT` the user writes is its constant.
        assert_eq!(rgce("=_xlfn._LONGTEXT(\"a\",\"b\")"), rgce("=\"ab\""));
        let long = format!("=_xlfn._LONGTEXT(\"{}\",\"x\")", "x".repeat(255));
        assert_eq!(rejects(&long).kind(), ErrorKind::LimitExceeded);
        assert_eq!(rejects("=[1]Sheet1!A1").kind(), ErrorKind::InvalidValue);
        assert_eq!(rejects("=1 +").kind(), ErrorKind::InvalidValue);
    }
}
