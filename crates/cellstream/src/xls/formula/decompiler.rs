//! The decompiler of xls Formulas (spec §5.2, §9.2): the `Rgce` of a
//! `CellParsedFormula` ([MS-XLS] 2.5.198.3), Ptg tokens in reverse Polish
//! order, to a Formula in Canonical Formula Syntax.

use super::compiler::{COLUMNS, ROWS};
use super::ftab;
use super::ptg;
use super::ptg::{SER_BOOL, SER_ERR, SER_NUM, SER_STR};
use super::ptg::{SPACE_BEFORE as BEFORE, SPACE_CLOSE as CLOSE, SPACE_OPEN as OPEN};
use crate::ErrorValue;
use crate::formula::ast::{
    Area, Argument, At, Call, CellRef, Column, Constant, Expr, Formula, ImmediateCall, InfixOp,
    Name, Operand, OperandKind, PrefixOp, Reference, Row, Scope, Sheets,
};
use crate::formula::{
    FunctionPrefix, MAX_FORMULA_UNITS, MAX_NESTING, can_call, canonical_read, is_name,
    sheet_prefix, strip_prefix_ignore_case, walk, xls_function_name,
};
use crate::xls::cell::error_value;
use crate::xls::link_table::LinkTable;
use crate::xls::strings::{HIGH_BYTE, extend_units};
use crate::{Error, ErrorKind};

/// What the Formulas of an xls Workbook point to, kept by the Reader: the
/// names of all its `BoundSheet8` and its links (spec §9.2).
#[derive(Debug, Default)]
pub(crate) struct FormulaContext {
    /// The names of the Sheets of every `BoundSheet8`, chart and macro
    /// Sheets too: an `XTI` counts them all.
    sheets: Vec<String>,
    links: LinkTable,
}

impl FormulaContext {
    /// The context of the Sheets `sheets`, every `BoundSheet8` in order,
    /// and the links `links`.
    pub(in crate::xls) fn new(sheets: Vec<String>, links: LinkTable) -> Self {
        Self { sheets, links }
    }

    /// Takes the Sheet `name` that an Editor adds, after the others.
    pub(in crate::xls) fn add_sheet(&mut self, name: String) {
        self.sheets.push(name);
    }

    /// Gives the Sheet of the `bound`-th `BoundSheet8` the name `name`.
    pub(in crate::xls) fn rename_sheet(&mut self, bound: usize, name: String) {
        if let Some(sheet) = self.sheets.get_mut(bound) {
            *sheet = name;
        }
    }

    /// The names of the Sheets of every `BoundSheet8`, and the links.
    pub(in crate::xls) fn links(&self) -> (&[String], &LinkTable) {
        (&self.sheets, &self.links)
    }
}

/// The Formula of `rgce` in Canonical Formula Syntax, with its `=`; `None`
/// if it cannot be translated (spec §5.2): a Ptg unknown, cut short or out
/// of place. A shared Formula is read for the Cell at `origin`.
///
/// Spec §9.2 (user decision 10.8b): a text that its spaces take beyond the
/// 8,192 characters of Excel is read without any of them.
pub(super) fn decompile(
    rgce: &[u8],
    rgb_extra: &[u8],
    workbook: &FormulaContext,
    origin: Option<Origin>,
) -> Option<String> {
    let text = translate(rgce, rgb_extra, workbook, origin, true)?;
    // The `=` is not one of the characters.
    if text.encode_utf16().count() <= MAX_FORMULA_UNITS + 1 {
        Some(text)
    } else {
        translate(rgce, rgb_extra, workbook, origin, false)
    }
}

/// [`decompile`], with or without the spaces of the `PtgAttrSpace` tokens.
fn translate(
    rgce: &[u8],
    rgb_extra: &[u8],
    workbook: &FormulaContext,
    origin: Option<Origin>,
    spaces: bool,
) -> Option<String> {
    let mut tokens = Tokens { rest: rgce };
    let mut gaps = Gaps::default();
    // [MS-XLS] 2.5.198.103 RgbExtra: the structures in the order of the Ptgs
    // that ask for them.
    let mut extra = Tokens { rest: rgb_extra };
    let mut stack = Stack::default();
    while let Some(ptg) = tokens.u8() {
        // The operators end with `continue`; what falls through is an operand.
        let mut item = match ptg {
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
            ptg::ADD..=ptg::PERCENT => {
                stack.operator(ptg, gaps.take(BEFORE))?;
                continue;
            }
            ptg::PAREN => stack.pop()?.paren()?,
            ptg::MISS_ARG => {
                stack.items.push(Err(gaps.take(BEFORE)));
                gaps.misplaced();
                continue;
            }
            // The PtgAttr tokens are four bytes long but PtgAttrChoose. The
            // jumps of IF and CHOOSE come before their PtgFuncVar.
            ptg::ATTR => match tokens.bytes::<3>()? {
                // 2.5.198.38 PtgAttrSpace, 2.5.198.39 PtgAttrSpaceSemi: a
                // 2.5.198.40 PtgAttrSpaceType and a count.
                [ptg::ATTR_SPACE | ptg::ATTR_SPACE_SEMI, kind, count] => {
                    if spaces {
                        gaps.put(kind, count);
                    }
                    continue;
                }
                [
                    ptg::ATTR_SEMI
                    | ptg::ATTR_BAXCEL
                    | ptg::ATTR_BAXCEL_SEMI
                    | ptg::ATTR_IF
                    | ptg::ATTR_GOTO,
                    ..,
                ] => continue,
                // 2.5.198.34 PtgAttrChoose: `cOffset`, then `rgOffset`, one
                // offset more than `cOffset`.
                [ptg::ATTR_CHOOSE, low, high] => {
                    let offsets = usize::from(u16::from_le_bytes([low, high])) + 1;
                    tokens.skip(offsets * 2)?;
                    continue;
                }
                // 2.5.198.41 PtgAttrSum: SUM of one argument.
                [ptg::ATTR_SUM, ..] => stack.call("SUM", 1)?,
                _ => return None,
            },
            // The operands with a class ([MS-XLS] 2.5.198.44 PtgDataType)
            // in bits 5 and 6, which reading ignores; bit 7 is reserved and
            // "MUST be ignored" (2.5.198.84; user decision, #296).
            classed if classed & ptg::CLASS != 0 => match classed & ptg::TYPE {
                // 2.5.198.104 `mem-area-expression`: a mem token adds
                // nothing to the text; its expression follows it.
                ptg::MEM_AREA => {
                    tokens.skip(MEM_LENGTH)?;
                    // 2.5.198.61 PtgExtraMem: `count`, then as many Ref8U.
                    let count = usize::from(u16::from_le_bytes(extra.bytes()?));
                    extra.skip(count * 8)?;
                    continue;
                }
                // `err`, three unused bytes and `cce` for PtgMemErr; four
                // unused bytes and `cce` for PtgMemNoMem.
                ptg::MEM_ERR | ptg::MEM_NO_MEM => {
                    tokens.skip(MEM_LENGTH)?;
                    continue;
                }
                ptg::MEM_FUNC => {
                    tokens.skip(MEM_FUNC_LENGTH)?;
                    continue;
                }
                // 2.5.198.32 PtgArray: seven unused bytes, the values in
                // the RgbExtra.
                ptg::ARRAY => {
                    tokens.skip(ARRAY_LENGTH)?;
                    Item::new(operand(OperandKind::Array(extra.array()?)))
                }
                other => {
                    // Excel does not show the spaces before a `PtgRefErr`
                    // (formula-spaces.xls).
                    if other == ptg::REF_ERR {
                        gaps.take(BEFORE);
                    }
                    with_class(other, &mut tokens, &mut stack, workbook, origin)?
                }
            },
            _ => return None,
        };
        // The `PtgName` of a function newer than BIFF8 or of an add-in: the
        // space before it is that of the Ptg after it.
        if !item.function_name {
            item.surround(&mut gaps);
        }
        stack.items.push(Ok(item));
    }
    let expr = stack.pop().filter(|_| stack.items.is_empty())?.expr;
    // Spec §5.2: the parser must read each name back.
    walk(&expr, &mut |kind| match kind {
        OperandKind::Name(Name { text, .. }) if !is_name(text) => {
            Err(Error::new(ErrorKind::InvalidValue, "not a name"))
        }
        _ => Ok(()),
    })
    .ok()?;
    canonical_read(Formula { expr })
}

/// The token `ptg` with a class ([MS-XLS] 2.5.198.44 `PtgDataType`), its
/// first byte without the class.
fn with_class(
    ptg: u8,
    tokens: &mut Tokens<'_>,
    stack: &mut Stack,
    workbook: &FormulaContext,
    origin: Option<Origin>,
) -> Option<Item> {
    Some(match ptg {
        // 2.5.198.62 PtgFunc: the arguments Ftab gives its function.
        ptg::FUNC => match ftab(u16::from_le_bytes(tokens.bytes()?))? {
            (name, true, arguments) => stack.call(name, *arguments.end())?,
            (_, false, _) => return None,
        },
        // 2.5.198.63 PtgFuncVar: `cparams`, then `tab` with `fCeFunc`, set
        // for a command of a macro sheet (Cetab).
        ptg::FUNC_VAR => {
            let [count] = tokens.bytes()?;
            let tab = u16::from_le_bytes(tokens.bytes()?);
            if tab & CE_FUNC != 0 {
                return None;
            }
            if tab == BY_NAME {
                return stack.call_by_name(count);
            }
            let (name, _, arguments) = ftab(tab)?;
            // A single missing argument reads `F()` for any function (spec
            // §9.2, user decision 8.17g).
            let missing = count == 1 && matches!(stack.items.last(), Some(Err(_)));
            if !missing && !arguments.contains(&count) {
                return None;
            }
            stack.call(name, count)?
        }
        // 2.5.198.76 PtgName: the `Lbl` by its index from 1, as written,
        // without its Sheet (spec §9.2, user decision 4.31f).
        ptg::NAME => {
            let defined = workbook.links.name(u32::from_le_bytes(tokens.bytes()?))?;
            let prefix = FunctionPrefix::Xlfn.text();
            Item {
                function_name: strip_prefix_ignore_case(&defined.text, prefix).is_some(),
                ..name(&defined.text, None)
            }
        }
        // 2.5.198.77 PtgNameX: to the Workbook itself, Excel writes the
        // index of a `Lbl`, not of an `ExternName`, for a local name with
        // its Sheet (formula-names.xls: `'Altro foglio'!Local`).
        ptg::NAME_X => {
            let ixti = u16::from_le_bytes(tokens.bytes()?);
            let index = u32::from_le_bytes(tokens.bytes()?);
            // To the add-ins, the function of an ExternName, as the file
            // names it (spec §9.2, user decision 4.31g). Another Workbook
            // gives `None`.
            if let Some(function) = workbook.links.add_in_function(ixti, index) {
                return Some(Item {
                    function_name: true,
                    ..name(function, None)
                });
            }
            if !workbook.links.own_book(ixti) {
                return None;
            }
            let defined = workbook.links.name(index)?;
            let sheet = match defined.sheet {
                Some(at) => Some(sheet_prefix(workbook.sheets.get(at)?, None)?),
                None => None,
            };
            name(&defined.text, sheet)
        }
        ptg::REF => reference(Area::Cell(tokens.cell(None)?)),
        ptg::AREA => reference(tokens.area(None)?),
        // 2.5.198.88 PtgRefN and 2.5.198.31 PtgAreaN, offsets from the Cell
        // of a shared Formula; elsewhere out of place (spec §9.2, user
        // decision 4.33).
        ptg::REF_N => reference(Area::Cell(tokens.cell(Some(origin?))?)),
        ptg::AREA_N => reference(tokens.area(Some(origin?))?),
        // 2.5.198.86 PtgRefErr and 2.5.198.29 PtgAreaErr, with the bytes of
        // a RgceLoc or a RgceArea unused.
        ptg::REF_ERR => {
            tokens.bytes::<4>()?;
            constant(Constant::Error(ErrorValue::Ref))
        }
        ptg::AREA_ERR => {
            tokens.bytes::<8>()?;
            constant(Constant::Error(ErrorValue::Ref))
        }
        // 2.5.198.85 PtgRef3d, 2.5.198.28 PtgArea3d, 2.5.198.87
        // PtgRefErr3d and 2.5.198.30 PtgAreaErr3d: the `ixti` of the
        // Sheets, then the local forms.
        ptg::REF_3D..=ptg::AREA_ERR_3D => {
            let sheets = workbook.sheets(u16::from_le_bytes(tokens.bytes()?))?;
            let area = match ptg {
                ptg::REF_3D => Area::Cell(tokens.cell(None)?),
                ptg::AREA_3D => tokens.area(None)?,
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
    })
}

impl FormulaContext {
    /// The Sheet prefix of the `XTI` `ixti`: one Sheet, or the first and
    /// the last, between apostrophes only where the parser needs them
    /// (spec §9.2, user decision 4.31). `None` for another Workbook, a
    /// deleted Sheet, an index out of range or a name the parser does not
    /// read back.
    fn sheets(&self, ixti: u16) -> Option<Sheets> {
        let (first, last) = self.links.own_sheets(ixti)?;
        let name = |index: usize| self.sheets.get(index).map(String::as_str);
        let last_name = if last == first {
            None
        } else {
            Some(name(last)?)
        };
        sheet_prefix(name(first)?, last_name)
    }
}

/// The spaces and line breaks of the `PtgAttrSpace` tokens not yet placed:
/// the count of each 2.5.198.40 `PtgAttrSpaceType`, spaces and then line
/// breaks before a Ptg ([`ptg::SPACE_BEFORE`]), before the `(` of a
/// parenthesis ([`ptg::SPACE_OPEN`]) and before the `)`
/// ([`ptg::SPACE_CLOSE`]). Excel writes no type 6, and no second token of a type: both
/// are ignored, as a token where none goes (spec §9.2, user decision 10.8b).
#[derive(Default)]
struct Gaps([Option<u8>; 6]);

impl Gaps {
    fn put(&mut self, kind: u8, count: u8) {
        if let Some(gap) = self.0.get_mut(usize::from(kind)) {
            gap.get_or_insert(count);
        }
    }

    /// The text of `position`, the line breaks first, as Excel shows them.
    fn take(&mut self, position: u8) -> String {
        let [spaces, breaks] = [0, 1].map(|at| {
            usize::from(
                self.0[usize::from(position) + at]
                    .take()
                    .unwrap_or_default(),
            )
        });
        "\r\n".repeat(breaks) + &" ".repeat(spaces)
    }

    /// Ignores the spaces of a parenthesis where there is none.
    fn misplaced(&mut self) {
        self.take(OPEN);
        self.take(CLOSE);
    }
}

/// The operands read and not yet used by an operator.
#[derive(Default)]
struct Stack {
    /// `Err` for a [MS-XLS] 2.5.198.74 `PtgMissArg`, with its whitespace.
    items: Vec<Result<Item, String>>,
}

impl Stack {
    /// The last operand, its prefix operators still apart; `None` for a
    /// missing argument, which only a function takes.
    fn pop_item(&mut self) -> Option<Item> {
        self.items.pop()?.ok()
    }

    /// The last operand, its prefix operators in its expression.
    fn pop(&mut self) -> Option<Item> {
        self.pop_item().map(Item::folded)
    }

    /// The operator `ptg`, from `PtgAdd` to `PtgPercent`, applied to the
    /// last operands, with `space` before it.
    fn operator(&mut self, ptg: u8, space: String) -> Option<()> {
        let item = match ptg {
            ptg::UPLUS => self.pop_item()?.prefix(PrefixOp::Plus, space)?,
            ptg::UMINUS => self.pop_item()?.prefix(PrefixOp::Minus, space)?,
            ptg::PERCENT => self.pop()?.percent(&space)?,
            // [MS-XLS] 2.5.198.104 `binary-reference-expression`: the
            // grammar of spec §5.2 takes only references on both sides.
            ptg::ISECT | ptg::UNION | ptg::RANGE => {
                let right = self.pop().filter(|item| item.expr.is_reference())?;
                let left = self.pop().filter(|item| item.expr.is_reference())?;
                let op = match ptg {
                    ptg::ISECT => InfixOp::Intersection,
                    ptg::UNION => InfixOp::Union,
                    _ => InfixOp::Range,
                };
                binary(left, op, right, &space)?
            }
            _ => {
                let right = self.pop()?;
                let left = self.pop()?;
                let op = *VALUE_OPERATORS.get(usize::from(ptg - ptg::ADD))?;
                binary(left, op, right, &space)?
            }
        };
        self.items.push(Ok(item));
        Some(())
    }

    /// The call of `name` with the last `count` operands as arguments; a
    /// call is a level of nesting, as for the parser (spec §5.2).
    fn call(&mut self, name: &str, count: u8) -> Option<Item> {
        let (args, depth) = self.arguments(count)?;
        let item = Item::new(operand(OperandKind::Call(Call {
            name: name.to_owned(),
            args,
            space: String::new(),
        })));
        Some(Item {
            depth: depth + 1,
            ..item
        })
        .filter(|item| item.depth <= MAX_NESTING)
    }

    /// The last `count` operands as the arguments of a call, with the levels
    /// of nesting in them.
    fn arguments(&mut self, count: u8) -> Option<(Vec<Argument>, u32)> {
        let at = self.items.len().checked_sub(usize::from(count))?;
        let mut args = Vec::with_capacity(usize::from(count));
        let mut depth = 0;
        for item in self.items.drain(at..) {
            let (argument, nested) = match item {
                Ok(item) => item.argument()?,
                Err(space) => (Argument::Empty(space), 0),
            };
            args.push(argument);
            depth = depth.max(nested);
        }
        Some((args, depth))
    }

    /// The call of a function by name ([MS-XLS] 2.5.198.63 `PtgFuncVar`,
    /// `tab` 0x00FF): the first of the last `count` operands is the name,
    /// the others the arguments. The name keeps the form the parser gives
    /// it (spec §5.2): a future function loses its prefix. A first operand
    /// that is no name is what an immediate call calls.
    fn call_by_name(&mut self, count: u8) -> Option<Item> {
        let at = self.items.len().checked_sub(usize::from(count))?;
        let first = self
            .items
            .get(at)?
            .as_ref()
            .ok()
            .filter(|item| item.prefix.is_empty())?;
        let Expr::Operand(Operand { before, kind, .. }) = &first.expr else {
            return None;
        };
        let OperandKind::Name(Name {
            scope: Scope::Workbook,
            text,
        }) = kind
        else {
            return self.immediate_call(at, count - 1);
        };
        let function = xls_function_name(text)?;
        let before = before.clone();
        self.items.remove(at).ok();
        let mut call = self.call(&function, count - 1)?;
        if let Expr::Operand(operand) = &mut call.expr {
            operand.before = before;
        }
        Some(call)
    }

    /// The call of the operand at `at` with the last `count` operands (#818):
    /// one more call of an immediate call, of which a run adds no level of
    /// nesting. `None` for a call of `LAMBDA` or `LET`, which Excel writes as
    /// `=#VALUE!`.
    fn immediate_call(&mut self, at: usize, count: u8) -> Option<Item> {
        let (args, nested) = self.arguments(count)?;
        let item = self.items.remove(at).ok()?;
        let Expr::Operand(Operand { before, kind, .. }) = item.expr else {
            return None;
        };
        let mut bare = &kind;
        while let OperandKind::Paren(inner) = bare
            && let Expr::Operand(operand) = &**inner
        {
            bare = &operand.kind;
        }
        let lambda = matches!(bare, OperandKind::Call(call) if matches!(call.name.as_str(), "LAMBDA" | "LET"));
        if lambda || !can_call(&kind) {
            return None;
        }
        let call = (args, String::new());
        let immediate = match kind {
            OperandKind::ImmediateCall(mut immediate) => {
                immediate.calls.push(call);
                immediate
            }
            kind => ImmediateCall {
                called: Box::new(operand(kind)),
                calls: vec![call],
            },
        };
        let mut expr = operand(OperandKind::ImmediateCall(immediate));
        if let Expr::Operand(operand) = &mut expr {
            operand.before = before;
        }
        Some(Item {
            depth: item.depth.max(nested + 1),
            ..Item::new(expr)
        })
        .filter(|item| item.depth <= MAX_NESTING)
    }
}

/// An operand on the [`Stack`]: an expression, the prefix operators applied
/// to it so far, the last applied last, and the parentheses and calls
/// nested in it at most. A run of prefix operators becomes a single
/// [`Expr::Prefix`] once the operand is used, in the order of the text, so a
/// long run costs no more than its length.
struct Item {
    expr: Expr,
    prefix: Vec<(String, PrefixOp)>,
    depth: u32,
    /// A union outside parentheses, which needs them as an argument.
    bare_union: bool,
    /// The `PtgName` or `PtgNameX` of a function newer than BIFF8 or of an
    /// add-in.
    function_name: bool,
}

impl Item {
    fn new(expr: Expr) -> Self {
        Self {
            expr,
            prefix: Vec::new(),
            depth: 0,
            bare_union: false,
            function_name: false,
        }
    }

    /// The spaces of `gaps` around the operand just read: a parenthesis has
    /// its own before `(`, and it or a call has the one before `)`. A
    /// function called by name keeps the space before its name.
    fn surround(&mut self, gaps: &mut Gaps) {
        let [mut before, open, close] = [BEFORE, OPEN, CLOSE].map(|position| gaps.take(position));
        match &mut self.expr {
            Expr::Operand(operand) => {
                match &mut operand.kind {
                    OperandKind::Paren(inner) => {
                        before = open;
                        inner.trailing_space().push_str(&close);
                    }
                    OperandKind::Call(call) => {
                        close_space(&mut call.args, &mut call.space, close);
                    }
                    OperandKind::ImmediateCall(immediate) => {
                        if let Some((args, space)) = immediate.calls.last_mut() {
                            close_space(args, space, close);
                        }
                    }
                    _ => {}
                }
                if operand.before.is_empty() {
                    operand.before = before;
                }
            }
            // A negative `PtgNum`.
            _ => {
                if let Some((space, _)) = self.prefix.last_mut() {
                    *space = before;
                }
            }
        }
    }

    /// The operand with its prefix operators in its expression.
    fn folded(self) -> Self {
        if self.prefix.is_empty() {
            return self;
        }
        Self {
            expr: Expr::Prefix {
                ops: self.prefix.into_iter().rev().collect(),
                expr: Box::new(self.expr),
            },
            prefix: Vec::new(),
            ..self
        }
    }

    /// The operand as an argument with its nesting. The parser reads a `,`
    /// in an argument as its end: a union goes between parentheses.
    fn argument(self) -> Option<(Argument, u32)> {
        let mut item = self.folded();
        if item.bare_union {
            item = item.paren()?;
        }
        Some((Argument::Expr(item.expr), item.depth))
    }

    /// The operand between parentheses; `None` beyond the levels of nesting
    /// of the parser (spec §5.2).
    fn paren(self) -> Option<Self> {
        let item = self.folded();
        let depth = item.depth + 1;
        (depth <= MAX_NESTING).then(|| Self {
            depth,
            ..Self::new(operand(OperandKind::Paren(Box::new(item.expr))))
        })
    }

    /// `op` applied to the operand. The parser reads `-x%` as `(-x)%` and
    /// `-1+2` as `(-1)+2`: an operand that holds together less than a
    /// prefix operator goes between parentheses.
    fn prefix(mut self, op: PrefixOp, space: String) -> Option<Self> {
        if self.prefix.is_empty() && binding(&self.expr) <= UNARY {
            self = self.paren()?;
        }
        self.prefix.push((space, op));
        Some(self)
    }

    /// The operand followed by `%`. The parser reads `-x%` as `(-x)%`, so
    /// only an infix chain of values goes between parentheses.
    fn percent(self, space: &str) -> Option<Self> {
        let mut item = self.folded();
        if let Expr::Percent { .. } = &item.expr {
            item.expr.trailing_space().push_str(space);
            if let Expr::Percent { spaces, .. } = &mut item.expr {
                spaces.push(String::new());
            }
            return Some(item);
        }
        if binding(&item.expr) < UNARY {
            item = item.paren()?;
        }
        item.expr.trailing_space().push_str(space);
        Some(Self {
            expr: Expr::Percent {
                expr: Box::new(item.expr),
                spaces: vec![String::new()],
            },
            ..item
        })
    }
}

/// The spaces before the `)` of a call of `args`, `space` between its
/// parentheses when it has none.
fn close_space(args: &mut [Argument], space: &mut String, close: String) {
    match args.last_mut() {
        Some(Argument::Expr(last)) => last.trailing_space().push_str(&close),
        Some(Argument::Empty(empty)) => empty.push_str(&close),
        None => *space = close,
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

    /// An [MS-XLS] 2.5.198.59 `PtgExtraArray`: the columns and rows less
    /// one, then the values row by row. Spec §9.2 (user decision 4.31): a
    /// `SerNil` cannot be translated.
    fn array(&mut self) -> Option<Vec<Vec<Constant>>> {
        let [columns] = self.bytes()?;
        let rows = u16::from_le_bytes(self.bytes()?);
        let mut values = Vec::new();
        for _ in 0..=rows {
            let mut row = Vec::new();
            for _ in 0..=columns {
                row.push(self.ser_ar()?);
            }
            values.push(row);
        }
        Some(values)
    }

    /// An [MS-XLS] 2.5.198.112 `SerAr`: 2.5.198.116 `SerNum`, 2.5.198.117
    /// `SerStr`, 2.5.198.113 `SerBool` or 2.5.198.114 `SerErr`.
    fn ser_ar(&mut self) -> Option<Constant> {
        Some(match self.u8()? {
            SER_NUM => {
                let value = f64::from_le_bytes(self.bytes()?);
                if !value.is_finite() {
                    return None;
                }
                Constant::Number(value)
            }
            SER_STR => Constant::Text(self.unicode_string()?),
            SER_BOOL => {
                let [value, ..] = self.bytes::<8>()?;
                Constant::Bool(match value {
                    0 => false,
                    1 => true,
                    _ => return None,
                })
            }
            SER_ERR => {
                let [code, ..] = self.bytes::<8>()?;
                Constant::Error(error_value(code)?)
            }
            _ => return None,
        })
    }

    /// An [MS-XLS] 2.5.294 `XLUnicodeString`: `cch` on two bytes, then as a
    /// `ShortXLUnicodeString`.
    fn unicode_string(&mut self) -> Option<String> {
        let count = usize::from(u16::from_le_bytes(self.bytes()?));
        self.characters(count)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.rest = self.rest.get(count..)?;
        Some(())
    }

    /// An [MS-XLS] 2.5.198.109 `RgceLoc`: the row, then the column with
    /// `colRelative` and `rowRelative`; with an `origin`, a 2.5.198.111
    /// `RgceLocRel` of the Cell there.
    fn cell(&mut self, origin: Option<Origin>) -> Option<CellRef> {
        let row = u16::from_le_bytes(self.bytes()?);
        let column = u16::from_le_bytes(self.bytes()?);
        let (row, column) = moved(row, column, origin);
        from_col_rel(row, column)
    }

    /// An [MS-XLS] 2.5.198.105 `RgceArea`: the first and last rows, then the
    /// first and last columns; with an `origin`, a 2.5.198.106 `RgceAreaRel`
    /// of the Cell there. Spec §9.2 (user decision 4.31): the 65,536 rows
    /// are whole columns, as Excel shows them; the 256 columns whole rows;
    /// both whole rows, unless the `$` of the two columns differ, then whole
    /// columns as Excel shows `=A:$IV` (whole-grid.xls, user decision 9.5).
    fn area(&mut self, origin: Option<Origin>) -> Option<Area> {
        let [first_row, last_row, first_column, last_column] =
            [(); 4].map(|()| self.bytes().map(u16::from_le_bytes));
        let (first_row, first_column) = moved(first_row?, first_column?, origin);
        let (last_row, last_column) = moved(last_row?, last_column?, origin);
        let first = from_col_rel(first_row, first_column)?;
        let last = from_col_rel(last_row, last_column)?;
        let all_rows = first.row.index == 0 && last.row.index == ROWS - 1;
        let all_columns = first.column.index == 0 && last.column.index == COLUMNS - 1;
        let mixed_columns = first.column.absolute != last.column.absolute;
        Some(if all_columns && !(all_rows && mixed_columns) {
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
        self.characters(count)
    }

    /// `fHighByte`, then `count` characters.
    fn characters(&mut self, count: usize) -> Option<String> {
        let high = self.u8()? & HIGH_BYTE != 0;
        let width = if high { 2 } else { 1 };
        let (chars, rest) = self.rest.split_at_checked(count * width)?;
        self.rest = rest;
        let mut units = Vec::with_capacity(count);
        extend_units(&mut units, chars, high);
        Some(String::from_utf16_lossy(&units))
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
fn binary(left: Item, op: InfixOp, right: Item, space: &str) -> Option<Item> {
    let level = 2 * op.level();
    let mut left = if binding(&left.expr) < level {
        left.paren()?
    } else {
        left
    };
    // Before the operator; the one of the intersection is a space itself.
    left.expr.trailing_space().push_str(space);
    let mut right = if binding(&right.expr) <= level {
        right.paren()?
    } else {
        right
    };
    // Spec §5.2: the parser does not read a name, a space and a Sheet
    // prefix without apostrophes as an intersection (`Range3 data!A2`).
    if op == InfixOp::Intersection
        && last_operand(&left.expr).is_some_and(|last| matches!(last.kind, OperandKind::Name(_)))
        && let Some(Operand {
            kind:
                OperandKind::Reference(Reference {
                    sheets: Some(sheets),
                    ..
                })
                | OperandKind::Name(Name {
                    scope: Scope::Sheet(sheets),
                    ..
                }),
            ..
        }) = first_operand(&mut right.expr)
    {
        sheets.quoted = true;
    }
    let depth = left.depth.max(right.depth);
    let bare_union = op == InfixOp::Union || left.bare_union || right.bare_union;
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
        depth,
        bare_union,
        ..Item::new(expr)
    })
}

/// The operand at the end of the text of `expr`, if it ends with one.
fn last_operand(expr: &Expr) -> Option<&Operand> {
    match expr {
        Expr::Operand(operand) => Some(operand),
        Expr::Infix { rest, .. } => last_operand(&rest.last()?.1),
        Expr::Prefix { expr, .. } => last_operand(expr),
        Expr::Percent { .. } => None,
    }
}

/// The operand at the start of the text of `expr`, if it starts with one.
fn first_operand(expr: &mut Expr) -> Option<&mut Operand> {
    match expr {
        Expr::Operand(operand) => Some(operand),
        Expr::Infix { first, .. } => first_operand(first),
        Expr::Percent { expr, .. } => first_operand(expr),
        Expr::Prefix { .. } => None,
    }
}

/// The cell of a row and of the `column` field of an [MS-XLS] 2.5.198.109
/// `RgceLoc` (2.5.198.105 `RgceArea` holds the same fields), a 2.5.51
/// `ColRelU`: bits 0–13 the column, bit 14 `colRelative`, bit 15
/// `rowRelative`. Spec §9.2 (user decision 4.31): a column beyond the 256
/// of xls gives `None`.
fn from_col_rel(row: u16, column: u16) -> Option<CellRef> {
    let index = column & ptg::COLUMN;
    (index < COLUMNS).then_some(CellRef {
        column: Column {
            index,
            absolute: column & ptg::COLUMN_RELATIVE == 0,
        },
        row: Row {
            index: u32::from(row),
            absolute: column & ptg::ROW_RELATIVE == 0,
        },
    })
}

/// The row and column (0-based) of the Cell a shared Formula is read for.
pub(in crate::xls) type Origin = (u16, u16);

/// The row and the `column` field of an [MS-XLS] 2.5.198.111 `RgceLocRel`
/// read for the Cell at `origin`: a relative row or column, a 2.5.50
/// `ColRelNegU` offset, moves from it modulo 65,536 × 256 (spec §5.2). The
/// relative bits stay, for the `$`. Without an `origin`, as they are.
fn moved(row: u16, column: u16, origin: Option<Origin>) -> (u16, u16) {
    let Some((from_row, from_column)) = origin else {
        return (row, column);
    };
    let row = if column & ptg::ROW_RELATIVE == 0 {
        row
    } else {
        row.wrapping_add(from_row)
    };
    let column = if column & ptg::COLUMN_RELATIVE == 0 {
        column
    } else {
        (column & !ptg::COLUMN) | (from_column.wrapping_add(column & ptg::COLUMN) % COLUMNS)
    };
    (row, column)
}

/// The `rgce` of a shared Formula as that of the Cell at `origin` alone: each
/// [MS-XLS] 2.5.198.88 `PtgRefN` and 2.5.198.31 `PtgAreaN` becomes the
/// `PtgRef` or `PtgArea` of the Cells it points to from there, in as many
/// bytes, and every other Ptg stays as it is, with its `RgbExtra`. `None` for
/// a Ptg that is unknown or cut short.
pub(in crate::xls) fn unshare(rgce: &[u8], origin: Origin) -> Option<Vec<u8>> {
    let mut out = rgce.to_vec();
    let mut at = 0;
    while let Some(&ptg) = rgce.get(at) {
        let classed = (ptg & ptg::CLASS != 0).then_some(ptg & ptg::TYPE);
        match classed {
            Some(ptg::REF_N) => {
                let (row, column) = moved_at(out.get_mut(at + 1..at + 5)?, origin)?;
                out[at] = ptg - (ptg::REF_N - ptg::REF);
                out.get_mut(at + 1..at + 3)?.copy_from_slice(&row);
                out.get_mut(at + 3..at + 5)?.copy_from_slice(&column);
            }
            Some(ptg::AREA_N) => {
                let area = out.get_mut(at + 1..at + 9)?;
                let (rows, columns) = area.split_at_mut(4);
                for (row, column) in rows.chunks_mut(2).zip(columns.chunks_mut(2)) {
                    let cell = [row[0], row[1], column[0], column[1]];
                    let (new_row, new_column) = moved_at(&cell, origin)?;
                    row.copy_from_slice(&new_row);
                    column.copy_from_slice(&new_column);
                }
                out[at] = ptg - (ptg::AREA_N - ptg::AREA);
            }
            _ => {}
        }
        at += 1 + size_after(ptg, rgce.get(at + 1..)?)?;
    }
    (at == rgce.len()).then_some(out)
}

/// The bytes of the Ptg `ptg` that come after the first, which `after` starts
/// with; `None` for an unknown one.
fn size_after(ptg: u8, after: &[u8]) -> Option<usize> {
    let classed = (ptg & ptg::CLASS != 0).then_some(ptg & ptg::TYPE);
    Some(match (classed, ptg) {
        (Some(classed), _) => match classed {
            ptg::FUNC | ptg::MEM_FUNC => MEM_FUNC_LENGTH,
            ptg::FUNC_VAR => 3,
            ptg::NAME | ptg::REF | ptg::REF_N | ptg::REF_ERR => 4,
            ptg::MEM_AREA
            | ptg::MEM_ERR
            | ptg::MEM_NO_MEM
            | ptg::NAME_X
            | ptg::REF_3D
            | ptg::REF_ERR_3D => MEM_LENGTH,
            ptg::ARRAY => ARRAY_LENGTH,
            ptg::AREA | ptg::AREA_N | ptg::AREA_ERR => 8,
            ptg::AREA_3D | ptg::AREA_ERR_3D => 10,
            _ => return None,
        },
        (None, ptg::ADD..=ptg::PERCENT | ptg::PAREN | ptg::MISS_ARG) => 0,
        (None, ptg::ERR | ptg::BOOL) => 1,
        (None, ptg::INT) => 2,
        (None, ptg::NUM) => 8,
        // `cch` and `fHighByte`, then the characters.
        (None, ptg::STR) => {
            let (&count, &flags) = (after.first()?, after.get(1)?);
            let width = if flags & HIGH_BYTE != 0 { 2 } else { 1 };
            2 + usize::from(count) * width
        }
        // The PtgAttr tokens are three bytes after the first, but
        // PtgAttrChoose, with its offsets.
        (None, ptg::ATTR) => match *after.get(..3)? {
            [ptg::ATTR_CHOOSE, low, high] => {
                3 + 2 * (usize::from(u16::from_le_bytes([low, high])) + 1)
            }
            _ => 3,
        },
        _ => return None,
    })
}

/// What a Ptg cites by its index.
pub(in crate::xls) enum Citation<'a> {
    /// The Sheets of an `XTI`.
    Sheets(u16),
    /// The one-based `Lbl` of a defined name, of the `XTI` if there is one.
    Name(Option<u16>, &'a mut [u8; 4]),
}

/// Gives `visit` what the Formula `rgce` cites, in order; `None` for a Ptg that
/// is unknown or cut short.
pub(in crate::xls) fn visit_citations(
    rgce: &mut [u8],
    mut visit: impl FnMut(Citation<'_>),
) -> Option<()> {
    // It only points to a master, which has a record of its own.
    if super::lone(rgce).is_some() {
        return Some(());
    }
    let mut left = rgce;
    while let Some((&mut ptg, after)) = left.split_first_mut() {
        // A 2.5.198.50 `PtgElfLel` or another label of the natural language
        // Formulas: `eptg` and four bytes.
        let size = if ptg == ptg::ELF {
            5
        } else {
            size_after(ptg, after)?
        };
        let (fields, next) = after.split_at_mut_checked(size)?;
        if ptg & ptg::CLASS != 0 {
            match (ptg & ptg::TYPE, &mut *fields) {
                (ptg::NAME, fields) => {
                    visit(Citation::Name(None, fields.first_chunk_mut()?));
                }
                (ptg::NAME_X, [low, high, index @ ..]) => {
                    let ixti = u16::from_le_bytes([*low, *high]);
                    visit(Citation::Name(Some(ixti), index.first_chunk_mut()?));
                }
                (
                    ptg::REF_3D | ptg::REF_ERR_3D | ptg::AREA_3D | ptg::AREA_ERR_3D,
                    [low, high, ..],
                ) => visit(Citation::Sheets(u16::from_le_bytes([*low, *high]))),
                _ => {}
            }
        }
        left = next;
    }
    Some(())
}

/// The row and the column field of the `RgceLocRel` in `cell` as those of the
/// Cell at `origin`.
fn moved_at(cell: &[u8], origin: Origin) -> Option<([u8; 2], [u8; 2])> {
    let &[r0, r1, c0, c1] = cell else {
        return None;
    };
    let (row, column) = (u16::from_le_bytes([r0, r1]), u16::from_le_bytes([c0, c1]));
    let (row, column) = moved(row, column, Some(origin));
    Some((row.to_le_bytes(), column.to_le_bytes()))
}

/// The `iftab` of a function called by name ([MS-XLS] 2.5.198.17 Ftab).
const BY_NAME: u16 = 0x00FF;
/// `fCeFunc`, bit 15 of the `tab` of a 2.5.198.63 `PtgFuncVar`: a command
/// of a macro sheet (Cetab).
const CE_FUNC: u16 = 0x8000;

/// The bytes after the first of 2.5.198.70 `PtgMemArea`, 2.5.198.71
/// `PtgMemErr` and 2.5.198.73 `PtgMemNoMem`: four, then `cce`.
const MEM_LENGTH: usize = 6;
/// The bytes after the first of 2.5.198.72 `PtgMemFunc`: `cce`.
const MEM_FUNC_LENGTH: usize = 2;
/// The bytes after the first of 2.5.198.32 `PtgArray`, all unused.
const ARRAY_LENGTH: usize = 7;

/// The defined name `text`, after the `sheet` of a local name if given.
/// Whether the parser reads it back is checked at the end: a function
/// called by name is not a name to the parser.
fn name(text: &str, sheet: Option<Sheets>) -> Item {
    let scope = sheet.map_or(Scope::Workbook, Scope::Sheet);
    Item::new(operand(OperandKind::Name(Name {
        scope,
        text: text.to_owned(),
    })))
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
        at: At::default(),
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
        item.prefix(PrefixOp::Minus, String::new())
    } else {
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::super::compiler::tests::{DEPARTURES, PROBES, array_constant_probes};
    use super::super::tests::{dumped, excel, extra};
    use super::*;
    use crate::MIN_MEMORY_BUDGET;
    use crate::xls::kind;
    use crate::xls::link_table::tests::{add_in_name, lbl, links_of};
    use crate::xls::link_table::{ADD_IN, SELF_REFERENCING};

    /// The Sheets of formula-probes.xls, in the order of their `BoundSheet8`.
    fn probe_sheets() -> Vec<String> {
        ["probes", "data", "Altro foglio", "S3"]
            .map(str::to_owned)
            .to_vec()
    }

    /// The links Excel wrote in formula-probes.xls: its `SupBook` and its
    /// `ExternSheet`, from the dump.
    fn probe_links() -> LinkTable {
        links_of(
            &[
                (kind::SUP_BOOK, &dumped("SupBook ")),
                (kind::EXTERN_SHEET, &dumped("ExternSheet ")),
            ],
            MIN_MEMORY_BUDGET,
        )
        .unwrap()
    }

    /// `rgce` decompiled in the Workbook of formula-probes.xls.
    fn decompile(rgce: &[u8]) -> Option<String> {
        decompile_with(rgce, &[])
    }

    /// `rgce` and its `RgbExtra` decompiled in the Workbook of
    /// formula-probes.xls.
    fn decompile_with(rgce: &[u8], rgb_extra: &[u8]) -> Option<String> {
        let workbook = FormulaContext::new(probe_sheets(), probe_links());
        super::decompile(rgce, rgb_extra, &workbook, None)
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

    // [MS-XLS] 2.5.198.38 PtgAttrSpace and 2.5.198.39 PtgAttrSpaceSemi with
    // a 2.5.198.40 PtgAttrSpaceType; 2.5.198.37 PtgAttrSemi and 2.5.198.33
    // PtgAttrBaxcel leave the text as it is. Spec §9.2 (user decision
    // 10.8b): line breaks come before spaces, and a token that Excel does
    // not write there is ignored.
    #[test]
    fn display_and_volatile_tokens() {
        let (one, two) = (int(1), int(2));
        let semi = [0x19, 0x01, 0, 0];
        let space = |kind: u8, count: u8| [0x19, 0x40, kind, count];
        for (rgce, text) in [
            (tokens(&[&semi, &one]), "=1"),
            (tokens(&[&[0x19, 0x41, 0, 2], &one]), "=  1"),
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
                "= 1+\r\n\r\n2",
            ),
            // Line breaks first, whatever the order of the tokens.
            (tokens(&[&space(0, 2), &space(1, 1), &one]), "=\r\n  1"),
            // The second token of a type is ignored.
            (tokens(&[&space(0, 1), &space(0, 3), &one]), "= 1"),
            (
                tokens(&[&one, &space(2, 1), &space(4, 2), &[0x15]]),
                "= (1  )",
            ),
            // Types 2 and 4 away from a parenthesis, and type 0 before one.
            (tokens(&[&space(2, 1), &space(4, 1), &one]), "=1"),
            (tokens(&[&one, &space(0, 1), &[0x15]]), "=(1)"),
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

    // Spec §9.2 (user decision 10.8b): beyond the 8,192 characters of Excel
    // the Formula reads without its spaces.
    #[test]
    fn spaces_beyond_the_longest_formula_are_left_out() {
        // `full` ones after 255 spaces each, added up, then `+1` after
        // `count` spaces.
        let formula = |full: usize, count: u8| {
            let spaced = |count: u8| tokens(&[&[0x19, 0x40, 0, count], &int(1)]);
            let mut rgce = spaced(255);
            for _ in 1..full {
                rgce.extend(tokens(&[&spaced(255), &[0x03]]));
            }
            rgce.extend(tokens(&[&spaced(count), &[0x03]]));
            decompile(&rgce).unwrap()
        };
        // 32 × 255 spaces, 33 ones and 32 `+` are 8,225 characters.
        assert_eq!(formula(32, 0), format!("=1{}", "+1".repeat(32)));
        // 31 × 255 spaces, 32 ones and 31 `+` are 7,968 characters: 224
        // more spaces would make exactly 8,192, plus the `=`.
        assert_eq!(formula(31, 224).len(), 8_193);
        assert_eq!(formula(31, 225), format!("=1{}", "+1".repeat(31)));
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
            "=SUM(A1:A3,B1)+SUM(C1)-PI()",
            "=IF(A1>1,\"a\",IF(A2,,1))",
            "=CHOOSE(2,A1,A2,SUM(A3:A4))",
            "=NOW()+ROUND(A1,2)",
            "=INDEX(A1:B3,2,1)+OFFSET(A1,1,0)",
        ] {
            let mut budget = crate::memory::budget();
            let compiled = super::super::compile(
                text,
                &mut crate::xls::links::Links::default(),
                &mut budget,
                super::super::Holder::Cell,
            )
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
        // [MS-XLS] 2.5.198.84: bit 7 is reserved and "MUST be ignored"
        // (user decision, #296).
        assert_eq!(decompile(&reference(0xC0, 0, both)).as_deref(), Some("=A1"));
        for rgce in [
            reference(0x40, 0, both | 256),
            reference(0x40, 0, 0x3FFF),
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
            // The `$` of the two columns differ: whole columns, as Excel
            // shows `=A:$IV` (whole-grid.xls, user decision 9.5).
            (area([0, 65_535], [0x4000, 255]), "=A:$IV"),
            (area([0, 65_535], [0x4000, 0x8000 | 255]), "=A:$IV"),
            (area([0, 65_535], [0, 0x40FF]), "=$A:IV"),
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

    /// `rgce` of a shared Formula decompiled for the Cell at `row` and
    /// `column` (0-based) in the Workbook of formula-probes.xls.
    fn decompile_at(rgce: &[u8], row: u16, column: u16) -> Option<String> {
        let workbook = FormulaContext::new(probe_sheets(), probe_links());
        super::decompile(rgce, &[], &workbook, Some((row, column)))
    }

    // [MS-XLS] 2.5.198.88 PtgRefN and 2.5.198.31 PtgAreaN, of any class, in
    // the `ShrFmla` of shared-formulas-resaved.xls: a relative row or column
    // is an offset from the Cell, moved modulo 65,536 × 256 (spec §5.2), with
    // the column offset in the low 8 bits as Excel writes it (`FC`, -4) or
    // in all 14 (`3FFC`). The absolute parts stay.
    #[test]
    fn shared_references_move_with_the_cell() {
        let hex = |text: &str| crate::hex::bytes(text).unwrap();
        for (rgce, row, column, text) in [
            // rel-left-up: `=A{r-1}` from E.
            ("4CFFFFFCC0", 1, 4, "=A1"),
            ("4CFFFFFCC0", 3, 5, "=B3"),
            ("2CFFFFFCFF", 1, 4, "=A1"),
            ("6CFFFFFCC0", 0, 0, "=IS65536"),
            // rel-right-down: `=H{r+1}`.
            ("4C010003C0", 5, 4, "=H7"),
            ("4C010003C0", 65_535, 255, "=C1"),
            // mixed: `=$A{r}+A$1+$A$1`.
            ("4C000000804C0000FC4003440000000003", 9, 4, "=$A10+A$1+$A$1"),
            (
                "4C000000804C0000FC4003440000000003",
                11,
                5,
                "=$A12+B$1+$A$1",
            ),
            // area: `=SUM(A{r-1}:B{r})`.
            ("2DFFFF0000FCC0FDC019100000", 13, 4, "=SUM(A13:B14)"),
            ("2DFFFF0000FCC0FDC019100000", 15, 5, "=SUM(B15:C16)"),
            // whole-columns and whole-rows.
            ("2D0000FFFFFC40FC4019100000", 21, 5, "=SUM(B:B)"),
            ("6D0000FFFFFC40FC4019100000", 21, 4, "=SUM(A:A)"),
            ("2D000000000080FF8019100000", 25, 4, "=SUM(26:26)"),
            // abs-only, a PtgRef that does not move.
            ("44000000001E020005", 30, 5, "=$A$1*2"),
            // string-result: `=IF(A{r}>0,"p"&A{r},"n")`.
            (
                "4C0000FCC01E00000D19020E00170100704C0000FCC00819080B001701006E1908030042030100",
                54,
                5,
                "=IF(B55>0,\"p\"&B55,\"n\")",
            ),
        ] {
            assert_eq!(
                decompile_at(&hex(rgce), row, column).as_deref(),
                Some(text),
                "{rgce} at {row},{column}"
            );
        }
        // An absolute column beyond the 256 of xls, or a token cut short.
        for rgce in ["4C00000001", "4C000000", "2D0000FFFFFC40FC"] {
            assert_eq!(decompile_at(&hex(rgce), 1, 1), None, "{rgce}");
        }
        // Spec §9.2 (user decision 4.33): out of a shared Formula they are
        // out of place.
        for rgce in ["4CFFFFFCC0", "2DFFFF0000FCC0FDC019100000"] {
            assert_eq!(decompile(&hex(rgce)), None, "{rgce}");
        }
    }

    // [MS-XLS] 2.5.198.104 `binary-reference-expression`: two references,
    // then 2.5.198.83 PtgRange, 2.5.198.94 PtgUnion or 2.5.198.67 PtgIsect.
    // They bind tighter than the prefix operators, and as in the parser the
    // range tighter than the intersection, the intersection tighter than
    // the union (#366); an operand that is no reference gives `None` (spec §5.2:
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
            (tokens(&[&a, &b, &c, union, isect]), "=A1 (B1,C1)"),
            (tokens(&[&a, &b, union, &c, isect]), "=(A1,B1) C1"),
            (tokens(&[&a, &b, isect, &c, union]), "=A1 B1,C1"),
            (tokens(&[&a, &b, &c, isect, union]), "=A1,B1 C1"),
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
            kind::SUP_BOOK,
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
        (kind::EXTERN_SHEET, data)
    }

    /// `rgce` decompiled with the links of `records` and the Sheets `names`.
    fn decompile_in(rgce: &[u8], names: &[&str], records: &[(u16, Vec<u8>)]) -> Option<String> {
        let records: Vec<(u16, &[u8])> = records
            .iter()
            .map(|(kind, data)| (*kind, data.as_slice()))
            .collect();
        let links = links_of(&records, MIN_MEMORY_BUDGET).unwrap();
        let sheets = names.iter().map(|&name| name.to_owned()).collect();
        super::decompile(rgce, &[], &FormulaContext::new(sheets, links), None)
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
                sup_book(SELF_REFERENCING),
                sup_book(ADD_IN),
                (kind::SUP_BOOK, b"\x01\x00\x03\x00\x00abc".to_vec()),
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
        let links = [sup_book(SELF_REFERENCING), extern_sheet(&xtis)];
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

    // Spec §9.2 (user decision 8.17g, 1): a Sheet name the parser does not
    // read back even between apostrophes gives `None`, as a name does.
    #[test]
    fn sheet_names_the_parser_cannot_read_give_none() {
        let names = [
            "a:b", "a[b", "a]b", "a*b", "a?b", "a/b", "a\\b", "a\u{1}b", "Sheet1",
        ];
        let xtis: Vec<(u16, i16, i16)> = (0..8).map(|n| (0, n, n)).chain([(0, 8, 0)]).collect();
        let links = [sup_book(SELF_REFERENCING), extern_sheet(&xtis)];
        for ixti in 0..9 {
            let rgce = three_d(0x1A, ixti, &[0, 0, 0, 0xC0]);
            assert_eq!(decompile_in(&rgce, &names, &links), None, "{ixti}");
        }
        // A local name through PtgNameX takes the Sheet of its `itab`.
        let local = [
            sup_book(SELF_REFERENCING),
            extern_sheet(&[(0, -2, -2)]),
            (kind::LBL, lbl(0, 1, b"\0Local", &[])),
        ];
        assert_eq!(decompile_in(&name_x(0, 1), &["a:b"], &local), None);
        assert_eq!(
            decompile_in(&name_x(0, 1), &["ok"], &local).as_deref(),
            Some("=ok!Local")
        );
    }

    /// A `PtgFunc` of class value calling `iftab`.
    fn func(iftab: u16) -> Vec<u8> {
        tokens(&[&[0x41], &iftab.to_le_bytes()])
    }

    /// A `PtgFuncVar` of class value calling `tab` with `count` arguments.
    fn func_var(count: u8, tab: u16) -> Vec<u8> {
        tokens(&[&[0x42, count], &tab.to_le_bytes()])
    }

    // [MS-XLS] 2.5.198.104 `function-call`: the arguments, then 2.5.198.62
    // PtgFunc, with the arguments Ftab (2.5.198.17) gives the function, or
    // 2.5.198.63 PtgFuncVar with their count; 2.5.198.74 PtgMissArg is a
    // missing argument. Spec §9.2 (user decision 4.31): any function of
    // Ftab reads with its name, also those of macro sheets and the Thai
    // ones; a command of Cetab (`fCeFunc`), an `iftab` outside Ftab or a
    // PtgFunc of a function with a variable count give `None`.
    #[test]
    fn function_calls() {
        let (one, two, miss) = (int(1), int(2), [0x16]);
        for (rgce, text) in [
            (tokens(&[&one, &func(24)]), "=ABS(1)"),
            (func(19), "=PI()"),
            (tokens(&[&one, &two, &func_var(2, 4)]), "=SUM(1,2)"),
            (tokens(&[&one, &miss, &two, &func_var(3, 4)]), "=SUM(1,,2)"),
            (tokens(&[&miss, &func_var(1, 4)]), "=SUM()"),
            (tokens(&[&one, &func(375)]), "=ISTHAIDIGIT(1)"),
            (tokens(&[&one, &func_var(1, 185)]), "=GET.CELL(1)"),
            (tokens(&[&one, &func(24), &two, &[0x03]]), "=ABS(1)+2"),
            (tokens(&[&one, &two, &[0x03], &func(24)]), "=ABS(1+2)"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        for rgce in [
            tokens(&[&one, &func_var(1, 0x8018)]),
            tokens(&[&one, &func(0x0FFF)]),
            tokens(&[&one, &func(4)]),
            tokens(&[&one, &func_var(2, 4)]),
            tokens(&[&miss]),
            tokens(&[&miss, &one, &[0x03]]),
            tokens(&[&miss, &[0x13]]),
            func(24)[..2].to_vec(),
        ] {
            assert_eq!(decompile(&rgce), None, "{rgce:02X?}");
        }
    }

    // [MS-XLS] 2.5.198.63: `cparams` "MUST be within the range defined for
    // the function", the arguments of 2.5.198.17 Ftab: ABS takes 1, SUM 1 to
    // 30, VLOOKUP 3 or 4, ROW 0 or 1, the XLM GET.CELL 1 or 2. Outside it
    // the Formula is `None` (spec §9.2, user decision 10.1f), but a single
    // missing argument, which reads `F()` (user decision 8.17g).
    #[test]
    fn arguments_outside_the_range_of_the_function() {
        let call = |count: u8, tab| {
            let args = int(1).repeat(usize::from(count));
            decompile(&tokens(&[&args, &func_var(count, tab)]))
        };
        for (tab, least, most) in [(24, 1, 1), (4, 1, 30), (102, 3, 4), (8, 0, 1), (185, 1, 2)] {
            assert!(call(least, tab).is_some(), "{tab}");
            assert!(call(most, tab).is_some(), "{tab}");
            assert_eq!(call(most + 1, tab), None, "{tab}");
            if least > 0 {
                assert_eq!(call(least - 1, tab), None, "{tab}");
            }
        }
        for (tab, text) in [(24, "=ABS()"), (102, "=VLOOKUP()"), (19, "=PI()")] {
            let rgce = tokens(&[&[0x16], &func_var(1, tab)]);
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
    }

    /// The functions of the add-in `SupBook` of the name tests.
    const ADD_IN_FUNCTIONS: [&str; 4] = ["DATA.MESE", "EDATE", "_xlfn.NEWFN", "a b"];

    /// The Sheets and names of the name tests: the `Lbl` records of `names`
    /// (`itab`, name), a self-referencing `SupBook`, another Workbook's, an
    /// add-in `SupBook` with the `ExternName` records of [`ADD_IN_FUNCTIONS`], and the
    /// `XTI` 0 for the Workbook itself (-2), 1 for the other Workbook, 2
    /// for the add-ins.
    fn decompile_names(rgce: &[u8], names: &[(u16, &str)]) -> Option<String> {
        let mut records = vec![sup_book(SELF_REFERENCING), sup_book(5), sup_book(ADD_IN)];
        for function in ADD_IN_FUNCTIONS {
            records.push((kind::EXTERN_NAME, add_in_name(function)));
        }
        records.push(extern_sheet(&[(0, -2, -2), (1, 0, 0), (2, -2, -2)]));
        for &(itab, name) in names {
            // Compressed: one byte per character, U+0000 to U+00FF.
            let mut text = vec![0];
            text.extend(name.chars().map(|c| u8::try_from(u32::from(c)).unwrap()));
            records.push((kind::LBL, lbl(0, itab, &text, &[])));
        }
        decompile_in(rgce, &["names", "data", "Altro foglio"], &records)
    }

    /// A 2.5.198.76 `PtgName` of class reference to `Lbl` `index`.
    fn name(index: u32) -> Vec<u8> {
        tokens(&[&[0x23], &index.to_le_bytes()])
    }

    /// A 2.5.198.77 `PtgNameX` of class value to `XTI` `ixti` and `index`.
    fn name_x(ixti: u16, index: u32) -> Vec<u8> {
        tokens(&[&[0x59], &ixti.to_le_bytes(), &index.to_le_bytes()])
    }

    const NAMES: [(u16, &str); 4] = [(0, "Rate"), (3, "Local"), (1, "Local"), (0, "Tàssa")];

    // [MS-XLS] 2.5.198.76 PtgName: the `Lbl` (2.4.150) by its index from 1.
    // Spec §9.2 (user decision 4.31f): a name reads as written, without its
    // Sheet through PtgName (formula-names.xls: `=Local`); through a
    // PtgNameX to the Workbook itself, Excel's form of `names!Local` and
    // `'Altro foglio'!Local` (against 2.5.198.77, which counts ExternName
    // records), with the Sheet of its `itab`. A name that cannot be found
    // or read back, or a PtgNameX to another Workbook, gives `None`.
    #[test]
    fn defined_names() {
        for (rgce, text) in [
            (name(1), "=Rate"),
            (name(2), "=Local"),
            (tokens(&[&name(1), &int(2), &[0x05]]), "=Rate*2"),
            (name(4), "=Tàssa"),
            (name_x(0, 2), "='Altro foglio'!Local"),
            (name_x(0, 3), "=names!Local"),
            (name_x(0, 1), "=Rate"),
        ] {
            assert_eq!(
                decompile_names(&rgce, &NAMES).as_deref(),
                Some(text),
                "{text}"
            );
        }
        for rgce in [
            name(0),
            name(5),
            name_x(1, 1),
            name_x(3, 1),
            name_x(0, 5),
            name(1)[..3].to_vec(),
        ] {
            assert_eq!(decompile_names(&rgce, &NAMES), None, "{rgce:02X?}");
        }
        for unreadable in ["A1", "R1C1", "TRUE", "1x", "a b", ""] {
            assert_eq!(
                decompile_names(&name(1), &[(0, unreadable)]),
                None,
                "{unreadable}"
            );
        }
    }

    // [MS-XLS] 2.5.198.63 PtgFuncVar with `tab` 0x00FF: a function called
    // by name, the name first among the `cparams` arguments. Excel stores a
    // function newer than BIFF8 as a hidden `Lbl` `_xlfn.…` and an unknown
    // one as a `Lbl` without formula, both through PtgName
    // (formula-names.xls, against spec §5.2, which said PtgNameX). Spec
    // §5.2 (user decision 4.31f): `_xlfn.` goes from a known function, as
    // Excel gives it to every function newer than BIFF8 (IFERROR); an
    // unknown one keeps it. `_xlfn.SINGLE` is `@` and `_xlpm.` goes from a
    // parameter in its scope.
    #[test]
    fn functions_called_by_name() {
        let names = [
            (0, "_xlfn.CONCAT"),
            (0, "MYFUNC"),
            (0, "_xlfn.NEWFN"),
            (0, "_xlfn.SINGLE"),
            (0, "_xlfn.LET"),
            (0, "_xlpm.x"),
            (0, "Rate"),
            (0, "_xlfn.IFERROR"),
            (0, "_xlfn._xlws.FILTER"),
            (0, "_xlfn.SUM"),
        ];
        let call = |args: &[&[u8]], count: u8| {
            let mut parts = args.to_vec();
            let tail = func_var(count, 0x00FF);
            parts.push(&tail);
            tokens(&parts)
        };
        let (one, x) = (int(1), name(6));
        for (rgce, text) in [
            (call(&[&name(1), &one, &int(2)], 3), "=CONCAT(1,2)"),
            (call(&[&name(2), &one], 2), "=MYFUNC(1)"),
            (call(&[&name(2)], 1), "=MYFUNC()"),
            (call(&[&name(3), &one], 2), "=_xlfn.NEWFN(1)"),
            (call(&[&name(8), &one, &one], 3), "=IFERROR(1,1)"),
            (call(&[&name(9), &one, &one], 3), "=FILTER(1,1)"),
            (call(&[&name(10), &one], 2), "=SUM(1)"),
            (call(&[&name(4), &reference(0x20, 0, 0xC000)], 2), "=@A1"),
            (
                call(&[&name(5), &x, &one, &x, &one, &[0x03]], 4),
                "=LET(x,1,x+1)",
            ),
            // Out of the scope of a parameter the prefix stays (#575 X1).
            (call(&[&x, &one], 2), "=_xlpm.x(1)"),
            // A name between parentheses is a reference, called (#818).
            (
                call(&[&tokens(&[&name(2), &[0x15]]), &one], 2),
                "=(MYFUNC)(1)",
            ),
        ] {
            assert_eq!(
                decompile_names(&rgce, &names).as_deref(),
                Some(text),
                "{text}"
            );
        }
        // Excel writes up to 30 arguments and the name, 31 `cparams`, one
        // more than Ftab gives 0x00FF (README of the fixtures).
        let thirty = call(&[&name(1), &one.repeat(30)], 31);
        assert_eq!(
            decompile_names(&thirty, &names),
            Some(format!("=CONCAT({})", ["1"; 30].join(",")))
        );
        for rgce in [
            call(&[&one, &one], 2),
            call(&[&one, &name(2)], 2),
            call(&[], 0),
            call(&[&name(11), &one], 2),
        ] {
            assert_eq!(decompile_names(&rgce, &names), None, "{rgce:02X?}");
        }
    }

    // Spec §5.2 (#818): with `tab` 0x00FF and no name first, the call of a
    // reference, a run of them one node. Excel writes `=#VALUE!` for a call
    // of `LAMBDA` or `LET`, which stays `None`.
    #[test]
    fn calls_of_a_reference() {
        let names = [(0, "_xlfn.LAMBDA")];
        let (one, a1) = (int(1), reference(0x20, 0, 0xC000));
        let call = func_var(2, 0x00FF);
        for (rgce, text) in [
            (tokens(&[&a1, &one, &call]), Some("=A1(1)")),
            (tokens(&[&a1, &one, &call, &one, &call]), Some("=A1(1)(1)")),
            (tokens(&[&a1, &[0x13], &one, &call]), None),
            (tokens(&[&name(1), &one, &call, &one, &call]), None),
        ] {
            assert_eq!(
                decompile_names(&rgce, &names).as_deref(),
                text,
                "{rgce:02X?}"
            );
        }
    }

    // [MS-XLS] 2.5.198.77 PtgNameX to an XTI of the add-in SupBook: the
    // function of its ExternName, called with PtgFuncVar 0x00FF
    // (formula-names.xls: EDATE as `DATA.MESE` from an Italian Excel). Spec
    // §9.2 (user decision, #241): the localized name in English, with the
    // prefix rule of xls; a name the parser does not read gives `None`.
    #[test]
    fn add_in_functions_called_by_name() {
        let one = int(1);
        let call = |index: u32| tokens(&[&name_x(2, index), &one, &func_var(2, 0x00FF)]);
        for (rgce, text) in [
            (call(1), "=EDATE(1)"),
            (call(2), "=EDATE(1)"),
            (call(3), "=_xlfn.NEWFN(1)"),
        ] {
            assert_eq!(decompile_names(&rgce, &[]).as_deref(), Some(text), "{text}");
        }
        for rgce in [call(4), call(5), call(0)] {
            assert_eq!(decompile_names(&rgce, &[]), None, "{rgce:02X?}");
        }
    }

    // Spec §5.2: a union as an argument goes between parentheses, or the
    // parser would read its `,` as the end of the argument; calls count in
    // the 64 levels of nesting.
    #[test]
    fn calls_nest_and_unions_keep_their_parentheses() {
        let at = |column: u16| reference(0x20, 0, 0xC000 | column);
        let (a, b, c) = (at(0), at(1), at(2));
        let (union, isect) = (&[0x10][..], &[0x0F][..]);
        for (rgce, text) in [
            (tokens(&[&a, &b, union, &func(75)]), "=AREAS((A1,B1))"),
            (
                tokens(&[&a, &b, &c, union, isect, &func(75)]),
                "=AREAS(A1 (B1,C1))",
            ),
            (
                tokens(&[&a, &b, &c, isect, union, &func(75)]),
                "=AREAS((A1,B1 C1))",
            ),
            (
                tokens(&[&a, &b, union, &[0x15], &func(75)]),
                "=AREAS((A1,B1))",
            ),
            (tokens(&[&a, &b, union]), "=A1,B1"),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        let abs = |levels: usize| tokens(&[&int(1), &func(24).repeat(levels)]);
        let nested = |levels: usize| format!("={}1{}", "ABS(".repeat(levels), ")".repeat(levels));
        assert_eq!(decompile(&abs(64)), Some(nested(64)));
        assert_eq!(decompile(&abs(65)), None);
    }

    // [MS-XLS] 2.5.198.104 `if-expression`, `choose-expression` and
    // `expression PtgAttrSum`: 2.5.198.36 PtgAttrIf, 2.5.198.35 PtgAttrGoto
    // and 2.5.198.34 PtgAttrChoose only jump, and 2.5.198.41 PtgAttrSum is
    // SUM of one argument.
    #[test]
    fn attr_tokens_of_functions() {
        let (one, two) = (int(1), int(2));
        let jump = |bit: u8| [0x19, bit, 9, 0];
        let choose = [0x19, 0x04, 2, 0, 6, 0, 10, 0, 14, 0];
        for (rgce, text) in [
            (tokens(&[&one, &[0x19, 0x10, 0, 0]]), "=SUM(1)"),
            (
                tokens(&[
                    &one,
                    &jump(0x02),
                    &two,
                    &jump(0x08),
                    &one,
                    &jump(0x08),
                    &func_var(3, 1),
                ]),
                "=IF(1,2,1)",
            ),
            (
                tokens(&[
                    &one,
                    &choose,
                    &two,
                    &jump(0x08),
                    &one,
                    &jump(0x08),
                    &func_var(3, 100),
                ]),
                "=CHOOSE(1,2,1)",
            ),
        ] {
            assert_eq!(decompile(&rgce).as_deref(), Some(text), "{text}");
        }
        assert_eq!(decompile(&[0x19, 0x10, 0, 0]), None);
        assert_eq!(decompile(&tokens(&[&one, &choose[..8]])), None);
    }

    /// A `PtgArray` of class array.
    const ARRAY: [u8; 8] = [0x60, 0, 0, 0, 0, 0, 0, 0];

    /// A `SerNum` of an array constant.
    fn ser_num(value: f64) -> Vec<u8> {
        tokens(&[&[0x01], &value.to_le_bytes()])
    }

    // [MS-XLS] 2.5.198.104 `mem-area-expression`: the mem tokens (2.5.198.70
    // PtgMemArea, 2.5.198.71 PtgMemErr, 2.5.198.73 PtgMemNoMem, 2.5.198.72
    // PtgMemFunc) add nothing to the text; the 2.5.198.61 PtgExtraMem of a
    // PtgMemArea in the RgbExtra (2.5.198.103) is skipped.
    #[test]
    fn mem_tokens_are_skipped() {
        let at = |column: u16| reference(0x20, 0, 0xC000 | column);
        let isect = tokens(&[&at(0), &at(1), &[0x0F]]);
        let mem_area = [0x46, 0, 0, 0, 0, 11, 0];
        let ref8 = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        for (rgce, rgcb, text) in [
            (tokens(&[&[0x49, 11, 0], &isect]), vec![], "=A1 B1"),
            (
                tokens(&[&[0x47, 0x17, 0, 0, 0, 11, 0], &isect]),
                vec![],
                "=A1 B1",
            ),
            (
                tokens(&[&[0x48, 0, 0, 0, 0, 11, 0], &isect]),
                vec![],
                "=A1 B1",
            ),
            (tokens(&[&mem_area, &isect]), ref8.to_vec(), "=A1 B1"),
            (
                tokens(&[&mem_area, &isect, &ARRAY, &[0x03]]),
                tokens(&[&ref8, &[0, 0, 0], &ser_num(-1.0)]),
                "=A1 B1+{-1}",
            ),
        ] {
            assert_eq!(
                decompile_with(&rgce, &rgcb).as_deref(),
                Some(text),
                "{text}"
            );
        }
        assert_eq!(decompile_with(&tokens(&[&mem_area, &isect]), &[1, 0]), None);
        assert_eq!(decompile(&[0x49, 11]), None);
    }

    // [MS-XLS] 2.5.198.32 PtgArray, its values in a 2.5.198.59 PtgExtraArray
    // of the RgbExtra: columns and rows less one, then the SerAr (2.5.198.112)
    // row by row. Spec §9.2 (user decision 4.31): a SerNil, an unknown SerAr
    // or values cut short give `None`.
    #[test]
    fn array_constants() {
        // A SerStr of `count` characters, compressed or UTF-16.
        let ser_str = |count: u8, high: u8, chars: &[u8]| tokens(&[&[0x02, count, 0, high], chars]);
        let strings = tokens(&[
            &[1, 0, 0],
            &ser_str(2, 0, b"a\""),
            &ser_str(1, 1, &[0xAC, 0x20]),
        ]);
        for (rgcb, text) in [
            (strings, "={\"a\"\"\",\"€\"}"),
            (
                tokens(&[
                    &[1, 1, 0],
                    &ser_num(1.0),
                    &ser_num(-2.5),
                    &ser_num(3.0),
                    &ser_num(4.0),
                ]),
                "={1,-2.5;3,4}",
            ),
            (
                tokens(&[
                    &[0, 1, 0],
                    &[0x04, 1, 0, 0, 0, 0, 0, 0, 0],
                    &[0x10, 0x2A, 0, 0, 0, 0, 0, 0, 0],
                ]),
                "={TRUE;#N/A}",
            ),
        ] {
            let read = decompile_with(&ARRAY, &rgcb);
            assert_eq!(read.as_deref(), Some(text), "{text}");
        }
        for rgcb in [
            vec![],
            tokens(&[&[0, 0, 0], &[0; 9]]),
            tokens(&[&[0, 0, 0], &[0x08; 9]]),
            tokens(&[&[1, 0, 0], &ser_num(1.0)]),
            tokens(&[&[0, 0, 0], &ser_num(f64::NAN)]),
        ] {
            assert_eq!(decompile_with(&ARRAY, &rgcb), None, "{rgcb:02X?}");
        }
    }

    /// The probes beyond a limit of [MS-XLS] 2.5.198.104 (`nest-9`,
    /// `args-31`): Excel wrote `#VALUE!` instead of the Formula.
    const REPLACED: &[usize] = &[59, 61];

    /// The text of a probe as Excel shows it, where it differs from the
    /// text typed: reversed ranges are put in order (spec §9.2, Q37), `S3`
    /// reads as a cell and gets apostrophes.
    fn shown(index: usize, typed: &str) -> &str {
        match index {
            // Excel drops the spaces before a `,`.
            49 => "=SUM( data!A1, data!A2 )",
            51 => "=SUM('data:S3'!A1)",
            91 => "=SUM(data!A1:B2)",
            92 => "=SUM(data!A$1:$B2)",
            93 => "=SUM(data!A:C)",
            94 => "=SUM(data!1:3)",
            95 => "=SUM(A1:B2)",
            _ => typed,
        }
    }

    /// The Cells of column C of the Sheet `sheet` of the Excel fixture
    /// `file`, through the Reader: (row, Value, Formula).
    fn column_c(file: &str, sheet: &str) -> Vec<(u32, String, Option<String>)> {
        let source = crate::reader::fixture(file);
        let mut reader = crate::xls::Reader::open(source, crate::ReadOptions::default()).unwrap();
        reader.select_sheet(sheet).unwrap();
        let mut cells = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            if let Some(cell) = row.get(2) {
                let value = match cell.value() {
                    crate::Value::String(text) => text.to_owned(),
                    other => format!("{other:?}"),
                };
                cells.push((row.index(), value, cell.formula().map(Into::into)));
            }
        }
        cells
    }

    // Spec §5.2, §9.2: every probe of formula-probes.xls ([#106]) reads
    // back through the Reader as Excel shows it, with its Cached Result:
    // the long Strings go on in Continue records.
    #[test]
    fn probes_of_excel_read_back() {
        let cells = column_c("formula-probes.xls", "probes");
        let mut probes: Vec<&(usize, &str, &str)> = PROBES.iter().chain(DEPARTURES).collect();
        probes.sort_unstable();
        assert_eq!(cells.len(), probes.len());
        for ((row, _, formula), &&(index, name, text)) in cells.iter().zip(&probes) {
            let expected = if REPLACED.contains(&index) {
                "=#VALUE!"
            } else {
                shown(index, text)
            };
            assert_eq!(usize::try_from(*row).unwrap(), index, "{name}");
            assert_eq!(formula.as_deref(), Some(expected), "{name}");
        }
        let value = |name: &str| {
            let at = probes
                .iter()
                .position(|&&(_, probe, _)| probe == name)
                .unwrap();
            cells[at].1.clone()
        };
        assert_eq!(value("result-long-compressed"), "x".repeat(32_767));
        assert_eq!(value("result-long-wide"), "€".repeat(20_000));
        assert_eq!(value("result-empty-string"), "");
        assert_eq!(value("result-bool"), "Bool(true)");
        assert_eq!(value("result-error"), "Error(Na)");
    }

    // Spec §9.2 (#122): the array constants of array-constants.xls read
    // back, those that go on in Continue records too.
    #[test]
    fn array_constants_of_excel_read_back() {
        let (mut expected, arrays) = array_constant_probes();
        expected.extend(arrays.map(String::from));
        // What xls cannot hold, which Excel saved as `#VALUE!`.
        for row in [33, 38, 50] {
            expected[row] = "=#VALUE!".into();
        }
        let cells = column_c("array-constants.xls", "probes");
        assert_eq!(cells.len(), expected.len());
        for ((row, _, formula), expected) in cells.iter().zip(&expected) {
            assert_eq!(formula.as_deref(), Some(expected.as_str()), "r{row}");
        }
    }

    // Spec §5.2: the bytes Excel wrote in formula-probes.xls ([#106]) read
    // back as the text of the probe, as Excel shows it, also with the
    // links and RgbExtra of the dump.
    #[test]
    fn probes_of_the_dump_read_back() {
        for &(index, name, text) in PROBES.iter().chain(DEPARTURES) {
            let expected = if REPLACED.contains(&index) {
                "=#VALUE!"
            } else {
                shown(index, text)
            };
            assert_eq!(
                decompile_with(&excel(index), &extra(index)).as_deref(),
                Some(expected),
                "{name}"
            );
        }
    }

    // Spec §5.2: a Cell of an xls keeps the Ptg tokens of its Formula and
    // translates them at each call of `formula()`, with the Sheets and links
    // of its Workbook; one that cannot be translated still has a Formula.
    #[test]
    fn the_formulas_of_a_row_translate_when_asked() {
        use crate::row::{FormulaSource, RowBuffer};
        use crate::{StyleId, Value};

        let context = FormulaContext::new(probe_sheets(), probe_links());
        let mut budget = crate::memory::budget();
        let mut row = RowBuffer::default();
        row.start(4);
        let sum = excel(3);
        let cells: [(u16, &[u8]); 3] = [(0, &sum), (1, &[0x1E, 1, 0]), (2, &[0xFF])];
        for (column, rgce) in cells {
            let formula = FormulaSource::Bytes(rgce, &[]);
            row.push(
                column,
                Value::Number(6.0),
                StyleId::DEFAULT,
                Some(formula),
                &mut budget,
            )
            .unwrap();
        }
        row.push(3, Value::Number(1.0), StyleId::DEFAULT, None, &mut budget)
            .unwrap();
        let shared = super::super::FormulaMasters::new(std::sync::Arc::new(context));
        let view = row.as_row_with(&shared);
        let formulas: Vec<(bool, Option<String>)> = view
            .cells()
            .map(|(_, cell)| (cell.has_formula(), cell.formula().map(Into::into)))
            .collect();
        assert_eq!(
            formulas,
            [
                (true, Some("=SUM(data!A1:A3)".to_owned())),
                (true, Some("=1".to_owned())),
                (true, None),
                (false, None),
            ]
        );
        let owned = view.to_row();
        assert_eq!(owned.get(0).unwrap().formula(), Some("=SUM(data!A1:A3)"));
        // Spec §10.1: the bytes of the Formulas count in the Memory Budget.
        let mut budget = crate::memory::budget();
        let huge = vec![0x15; crate::MIN_MEMORY_BUDGET];
        let formula = FormulaSource::Bytes(&huge, &[]);
        let error = row
            .push(
                9,
                Value::Empty,
                StyleId::DEFAULT,
                Some(formula),
                &mut budget,
            )
            .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §9.2 (#233, user decision 10.8b): every Formula of
    // formula-spaces.xls reads as Excel shows it (`shown` in the dump, a
    // JSON string), its line breaks as the CR LF of the Canonical Formula
    // Syntax.
    #[test]
    fn spaces_read_as_excel_shows_them() {
        let shown: std::collections::HashMap<_, _> = crate::xls::formula::tests::spaces_dump()
            .into_iter()
            .map(|probe| (probe.address, (probe.id, probe.shown)))
            .collect();
        let source = crate::reader::fixture("formula-spaces.xls");
        let mut reader = crate::xls::Reader::open(source, crate::ReadOptions::default()).unwrap();
        let mut checked = 0;
        for sheet in ["probes", "special"] {
            reader.select_sheet(sheet).unwrap();
            while let Some(row) = reader.next_row().unwrap() {
                for (column, cell) in row.cells() {
                    let address = format!(
                        "{sheet}!{}{}",
                        crate::error::column_name(column),
                        row.index() + 1
                    );
                    let Some((id, text)) = shown.get(address.as_str()) else {
                        continue;
                    };
                    assert_eq!(cell.formula().as_deref(), Some(text.as_str()), "{id}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 150, "{checked}");
    }

    /// What formula-names.xls holds after Excel saved it: the probes of
    /// `Build-FormulaNames` in make-fixtures.ps1 by row, the text Excel
    /// shows, `None` where the Formula cannot be read. The Sheet `gone`
    /// was deleted after the Formulas were typed.
    const NAMES_READ: &[(u16, &str, Option<&str>)] = &[
        (0, "name-workbook", Some("=Rate")),
        (1, "name-range", Some("=SUM(Range3)")),
        (2, "name-const", Some("=Answer+1")),
        (3, "name-of-name", Some("=Double")),
        (4, "name-dot", Some("=my.rate")),
        (5, "name-non-ascii", Some("=Tàssa")),
        (6, "name-backslash", Some("=\\back")),
        (7, "name-hidden", Some("=Hidden")),
        (8, "name-sheet", Some("=Local")),
        (9, "name-sheet-explicit", Some("=names!Local")),
        (10, "name-sheet-other", Some("='Altro foglio'!Local")),
        (11, "name-sheet-only-other", Some("='Altro foglio'!Other")),
        (12, "name-print-area", Some("=ROWS(Print_Area)")),
        (13, "name-on-gone", Some("=OnGone")),
        (14, "name-undefined", Some("=Nowhere+1")),
        // The parser does not read `Range3 data!A2` (spec §5.2): the Sheet
        // takes its apostrophes.
        (15, "name-isect-sheet", Some("=SUM(Range3 'data'!A2)")),
        (
            16,
            "name-isect-quoted",
            Some("=SUM(Range3 'Altro foglio'!A2)"),
        ),
        (17, "fn-iferror", Some("=IFERROR(1/0,2)")),
        (18, "fn-concat", Some("=CONCAT(\"a\",\"b\")")),
        (19, "fn-xlookup", Some("=XLOOKUP(2,data!A1:A3,data!B1:B3)")),
        // Analysis ToolPak: Italian in the file, read in English (spec §9.2,
        // user decision, #241).
        (20, "fn-edate", Some("=EDATE(data!A1,1)")),
        (21, "fn-networkdays", Some("=NETWORKDAYS(1,10)")),
        (22, "fn-unknown", Some("=MYFUNC(1)")),
        (23, "fn-unknown-two", Some("=MYFUNC(2)+OTHERFUNC()")),
        // Another Workbook (spec §5.2).
        (24, "ext-cell", None),
        (25, "ext-area", None),
        (26, "ext-name", None),
        // Excel shows `=#REF!A1`: a deleted Sheet gives None (spec §9.2).
        (27, "gone-cell", None),
        (28, "gone-area", None),
        (29, "gone-3d", Some("=SUM('data:Altro foglio'!A1)")),
        // Spec §9.2 (#233): the spaces as Excel shows them.
        (30, "space-args", Some("=SUM( 1, 2 )")),
        (31, "space-ops", Some("= 1 +  2")),
        (32, "space-newline", Some("=1+\r\n2")),
        (33, "space-before-paren", Some("=SUM(1,2 )")),
        (34, "space-names", Some("=Rate + Answer")),
    ];

    // Spec §5.2, §9.2: every Formula of formula-names.xls reads back
    // through the Reader as Excel shows it, with the SupBook, ExternName,
    // ExternSheet and Lbl records Excel wrote.
    #[test]
    fn names_of_excel_read_back() {
        let cells = column_c("formula-names.xls", "names");
        let rows: Vec<u32> = cells.iter().map(|&(row, ..)| row).collect();
        let expected: Vec<u32> = NAMES_READ.iter().map(|&(row, ..)| u32::from(row)).collect();
        assert_eq!(rows, expected);
        for ((_, _, formula), &(_, name, text)) in cells.iter().zip(NAMES_READ) {
            assert_eq!(formula.as_deref(), text, "{name}");
        }
    }
}
