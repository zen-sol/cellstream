//! The compiler of xls Formulas (spec §9.2): a Formula in Canonical Formula
//! Syntax to the `Rgce` of a `CellParsedFormula` ([MS-XLS] 2.5.198.3), the
//! Ptg tokens in reverse Polish order, in the form Excel writes.

use super::{Param, function};
use crate::error::fit;
use crate::formula::ast::INTERSECTION;
use crate::formula::ast::{
    Area, Argument, Call, CellRef, Column, Constant, Expr, InfixOp, OperandKind, PrefixOp,
    Reference, Row,
};
use crate::formula::{cited_sheets, parse, walk};
use crate::memory::MemoryBudget;
use crate::xls::cell::{error_code, number};
use crate::xls::links::Links;
use crate::xls::record::Chars;
use crate::{Error, ErrorKind, ErrorValue, Result};

/// The first byte of each Ptg ([MS-XLS] 2.5.198.25).
mod ptg {
    /// 2.5.198.62 `PtgFunc`, without its class.
    pub(super) const FUNC: u8 = 0x01;
    /// 2.5.198.63 `PtgFuncVar`, without its class.
    pub(super) const FUNC_VAR: u8 = 0x02;
    /// 2.5.198.71 `PtgMemErr`, without its class.
    pub(super) const MEM_ERR: u8 = 0x07;
    /// 2.5.198.72 `PtgMemFunc`, without its class.
    pub(super) const MEM_FUNC: u8 = 0x09;
    /// 2.5.198.67 `PtgIsect`.
    pub(super) const ISECT: u8 = 0x0F;
    /// 2.5.198.94 `PtgUnion`.
    pub(super) const UNION: u8 = 0x10;
    /// 2.5.198.83 `PtgRange`.
    pub(super) const RANGE: u8 = 0x11;
    /// 2.5.198.36 `PtgAttrIf`, 2.5.198.35 `PtgAttrGoto` and the other
    /// `PtgAttr` tokens, told apart by their second byte.
    pub(super) const ATTR: u8 = 0x19;
    /// The second byte of `PtgAttrIf`: `bitIf`.
    pub(super) const ATTR_IF: u8 = 0x02;
    /// The second byte of `PtgAttrSemi` (2.5.198.37): `bitSemi`.
    pub(super) const ATTR_SEMI: u8 = 0x01;
    /// The second byte of `PtgAttrSum` (2.5.198.41): `bitSum`.
    pub(super) const ATTR_SUM: u8 = 0x10;
    /// The second byte of `PtgAttrChoose` (2.5.198.34): `bitChoose`.
    pub(super) const ATTR_CHOOSE: u8 = 0x04;
    /// The second byte of `PtgAttrGoto`: `bitGoto`.
    pub(super) const ATTR_GOTO: u8 = 0x08;
    /// 2.5.198.74 `PtgMissArg`.
    pub(super) const MISS_ARG: u8 = 0x16;
    /// 2.5.198.84 `PtgRef`, without its class.
    pub(super) const REF: u8 = 0x04;
    /// 2.5.198.27 `PtgArea`, without its class.
    pub(super) const AREA: u8 = 0x05;
    /// 2.5.198.86 `PtgRefErr`, without its class.
    pub(super) const REF_ERR: u8 = 0x0A;
    /// 2.5.198.85 `PtgRef3d`, without its class.
    pub(super) const REF_3D: u8 = 0x1A;
    /// 2.5.198.28 `PtgArea3d`, without its class.
    pub(super) const AREA_3D: u8 = 0x1B;
    /// 2.5.198.87 `PtgRefErr3d`, without its class.
    pub(super) const REF_ERR_3D: u8 = 0x1C;
    /// 2.5.198.26 `PtgAdd`.
    pub(super) const ADD: u8 = 0x03;
    /// 2.5.198.90 `PtgSub`.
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
    /// 2.5.198.56 `PtgEq`.
    pub(super) const EQ: u8 = 0x0B;
    /// 2.5.198.64 `PtgGe`.
    pub(super) const GE: u8 = 0x0C;
    /// 2.5.198.65 `PtgGt`.
    pub(super) const GT: u8 = 0x0D;
    /// 2.5.198.78 `PtgNe`.
    pub(super) const NE: u8 = 0x0E;
    /// 2.5.198.95 `PtgUplus`.
    pub(super) const UPLUS: u8 = 0x12;
    /// 2.5.198.93 `PtgUminus`.
    pub(super) const UMINUS: u8 = 0x13;
    /// 2.5.198.81 `PtgPercent`.
    pub(super) const PERCENT: u8 = 0x14;
    /// 2.5.198.80 `PtgParen`.
    pub(super) const PAREN: u8 = 0x15;
    /// 2.5.198.89 `PtgStr`.
    pub(super) const STR: u8 = 0x17;
    /// 2.5.198.57 `PtgErr`.
    pub(super) const ERR: u8 = 0x1C;
    /// 2.5.198.42 `PtgBool`.
    pub(super) const BOOL: u8 = 0x1D;
    /// 2.5.198.66 `PtgInt`.
    pub(super) const INT: u8 = 0x1E;
    /// 2.5.198.79 `PtgNum`.
    pub(super) const NUM: u8 = 0x1F;
}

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
            Self::Reference => 0x20,
            Self::Value => 0x40,
            Self::Array => 0x60,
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

/// The functions that can return a reference ([MS-XLSX] 2.2.2
/// `ref-function-call`): of class reference where a reference is expected.
const RETURN_REFERENCE: [&str; 5] = ["CHOOSE", "IF", "INDEX", "INDIRECT", "OFFSET"];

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

/// The `iftab` of IF in Ftab ([MS-XLS] 2.5.198.17).
const IF: u16 = 0x0001;
/// The `iftab` of CHOOSE.
const CHOOSE: u16 = 0x0064;
/// The `iftab` of SUM.
const SUM: u16 = 0x0004;

/// The `iftab` of the volatile functions (spec §9.2, Q39): NOW, RAND,
/// OFFSET, CELL, INDIRECT, TODAY and INFO.
const VOLATILE: [u16; 7] = [74, 63, 78, 125, 148, 221, 244];

/// The limits of [MS-XLS] 2.5.198.104 (spec §9.2): the weighted size of
/// the Ptgs (`ACTUAL_EXPRESSION_SIZE`), the functions nested on the path to
/// any Ptg (`NESTING_DEPTH`) and the `OPERAND_COUNT` of the root.
const MAX_WEIGHTED_SIZE: usize = 1_800;
const MAX_FUNCTION_NESTING: usize = 8;
const MAX_OPERANDS: usize = 40;

/// The rows and columns of the xls grid ([MS-XLS] 2.5.198.84: a 16-bit row
/// and an 8-bit column).
const ROWS: u32 = 65_536;
const COLUMNS: u16 = 256;

/// A compiled Formula.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::xls) struct Compiled {
    /// The `rgce` of the `CellParsedFormula`.
    pub(in crate::xls) rgce: Vec<u8>,
    /// The Sheets it cites, possibly repeated, to check at `finish` (spec
    /// §5.2).
    pub(in crate::xls) sheets: Vec<String>,
    /// Whether it calls a volatile function, for `fAlwaysCalc` (spec §9.2).
    pub(in crate::xls) volatile: bool,
}

/// Compiles `text`, a Formula in Canonical Formula Syntax. A reference to
/// other Sheets gets the index of its `XTI` from `links`, which may grow
/// even if the Formula is then refused.
///
/// # Errors
///
/// The errors of [`parse`] and [`Links::xti`];
/// [`ErrorKind::InvalidValue`] for what xls cannot hold (spec §9.2): a
/// defined name, an array constant, a subnormal Number;
/// [`ErrorKind::LimitExceeded`] for a reference beyond 65,536 × 256.
pub(in crate::xls) fn compile(
    text: &str,
    links: &mut Links,
    budget: &mut MemoryBudget,
) -> Result<Compiled> {
    let formula = parse(text)?;
    if operand_count(&formula.expr) > MAX_OPERANDS {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            "formula keeps more than the 40 operands xls allows pending at once",
        ));
    }
    let mut compiler = Compiler {
        rgce: Vec::new(),
        links,
        budget,
        in_reference_expression: false,
        volatile: false,
        depth: 0,
        extra_weight: 0,
    };
    // [MS-XLS] 2.5.198.3: the result of a cell formula is a value.
    compiler.expr(&formula.expr, Class::Value)?;
    let mut rgce = compiler.rgce;
    let volatile = compiler.volatile;
    // The PtgAttrSemi below weighs its 4 bytes.
    let weight = rgce.len() + compiler.extra_weight + if volatile { 4 } else { 0 };
    if weight > MAX_WEIGHTED_SIZE {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("formula of {weight} weighted bytes, beyond the 1,800 of xls"),
        ));
    }
    // 2.5.198.104 `rgce`: a Formula with a volatile function starts with a
    // PtgAttrSemi (2.5.198.37), as Excel writes it. The offsets in the
    // tokens are relative, so nothing else moves.
    if volatile {
        rgce.splice(0..0, [ptg::ATTR, ptg::ATTR_SEMI, 0, 0]);
    }
    Ok(Compiled {
        rgce,
        sheets: cited_sheets(&formula),
        volatile,
    })
}

struct Compiler<'a> {
    rgce: Vec<u8>,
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
}

impl Compiler<'_> {
    /// `expr`, in the position of an operand of class `class`.
    fn expr(&mut self, expr: &Expr, class: Class) -> Result<()> {
        match expr {
            Expr::Operand(operand) => self.operand(&operand.kind, class),
            // [MS-XLS] 2.5.198.104 `unary-expression`: the operand, then the
            // operators from the innermost, the last one written.
            Expr::Prefix { ops, expr } => {
                self.expr(expr, class.of_values())?;
                for (_, op) in ops.iter().rev() {
                    self.rgce.push(match op {
                        PrefixOp::Plus => ptg::UPLUS,
                        PrefixOp::Minus => ptg::UMINUS,
                    });
                }
                Ok(())
            }
            Expr::Percent { expr, spaces } => {
                self.expr(expr, class.of_values())?;
                for _ in spaces {
                    self.rgce.push(ptg::PERCENT);
                }
                Ok(())
            }
            // A chain of operators of the same precedence, left to right.
            Expr::Infix { first, rest } => {
                if rest
                    .first()
                    .is_some_and(|(op, _)| op.level() >= INTERSECTION)
                {
                    return self.reference_expression(expr, first, rest, class);
                }
                // `binary-value-expression`: both operands, then the
                // operator.
                self.expr(first, class.of_values())?;
                for (op, operand) in rest {
                    self.expr(operand, class.of_values())?;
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
        expr: &Expr,
        first: &Expr,
        rest: &[(InfixOp, Expr)],
        class: Class,
    ) -> Result<()> {
        let mem = if self.in_reference_expression {
            None
        } else {
            let (error, function) = contents(expr);
            if error && !function {
                self.rgce
                    .extend([ptg::MEM_ERR | class.bits(), 0x17, 0, 0, 0]);
            } else {
                self.rgce.push(ptg::MEM_FUNC | class.bits());
            }
            // `cce`, written when the subexpression is known.
            self.rgce.extend([0, 0]);
            Some(self.rgce.len())
        };
        self.in_reference_expression = true;
        self.expr(first, Class::Reference)?;
        for (op, operand) in rest {
            self.expr(operand, Class::Reference)?;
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

    fn operand(&mut self, kind: &OperandKind, class: Class) -> Result<()> {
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
            OperandKind::Reference(reference) => self.reference(reference, class),
            // Spec §9.2: a PtgParen for every parenthesis, as Excel writes.
            OperandKind::Paren(inner) => {
                self.expr(inner, class)?;
                self.rgce.push(ptg::PAREN);
                Ok(())
            }
            OperandKind::Call(call) => self.call(call, class),
            // Spec §5.2: only reading makes them; rewriting them is refused.
            OperandKind::Spill(_) | OperandKind::Single(_) => Err(Error::new(
                ErrorKind::InvalidValue,
                "a formula cannot hold `#` or `@`",
            )),
        }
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

    /// [MS-XLS] 2.5.198.104 `function-call`: the arguments, then a
    /// `PtgFunc` (2.5.198.62) for a function with a fixed number of
    /// arguments or a `PtgFuncVar` (2.5.198.63) with the count. An argument
    /// A function call, within the `NESTING_DEPTH` of [MS-XLS]
    /// 2.5.198.104: IF, CHOOSE and SUM with `PtgAttrSum` count too.
    fn call(&mut self, call: &Call, class: Class) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_FUNCTION_NESTING {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "formula nests functions deeper than the 8 levels of xls",
            ));
        }
        let result = self.function_call(call, class);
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
    fn function_call(&mut self, call: &Call, class: Class) -> Result<()> {
        // Spec §9.2: the functions of Ftab that ECMA-376-1 defines.
        let Some(function) = function(&call.name) else {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!("the function {} is not available in xls", call.name),
            ));
        };
        function.check_arguments(call.args.len())?;
        if VOLATILE.contains(&function.index) {
            self.volatile = true;
        }
        let own = match class {
            Class::Reference if RETURN_REFERENCE.contains(&function.name) => Class::Reference,
            Class::Reference if RETURN_ARRAY.contains(&function.name) => Class::Array,
            Class::Reference => Class::Value,
            other => other,
        };
        let lazy = function.index == IF || function.index == CHOOSE;
        let classes: Vec<Class> = (0..call.args.len())
            .map(|position| match function.params.get(position) {
                Some(Param::R | Param::RV) => Class::Reference,
                _ if takes_array(function.name, position) => Class::Array,
                _ if class == Class::Array && !(lazy && position == 0) => Class::Array,
                _ => Class::Value,
            })
            .collect();
        if function.index == IF {
            return self.if_expression(&call.args, &classes, own);
        }
        if function.index == CHOOSE {
            return self.choose_expression(&call.args, &classes, own);
        }
        for (argument, &class) in call.args.iter().zip(&classes) {
            self.argument(argument, class)?;
        }
        // 2.5.198.104 `expression PtgAttrSum`: Excel writes SUM with one
        // argument as a PtgAttrSum (2.5.198.41) instead of a PtgFuncVar.
        if function.index == SUM && call.args.len() == 1 {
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

    /// An argument of a function: an expression, or a `PtgMissArg`
    /// (2.5.198.74) if left out.
    fn argument(&mut self, argument: &Argument, class: Class) -> Result<()> {
        match argument {
            Argument::Expr(expr) => self.expr(expr, class),
            Argument::Empty(_) => {
                self.rgce.push(ptg::MISS_ARG);
                Ok(())
            }
        }
    }

    /// [MS-XLS] 2.5.198.104 `if-expression`, as Excel writes IF (spec
    /// §9.2): the condition, a `PtgAttrIf` (2.5.198.36) that skips to the
    /// second branch, each branch followed by a `PtgAttrGoto` (2.5.198.35)
    /// that skips to the end, then the `PtgFuncVar` of IF. `args` holds 2 or
    /// 3 arguments, as [`super::Function::check_arguments`] checked.
    fn if_expression(&mut self, args: &[Argument], classes: &[Class], class: Class) -> Result<()> {
        let Some((condition, branches)) = args.split_first() else {
            return Ok(());
        };
        let mut classes = classes.iter().copied();
        self.argument(condition, classes.next().unwrap_or(Class::Value))?;
        self.rgce.extend([ptg::ATTR, ptg::ATTR_IF, 0, 0]);
        let attr_if = self.rgce.len();
        let mut gotos = Vec::with_capacity(branches.len());
        for branch in branches {
            self.argument(branch, classes.next().unwrap_or(Class::Reference))?;
            self.rgce.extend([ptg::ATTR, ptg::ATTR_GOTO, 0, 0]);
            gotos.push(self.rgce.len());
        }
        let count: u8 = fit(args.len(), "cparams")?;
        self.rgce.push(ptg::FUNC_VAR | class.bits());
        self.rgce.push(count);
        self.rgce.extend(IF.to_le_bytes());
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
    /// arguments, as [`super::Function::check_arguments`] checked.
    fn choose_expression(
        &mut self,
        args: &[Argument],
        classes: &[Class],
        class: Class,
    ) -> Result<()> {
        let Some((index, choices)) = args.split_first() else {
            return Ok(());
        };
        let mut classes = classes.iter().copied();
        self.argument(index, classes.next().unwrap_or(Class::Value))?;
        // At most 29 choices: `cOffset` and the offsets fit in a u16.
        let count: u16 = fit(choices.len(), "cOffset")?;
        self.rgce.extend([ptg::ATTR, ptg::ATTR_CHOOSE]);
        self.rgce.extend(count.to_le_bytes());
        let offsets = self.rgce.len();
        self.rgce.resize(offsets + 2 * (choices.len() + 1), 0);
        let mut gotos = Vec::with_capacity(choices.len());
        for choice in choices {
            self.argument(choice, classes.next().unwrap_or(Class::Reference))?;
            self.rgce.extend([ptg::ATTR, ptg::ATTR_GOTO, 0, 0]);
            gotos.push(self.rgce.len());
        }
        let count: u8 = fit(args.len(), "cparams")?;
        self.rgce.push(ptg::FUNC_VAR | class.bits());
        self.rgce.push(count);
        self.rgce.extend(CHOOSE.to_le_bytes());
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
        bits |= 0x4000;
    }
    if !row_absolute {
        bits |= 0x8000;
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
    let _ = walk(expr, &mut |kind| {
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
        Ok(())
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
mod tests {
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
        let mut budget = MemoryBudget::new(1 << 20).unwrap();
        let mut links = probe_links(&mut budget);
        compile(text, &mut links, &mut budget)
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

    /// The `rgce` Excel wrote for probe `index` (from 0) of
    /// formula-probes.xls, from its dump.
    fn excel(index: usize) -> Vec<u8> {
        let dump = include_str!("../../../tests/files/excel/formula-probes-dump.txt");
        let prefix = format!("F r{index} ");
        let line = dump.lines().find(|line| line.starts_with(&prefix)).unwrap();
        let hex = line
            .split(' ')
            .find_map(|field| field.strip_prefix("rgce="))
            .unwrap();
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    /// The probes of `Build-FormulaProbes` in make-fixtures.ps1 that the
    /// compiler writes as Excel does, by their index in the dump: all but
    /// the array constants (refused, #122), the spaces (dropped, #99) and
    /// `mem-local-top` (`PtgMemArea`, Q47).
    const PROBES: &[(usize, &str, &str)] = &[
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
        (48, "const-missing-arg", "=IF(data!A1,,1)"),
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

    /// The probes of the dump that the compiler writes otherwise than
    /// Excel, on purpose (spec §9.2).
    const DEPARTURES: &[(usize, &str, &str)] = &[
        (46, "const-array", "=SUM({1,2;3,4})"),
        (47, "const-array-mixed", "=INDEX({1,\"a\";TRUE,#N/A},2,2)"),
        (49, "space", "=SUM( data!A1 , data!A2 )"),
        (125, "mem-local-top", "=A1:A2 A2:A3"),
    ];

    /// `rgce` without its `PtgAttrSpace` tokens (2.5.198.38: 0x19, 0x40 and
    /// two bytes), for a Formula of operands and functions only.
    fn without_spaces(rgce: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < rgce.len() {
            if rgce[at..].starts_with(&[0x19, 0x40]) {
                at += 4;
            } else {
                out.push(rgce[at]);
                at += 1;
            }
        }
        out
    }

    // Every probe of formula-probes.xls is either written as Excel writes it
    // or departs from it for a reason of spec §9.2 (sub-part 3.7l).
    #[test]
    fn every_probe_of_the_dump_is_covered() {
        let dump = include_str!("../../../tests/files/excel/formula-probes-dump.txt");
        let count = dump.lines().filter(|line| line.starts_with("F r")).count();
        let mut covered: Vec<usize> = PROBES
            .iter()
            .chain(DEPARTURES)
            .map(|&(index, _, _)| index)
            .collect();
        covered.sort_unstable();
        assert_eq!(covered, (0..count).collect::<Vec<_>>());
        for &(index, name, text) in DEPARTURES {
            let saved = excel(index);
            match name {
                // Array constants are refused (#122).
                "const-array" | "const-array-mixed" => {
                    assert_eq!(rejects(text).kind(), ErrorKind::InvalidValue, "{name}");
                }
                // Spaces are dropped (#99): Excel's bytes without them.
                "space" => assert_eq!(rgce(text), without_spaces(&saved), "{name}"),
                // PtgMemFunc instead of PtgMemArea (Q47, #142): the same
                // subexpression, without the areas in RgbExtra.
                _ => {
                    let ours = rgce(text);
                    assert_eq!(saved[0], 0x46, "{name}: PtgMemArea");
                    assert_eq!(ours[0], 0x49, "{name}: PtgMemFunc");
                    assert_eq!(ours[1..], saved[5..], "{name}: cce and subexpression");
                }
            }
        }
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
        assert_eq!(compiled.sheets, ["data", "Altro foglio", "data", "S3"]);
        assert_eq!(compile_probe("=A1").unwrap().sheets, Vec::<String>::new());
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
        assert_eq!(rgce("=pi( )"), [0x41, 19, 0]);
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
