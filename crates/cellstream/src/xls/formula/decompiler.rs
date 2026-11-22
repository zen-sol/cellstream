//! The decompiler of xls Formulas (spec §5.2, §9.2): the `Rgce` of a
//! `CellParsedFormula` ([MS-XLS] 2.5.198.3), Ptg tokens in reverse Polish
//! order, to a Formula in Canonical Formula Syntax.

use super::ptg;
use crate::ErrorValue;
use crate::formula::ast::{
    Area, CellRef, Column, Constant, Expr, Formula, InfixOp, Operand, OperandKind, PrefixOp,
    Reference, Row, Sheets,
};
use crate::formula::{MAX_NESTING, canonical, needs_quotes};
use crate::xls::cell::error_value;
use crate::xls::link_table::LinkTable;

/// What a Formula of the Workbook can point to.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the xls reader reads Formulas from 4.32")
)]
pub(in crate::xls) struct Workbook<'a> {
    /// The names of the Sheets of every `BoundSheet8`, worksheets or not:
    /// an `XTI` counts them all.
    pub(in crate::xls) sheets: &'a [String],
    pub(in crate::xls) links: &'a LinkTable,
}

/// The Formula of `rgce` in Canonical Formula Syntax, with its `=`; `None`
/// if it cannot be translated (spec §5.2): a Ptg unknown, cut short or out
/// of place.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the xls reader reads Formulas from 4.32")
)]
pub(in crate::xls) fn decompile(rgce: &[u8], workbook: &Workbook<'_>) -> Option<String> {
    let mut tokens = Tokens { rest: rgce };
    let mut stack = Stack::default();
    while let Some(ptg) = tokens.u8() {
        let item = match ptg {
            ptg::STR => constant(Constant::Text(tokens.short_string()?)),
            ptg::ERR => constant(Constant::Error(error_value(tokens.u8()?)?)),
            ptg::BOOL => constant(Constant::Bool(match tokens.u8()? {
                0 => false,
                1 => true,
                _ => return None,
            })),
            ptg::INT => constant(Constant::Number(f64::from(u16::from_le_bytes(
                tokens.bytes()?,
            )))),
            ptg::NUM => number(f64::from_le_bytes(tokens.bytes()?))?,
            ptg::ADD..=ptg::NE => {
                let right = stack.pop()?;
                let left = stack.pop()?;
                let op = *VALUE_OPERATORS.get(usize::from(ptg - ptg::ADD))?;
                binary(left, op, right)?
            }
            // [MS-XLS] 2.5.198.104 `binary-reference-expression`: the
            // grammar of spec §5.2 takes only references on both sides.
            ptg::ISECT | ptg::UNION | ptg::RANGE => {
                let right = stack.pop().filter(|item| item.expr.is_reference())?;
                let left = stack.pop().filter(|item| item.expr.is_reference())?;
                let op = match ptg {
                    ptg::ISECT => InfixOp::Intersection,
                    ptg::UNION => InfixOp::Union,
                    _ => InfixOp::Range,
                };
                binary(left, op, right)?
            }
            ptg::UPLUS => stack.pop_item()?.prefix(PrefixOp::Plus)?,
            ptg::UMINUS => stack.pop_item()?.prefix(PrefixOp::Minus)?,
            ptg::PERCENT => stack.pop()?.percent()?,
            ptg::PAREN => stack.pop()?.paren()?,
            // Each of these PtgAttr tokens is four bytes long; spaces are not
            // read back (spec §5.2, user decision 4.31).
            ptg::ATTR => match tokens.bytes::<3>()? {
                [
                    ptg::ATTR_SEMI
                    | ptg::ATTR_SPACE
                    | ptg::ATTR_SPACE_SEMI
                    | ptg::ATTR_BAXCEL
                    | ptg::ATTR_BAXCEL_SEMI,
                    ..,
                ] => continue,
                _ => return None,
            },
            // The operands with a class ([MS-XLS] 2.5.198.44 PtgDataType)
            // in bits 5 and 6, which reading ignores; bit 7 is reserved.
            classed if classed & 0x60 != 0 && classed & 0x80 == 0 => match classed & 0x1F {
                ptg::REF => reference(Area::Cell(tokens.cell()?)),
                ptg::AREA => reference(tokens.area()?),
                // 2.5.198.86 PtgRefErr and 2.5.198.29 PtgAreaErr, with the
                // bytes of a RgceLoc or a RgceArea unused.
                ptg::REF_ERR => {
                    tokens.bytes::<4>()?;
                    constant(Constant::Error(ErrorValue::Ref))
                }
                ptg::AREA_ERR => {
                    tokens.bytes::<8>()?;
                    constant(Constant::Error(ErrorValue::Ref))
                }
                // 2.5.198.85 PtgRef3d, 2.5.198.28 PtgArea3d, 2.5.198.87
                // PtgRefErr3d and 2.5.198.30 PtgAreaErr3d: the `ixti` of
                // the Sheets, then the local forms.
                ptg::REF_3D..=ptg::AREA_ERR_3D => {
                    let sheets = workbook.sheets(u16::from_le_bytes(tokens.bytes()?))?;
                    let area = match classed & 0x1F {
                        ptg::REF_3D => Area::Cell(tokens.cell()?),
                        ptg::AREA_3D => tokens.area()?,
                        ptg::REF_ERR_3D => {
                            tokens.bytes::<4>()?;
                            Area::Error
                        }
                        _ => {
                            tokens.bytes::<8>()?;
                            Area::Error
                        }
                    };
                    Item::new(operand(OperandKind::Reference(Reference {
                        sheets: Some(sheets),
                        area,
                    })))
                }
                _ => return None,
            },
            _ => return None,
        };
        stack.items.push(item);
    }
    let expr = stack.pop().filter(|_| stack.items.is_empty())?.expr;
    Some(canonical(&Formula { expr }))
}

impl Workbook<'_> {
    /// The Sheet prefix of the `XTI` `ixti`: one Sheet, or the first and
    /// the last, between apostrophes only where the parser needs them
    /// (spec §9.2, user decision 4.31). `None` for another Workbook, a
    /// deleted Sheet or an index out of range.
    fn sheets(&self, ixti: u16) -> Option<Sheets> {
        let (first, last) = self.links.own_sheets(ixti)?;
        let name = |index: usize| self.sheets.get(index).cloned();
        let first_name = name(first)?;
        let last_name = if last == first {
            None
        } else {
            Some(name(last)?)
        };
        let quoted = needs_quotes(&first_name, last_name.as_deref());
        Some(Sheets {
            workbook: None,
            first: first_name,
            last: last_name,
            quoted,
        })
    }
}

/// The operands read and not yet used by an operator.
#[derive(Default)]
struct Stack {
    items: Vec<Item>,
}

impl Stack {
    /// The last operand, its prefix operators still apart.
    fn pop_item(&mut self) -> Option<Item> {
        self.items.pop()
    }

    /// The last operand, its prefix operators in its expression.
    fn pop(&mut self) -> Option<Item> {
        self.items.pop().map(Item::folded)
    }
}

/// An operand on the [`Stack`]: an expression, the prefix operators applied
/// to it so far, the last applied last, and the parentheses and calls
/// nested in it at most. A run of prefix operators becomes a single
/// [`Expr::Prefix`] once the operand is used, in the order of the text, so a
/// long run costs no more than its length.
struct Item {
    expr: Expr,
    prefix: Vec<PrefixOp>,
    depth: u32,
}

impl Item {
    fn new(expr: Expr) -> Self {
        Self {
            expr,
            prefix: Vec::new(),
            depth: 0,
        }
    }

    /// The operand with its prefix operators in its expression.
    fn folded(self) -> Self {
        if self.prefix.is_empty() {
            return self;
        }
        Self {
            expr: Expr::Prefix {
                ops: self
                    .prefix
                    .into_iter()
                    .rev()
                    .map(|op| (String::new(), op))
                    .collect(),
                expr: Box::new(self.expr),
            },
            prefix: Vec::new(),
            depth: self.depth,
        }
    }

    /// The operand between parentheses; `None` beyond the levels of nesting
    /// of the parser (spec §5.2).
    fn paren(self) -> Option<Self> {
        let item = self.folded();
        let depth = item.depth + 1;
        (depth <= MAX_NESTING).then(|| Self {
            expr: operand(OperandKind::Paren(Box::new(item.expr))),
            prefix: Vec::new(),
            depth,
        })
    }

    /// `op` applied to the operand. The parser reads `-x%` as `(-x)%` and
    /// `-1+2` as `(-1)+2`: an operand that holds together less than a
    /// prefix operator goes between parentheses.
    fn prefix(mut self, op: PrefixOp) -> Option<Self> {
        if self.prefix.is_empty() && binding(&self.expr) <= UNARY {
            self = self.paren()?;
        }
        self.prefix.push(op);
        Some(self)
    }

    /// The operand followed by `%`. The parser reads `-x%` as `(-x)%`, so
    /// only an infix chain of values goes between parentheses.
    fn percent(self) -> Option<Self> {
        let Self { expr, depth, .. } = self.folded();
        if let Expr::Percent { expr, mut spaces } = expr {
            spaces.push(String::new());
            return Some(Self {
                expr: Expr::Percent { expr, spaces },
                prefix: Vec::new(),
                depth,
            });
        }
        let mut inner = Self {
            expr,
            prefix: Vec::new(),
            depth,
        };
        if binding(&inner.expr) < UNARY {
            inner = inner.paren()?;
        }
        Some(Self {
            expr: Expr::Percent {
                expr: Box::new(inner.expr),
                spaces: vec![String::new()],
            },
            prefix: Vec::new(),
            depth: inner.depth,
        })
    }
}

/// The Ptg tokens left to read.
struct Tokens<'a> {
    rest: &'a [u8],
}

impl Tokens<'_> {
    fn u8(&mut self) -> Option<u8> {
        let (&byte, rest) = self.rest.split_first()?;
        self.rest = rest;
        Some(byte)
    }

    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, rest) = self.rest.split_first_chunk::<N>()?;
        self.rest = rest;
        Some(*bytes)
    }

    /// An [MS-XLS] 2.5.198.109 `RgceLoc`: the row, then the column with
    /// `fRwRel` and `fColRel`.
    fn cell(&mut self) -> Option<CellRef> {
        let row = u16::from_le_bytes(self.bytes()?);
        let column = u16::from_le_bytes(self.bytes()?);
        cell(row, column)
    }

    /// An [MS-XLS] 2.5.198.105 `RgceArea`: the first and last rows, then the
    /// first and last columns. Spec §9.2 (user decision 4.31): the 65,536
    /// rows are whole columns, as Excel shows them; the 256 columns whole
    /// rows; both whole rows.
    fn area(&mut self) -> Option<Area> {
        let [first_row, last_row, first_column, last_column] =
            [(); 4].map(|()| self.bytes().map(u16::from_le_bytes));
        let first = cell(first_row?, first_column?)?;
        let last = cell(last_row?, last_column?)?;
        let all_rows = first.row.index == 0 && last.row.index == u32::from(u16::MAX);
        let all_columns = first.column.index == 0 && last.column.index == COLUMNS - 1;
        Some(if all_columns {
            Area::Rows(first.row, last.row)
        } else if all_rows {
            Area::Columns(first.column, last.column)
        } else {
            Area::Cells(first, last)
        })
    }

    /// An [MS-XLS] 2.5.240 `ShortXLUnicodeString`: `cch`, `fHighByte`, then
    /// the characters, one byte each or UTF-16; a lone surrogate becomes
    /// U+FFFD, as in the other strings of xls (spec §9.2).
    fn short_string(&mut self) -> Option<String> {
        let count = usize::from(self.u8()?);
        let high = self.u8()? & 0x01 == 1;
        let width = if high { 2 } else { 1 };
        let (chars, rest) = self.rest.split_at_checked(count * width)?;
        self.rest = rest;
        Some(if high {
            let units: Vec<u16> = chars
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&unit| u16::from_le_bytes(unit))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            chars.iter().map(|&byte| char::from(byte)).collect()
        })
    }
}

/// The value operators from `PtgAdd` (0x03) to `PtgNe` (0x0E), in the
/// order of their first byte ([MS-XLS] 2.5.198.25).
const VALUE_OPERATORS: [InfixOp; 12] = [
    InfixOp::Add,
    InfixOp::Subtract,
    InfixOp::Multiply,
    InfixOp::Divide,
    InfixOp::Power,
    InfixOp::Concat,
    InfixOp::Less,
    InfixOp::LessEqual,
    InfixOp::Equal,
    InfixOp::GreaterEqual,
    InfixOp::Greater,
    InfixOp::NotEqual,
];

/// How tightly an expression holds together as an operand, as the parser
/// of the Canonical Formula Syntax reads it: an infix chain by twice its
/// level, the prefix operators and `%` between `^` and the reference
/// operators (ECMA-376-1 §18.17.2.2), an operand above all.
fn binding(expr: &Expr) -> u8 {
    match expr {
        Expr::Infix { rest, .. } => rest.first().map_or(u8::MAX, |(op, _)| 2 * op.level()),
        Expr::Prefix { .. } | Expr::Percent { .. } => UNARY,
        Expr::Operand(_) => u8::MAX,
    }
}

/// The [`binding`] of the prefix operators and `%`.
const UNARY: u8 = 2 * crate::formula::ast::POWER + 1;

/// `left op right`, with parentheses around an operand that holds together
/// less than the operator: on the left less than its level, on the right
/// as much or less, since the operators of a level read left to right.
fn binary(left: Item, op: InfixOp, right: Item) -> Option<Item> {
    let level = 2 * op.level();
    let left = if binding(&left.expr) < level {
        left.paren()?
    } else {
        left
    };
    let right = if binding(&right.expr) <= level {
        right.paren()?
    } else {
        right
    };
    let depth = left.depth.max(right.depth);
    let expr = match left.expr {
        // The parser keeps the operators of a level in a single chain.
        Expr::Infix { first, mut rest }
            if rest
                .first()
                .is_some_and(|(chained, _)| chained.level() == op.level()) =>
        {
            rest.push((op, right.expr));
            Expr::Infix { first, rest }
        }
        left => Expr::Infix {
            first: Box::new(left),
            rest: vec![(op, right.expr)],
        },
    };
    Some(Item {
        expr,
        prefix: Vec::new(),
        depth,
    })
}

/// The columns of xls ([MS-XLS] 2.5.198.109: `col` MUST be at most 0xFF).
const COLUMNS: u16 = 256;

/// The cell of a row and of the `column` field of an [MS-XLS] 2.5.198.109
/// `RgceLoc` (2.5.198.105 `RgceArea` holds the same fields), a 2.5.51
/// `ColRelU`: bits 0–13 the column, bit 14 `colRelative`, bit 15
/// `rowRelative`. Spec §9.2 (user decision 4.31): a column beyond the 256
/// of xls gives `None`.
fn cell(row: u16, column: u16) -> Option<CellRef> {
    let index = column & 0x3FFF;
    (index < COLUMNS).then_some(CellRef {
        column: Column {
            index,
            absolute: column & 0x4000 == 0,
        },
        row: Row {
            index: u32::from(row),
            absolute: column & 0x8000 == 0,
        },
    })
}

/// A reference without a Sheet.
fn reference(area: Area) -> Item {
    Item::new(operand(OperandKind::Reference(Reference {
        sheets: None,
        area,
    })))
}

/// `kind` as an expression, without whitespace.
fn operand(kind: OperandKind) -> Expr {
    Expr::Operand(Operand {
        before: String::new(),
        kind,
        after: String::new(),
    })
}

fn constant(value: Constant) -> Item {
    Item::new(operand(OperandKind::Constant(value)))
}

/// [MS-XLS] 2.5.198.79 `PtgNum`, an `Xnum`: a negative one as a minus
/// before its absolute value, the form the AST gives a sign. Spec §5.2: NaN
/// and the infinities cannot be translated.
fn number(value: f64) -> Option<Item> {
    if !value.is_finite() {
        return None;
    }
    let item = constant(Constant::Number(value.abs()));
    if value < 0.0 {
        item.prefix(PrefixOp::Minus)
    } else {
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::super::compiler::tests::{PROBES, excel};
    use super::*;
    use crate::memory::MemoryBudget;
    use crate::xls::records::Records;

    const DUMP: &str = include_str!("../../../tests/files/excel/formula-probes-dump.txt");

    /// The bytes of the line of the dump that starts with `name`.
    fn dumped(name: &str) -> Vec<u8> {
        let line = DUMP.lines().find(|line| line.starts_with(name)).unwrap();
        let hex = line.split(' ').nth(1).unwrap();
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    /// A stream of the records `(type, data)`.
    fn stream(records: &[(u16, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (kind, data) in records {
            bytes.extend(kind.to_le_bytes());
            bytes.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            bytes.extend(*data);
        }
        bytes
    }

    /// The links of the records of `stream`.
    fn links_of(stream: &[u8]) -> LinkTable {
        let mut records = Records::new(std::io::Cursor::new(stream));
        let mut budget = MemoryBudget::new(1 << 20).unwrap();
        let mut links = LinkTable::default();
        while let Some(kind) = records.next().unwrap() {
            links.read(kind, &mut records, &mut budget).unwrap();
        }
        links
    }

    /// The Sheets of formula-probes.xls, in the order of their `BoundSheet8`.
    fn probe_sheets() -> Vec<String> {
        ["probes", "data", "Altro foglio", "S3"]
            .map(str::to_owned)
            .to_vec()
    }

    /// The links Excel wrote in formula-probes.xls: its `SupBook` and its
    /// `ExternSheet`, from the dump.
    fn probe_links() -> LinkTable {
        links_of(&stream(&[
            (0x01AE, &dumped("SupBook ")),
            (0x0017, &dumped("ExternSheet ")),
        ]))
    }

    /// `rgce` decompiled in the Workbook of formula-probes.xls.
    fn decompile(rgce: &[u8]) -> Option<String> {
        let (sheets, links) = (probe_sheets(), probe_links());
        super::decompile(
            rgce,
            &Workbook {
                sheets: &sheets,
                links: &links,
            },
        )
    }

    // [MS-XLS] 2.5.198.66 PtgInt.
    #[test]
    fn an_integer() {
        assert_eq!(decompile(&[0x1E, 1, 0]).as_deref(), Some("=1"));
    }

    fn num(value: f64) -> Vec<u8> {
        let mut rgce = vec![0x1F];
        rgce.extend(value.to_le_bytes());
        rgce
    }

    // [MS-XLS] 2.5.198.89 PtgStr (a 2.5.240 ShortXLUnicodeString),
    // 2.5.198.42 PtgBool, 2.5.198.57 PtgErr and 2.5.198.79 PtgNum, in
    // Canonical Formula Syntax (spec §5.2).
    #[test]
    fn constants() {
        for (rgce, text) in [
            (vec![0x17, 3, 0, b'a', b'"', b'b'], "=\"a\"\"b\""),
            (vec![0x17, 2, 1, 0xAC, 0x20, 0x3D, 0xD8], "=\"€\u{FFFD}\""),
            (vec![0x17, 1, 0, 0xE0], "=\"à\""),
            (vec![0x1D, 0], "=FALSE"),
            (vec![0x1C, 0x07], "=#DIV/0!"),
            (vec![0x1C, 0x2B], "=#GETTING_DATA"),
            (num(-2.5), "=-2.5"),
            (num(-0.0), "=0"),
            (num(1e-7), "=1E-7"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{rgce:02X?}");
        }
    }

    // Spec §5.2 (user decision 4.31): what cannot be translated gives
    // `None`, never an error: a Ptg unknown or cut short, a constant out of
    // its range, tokens that make no single expression.
    #[test]
    fn broken_tokens_give_none() {
        for rgce in [
            vec![],
            vec![0x00],
            vec![0xFF],
            vec![0x1E, 1],
            vec![0x17, 2, 0, b'a'],
            vec![0x17, 1, 1, b'a'],
            vec![0x1D, 2],
            vec![0x1C, 0x01],
            num(f64::NAN),
            num(f64::INFINITY),
            num(f64::NEG_INFINITY),
            vec![0x1E, 1, 0, 0x1E, 2, 0],
        ] {
            assert_eq!(decompile(&rgce), None, "{rgce:02X?}");
        }
    }

    /// `PtgInt` of `value`.
    fn int(value: u16) -> Vec<u8> {
        let mut rgce = vec![0x1E];
        rgce.extend(value.to_le_bytes());
        rgce
    }

    /// The tokens of `parts` one after the other.
    fn tokens(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    // [MS-XLS] 2.5.198.104 `binary-value-expression`: both operands, then
    // the operator (2.5.198.26 PtgAdd to 2.5.198.78 PtgNe).
    #[test]
    fn value_operators() {
        let (one, two) = (int(1), int(2));
        for (op, text) in [
            (0x03, "=1+2"),
            (0x04, "=1-2"),
            (0x05, "=1*2"),
            (0x06, "=1/2"),
            (0x07, "=1^2"),
            (0x08, "=1&2"),
            (0x09, "=1<2"),
            (0x0A, "=1<=2"),
            (0x0B, "=1=2"),
            (0x0C, "=1>=2"),
            (0x0D, "=1>2"),
            (0x0E, "=1<>2"),
        ] {
            let rgce = tokens(&[&one, &two, &[op]]);
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{op:02X}");
        }
        assert_eq!(decompile(&tokens(&[&one, &[0x03]])), None);
    }

    // Spec §5.2 (user decision 4.31): without a PtgParen, the parentheses
    // the precedence of ECMA-376-1 §18.17.2.2 needs are added, so the text
    // keeps the meaning of the tokens; operators of a level read left to
    // right.
    #[test]
    fn precedence_adds_the_parentheses_it_needs() {
        let (one, two, three) = (int(1), int(2), int(3));
        let (add, sub, mul, power) = (&[0x03][..], &[0x04][..], &[0x05][..], &[0x07][..]);
        for (rgce, text) in [
            (tokens(&[&one, &two, add, &three, mul]), "=(1+2)*3"),
            (tokens(&[&one, &two, &three, add, mul]), "=1*(2+3)"),
            (tokens(&[&one, &two, &three, mul, add]), "=1+2*3"),
            (tokens(&[&one, &two, mul, &three, add]), "=1*2+3"),
            (tokens(&[&one, &two, sub, &three, sub]), "=1-2-3"),
            (tokens(&[&one, &two, &three, sub, sub]), "=1-(2-3)"),
            (tokens(&[&one, &two, power, &three, power]), "=1^2^3"),
            (tokens(&[&one, &two, &three, power, power]), "=1^(2^3)"),
            (tokens(&[&one, &two, &three, add, &[0x0B]]), "=1=2+3"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
    }

    // [MS-XLS] 2.5.198.104 `unary-expression` (2.5.198.95 PtgUplus,
    // 2.5.198.93 PtgUminus, 2.5.198.81 PtgPercent) and
    // `display-precedence-specifier` (2.5.198.80 PtgParen). The prefix
    // operators bind tighter than `%`, and both tighter than `^` (spec
    // §5.2, ECMA-376-1 §18.17.2.2): parentheses only where the tokens need
    // them.
    #[test]
    fn unary_operators_and_parentheses() {
        let (one, two) = (int(1), int(2));
        let (plus, minus, percent, paren) = (&[0x12][..], &[0x13][..], &[0x14][..], &[0x15][..]);
        let (add, power) = (&[0x03][..], &[0x07][..]);
        for (rgce, text) in [
            (tokens(&[&one, plus]), "=+1"),
            (tokens(&[&one, minus]), "=-1"),
            (tokens(&[&one, percent]), "=1%"),
            (tokens(&[&one, minus, minus]), "=--1"),
            (tokens(&[&one, plus, minus]), "=-+1"),
            (tokens(&[&one, percent, percent]), "=1%%"),
            (tokens(&[&one, minus, percent]), "=-1%"),
            (tokens(&[&one, percent, minus]), "=-(1%)"),
            (tokens(&[&one, &two, add, minus]), "=-(1+2)"),
            (tokens(&[&one, &two, add, percent]), "=(1+2)%"),
            (tokens(&[&one, minus, &two, power]), "=-1^2"),
            (tokens(&[&one, &two, power, minus]), "=-(1^2)"),
            (tokens(&[&num(-2.0), minus]), "=--2"),
            (tokens(&[&num(-2.0), percent]), "=-2%"),
            (tokens(&[&one, &two, add, paren]), "=(1+2)"),
            (tokens(&[&one, paren, paren]), "=((1))"),
            (tokens(&[&one, &two, add, paren, &two, &[0x05]]), "=(1+2)*2"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        for rgce in [vec![0x12], vec![0x14], vec![0x15]] {
            assert_eq!(decompile(&rgce), None, "{rgce:02X?}");
        }
    }

    // [MS-XLS] 2.5.198.37 PtgAttrSemi, 2.5.198.38 PtgAttrSpace, 2.5.198.39
    // PtgAttrSpaceSemi and 2.5.198.33 PtgAttrBaxcel leave the text as it is:
    // spaces are not read back (spec §5.2, user decision 4.31).
    #[test]
    fn display_and_volatile_tokens_are_skipped() {
        let (one, two) = (int(1), int(2));
        let semi = [0x19, 0x01, 0, 0];
        let space = |kind: u8, count: u8| [0x19, 0x40, kind, count];
        for (rgce, text) in [
            (tokens(&[&semi, &one]), "=1"),
            (tokens(&[&[0x19, 0x41, 0, 2], &one]), "=1"),
            (tokens(&[&[0x19, 0x20, 0, 0], &one]), "=1"),
            (tokens(&[&[0x19, 0x21, 0, 0], &one]), "=1"),
            (
                tokens(&[
                    &space(0, 1),
                    &one,
                    &space(1, 2),
                    &two,
                    &space(6, 1),
                    &[0x03],
                ]),
                "=1+2",
            ),
            (
                tokens(&[&one, &two, &[0x03], &space(2, 1), &space(4, 1), &[0x15]]),
                "=(1+2)",
            ),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{rgce:02X?}");
        }
        for rgce in [
            tokens(&[&[0x19, 0x80, 0, 0], &one]),
            vec![0x19, 0x40, 0],
            tokens(&[&semi]),
        ] {
            assert_eq!(decompile(&rgce), None, "{rgce:02X?}");
        }
    }

    // Spec §5.2: the 64 levels of nesting of the parser hold for the
    // decompiler too, counting the parentheses it adds; beyond them the
    // Formula gives `None`. A run of prefix operators or a chain of
    // operators is no nesting, however long.
    #[test]
    fn nesting_stops_at_64_levels() {
        let one = int(1);
        let parens = |levels: usize| tokens(&[&one, &vec![0x15; levels]]);
        let nested = |levels: usize| format!("={}1{}", "(".repeat(levels), ")".repeat(levels));
        assert_eq!(decompile(&parens(64)), Some(nested(64)));
        assert_eq!(decompile(&parens(65)), None);
        // 1-(1-(1-…)): each subtraction on the right adds a level.
        let subtractions = |levels: usize| {
            let mut rgce = one.repeat(levels + 1);
            rgce.extend(vec![0x04; levels]);
            rgce
        };
        let text = decompile(&subtractions(65)).unwrap();
        assert_eq!(text.matches('(').count(), 64);
        assert_eq!(decompile(&subtractions(66)), None);
        // An added parenthesis inside 64 written ones goes beyond.
        let mixed = tokens(&[&one, &one, &one, &[0x03, 0x04], &[0x15; 64]]);
        assert_eq!(decompile(&mixed), None);
        let minus = tokens(&[&one, &vec![0x13; 10_000]]);
        assert_eq!(decompile(&minus), Some(format!("={}1", "-".repeat(10_000))));
        // 1+1+…: a chain read left to right.
        let sum = tokens(&[&one, &tokens(&[&one, &[0x03]]).repeat(9_999)]);
        assert_eq!(decompile(&sum), Some(format!("={}1", "1+".repeat(9_999))));
    }

    // Spec §5.2, §9.2: a Formula the compiler writes reads back as written.
    #[test]
    fn compiled_formulas_read_back() {
        for text in [
            "=1+2*3-4/5^6&\"x\"",
            "=(1+2)*3",
            "=1-(2-3)",
            "=1^(2^3)",
            "=-1^2",
            "=-(1^2)",
            "=--+1",
            "=1%%",
            "=-(1%)",
            "=(-1)%",
            "=((1))",
            "=\"a\"\"b\"&\"€\"",
            "=TRUE<>FALSE",
            "=#N/A",
            "=0.1+65535+65536+1E+300",
            "=1<2=(3>=4)",
            "=A1+$B$2*C$3-$D4",
            "=A1:B2&$B$2:$IV$65536",
            "=A:A+$C:D+1:1+$2:$3",
            "=#REF!+-A1%",
        ] {
            let mut budget = crate::memory::MemoryBudget::new(1 << 20).unwrap();
            let compiled =
                super::super::compile(text, &mut crate::xls::links::Links::default(), &mut budget)
                    .unwrap();
            let read = decompile(&compiled.rgce);
            assert_eq!(read.as_deref(), Some(text), "{text}");
        }
    }

    /// A `PtgRef` of class `class` (0x20, 0x40 or 0x60) to `row` and the
    /// `column` field of a 2.5.198.109 `RgceLoc`, a 2.5.51 `ColRelU`: the
    /// column with `colRelative` (0x4000) and `rowRelative` (0x8000).
    fn reference(class: u8, row: u16, column: u16) -> Vec<u8> {
        let mut rgce = vec![class | 0x04];
        rgce.extend(row.to_le_bytes());
        rgce.extend(column.to_le_bytes());
        rgce
    }

    // [MS-XLS] 2.5.198.84 PtgRef, of any class, with a 2.5.198.109 RgceLoc:
    // a relative row or column has no `$`. A column beyond the 256 of xls
    // gives `None` (spec §9.2, user decision 4.31).
    #[test]
    fn cell_references() {
        let both = 0xC000;
        for (rgce, text) in [
            (reference(0x40, 0, both), "=A1"),
            (reference(0x20, 0, both), "=A1"),
            (reference(0x60, 0, both), "=A1"),
            (reference(0x40, 1, 1), "=$B$2"),
            (reference(0x40, 1, 0x4001), "=B$2"),
            (reference(0x40, 1, 0x8001), "=$B2"),
            (reference(0x40, 65_535, both | 255), "=IV65536"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        for rgce in [
            reference(0x40, 0, both | 256),
            reference(0x40, 0, 0x3FFF),
            reference(0xC0, 0, both),
            reference(0x40, 0, both)[..4].to_vec(),
        ] {
            assert_eq!(decompile(&rgce), None, "{rgce:02X?}");
        }
    }

    /// A `PtgArea` of class value: a 2.5.198.105 `RgceArea`, the rows then
    /// the `column` fields.
    fn area(rows: [u16; 2], columns: [u16; 2]) -> Vec<u8> {
        let mut rgce = vec![0x45];
        for field in [rows[0], rows[1], columns[0], columns[1]] {
            rgce.extend(field.to_le_bytes());
        }
        rgce
    }

    // [MS-XLS] 2.5.198.27 PtgArea with a 2.5.198.105 RgceArea, each end with
    // its own `$`. Spec §9.2 (user decision 4.31): rows 0 to 65,535 are
    // whole columns, as Excel shows `A:A`; columns 0 to 255 whole rows; both
    // whole rows. 2.5.198.86 PtgRefErr and 2.5.198.29 PtgAreaErr are
    // `#REF!`.
    #[test]
    fn areas_and_reference_errors() {
        let rel = 0xC000;
        for (rgce, text) in [
            (area([0, 1], [rel, rel | 1]), "=A1:B2"),
            // `$B2:A$1` as Excel writes it (formula-probes.xls, order-mixed).
            (area([0, 1], [0x4000, 0x8001]), "=A$1:$B2"),
            (area([1, 0], [rel | 1, rel]), "=B2:A1"),
            (area([0, 65_535], [rel, rel]), "=A:A"),
            (area([0, 65_535], [0x8000 | 2, 0x8000]), "=$C:$A"),
            (area([0, 65_535], [rel | 1, 0x8002]), "=B:$C"),
            (area([2, 3], [0x8000, 0x8000 | 255]), "=3:4"),
            (area([2, 3], [0x4000, 0x4000 | 255]), "=$3:$4"),
            (area([0, 65_535], [rel, rel | 255]), "=1:65536"),
            (area([0, 65_534], [rel, rel]), "=A1:A65535"),
            (vec![0x4A, 0, 0, 0, 0], "=#REF!"),
            (vec![0x2B, 0, 0, 0, 0, 0, 0, 0, 0], "=#REF!"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        for rgce in [
            area([0, 1], [rel, rel | 256]),
            area([0, 1], [rel, rel])[..8].to_vec(),
            vec![0x4A, 0, 0, 0],
            vec![0x4B, 0, 0, 0, 0, 0, 0, 0],
        ] {
            assert_eq!(decompile(&rgce), None, "{rgce:02X?}");
        }
    }

    // [MS-XLS] 2.5.198.104 `binary-reference-expression`: two references,
    // then 2.5.198.83 PtgRange, 2.5.198.94 PtgUnion or 2.5.198.67 PtgIsect.
    // They bind tighter than the prefix operators, and as in the parser the
    // range tighter than the union, the union tighter than the
    // intersection; an operand that is no reference gives `None` (spec §5.2:
    // the grammar refuses it).
    #[test]
    fn reference_operators() {
        let at = |column: u16| reference(0x20, 0, 0xC000 | column);
        let (a, b, c) = (at(0), at(1), at(2));
        let (range, union, isect) = (&[0x11][..], &[0x10][..], &[0x0F][..]);
        for (rgce, text) in [
            (tokens(&[&a, &b, range]), "=A1:B1"),
            (tokens(&[&a, &b, union]), "=A1,B1"),
            (tokens(&[&a, &b, isect]), "=A1 B1"),
            (tokens(&[&a, &b, range, &c, range]), "=A1:B1:C1"),
            (tokens(&[&a, &b, &c, range, range]), "=A1:(B1:C1)"),
            (tokens(&[&a, &b, union, &c, range]), "=(A1,B1):C1"),
            (tokens(&[&a, &b, &c, union, isect]), "=A1 B1,C1"),
            (tokens(&[&a, &b, isect, &c, union]), "=(A1 B1),C1"),
            (tokens(&[&a, &b, range, &[0x13]]), "=-A1:B1"),
            (tokens(&[&a, &b, range, &[0x14]]), "=A1:B1%"),
            (tokens(&[&a, &b, &[0x03]]), "=A1+B1"),
            (tokens(&[&a, &b, union, &[0x15], &c, isect]), "=(A1,B1) C1"),
            (tokens(&[&[0x4A, 0, 0, 0, 0], &a, range]), "=#REF!:A1"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        for rgce in [
            tokens(&[&int(1), &a, range]),
            tokens(&[&a, &int(1), union]),
            tokens(&[&a, &b, &[0x03], &c, isect]),
            tokens(&[&a, &[0x13], &b, range]),
            tokens(&[&a, range]),
        ] {
            assert_eq!(decompile(&rgce), None, "{rgce:02X?}");
        }
    }

    /// A `SupBook` record of `cch`, with `ctab` 1.
    fn sup_book(cch: u16) -> (u16, Vec<u8>) {
        (
            0x01AE,
            [1u16, cch].iter().flat_map(|v| v.to_le_bytes()).collect(),
        )
    }

    /// An `ExternSheet` record of the `XTI` (`iSupBook`, `itabFirst`,
    /// `itabLast`).
    fn extern_sheet(xtis: &[(u16, i16, i16)]) -> (u16, Vec<u8>) {
        let mut data = u16::try_from(xtis.len()).unwrap().to_le_bytes().to_vec();
        for &(sup_book, first, last) in xtis {
            data.extend(sup_book.to_le_bytes());
            data.extend(first.to_le_bytes());
            data.extend(last.to_le_bytes());
        }
        (0x0017, data)
    }

    /// `rgce` decompiled with the links of `records` and the Sheets `names`.
    fn decompile_in(rgce: &[u8], names: &[&str], records: &[(u16, Vec<u8>)]) -> Option<String> {
        let records: Vec<(u16, &[u8])> = records
            .iter()
            .map(|(kind, data)| (*kind, data.as_slice()))
            .collect();
        let links = links_of(&stream(&records));
        let sheets: Vec<String> = names.iter().map(|&name| name.to_owned()).collect();
        super::decompile(
            rgce,
            &Workbook {
                sheets: &sheets,
                links: &links,
            },
        )
    }

    /// A 3D token `ptg` of class value with `ixti`, then `rest`.
    fn three_d(ptg: u8, ixti: u16, rest: &[u8]) -> Vec<u8> {
        tokens(&[&[0x40 | ptg], &ixti.to_le_bytes(), rest])
    }

    // [MS-XLS] 2.5.198.85 PtgRef3d, 2.5.198.28 PtgArea3d, 2.5.198.87
    // PtgRefErr3d and 2.5.198.30 PtgAreaErr3d: the `XTI` of the
    // `ExternSheet` (2.5.344) gives the first and last `BoundSheet8` of a
    // self-referencing `SupBook` (2.4.271, `cch` 0x0401). Spec §5.2, §9.2:
    // another Workbook, a deleted Sheet (-1), the Workbook as a whole (-2)
    // or an index out of range give `None`.
    #[test]
    fn references_to_other_sheets() {
        let a1 = [0, 0, 0, 0xC0];
        let rows = [0, 0, 0xFF, 0xFF, 0, 0xC0, 1, 0xC0];
        for (rgce, text) in [
            // `S3` reads as a cell: Excel writes `'data:S3'!A1` in
            // excel-11-formulas.xlsx.
            (three_d(0x1A, 2, &a1), "='data:S3'!A1"),
            (three_d(0x1A, 3, &a1), "='data:Altro foglio'!A1"),
            (three_d(0x1B, 0, &rows), "=data!A:B"),
            (three_d(0x1C, 1, &[0; 4]), "='Altro foglio'!#REF!"),
            (three_d(0x1D, 2, &[0; 8]), "='data:S3'!#REF!"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        assert_eq!(decompile(&three_d(0x1A, 4, &a1)), None);
        assert_eq!(decompile(&three_d(0x1A, 0, &a1[..3])), None);
        let names = ["Sheet1", "Sheet2"];
        let links = |xti: (u16, i16, i16)| {
            vec![
                sup_book(0x0401),
                sup_book(0x3A01),
                (0x01AE, b"\x01\x00\x03\x00\x00abc".to_vec()),
                extern_sheet(&[xti]),
            ]
        };
        assert_eq!(
            decompile_in(&three_d(0x1A, 0, &a1), &names, &links((0, 1, 1))).as_deref(),
            Some("=Sheet2!A1")
        );
        for xti in [
            (1, 0, 0),
            (2, 0, 0),
            (3, 0, 0),
            (0, -1, -1),
            (0, -2, -2),
            (0, 0, 2),
        ] {
            let rgce = three_d(0x1A, 0, &a1);
            assert_eq!(decompile_in(&rgce, &names, &links(xti)), None, "{xti:?}");
        }
    }

    // Spec §5.2, §9.2 (user decision 4.31): apostrophes only where the
    // grammar needs them. A bare Sheet name holds the characters of a name
    // (letters, digits, `_`, `.`, characters beyond ASCII) and is no
    // reference; otherwise it is quoted, with `'` doubled.
    #[test]
    fn sheet_names_are_quoted_only_when_needed() {
        let names = [
            "Sheet1", "My Sheet", "it's", "été", "a.b_c", "a-b", "A1", "R1C1", "IV1",
        ];
        let xtis: Vec<(u16, i16, i16)> = (0..9).map(|n| (0, n, n)).chain([(0, 0, 1)]).collect();
        let links = [sup_book(0x0401), extern_sheet(&xtis)];
        let read = |ixti: u16| decompile_in(&three_d(0x1A, ixti, &[0, 0, 0, 0xC0]), &names, &links);
        let texts: Vec<Option<String>> = (0..10).map(read).collect();
        assert_eq!(
            texts,
            [
                "=Sheet1!A1",
                "='My Sheet'!A1",
                "='it''s'!A1",
                "=été!A1",
                "=a.b_c!A1",
                "='a-b'!A1",
                "='A1'!A1",
                "='R1C1'!A1",
                "='IV1'!A1",
                "='Sheet1:My Sheet'!A1",
            ]
            .map(|text| Some(text.to_owned()))
        );
    }

    /// The probes of formula-probes.xls the decompiler reads so far, by
    /// their index in the dump.
    const READ: &[usize] = &[
        0, 22, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 50, 53, 54, 96, 98, 113,
    ];

    // Spec §5.2: the bytes Excel wrote in formula-probes.xls ([#106]) read
    // back as the text of the probe.
    #[test]
    fn probes_of_excel_read_back() {
        for &(index, name, text) in PROBES.iter().filter(|(index, ..)| READ.contains(index)) {
            assert_eq!(decompile(&excel(index)).as_deref(), Some(text), "{name}");
        }
    }
}
