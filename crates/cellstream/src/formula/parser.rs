//! The parser of the Canonical Formula Syntax (spec §5.2): the grammar of
//! [MS-XLSX] 2.2.2 for cell formulas (2.2.2.1), with the leading `=` and
//! without the `_xlfn.`/`_xlws.` prefixes, which are accepted and removed.
//!
//! ABNF strings are case-insensitive (RFC 5234 §2.3), so function names,
//! `TRUE`, error codes and references are matched without regard to case.

use super::ast::{
    Area, Argument, At, COMPARISON, Call, CellRef, Column, Constant, Expr, Formula, ImmediateCall,
    InfixOp, Name, Operand, OperandKind, PrefixOp, RANGE, Reference, Row, Scope, Sheets, Space,
    UNION,
};
use super::scope::{Arguments, Parameters};
use super::{FunctionPrefix, XLWS, functions, strip_prefix_ignore_case};
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::sheet_name::NOT_IN_SHEET_NAME;
use crate::xml::is_xml_char;
use crate::{Error, ErrorKind, ErrorValue, FormulaErrorReason, Result};

/// The deepest nesting of parentheses and function calls the parser accepts.
/// It bounds the recursion: 64 levels fit a 1 MiB stack even in a debug
/// build, and match the 64 levels of functions Excel allows (spec §9.1).
pub(crate) const MAX_NESTING: u32 = 64;

/// The 1,048,576 rows of the grid, which the grammar encodes in
/// `row-digit-sequence`; the columns are in `A1-column`.
const ROWS: u32 = MAX_ROW + 1;

/// The error codes of `error-constant`.
const ERROR_CODES: [ErrorValue; 8] = [
    ErrorValue::Null,
    ErrorValue::Div0,
    ErrorValue::Value,
    ErrorValue::Ref,
    ErrorValue::Name,
    ErrorValue::Num,
    ErrorValue::Na,
    ErrorValue::GettingData,
];

/// Parses `text`, which starts with `=`.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for text outside the grammar, with the
/// position in characters (from 1, the `=` included) and what was expected;
/// [`ErrorKind::LimitExceeded`] beyond [`MAX_NESTING`].
pub(crate) fn parse(text: &str) -> Result<Formula> {
    let Some(body) = text.strip_prefix('=') else {
        return Err(Error::invalid_formula(
            FormulaErrorReason::Syntax,
            "a formula must start with '='",
        )
        .in_formula(Some(0)));
    };
    let mut parser = Parser::new(text, text.len() - body.len());
    let expr = parser.expression(true)?;
    if parser.pos < text.len() {
        return Err(parser.expected("an operator or the end of the formula"));
    }
    Ok(Formula { expr })
}

struct Parser<'a> {
    text: &'a str,
    /// Byte offset of the next character.
    pos: usize,
    depth: u32,
    /// The deepest nesting reached since the operand being parsed started:
    /// a `#` after it is a call around all of it in the file.
    deepest: u32,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, pos: usize) -> Self {
        Self {
            text,
            pos,
            depth: 0,
            deepest: 0,
        }
    }
}

impl Parser<'_> {
    // ---- characters ----

    fn rest(&self) -> &str {
        self.text.get(self.pos..).unwrap_or("")
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.text.get(self.pos + offset..)?.chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    /// Consumes `word` if the text continues with it, ignoring ASCII case.
    fn eat_word(&mut self, word: &str) -> bool {
        let matches = self
            .rest()
            .get(..word.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(word));
        if matches {
            self.pos += word.len();
        }
        matches
    }

    /// The error for the current position.
    fn expected(&self, what: &str) -> Error {
        self.expected_at(self.pos, what)
    }

    fn expected_at(&self, pos: usize, what: &str) -> Error {
        let position = At(pos).character(self.text);
        Error::invalid_formula(
            FormulaErrorReason::Syntax,
            format!(
                "formula syntax error at character {}: expected {what}",
                u64::from(position) + 1
            ),
        )
        .in_formula(Some(position))
    }

    /// [MS-XLSX] 2.2.2 `whitespace`: spaces and CR LF pairs.
    fn space(&mut self) -> Space {
        let start = self.pos;
        loop {
            if self.eat(' ') {
                continue;
            }
            if self.rest().starts_with("\r\n") {
                self.pos += 2;
                continue;
            }
            break;
        }
        self.text.get(start..self.pos).unwrap_or("").to_owned()
    }

    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        self.reach(self.depth)
    }

    /// The text nests `depth` levels, the last one from the ASCII character
    /// just consumed.
    fn reach(&mut self, depth: u32) -> Result<()> {
        self.deepest = self.deepest.max(depth);
        if depth > MAX_NESTING {
            let at = At(self.pos.saturating_sub(1));
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("formula nests more than {MAX_NESTING} parentheses and function calls"),
            )
            .in_formula(Some(at.character(self.text))));
        }
        Ok(())
    }

    /// `parse` one level of nesting deeper.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.enter()?;
        let parsed = parse(self)?;
        self.depth -= 1;
        Ok(parsed)
    }

    // ---- expressions ----

    /// An expression; `union` says whether a `,` is the union operator or
    /// ends a function argument.
    fn expression(&mut self, union: bool) -> Result<Expr> {
        self.climb(COMPARISON, union)
    }

    /// Precedence climbing over the value operators of level `min` and up
    /// ([MS-XLSX] 2.2.2 `value-infix-operator`), left to right within a
    /// level. The recursion grows with the precedence levels, not with the
    /// number of operators.
    fn climb(&mut self, min: u8, union: bool) -> Result<Expr> {
        let mut left = self.unary(union)?;
        while let Some((op, len)) = self.value_op().filter(|(op, _)| op.level() >= min) {
            self.pos += len;
            let right = self.climb(op.level() + 1, union)?;
            left = push(left, op, right);
        }
        Ok(left)
    }

    /// The value operator that follows, if any, with its length.
    fn value_op(&self) -> Option<(InfixOp, usize)> {
        let rest = self.rest();
        for (text, op) in [
            ("<>", InfixOp::NotEqual),
            ("<=", InfixOp::LessEqual),
            (">=", InfixOp::GreaterEqual),
            ("=", InfixOp::Equal),
            ("<", InfixOp::Less),
            (">", InfixOp::Greater),
            ("&", InfixOp::Concat),
            ("+", InfixOp::Add),
            ("-", InfixOp::Subtract),
            ("*", InfixOp::Multiply),
            ("/", InfixOp::Divide),
            ("^", InfixOp::Power),
        ] {
            if rest.starts_with(text) {
                return Some((op, text.len()));
            }
        }
        None
    }

    /// Prefix operators, then the reference operators, then `%`. The prefix
    /// operators bind tighter than `%` (ECMA-376-1 §18.17.2.2), so `-x%` is
    /// `(-x)%`.
    fn unary(&mut self, union: bool) -> Result<Expr> {
        let mut prefixes = Vec::new();
        loop {
            let start = self.pos;
            let space = self.space();
            let op = if self.eat('-') {
                PrefixOp::Minus
            } else if self.eat('+') {
                PrefixOp::Plus
            } else {
                self.pos = start;
                break;
            };
            prefixes.push((space, op));
        }
        let mut expr = self.reference_climb(UNION, union)?;
        if !prefixes.is_empty() {
            expr = Expr::Prefix {
                ops: prefixes,
                expr: Box::new(expr),
            };
        }
        let mut spaces = Vec::new();
        while self.eat('%') {
            spaces.push(self.space());
        }
        if !spaces.is_empty() {
            expr = Expr::Percent {
                expr: Box::new(expr),
                spaces,
            };
        }
        Ok(expr)
    }

    /// Precedence climbing over the reference operators of level `min` and
    /// up: union, intersection, range ([MS-XLSX] 2.2.2
    /// `ref-infix-operator`). Both operands must be references.
    fn reference_climb(&mut self, min: u8, union: bool) -> Result<Expr> {
        let mut left = Expr::Operand(self.operand()?);
        loop {
            let at = self.pos;
            let op = match self.peek() {
                Some(':') => InfixOp::Range,
                Some(',') if union => InfixOp::Union,
                // The intersection is the last space of the run before an
                // operand; a run ending with CR LF is no operator.
                _ if self.starts_operand() && left.trailing_space().ends_with(' ') => {
                    InfixOp::Intersection
                }
                _ => break,
            };
            if op.level() < min {
                break;
            }
            if !left.is_reference() {
                return Err(self.expected_at(at, "a reference before the operator"));
            }
            if op == InfixOp::Intersection {
                left.trailing_space().pop();
            } else {
                self.pos += 1;
            }
            let right_at = self.pos;
            let right = self.reference_climb(op.level() + 1, union)?;
            if !right.is_reference() {
                return Err(self.expected_at(right_at, "a reference after the operator"));
            }
            // Spec §5.2: `My Sheet!A1` is a Sheet name with a space and no
            // apostrophes, not `My` intersected with `Sheet!A1`.
            if op == InfixOp::Intersection && ends_with_name(&left) && starts_unquoted(&right) {
                return Err(self.expected_at(
                    at,
                    "apostrophes around a Sheet name with a space, as in 'My Sheet'!A1",
                ));
            }
            left = push(left, op, right);
        }
        Ok(left)
    }

    /// Whether the next character can start an operand, which after a space
    /// makes the space an intersection.
    fn starts_operand(&self) -> bool {
        self.peek()
            .is_some_and(|c| is_name_start(c) || c.is_ascii_digit() || "$\"#({'[.".contains(c))
    }

    // ---- operands ----

    fn operand(&mut self) -> Result<Operand> {
        let before = self.space();
        let at = At(self.pos);
        let kind = self.operand_kind()?;
        let after = self.space();
        Ok(Operand {
            before,
            at,
            kind,
            after,
        })
    }

    /// An operand with the `#` and the immediate calls after it.
    fn operand_kind(&mut self) -> Result<OperandKind> {
        let at = At(self.pos);
        let outside = std::mem::replace(&mut self.deepest, self.depth);
        let mut kind = self.first_kind()?;
        loop {
            // Spec §5.2: `#` right after a Cell, a name or an immediate
            // call; `_xlfn.ANCHORARRAY` in the file, so one level of nesting.
            if self.peek() == Some('#') && !can_spill(&kind) {
                return Err(
                    self.expected("a Cell on one Sheet, a name or an immediate call before '#'")
                );
            }
            if self.eat('#') {
                self.reach(self.deepest + 1)?;
                kind = OperandKind::Spill(Box::new(kind));
            } else if self.peek() == Some('(') && can_call(&kind) {
                kind = self.immediate_call(at, kind)?;
            } else {
                break;
            }
        }
        self.deepest = self.deepest.max(outside);
        Ok(kind)
    }

    /// The immediate calls of `called`, which starts at `at`, up to a `#` or
    /// the end of the run.
    fn immediate_call(&mut self, at: At, called: OperandKind) -> Result<OperandKind> {
        let mut calls = Vec::new();
        while self.peek() == Some('(') {
            calls.push(self.arguments()?);
        }
        Ok(OperandKind::ImmediateCall(ImmediateCall {
            called: Box::new(Expr::Operand(Operand {
                before: Space::new(),
                at,
                kind: called,
                after: Space::new(),
            })),
            calls,
        }))
    }

    /// An operand without what follows it.
    fn first_kind(&mut self) -> Result<OperandKind> {
        let start = self.pos;
        match self.peek() {
            Some('(') => {
                self.pos += 1;
                let inner = self.nested(|parser| {
                    let inner = parser.expression(true)?;
                    if !parser.eat(')') {
                        return Err(parser.expected("')'"));
                    }
                    Ok(inner)
                })?;
                Ok(OperandKind::Paren(Box::new(inner)))
            }
            Some('"') => {
                let text = self.string()?;
                // Spec §9.1 (#575 Q3): `_xlfn._LONGTEXT` in the file beyond
                // 255 units, so one level of nesting.
                if super::is_long_text(&text) {
                    self.nested(|_| Ok(()))?;
                }
                Ok(OperandKind::Constant(Constant::Text(text)))
            }
            Some('{') => self.array(),
            Some('#') => match self.error_code() {
                Some(code) => Ok(OperandKind::Constant(Constant::Error(code))),
                None => Err(self.expected("an error code")),
            },
            // Spec §5.2: `@` before an operand or a range; `_xlfn.SINGLE` in
            // the file, so one level of nesting.
            Some('@') => {
                self.pos += 1;
                let inner = self.nested(|parser| parser.reference_climb(RANGE, false))?;
                Ok(OperandKind::Single(Box::new(inner)))
            }
            Some(c)
                if c == '\''
                    || c == '['
                    || c == '$'
                    || c == '.'
                    || c.is_ascii_digit()
                    || is_name_start(c) =>
            {
                self.reference_or_name(start)
            }
            _ => Err(self.expected("an operand")),
        }
    }

    /// `error-constant`, without regard to case.
    fn error_code(&mut self) -> Option<ErrorValue> {
        ERROR_CODES
            .into_iter()
            .find(|code| self.eat_word(code.code()))
    }

    /// `string-constant`: `""` stands for one `"`; every character must be
    /// an XML `Char`.
    fn string(&mut self) -> Result<String> {
        self.pos += 1;
        let mut text = String::new();
        loop {
            match self.peek() {
                None => return Err(self.expected("'\"'")),
                Some('"') => {
                    self.pos += 1;
                    if self.eat('"') {
                        text.push('"');
                    } else {
                        return Ok(text);
                    }
                }
                Some(c) if is_xml_char(c) => {
                    self.pos += c.len_utf8();
                    text.push(c);
                }
                Some(_) => return Err(self.expected("a character that XML allows")),
            }
        }
    }

    /// `array-constant`: constants without whitespace, `,` between columns
    /// and `;` between rows of the same length.
    fn array(&mut self) -> Result<OperandKind> {
        self.pos += 1;
        let mut rows = vec![Vec::new()];
        loop {
            let constant = self.array_constant()?;
            if let Some(row) = rows.last_mut() {
                row.push(constant);
            }
            if self.eat(',') {
                continue;
            }
            let at = self.pos;
            let row_ended = self.eat(';');
            if row_ended || self.peek() == Some('}') {
                let width = rows.first().map_or(0, Vec::len);
                if rows.last().map_or(0, Vec::len) != width {
                    return Err(self.expected_at(at, "rows of the same length in the array"));
                }
            }
            if row_ended {
                rows.push(Vec::new());
                continue;
            }
            if self.eat('}') {
                return Ok(OperandKind::Array(rows));
            }
            return Err(self.expected("',', ';' or '}'"));
        }
    }

    fn array_constant(&mut self) -> Result<Constant> {
        match self.peek() {
            Some('"') => Ok(Constant::Text(self.string()?)),
            Some('#') => self
                .error_code()
                .map(Constant::Error)
                .ok_or_else(|| self.expected("an error code")),
            Some(c) if c == '-' || c == '.' || c.is_ascii_digit() => {
                let negative = self.eat('-');
                let number = self.number()?;
                Ok(Constant::Number(if negative { -number } else { number }))
            }
            _ => self
                .boolean()
                .map(Constant::Bool)
                .ok_or_else(|| self.expected("a constant")),
        }
    }

    /// `TRUE` or `FALSE` not followed by a name character.
    fn boolean(&mut self) -> Option<bool> {
        let start = self.pos;
        for (word, value) in [("TRUE", true), ("FALSE", false)] {
            if self.eat_word(word) {
                if self.peek().is_some_and(is_name_char) || self.peek() == Some('(') {
                    self.pos = start;
                    return None;
                }
                return Some(value);
            }
        }
        None
    }

    /// `numerical-constant` without its sign.
    fn number(&mut self) -> Result<f64> {
        let start = self.pos;
        let digits = |parser: &mut Self| {
            let from = parser.pos;
            while parser.peek().is_some_and(|c| c.is_ascii_digit()) {
                parser.pos += 1;
            }
            parser.pos > from
        };
        let whole = digits(self);
        if self.eat('.') && !digits(self) {
            return Err(self.expected("a digit"));
        } else if !whole && self.pos == start {
            return Err(self.expected("a number"));
        }
        if self.peek().is_some_and(|c| c == 'E' || c == 'e') {
            self.pos += 1;
            if !self.eat('+') {
                self.eat('-');
            }
            if !digits(self) {
                return Err(self.expected("the digits of the exponent"));
            }
        }
        if self.peek().is_some_and(is_name_char) {
            return Err(self.expected("an operator after the number"));
        }
        let text = self.text.get(start..self.pos).unwrap_or("");
        match text.parse::<f64>() {
            Ok(value) if value.is_finite() => Ok(value),
            _ => Err(self.expected_at(start, "a number Excel can store")),
        }
    }

    // ---- references, names and calls ----

    fn reference_or_name(&mut self, start: usize) -> Result<OperandKind> {
        if let Some(prefix) = self.prefix()? {
            return self.after_prefix(prefix, start);
        }
        if self.peek() == Some('[') {
            return self.structured_reference(start);
        }
        if let Some(area) = self.area() {
            // `LOG10(1)` is the function; `A1(1)`, [MS-XLSX] 2.2.2
            // `cell-function-call`, an immediate call of the Cell.
            let word = self.text.get(start..self.pos).unwrap_or("");
            if self.peek() == Some('(') && is_function_word(word) {
                let name = word.to_ascii_uppercase();
                return self.call(name);
            }
            return Ok(OperandKind::Reference(Reference { sheets: None, area }));
        }
        if self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
            return Ok(OperandKind::Constant(Constant::Number(self.number()?)));
        }
        if let Some(value) = self.boolean() {
            return Ok(OperandKind::Constant(Constant::Bool(value)));
        }
        let word = self.word();
        if word.is_empty() {
            return Err(self.expected("an operand"));
        }
        if self.peek() == Some('(') {
            let name =
                function_name(&word).ok_or_else(|| self.expected_at(start, "a function name"))?;
            return self.call(name);
        }
        if self.peek() == Some('[') {
            return self.structured_reference(start);
        }
        // A function name with spaces before its `(` is a call the grammar
        // does not allow, not a name in an intersection.
        if is_function_word(&word)
            && self
                .rest()
                .trim_start_matches([' ', '\r', '\n'])
                .starts_with('(')
        {
            return Err(self.expected_at(start, "a function name right before '('"));
        }
        if !is_name(&word) {
            return Err(self.expected_at(start, "a reference, a name or a function call"));
        }
        Ok(OperandKind::Name(Name {
            scope: Scope::Workbook,
            text: word,
        }))
    }

    /// A run of name characters.
    fn word(&mut self) -> String {
        let start = self.pos;
        if self.peek().is_some_and(is_name_start) {
            while let Some(c) = self.peek().filter(|&c| is_name_char(c)) {
                self.pos += c.len_utf8();
            }
        }
        self.text.get(start..self.pos).unwrap_or("").to_owned()
    }

    /// The Sheet or Workbook prefix up to its `!`, if the text starts with
    /// one; otherwise nothing is consumed.
    fn prefix(&mut self) -> Result<Option<SheetsOrWorkbook>> {
        let start = self.pos;
        if self.peek() == Some('\'') {
            return self.quoted_prefix().map(Some);
        }
        let workbook = self.workbook_index();
        if workbook.is_some() && self.eat('!') {
            return Ok(Some(SheetsOrWorkbook::Book(workbook.unwrap_or_default())));
        }
        let first = self.sheet_word();
        let last = if first.is_some() && self.eat(':') {
            let Some(last) = self.sheet_word() else {
                self.pos = start;
                return Ok(None);
            };
            Some(last)
        } else {
            None
        };
        match first {
            Some(first) if self.eat('!') => Ok(Some(SheetsOrWorkbook::Sheets(Sheets {
                workbook,
                first,
                last,
                quoted: false,
            }))),
            _ => {
                self.pos = start;
                Ok(None)
            }
        }
    }

    /// `workbook-index`: `[` digits `]`.
    fn workbook_index(&mut self) -> Option<u32> {
        let start = self.pos;
        if !self.eat('[') {
            return None;
        }
        let digits_start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let digits = self.text.get(digits_start..self.pos).unwrap_or("");
        match digits.parse() {
            Ok(index) if self.eat(']') => Some(index),
            _ => {
                self.pos = start;
                None
            }
        }
    }

    /// An unquoted Sheet name. The grammar allows nearly any character in
    /// `sheet-name`, which would make `F(Sheet1!A1)` ambiguous; like Excel,
    /// an unquoted name here holds only name characters (no `\` or `?`).
    fn sheet_word(&mut self) -> Option<String> {
        let start = self.pos;
        while let Some(c) = self
            .peek()
            .filter(|&c| is_name_char(c) && c != '\\' && c != '?')
        {
            self.pos += c.len_utf8();
        }
        (self.pos > start).then(|| self.text.get(start..self.pos).unwrap_or("").to_owned())
    }

    /// `'[1]Sheet 1'!` or `'Sheet 1:Sheet 3'!`.
    fn quoted_prefix(&mut self) -> Result<SheetsOrWorkbook> {
        self.pos += 1;
        let workbook = self.workbook_index();
        let first = self.quoted_sheet_name()?;
        let last = if self.eat(':') {
            Some(self.quoted_sheet_name()?)
        } else {
            None
        };
        if !self.eat('\'') {
            return Err(self.expected("'''"));
        }
        if !self.eat('!') {
            return Err(self.expected("'!'"));
        }
        Ok(SheetsOrWorkbook::Sheets(Sheets {
            workbook,
            first,
            last,
            quoted: true,
        }))
    }

    /// `sheet-name-special`: `''` for an apostrophe, never at the edges.
    fn quoted_sheet_name(&mut self) -> Result<String> {
        let start = self.pos;
        let mut name = String::new();
        loop {
            match self.peek() {
                Some('\'') if self.peek_at(1) == Some('\'') => {
                    if self.pos == start {
                        return Err(self.expected("a Sheet name"));
                    }
                    self.pos += 2;
                    name.push('\'');
                }
                Some(c) if c != '\'' && !NOT_IN_SHEET_NAME.contains(c) && is_xml_char(c) => {
                    self.pos += c.len_utf8();
                    name.push(c);
                }
                _ => break,
            }
        }
        if name.is_empty()
            || name.ends_with('\'')
                && self
                    .text
                    .get(..self.pos)
                    .is_some_and(|done| done.ends_with("''"))
        {
            return Err(self.expected_at(start, "a Sheet name"));
        }
        Ok(name)
    }

    fn after_prefix(&mut self, prefix: SheetsOrWorkbook, start: usize) -> Result<OperandKind> {
        let sheets = match prefix {
            SheetsOrWorkbook::Book(workbook) => {
                let text = self.word();
                if !is_name(&text) {
                    return Err(self.expected("a name"));
                }
                if self.peek() == Some('[') {
                    return self.structured_reference(start);
                }
                return Ok(OperandKind::Name(Name {
                    scope: Scope::Book(workbook),
                    text,
                }));
            }
            SheetsOrWorkbook::Sheets(sheets) => sheets,
        };
        if sheets.last.is_none() && self.eat_word("#REF!") {
            return Ok(OperandKind::Reference(Reference {
                sheets: Some(sheets),
                area: Area::Error,
            }));
        }
        if let Some(area) = self.area() {
            return Ok(OperandKind::Reference(Reference {
                sheets: Some(sheets),
                area,
            }));
        }
        if sheets.last.is_none() {
            let word = self.word();
            // Excel refuses `Sheet1!SUM(1)`.
            if is_name(&word) && !(self.peek() == Some('(') && is_known_function(&word)) {
                return Ok(OperandKind::Name(Name {
                    text: word,
                    scope: Scope::Sheet(sheets),
                }));
            }
        }
        Err(self.expected("a reference after '!'"))
    }

    /// `A1-reference`: a cell, an area, columns or rows, not followed by a
    /// name character. Nothing is consumed if the text is not one.
    fn area(&mut self) -> Option<Area> {
        let start = self.pos;
        let area = self.area_parts();
        if area.is_none() || self.peek().is_some_and(is_name_char) {
            self.pos = start;
            return None;
        }
        area
    }

    fn area_parts(&mut self) -> Option<Area> {
        let start = self.pos;
        if let Some(column) = self.column() {
            if let Some(row) = self.row() {
                let first = CellRef { column, row };
                let before_colon = self.pos;
                if self.eat(':') {
                    if let Some(second) = self.cell() {
                        return Some(Area::Cells(first, second));
                    }
                    self.pos = before_colon;
                }
                return Some(Area::Cell(first));
            }
            if self.eat(':')
                && let Some(last) = self.column()
                && !self.peek().is_some_and(|c| c.is_ascii_digit() || c == '$')
            {
                return Some(Area::Columns(column, last));
            }
            self.pos = start;
            return None;
        }
        if let Some(first) = self.row()
            && self.eat(':')
            && let Some(last) = self.row()
        {
            return Some(Area::Rows(first, last));
        }
        self.pos = start;
        None
    }

    fn cell(&mut self) -> Option<CellRef> {
        let start = self.pos;
        if let Some(column) = self.column()
            && let Some(row) = self.row()
        {
            return Some(CellRef { column, row });
        }
        self.pos = start;
        None
    }

    /// `A1-column`: one to three letters up to `XFD`, optionally after `$`.
    fn column(&mut self) -> Option<Column> {
        let start = self.pos;
        let absolute = self.eat('$');
        let letters_start = self.pos;
        let mut index: u32 = 0;
        while let Some(c) = self.peek().filter(char::is_ascii_alphabetic) {
            index = index * 26 + u32::from(c.to_ascii_uppercase() as u8 - b'A') + 1;
            self.pos += 1;
            if self.pos - letters_start > 3 {
                break;
            }
        }
        let letters = self.pos - letters_start;
        match u16::try_from(index - u32::from(letters > 0)) {
            Ok(index) if (1..=3).contains(&letters) && index <= MAX_COLUMN => {
                Some(Column { index, absolute })
            }
            _ => {
                self.pos = start;
                None
            }
        }
    }

    /// `A1-row`: 1 to 1,048,576 without leading zeros, optionally after `$`.
    fn row(&mut self) -> Option<Row> {
        let start = self.pos;
        let absolute = self.eat('$');
        let digits_start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) && self.pos - digits_start < 8 {
            self.pos += 1;
        }
        let digits = self.text.get(digits_start..self.pos).unwrap_or("");
        match digits.parse::<u32>() {
            Ok(number) if !digits.starts_with('0') && (1..=ROWS).contains(&number) => Some(Row {
                index: number - 1,
                absolute,
            }),
            _ => {
                self.pos = start;
                None
            }
        }
    }

    /// `structure-reference`, kept as written: the brackets must balance,
    /// with `'` escaping the next character.
    fn structured_reference(&mut self, start: usize) -> Result<OperandKind> {
        let mut depth = 0_u32;
        loop {
            match self.peek() {
                Some('[') => depth += 1,
                Some(']') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.pos += 1;
                        break;
                    }
                }
                Some('\'') => self.pos += 1,
                Some(_) => {}
                None => return Err(self.expected("']'")),
            }
            if let Some(c) = self.peek() {
                self.pos += c.len_utf8();
            }
        }
        Ok(OperandKind::StructuredReference(
            self.text.get(start..self.pos).unwrap_or("").to_owned(),
        ))
    }

    /// A call, after its name.
    fn call(&mut self, name: String) -> Result<OperandKind> {
        let open = self.pos;
        let (args, space) = self.arguments()?;
        let mut call = Call { name, args, space };
        // `[b]`, which alone reads as a structured reference (#616).
        for kind in super::lambda_parameters(&mut call) {
            if let OperandKind::StructuredReference(text) = kind
                && let Some(name) = text
                    .strip_prefix('[')
                    .and_then(|text| text.strip_suffix(']'))
                && is_name(name)
            {
                *kind = OperandKind::OptionalParameter(name.to_owned());
            }
        }
        self.check_parameters(&call, open)?;
        Ok(OperandKind::Call(call))
    }

    /// The arguments of a call with their parentheses; and the whitespace
    /// between the parentheses without arguments.
    fn arguments(&mut self) -> Result<(Vec<Argument>, Space)> {
        self.pos += 1;
        self.enter()?;
        let mut args = Vec::new();
        let start = self.pos;
        let space = self.space();
        if self.eat(')') {
            self.depth -= 1;
            return Ok((args, space));
        }
        self.pos = start;
        loop {
            let start = self.pos;
            let space = self.space();
            if matches!(self.peek(), Some(',' | ')')) {
                args.push(Argument::Empty(space));
            } else {
                self.pos = start;
                args.push(Argument::Expr(self.expression(false)?));
            }
            if self.eat(',') {
                continue;
            }
            if self.eat(')') {
                self.depth -= 1;
                return Ok((args, Space::new()));
            }
            return Err(self.expected("',' or ')'"));
        }
    }

    /// [MS-XLSX] 2.2.2 `let-params` and `lambda-params`: `LET` takes 1 to
    /// 126 name and value pairs and a calculation, `LAMBDA` up to 252
    /// parameters and a body; every parameter is a plain name, or in `LAMBDA`
    /// an optional one, `[b]`, after all the others (spec §5.2, #616).
    fn check_parameters(&self, call: &Call, open: usize) -> Result<()> {
        let count = call.args.len();
        let shape = match call.name.as_str() {
            "LET" => count % 2 == 1 && (3..=253).contains(&count),
            "LAMBDA" => (1..=253).contains(&count),
            _ => return Ok(()),
        };
        let scope = Arguments::new(&call.name, count, &Parameters::default());
        let names = call.args.iter().enumerate().filter(|(i, _)| scope.declares(*i)).all(|(_, argument)| {
            matches!(argument, Argument::Expr(expr) if expr.parameter_name().is_some())
        });
        if shape && names && super::optional_parameters_last(call) {
            return Ok(());
        }
        Err(self.expected_at(
            open,
            if call.name == "LET" {
                "name and value pairs, then a calculation, as the arguments of LET"
            } else {
                "names, the optional ones last and as [name], then a body, as the arguments of LAMBDA"
            },
        ))
    }
}

/// What a prefix up to `!` names: Sheets, or a Workbook alone.
enum SheetsOrWorkbook {
    Sheets(Sheets),
    /// `book-prefix`: `[1]!`.
    Book(u32),
}

/// Whether the last operand of `expr` is a name of the Workbook, as `My` in
/// `My Sheet!A1`. The walk goes down the reference operators only, a few
/// levels.
fn ends_with_name(expr: &Expr) -> bool {
    match expr {
        Expr::Operand(operand) => matches!(
            &operand.kind,
            OperandKind::Name(Name {
                scope: Scope::Workbook,
                ..
            })
        ),
        Expr::Infix { first, rest } => rest
            .last()
            .map_or_else(|| ends_with_name(first), |(_, last)| ends_with_name(last)),
        Expr::Prefix { .. } | Expr::Percent { .. } => false,
    }
}

/// Whether the first operand of `expr` has a Sheet prefix without
/// apostrophes, as `Sheet!A1` in `My Sheet!A1`.
fn starts_unquoted(expr: &Expr) -> bool {
    match expr {
        Expr::Operand(operand) => match &operand.kind {
            OperandKind::Reference(Reference {
                sheets: Some(sheets),
                ..
            })
            | OperandKind::Name(Name {
                scope: Scope::Sheet(sheets),
                ..
            }) => !sheets.quoted,
            OperandKind::ImmediateCall(immediate) => starts_unquoted(&immediate.called),
            _ => false,
        },
        Expr::Infix { first, .. } => starts_unquoted(first),
        Expr::Prefix { .. } | Expr::Percent { .. } => false,
    }
}

/// Whether `#` may follow `kind` (spec §5.2): a Cell, also on another
/// Sheet but not on a range of Sheets (user decision, #523 8.17 R22), a name
/// or an immediate call (#203).
pub(super) fn can_spill(kind: &OperandKind) -> bool {
    match kind {
        OperandKind::Reference(Reference {
            area: Area::Cell(_),
            sheets,
        }) => sheets.as_ref().is_none_or(|sheets| sheets.last.is_none()),
        OperandKind::Name(_) | OperandKind::ImmediateCall(_) => true,
        _ => false,
    }
}

/// Whether a `(` right after `kind` calls it (spec §5.2, user decisions #203
/// and #793): a reference, a call of `LAMBDA`, of `LET` or of a name that is
/// no known function, or parentheses around one.
pub(crate) fn can_call(kind: &OperandKind) -> bool {
    match kind {
        OperandKind::Call(call) => {
            matches!(call.name.as_str(), "LAMBDA" | "LET")
                || kind.is_reference()
                // `@` and a text constant, outside the lists of functions.
                || !(is_known_function(&call.name)
                    || call.name.eq_ignore_ascii_case(super::SINGLE)
                    || call.name.eq_ignore_ascii_case(super::LONG_TEXT))
        }
        OperandKind::Paren(inner) => match &**inner {
            Expr::Operand(operand) => can_call(&operand.kind),
            inner => inner.is_reference(),
        },
        kind => kind.is_reference(),
    }
}

/// `left op right`, appended to `left` when it is a chain of the same
/// precedence level, which the climbing loops build left to right.
fn push(left: Expr, op: InfixOp, right: Expr) -> Expr {
    match left {
        Expr::Infix { first, mut rest }
            if rest
                .first()
                .is_some_and(|(chained, _)| chained.level() == op.level()) =>
        {
            rest.push((op, right));
            Expr::Infix { first, rest }
        }
        left => Expr::Infix {
            first: Box::new(left),
            rest: vec![(op, right)],
        },
    }
}

/// The name a call keeps (spec §5.2): a known function in uppercase, a future
/// function without its `_xlfn.`, `_xlws.` or both; any other valid name
/// as written. `None` if `word` cannot name a function.
pub(super) fn function_name(word: &str) -> Option<String> {
    let upper = word.to_ascii_uppercase();
    if is_function_word(&upper) {
        return Some(upper);
    }
    // Any of `_xlfn.`, `_xlws.`, `_xlfn._xlws.` comes off a function the table
    // gives a prefix, whichever it gives (spec §5.2, #523 8.17 R21).
    let name = strip_prefix_ignore_case(&upper, FunctionPrefix::Xlfn.text()).unwrap_or(&upper);
    let name = strip_prefix_ignore_case(name, XLWS).unwrap_or(name);
    if let Some(&(_, table_prefix)) = super::future_function(name)
        && (name.len() == upper.len() || table_prefix != FunctionPrefix::None)
    {
        return Some(name.to_owned());
    }
    is_name(word).then(|| word.to_owned())
}

/// Whether `word` is in the function or command list, in any case.
pub(super) fn is_function_word(word: &str) -> bool {
    let upper = word.to_ascii_uppercase();
    let bare = upper.strip_suffix('?').unwrap_or(&upper);
    contains(functions::FUNCTIONS, &upper) || contains(functions::COMMANDS, bare)
}

/// Whether a call of `word`, without prefix, calls a function of the lists
/// or of the future function table.
pub(super) fn is_known_function(word: &str) -> bool {
    is_function_word(word) || super::future_function(&word.to_ascii_uppercase()).is_some()
}

fn contains(list: &[&str], upper: &str) -> bool {
    list.binary_search(&upper).is_ok()
}

/// [MS-XLSX] 2.2.2 `name`, with its exclusions: not `TRUE` or `FALSE`, not a
/// cell reference, not a prefixed function of the grammar, not an R1C1
/// reference. A name in the function or command list is a name too, as
/// Excel takes it (spec §5.2, user decision 4.31f0): the caller tells a
/// call by the `(` after it.
pub(crate) fn is_name(word: &str) -> bool {
    let mut chars = word.chars();
    if !chars.next().is_some_and(is_name_start) || !chars.all(is_name_char) {
        return false;
    }
    let upper = word.to_ascii_uppercase();
    let worksheet_only = strip_prefix_ignore_case(&upper, FunctionPrefix::XlfnXlws.text())
        .is_some_and(|name| contains(functions::WORKSHEET_ONLY, name));
    !(upper == "TRUE"
        || upper == "FALSE"
        || is_cell(&upper)
        || contains(functions::FUTURE_GRAMMAR, &upper)
        || worksheet_only
        || is_r1c1(&upper))
}

/// Whether `word` reads as a cell, `A1` or `R1C1` ([MS-XLSX] 2.2.2), in
/// any case.
pub(super) fn is_cell_like(word: &str) -> bool {
    let upper = word.to_ascii_uppercase();
    is_cell(&upper) || is_r1c1(&upper)
}

/// Whether `word` reads as a cell only in the `R1C1` form: not `R5`, that of
/// the column R.
pub(super) fn is_only_r1c1(word: &str) -> bool {
    let upper = word.to_ascii_uppercase();
    is_r1c1(&upper) && !is_cell(&upper)
}

/// The `A1-reference` without a Sheet that `text` starts with, and its length.
pub(super) fn area(text: &str) -> Option<(Area, usize)> {
    let mut parser = Parser::new(text, 0);
    let area = parser.area()?;
    Some((area, parser.pos))
}

/// Whether `upper` is exactly an `A1-cell` without `$`.
fn is_cell(upper: &str) -> bool {
    let mut parser = Parser::new(upper, 0);
    parser.cell().is_some() && parser.pos == upper.len()
}

/// [MS-XLSX] 2.2.2 `R1C1-cell-reference`: `R5`, `C3`, `R5C3` or `C3R5` with
/// numbers inside the grid.
fn is_r1c1(upper: &str) -> bool {
    let part = |text: &str, letter: char, max: u32| -> Option<usize> {
        let digits = text.strip_prefix(letter)?;
        let len = digits.chars().take_while(char::is_ascii_digit).count();
        let number: u32 = digits.get(..len)?.parse().ok()?;
        (1..=max).contains(&number).then_some(len + 1)
    };
    let both = |first: char, first_max, second: char, second_max| {
        part(upper, first, first_max).is_some_and(|len| {
            len == upper.len()
                || upper
                    .get(len..)
                    .and_then(|rest| part(rest, second, second_max))
                    == Some(upper.len() - len)
        })
    };
    let columns = u32::from(MAX_COLUMN) + 1;
    both('R', ROWS, 'C', columns) || both('C', columns, 'R', ROWS)
}

/// `name-start-character`: a letter, `_`, `\` or a character beyond ASCII.
fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '\\' || !c.is_ascii()
}

/// `name-character`: a start character, a digit, `.` or `?`.
pub(super) fn is_name_char(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '.' || c == '?'
}
