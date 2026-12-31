//! Formulas: the format-neutral AST (ADR 0004), the parser of the Canonical
//! Formula Syntax and its emitter (spec §4.4, §5.2).

mod applied;
pub(crate) mod ast;
pub(crate) mod emit;
#[rustfmt::skip]
mod functions;
#[rustfmt::skip]
mod ods_functions;
mod open_formula;
mod parser;
mod rename;
mod rename_ods;
mod scope;
#[cfg(test)]
mod tests;

pub(crate) use applied::{Applied, Unmoved, follow_applied, follow_column};
pub(crate) use parser::{MAX_NESTING, can_call, is_name};
pub(crate) use rename::{
    Given, Holder, Stuck, Unreadable, cites_moved, cites_only_gone, follow_moves, move_place,
    rename_place, rename_sheets, split_place, uses_gone_name,
};
pub(crate) use rename_ods::{
    Renamed, addresses_cite_only_gone, formula_cites_only_gone, rename_addresses,
    rename_base_address, rename_ods_place, rename_open_formula,
};

use self::ast::{
    Area, Argument, At, Call, Constant, Expr, Formula, Name, OperandKind, Reference, Scope, Sheets,
};
use self::scope::{Arguments, Parameters};
use crate::cited_sheets::CitedSheet;
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::row::Shift;
use crate::sheet_name::caseless_key;
use crate::{Error, ErrorKind, ErrorValue, FormulaErrorReason, Result};
use std::collections::HashSet;
use std::convert::Infallible;

/// The prefix a file gives a future function ([MS-XLSX] 2.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FunctionPrefix {
    /// No prefix: the function is in the file as named.
    None,
    /// `_xlfn.`
    Xlfn,
    /// `_xlfn._xlws.`
    XlfnXlws,
}

impl FunctionPrefix {
    /// The text of the prefix, as Excel writes it.
    pub(crate) const fn text(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Xlfn => "_xlfn.",
            Self::XlfnXlws => "_xlfn._xlws.",
        }
    }
}

/// The text of `_xlws.` alone, which the parser takes off a future function
/// after or without `_xlfn.` (spec §5.2, #523 8.17 R21).
const XLWS: &str = "_xlws.";

/// `word` without `prefix`, in any case.
pub(crate) fn strip_prefix_ignore_case<'a>(word: &'a str, prefix: &str) -> Option<&'a str> {
    word.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| word.get(prefix.len()..))
}

/// The entry of the future function table for `upper`, an uppercase name
/// without prefix.
fn future_function(upper: &str) -> Option<&'static (&'static str, FunctionPrefix)> {
    functions::FUTURE
        .binary_search_by(|(name, _)| (*name).cmp(upper))
        .ok()
        .and_then(|index| functions::FUTURE.get(index))
}

/// Whether `name`, without prefix and in any case, is a function of the lists
/// of §9.1: those of ECMA-376 and the future function table.
fn is_listed_function(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    functions::FUNCTIONS.binary_search(&upper.as_str()).is_ok() || future_function(&upper).is_some()
}

/// The prefix of a function of Excel that OpenFormula does not have (spec
/// §9.3).
const COM_MICROSOFT: &str = "COM.MICROSOFT.";

/// The OpenFormula name of `name`, an uppercase Excel name without prefix,
/// when Excel writes it under another name (spec §9.3).
fn ods_function_name(name: &str) -> Option<&'static str> {
    ods_functions::RENAMED
        .binary_search_by(|(excel, _)| (*excel).cmp(name))
        .ok()
        .and_then(|index| ods_functions::RENAMED.get(index))
        .map(|(_, open_formula)| *open_formula)
}

/// The Excel name of `word`, the name of a function called in OpenFormula
/// (spec §9.3): the inverse of the table, and where two Excel names give
/// the same OpenFormula name, the newer, a future function, as Excel reads
/// it (user decision 6.6); `COM.MICROSOFT.X` is `X` for a function of the
/// lists of §9.1, and `_xlfn.X` for any other (user decision, #827 11.7c),
/// such as `ANCHORARRAY` and `SINGLE`, which read as `#` and `@`. Any other
/// name stays as written.
fn excel_function_name(word: &str) -> String {
    if let Some(bare) = strip_prefix_ignore_case(word, COM_MICROSOFT) {
        let prefix = if is_listed_function(bare) {
            FunctionPrefix::None
        } else {
            FunctionPrefix::Xlfn
        };
        return format!("{}{bare}", prefix.text());
    }
    let upper = word.to_ascii_uppercase();
    let mut excel = ods_functions::RENAMED
        .iter()
        .filter(|(_, open_formula)| *open_formula == upper)
        .map(|(excel, _)| *excel);
    match (excel.next(), excel.next()) {
        (Some(one), Some(other)) if future_function(one).is_none() => other.to_owned(),
        (Some(one), _) => one.to_owned(),
        (None, _) => word.to_owned(),
    }
}

/// The most UTF-16 code units of a Formula after its `=`, of a text constant
/// in it and of the arguments of a call (spec §9.1, "Excel specifications and
/// limits").
pub(crate) const MAX_FORMULA_UNITS: usize = 8_192;
const MAX_TEXT_CONSTANT_UNITS: usize = 255;
const MAX_ARGUMENTS: usize = 255;

/// The most Excel keeps in an ods: it drops a Formula of 8,192 (spec §5.2).
const MAX_ODS_FORMULA_UNITS: usize = MAX_FORMULA_UNITS - 1;

/// `LimitExceeded` for `body`, a Formula after its `=`, longer than `max`
/// UTF-16 code units.
fn check_length(body: &str, max: usize) -> Result<()> {
    if body.encode_utf16().count() > max {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!(
                "formula longer than the {},{:03} characters of Excel",
                max / 1000,
                max % 1000
            ),
        )
        .in_formula(None));
    }
    Ok(())
}

/// Where Excel keeps in an ods a call it does not open in an xlsx: name,
/// fewest and most arguments (spec §5.2, #113, `argument-counts-ods.txt`).
const ODS_ARGUMENTS: &[(&str, usize, usize)] = &[("BETA.DIST", 0, 254), ("IF", 1, 3)];

/// The functions that take 255 arguments, but not in ods: Excel drops the
/// Formula (spec §5.2, user decision #827 11.1a R1).
const ODS_254_ARGUMENTS: &[&str] = &["MODE", "STDEV", "STDEVP", "VAR", "VARP"];

/// `InvalidValue` for a call of `name` with `count` arguments where Excel
/// would not open the xlsx File, or in ods would drop the Formula (spec §5.2,
/// #113).
fn check_argument_count(name: &str, count: usize) -> Result<()> {
    let Ok(index) = functions::ARGUMENTS.binary_search_by(|(known, ..)| (*known).cmp(name)) else {
        return Ok(());
    };
    let Some(&(_, fewest, most, step)) = functions::ARGUMENTS.get(index) else {
        return Ok(());
    };
    let (fewest, most, step) = (usize::from(fewest), usize::from(most), usize::from(step));
    if (fewest..=most).contains(&count) && (count - fewest).is_multiple_of(step) {
        return Ok(());
    }
    Err(Error::invalid_formula(
        FormulaErrorReason::ArgumentCount,
        format!("{name} does not take {count} arguments: Excel would lose the Formula"),
    ))
}

/// `InvalidValue` for a call of a macro function, with which Excel does not
/// open an xlsx File or drops the Formula of an ods one (spec §5.2, user
/// decision #827 11.11 R37).
fn check_macro_function(name: &str, format: &str) -> Result<()> {
    if functions::MACRO_FUNCTIONS.binary_search(&name).is_err() {
        return Ok(());
    }
    Err(Error::invalid_formula(
        FormulaErrorReason::UnavailableFunction,
        format!("the function {name} is not available in {format}: Excel would lose the Formula"),
    ))
}

/// The text of `<f>` and the Sheets cited by `text`, a Formula in
/// Canonical Formula Syntax
/// (spec §5.2, §9.1).
///
/// # Errors
///
/// As [`parse`]; [`ErrorKind::InvalidValue`] also for a function or a number
/// of arguments with which Excel does not open the File;
/// [`ErrorKind::LimitExceeded`] also if the text of `<f>` is longer than
/// 8,192 characters.
pub(crate) fn xlsx_text(text: &str) -> Result<WrittenFormula> {
    let formula = parse(text)?;
    check(text, &formula, |kind| match kind {
        OperandKind::Call(call) => check_macro_function(&call.name, "xlsx")
            .and_then(|()| check_argument_count(&call.name, call.args.len())),
        _ => Ok(()),
    })?;
    let written = emit::xlsx(&formula);
    // Spec §5.2 (#807): Excel does not open a File with a longer `<f>`.
    check_length(&written, MAX_FORMULA_UNITS)?;
    Ok(WrittenFormula {
        text: written,
        sheets: cited_sheets(text, &formula),
        has_parameters: has_parameters(&formula),
    })
}

/// The value of `table:formula` for `text`, a Formula in Canonical Formula
/// Syntax: OpenFormula after `of:=` (spec §9.3), with the Sheets it cites.
///
/// # Errors
///
/// As [`parse`]; [`ErrorKind::InvalidValue`] also for a function or a number
/// of arguments with which Excel drops the Formula, for the constant
/// `#GETTING_DATA`, which OpenFormula does not have (ODF 1.4 Part 4 §5.12;
/// spec §9.3, user decision 6.18), and for `#`, `@` and an immediate call
/// (spec §5.2); [`ErrorKind::LimitExceeded`] also if the canonical text is
/// longer than 8,191 characters, or for `MODE`, `STDEV`, `STDEVP`, `VAR` and
/// `VARP` with 255 arguments.
pub(crate) fn ods_text(text: &str) -> Result<WrittenFormula> {
    let formula = parse(text)?;
    let getting_data = |constant: &Constant| {
        if matches!(constant, Constant::Error(ErrorValue::GettingData)) {
            Err(Error::new(
                ErrorKind::InvalidValue,
                "#GETTING_DATA is not an error of OpenFormula and cannot be written to ods",
            ))
        } else {
            Ok(())
        }
    };
    check(text, &formula, |kind| match kind {
        // Spec §5.2 (#575 Q3): ods has no `_xlfn._LONGTEXT`.
        OperandKind::Constant(constant) => {
            getting_data(constant).and_then(|()| refuse_long_text(constant))
        }
        OperandKind::Array(rows) => rows.iter().flatten().try_for_each(getting_data),
        // Spec §5.2 (#575 Q2).
        OperandKind::Spill(_) | OperandKind::Single(_) => Err(Error::new(
            ErrorKind::InvalidValue,
            "`#` and `@` cannot be written to ods",
        )),
        // Spec §5.2 (#616): Excel drops most Formulas with one.
        OperandKind::OptionalParameter(_) => Err(Error::new(
            ErrorKind::InvalidValue,
            "an optional parameter of LAMBDA cannot be written to ods",
        )),
        // Spec §5.2 (#203).
        OperandKind::ImmediateCall(_) => Err(Error::new(
            ErrorKind::InvalidValue,
            "an immediate call such as LAMBDA(x,x)(1) cannot be written to ods",
        )),
        OperandKind::Call(call)
            if call.args.len() == MAX_ARGUMENTS
                && ODS_254_ARGUMENTS.contains(&call.name.as_str()) =>
        {
            Err(Error::new(
                ErrorKind::LimitExceeded,
                format!(
                    "{} has more than the 254 arguments it takes in ods",
                    call.name
                ),
            ))
        }
        // Spec §5.2 (#113).
        OperandKind::Call(call)
            if !ODS_ARGUMENTS.iter().any(|(name, fewest, most)| {
                *name == call.name && (*fewest..=*most).contains(&call.args.len())
            }) =>
        {
            check_macro_function(&call.name, "ods")
                .and_then(|()| check_argument_count(&call.name, call.args.len()))
        }
        _ => Ok(()),
    })?;
    // Spec §5.2 (#807): Excel drops a Formula it shows longer than this,
    // which OpenFormula, with its brackets, is not.
    let canonical = emit::canonical(&formula);
    check_length(
        canonical.strip_prefix('=').unwrap_or(&canonical),
        MAX_ODS_FORMULA_UNITS,
    )?;
    Ok(WrittenFormula {
        text: emit::ods(&formula),
        sheets: cited_sheets(text, &formula),
        has_parameters: has_parameters(&formula),
    })
}

/// Whether `formula` calls `LET` or `LAMBDA`.
fn has_parameters(formula: &Formula) -> bool {
    walk(&formula.expr, &mut |kind| match kind {
        OperandKind::Call(call) if matches!(call.name.as_str(), "LET" | "LAMBDA") => Err(()),
        _ => Ok(()),
    })
    .is_err()
}

/// Parses `text`, a Formula in Canonical Formula Syntax, with the checks
/// every File Format shares (spec §5.2).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for text outside the grammar, a reference to
/// another Workbook or a structured reference; [`ErrorKind::LimitExceeded`]
/// beyond 8,192 characters, 64 levels of nesting (a text constant of more
/// than 255 characters counts one), for a call with more than 255 arguments
/// or for a text constant of more than 255 characters in an array constant.
pub(crate) fn parse(text: &str) -> Result<Formula> {
    // Spec §5.2: checked before parsing, so the tree never grows with a
    // longer text, whatever the File Format.
    check_length(text.strip_prefix('=').unwrap_or(text), MAX_FORMULA_UNITS)?;
    let mut formula = parser::parse(text)?;
    // User decision (#575 575.4): `_xlfn.SINGLE` and `_xlfn.ANCHORARRAY` as
    // reading gives them, so they read back as parsed.
    to_spills_and_singles(&mut formula.expr);
    // User decision (#523 8.17 R22): as it reads back.
    walk_mut(&mut formula.expr, &mut |operand| {
        long_text_as_constant(operand);
        Some(())
    });
    check_common(text, &formula)?;
    // #575 X2, X3: what would not read back as written (spec §5.2).
    walk_names(
        &mut formula.expr,
        &mut Parameters::default(),
        &mut |at, name, role, parameters| {
            let message = match (role, scope::without_prefix(name)) {
                (Role::Declares, Some(_)) => "a parameter of LET or LAMBDA cannot start with xlpm.",
                (Role::Declares, None) if scope::without_optional_prefix(name).is_some() => {
                    "a parameter of LET or LAMBDA cannot start with xlop."
                }
                (Role::Name, Some(bare)) if parameters.has_name(bare) => {
                    "xlpm. before a parameter in its scope would read back as the parameter"
                }
                (Role::Call, Some(bare)) if parameters.has_call(bare) => {
                    "xlpm. before a parameter in its scope would read back as the parameter"
                }
                _ => return Ok(()),
            };
            Err(
                Error::invalid_formula(FormulaErrorReason::Syntax, format!("{name}: {message}"))
                    .in_formula(Some(at.character(text))),
            )
        },
    )?;
    check(text, &formula, |kind| match kind {
        kind if is_external(kind) => Err(Error::invalid_formula(
            FormulaErrorReason::UnsupportedReference,
            "a formula cannot refer to another Workbook: the Workbook has no external links",
        )),
        OperandKind::StructuredReference(_) => Err(Error::invalid_formula(
            FormulaErrorReason::UnsupportedReference,
            "a formula cannot hold a structured reference (a table column)",
        )),
        _ => Ok(()),
    })?;
    Ok(formula)
}

/// Checks that `text`, a Formula in Canonical Formula Syntax, holds in a
/// copy of its Workbook that has no defined names and only the Sheets of
/// `sheets`, the keys of their names (spec §6, #827 11.7c).
///
/// # Errors
///
/// As [`parse`]; [`FormulaErrorReason::UnsupportedReference`] for a defined
/// name, [`FormulaErrorReason::MissingSheet`] for another Sheet,
/// [`FormulaErrorReason::UnavailableFunction`] for a call of an unknown name
/// without `_xlfn.`, which the text does not tell apart: a defined name or a
/// function of a macro or of an add-in.
pub(crate) fn check_copy(text: &str, sheets: &HashSet<String>) -> Result<()> {
    let mut formula = parse(text)?;
    let cited = cited_sheets(text, &formula);
    if let Some(missing) = cited
        .iter()
        .find(|cited| !sheets.contains(&caseless_key(&cited.name)))
    {
        return Err(missing.missing());
    }
    let defined_name = |name: &str| {
        Error::invalid_formula(
            FormulaErrorReason::UnsupportedReference,
            format!("the defined name {name} is not copied"),
        )
    };
    check(text, &formula, |kind| match kind {
        OperandKind::Name(name) if name.scope != Scope::Workbook => Err(defined_name(&name.text)),
        _ => Ok(()),
    })?;
    walk_names(
        &mut formula.expr,
        &mut Parameters::default(),
        &mut |at, name, role, parameters| match role {
            Role::Name if !parameters.has_name(name) => {
                Err(defined_name(name).in_formula(Some(at.character(text))))
            }
            Role::Call
                if !parser::is_known_function(name)
                    && !parameters.has_name(name)
                    // A function newer than the table; also `#`, `@` and a
                    // text constant.
                    && strip_prefix_ignore_case(name, FunctionPrefix::Xlfn.text()).is_none() =>
            {
                Err(Error::invalid_formula(
                    FormulaErrorReason::UnavailableFunction,
                    format!("the function {name} is unknown, and a conversion does not copy it"),
                )
                .in_formula(Some(at.character(text))))
            }
            _ => Ok(()),
        },
    )
}

/// Whether `kind` refers to another Workbook.
fn is_external(kind: &OperandKind) -> bool {
    matches!(
        kind,
        OperandKind::Reference(Reference {
            sheets: Some(Sheets {
                workbook: Some(_),
                ..
            }),
            ..
        }) | OperandKind::Name(Name {
            scope: Scope::Book(_)
                | Scope::Sheet(Sheets {
                    workbook: Some(_),
                    ..
                }),
            ..
        })
    )
}

/// The Formula of the decoded text of an xlsx `<f>` in Canonical Formula
/// Syntax, with its `=`; `None` if it cannot be translated (spec §5.2):
/// outside the grammar,
/// nested more than 64 levels or referring to another Workbook. The
/// relative references move by `shift`; one moved off the grid gives
/// `None`.
pub(crate) fn from_xlsx(text: &str, shift: Shift) -> Option<String> {
    let mut formula = parse_file_text(&format!("={text}"))?;
    if shift != Shift::default() {
        move_references(&mut formula.expr, shift)?;
    }
    finish_reading(formula)
}

/// The text of the `<f>` of a shared Formula as `text`, decoded, moved by
/// `shift`: that of a Formula of its own, with the prefixes it has. `None`
/// outside the grammar, or if a reference leaves the grid.
pub(crate) fn moved_xlsx(text: &str, shift: Shift) -> Option<String> {
    let mut formula = parser::parse(&format!("={text}")).ok()?;
    move_references(&mut formula.expr, shift)?;
    let mut moved = emit::canonical(&formula);
    moved.remove(0);
    Some(moved)
}

/// The Formula of `text`, the text of a file with `=`; `None` outside the
/// grammar of the file, which has `_xlfn.ANCHORARRAY`, `_xlfn.SINGLE` and
/// `_xlop.b` where the Canonical Formula Syntax has `#`, `@` and `[b]` (spec
/// §5.2).
fn parse_file_text(text: &str) -> Option<Formula> {
    let formula = parser::parse(text).ok()?;
    walk(&formula.expr, &mut |kind| match kind {
        OperandKind::Spill(_) | OperandKind::Single(_) | OperandKind::OptionalParameter(_) => {
            Err(())
        }
        _ => Ok(()),
    })
    .ok()?;
    Some(formula)
}

/// The text of `formula`, parsed from a file, in Canonical Formula Syntax,
/// after the rewrites of reading (spec §5.2); `None` if it refers to another
/// Workbook or has a parameter that is not a name.
fn finish_reading(mut formula: Formula) -> Option<String> {
    as_read(&mut formula.expr)?;
    walk(&formula.expr, &mut |kind| {
        if is_external(kind) { Err(()) } else { Ok(()) }
    })
    .ok()?;
    Some(emit::canonical(&formula))
}

/// The Formula of `text`, the OpenFormula of a `table:formula` after its
/// namespace prefix, in Canonical Formula Syntax with its `=`; `None` if it
/// cannot be translated (spec §9.3).
pub(crate) fn from_ods(text: &str) -> Option<String> {
    // ODF 1.4 Part 4 §5.2: an optional `=`, then an optional second `=`
    // that forces the recalculation, which Excel does not have.
    let body = text
        .strip_prefix('=')
        .map_or(text, |rest| rest.strip_prefix('=').unwrap_or(rest));
    let mut formula = parse_file_text(&format!("={}", open_formula::to_xlsx(body)?))?;
    walk_mut(&mut formula.expr, &mut |operand| {
        // User decision 6.6: Excel reads BETADIST(x;α;β;A;B;cumulative) as
        // BETA.DIST(x,α,β,cumulative,A,B).
        if let OperandKind::Call(call) = &mut operand.kind
            && call.name == "BETADIST"
            && call.args.len() == 6
        {
            "BETA.DIST".clone_into(&mut call.name);
            let cumulative = call.args.remove(5);
            call.args.insert(3, cumulative);
        }
        Some(())
    });
    finish_reading(formula)
}

/// Whether Excel drops `new`, an OpenFormula expression, for its length, but
/// not `old` (spec §5.2, #807).
pub(crate) fn outgrows_ods(old: &str, new: &str) -> bool {
    let units = |text: &str| text.encode_utf16().count();
    let is_long = |text: &str| {
        units(text) > MAX_ODS_FORMULA_UNITS
            && from_ods(text).is_some_and(|text| units(&text) - 1 > MAX_ODS_FORMULA_UNITS)
    };
    is_long(new) && !is_long(old)
}

/// The text of a Formula read from a binary file, with its `=`, as Excel
/// shows it (spec §5.2): the rewrites of reading from xlsx (`_xlpm.`,
/// `_xlfn._LONGTEXT`, `_xlfn.ANCHORARRAY`, `_xlfn.SINGLE`) apply. `None` if
/// a parameter is not a name.
pub(crate) fn canonical_read(mut formula: Formula) -> Option<String> {
    as_read(&mut formula.expr)?;
    Some(emit::canonical(&formula))
}

/// The name a call of `word` read from xls keeps (spec §5.2, user decision
/// 4.31f): Excel gives `_xlfn.` to every function newer than BIFF8, so the
/// prefix goes from a function of the lists of §9.1, the future function
/// table or the functions of ECMA-376; then as the parser reads it. `None`
/// if `word` cannot name a function.
pub(crate) fn xls_function_name(word: &str) -> Option<String> {
    let upper = word.to_ascii_uppercase();
    let known = [FunctionPrefix::XlfnXlws, FunctionPrefix::Xlfn]
        .into_iter()
        .find_map(|prefix| strip_prefix_ignore_case(&upper, prefix.text()))
        .filter(|bare| is_listed_function(bare));
    parser::function_name(known.unwrap_or(word))
}

/// Whether the Sheet prefix from `first` to `last` needs apostrophes: a
/// name reads as a cell (`A1`, `R1C1`), or the parser does not read the
/// bare names back as the same Sheets (spec §9.2, user decision 4.31).
pub(crate) fn needs_quotes(first: &str, last: Option<&str>) -> bool {
    std::iter::once(first).chain(last).any(parser::is_cell_like)
        || !reads_back(&sheet_names(first, last, false))
}

/// The Sheet prefix from `first` to `last`, between apostrophes only where
/// [`needs_quotes`]; `None` if the parser does not read it back even
/// between apostrophes (`a:b`, `[`, `*`; spec §9.2, user decision 8.17g).
pub(crate) fn sheet_prefix(first: &str, last: Option<&str>) -> Option<Sheets> {
    let quoted = needs_quotes(first, last);
    let sheets = sheet_names(first, last, quoted);
    (!quoted || reads_back(&sheets)).then_some(sheets)
}

fn sheet_names(first: &str, last: Option<&str>, quoted: bool) -> Sheets {
    Sheets {
        workbook: None,
        first: first.to_owned(),
        last: last.map(str::to_owned),
        quoted,
    }
}

/// Whether the parser reads `sheets!A1` back with the same `sheets`.
fn reads_back(sheets: &Sheets) -> bool {
    let a1 = ast::CellRef {
        column: ast::Column {
            index: 0,
            absolute: false,
        },
        row: ast::Row {
            index: 0,
            absolute: false,
        },
    };
    let text = emit::canonical(&Formula {
        expr: Expr::Operand(ast::Operand {
            before: String::new(),
            at: At::default(),
            kind: OperandKind::Reference(Reference {
                sheets: Some(sheets.clone()),
                area: Area::Cell(a1),
            }),
            after: String::new(),
        }),
    });
    matches!(
        parser::parse(&text),
        Ok(Formula {
            expr: Expr::Operand(ast::Operand {
                kind: OperandKind::Reference(Reference {
                    sheets: Some(read),
                    ..
                }),
                ..
            }),
        }) if read == *sheets
    )
}

/// Moves the relative references of `expr` by `shift` (spec §5.2); `None`
/// if one leaves the grid.
fn move_references(expr: &mut Expr, shift: Shift) -> Option<()> {
    let row = |row: &mut ast::Row| -> Option<()> {
        if !row.absolute {
            let moved = i64::from(row.index) + i64::from(shift.rows);
            row.index = u32::try_from(moved)
                .ok()
                .filter(|_| moved <= i64::from(MAX_ROW))?;
        }
        Some(())
    };
    let column = |column: &mut ast::Column| -> Option<()> {
        if !column.absolute {
            let moved = i64::from(column.index) + i64::from(shift.columns);
            column.index = u16::try_from(moved)
                .ok()
                .filter(|_| moved <= i64::from(MAX_COLUMN))?;
        }
        Some(())
    };
    let one_cell = |at: &mut ast::CellRef| -> Option<()> {
        row(&mut at.row)?;
        column(&mut at.column)
    };
    // `Spill` and `Single` are made by `as_read`, after the move.
    walk_mut(expr, &mut |operand| {
        let OperandKind::Reference(reference) = &mut operand.kind else {
            return Some(());
        };
        match &mut reference.area {
            Area::Cell(first) => one_cell(first),
            Area::Cells(first, last) => {
                one_cell(first)?;
                one_cell(last)
            }
            Area::Columns(first, last) => {
                column(first)?;
                column(last)
            }
            Area::Rows(first, last) => {
                row(first)?;
                row(last)
            }
            Area::Error => Some(()),
        }
    })
}

/// The call Excel writes for a text constant of more than 255 characters
/// (spec §5.2).
const LONG_TEXT: &str = "_xlfn._LONGTEXT";

/// Rewrites what a file holds as Excel shows it (spec §5.2):
/// `_xlfn._LONGTEXT("…")` as its constant, `#` and `@`, the parameters of
/// `LET` and `LAMBDA` without `xlpm.` or `_xlpm.` in their scope (#575 X1),
/// `_xlop.b` as `[b]` (#616). `None` if a parameter is not a name once its
/// prefix is off (X4), or follows an optional one.
fn as_read(expr: &mut Expr) -> Option<()> {
    walk_mut(expr, &mut |operand| {
        operand_as_read(operand);
        match &mut operand.kind {
            OperandKind::Call(call) => optional_parameters_as_read(call),
            _ => Some(()),
        }
    })?;
    to_spills_and_singles(expr);
    walk_names(
        expr,
        &mut Parameters::default(),
        &mut |_, text, role, parameters| {
            let Some(bare) = scope::without_prefix(text) else {
                return Ok(());
            };
            let off = match role {
                Role::Declares if !is_name(bare) => return Err(()),
                Role::Declares => true,
                Role::Name => parameters.has_name(bare),
                Role::Call => parameters.has_call(bare),
            };
            if off {
                *text = bare.to_owned();
            }
            Ok(())
        },
    )
    .ok()
}

/// The operands where `call`, if it calls `LAMBDA`, declares its parameters.
fn lambda_parameters(call: &mut Call) -> impl Iterator<Item = &mut OperandKind> {
    let body = call.args.len().saturating_sub(1);
    let count = if call.name == "LAMBDA" { body } else { 0 };
    call.args
        .iter_mut()
        .take(count)
        .filter_map(|argument| match argument {
            Argument::Expr(Expr::Operand(operand)) => Some(&mut operand.kind),
            _ => None,
        })
}

/// The parameters `call` declares with `_xlop.` or `xlop.` as optional ones
/// (spec §5.2, #616).
fn optional_parameters_as_read(call: &mut Call) -> Option<()> {
    for kind in lambda_parameters(call) {
        if let OperandKind::Name(Name {
            scope: Scope::Workbook,
            text,
        }) = kind
            && let Some(bare) = scope::without_optional_prefix(text)
        {
            // `[_xlpm.b]` and `[xlop.b]` could not be written back.
            if !is_name(bare)
                || scope::without_prefix(bare).is_some()
                || scope::without_optional_prefix(bare).is_some()
            {
                return None;
            }
            *kind = OperandKind::OptionalParameter(bare.to_owned());
        }
    }
    optional_parameters_last(call).then_some(())
}

/// Whether no parameter `call` declares follows an optional one: Excel does
/// not take it (spec §5.2, #616).
fn optional_parameters_last(call: &Call) -> bool {
    let optional = |argument: &Argument| {
        matches!(
            argument,
            Argument::Expr(Expr::Operand(ast::Operand {
                kind: OperandKind::OptionalParameter(_),
                ..
            }))
        )
    };
    let parameters = call.args.split_last().map_or(&[][..], |(_, rest)| rest);
    parameters.iter().skip_while(|a| !optional(a)).all(optional)
}

/// What a name of the Workbook or a called name is to the scope of the
/// parameters.
#[derive(Clone, Copy)]
enum Role {
    /// A parameter where `LET` or `LAMBDA` declares it.
    Declares,
    /// A name.
    Name,
    /// The name of a call.
    Call,
}

/// Calls `visit` on the text of every name of the Workbook and of every
/// called name of `expr`, with where its operand starts, its role and the
/// parameters in scope there (spec §9.1); a declared parameter enters the
/// scope as `visit` leaves it, without prefix.
fn walk_names<E>(
    expr: &mut Expr,
    parameters: &mut Parameters,
    visit: &mut impl FnMut(At, &mut String, Role, &Parameters) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    match expr {
        Expr::Operand(operand) => walk_names_kind(operand.at, &mut operand.kind, parameters, visit),
        Expr::Prefix { expr, .. } | Expr::Percent { expr, .. } => {
            walk_names(expr, parameters, visit)
        }
        Expr::Infix { first, rest } => {
            walk_names(first, parameters, visit)?;
            rest.iter_mut()
                .try_for_each(|(_, operand)| walk_names(operand, parameters, visit))
        }
    }
}

/// [`walk_names`] from an operand, which starts at `at`.
fn walk_names_kind<E>(
    at: At,
    kind: &mut OperandKind,
    parameters: &mut Parameters,
    visit: &mut impl FnMut(At, &mut String, Role, &Parameters) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    match kind {
        OperandKind::Name(name) if name.scope == Scope::Workbook => {
            visit(at, &mut name.text, Role::Name, parameters)
        }
        OperandKind::Paren(inner) | OperandKind::Single(inner) => {
            walk_names(inner, parameters, visit)
        }
        OperandKind::Spill(inner) => walk_names_kind(at, inner, parameters, visit),
        OperandKind::Call(call) => {
            visit(at, &mut call.name, Role::Call, parameters)?;
            walk_names_arguments(&call.name, &mut call.args, parameters, visit)
        }
        OperandKind::ImmediateCall(immediate) => {
            walk_names(&mut immediate.called, parameters, visit)?;
            immediate
                .calls
                .iter_mut()
                .try_for_each(|(args, _)| walk_names_arguments("", args, parameters, visit))
        }
        OperandKind::Name(_)
        | OperandKind::Constant(_)
        | OperandKind::Array(_)
        | OperandKind::Reference(_)
        | OperandKind::StructuredReference(_)
        | OperandKind::OptionalParameter(_) => Ok(()),
    }
}

/// [`walk_names`] of the arguments of a call of `name`, empty for an
/// immediate call.
fn walk_names_arguments<E>(
    name: &str,
    args: &mut [Argument],
    parameters: &mut Parameters,
    visit: &mut impl FnMut(At, &mut String, Role, &Parameters) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    let mut scope = Arguments::new(name, args.len(), parameters);
    for (i, argument) in args.iter_mut().enumerate() {
        let mut declared = None;
        if let Argument::Expr(inner) = argument {
            match inner {
                Expr::Operand(ast::Operand {
                    at,
                    kind:
                        OperandKind::Name(Name { text, .. }) | OperandKind::OptionalParameter(text),
                    ..
                }) if scope.declares(i) => {
                    visit(*at, text, Role::Declares, parameters)?;
                    let bare = scope::without_prefix(text).unwrap_or(text);
                    declared = Some(bare.to_owned());
                }
                _ => walk_names(inner, parameters, visit)?,
            }
        }
        scope.after(i, declared.as_deref(), parameters);
    }
    scope.end(parameters);
    Ok(())
}

/// [`as_read`] of one operand, whose inner operands are already rewritten.
fn operand_as_read(operand: &mut ast::Operand) {
    long_text_as_constant(operand);
    // Spec §5.2 (user decision, #296): `[0]` is the Workbook itself.
    if let OperandKind::Name(name) = &mut operand.kind
        && name.scope == Scope::Book(0)
    {
        name.scope = Scope::Workbook;
    }
}

/// `_xlfn._LONGTEXT("…")` as its joined constant, as Excel shows it (spec
/// §5.2); with an argument that is not a text constant the call stays.
fn long_text_as_constant(operand: &mut ast::Operand) {
    let OperandKind::Call(call) = &operand.kind else {
        return;
    };
    if !call.name.eq_ignore_ascii_case(LONG_TEXT) {
        return;
    }
    let chunks: Option<Vec<&ast::Operand>> = call
        .args
        .iter()
        .map(|argument| match argument {
            Argument::Expr(Expr::Operand(
                inner @ ast::Operand {
                    kind: OperandKind::Constant(Constant::Text(_)),
                    ..
                },
            )) => Some(inner),
            _ => None,
        })
        .collect();
    let Some(chunks) = chunks.filter(|chunks| !chunks.is_empty()) else {
        return;
    };
    let mut text = String::new();
    for chunk in &chunks {
        if let OperandKind::Constant(Constant::Text(part)) = &chunk.kind {
            text.push_str(part);
        }
    }
    let before = chunks.first().map_or("", |first| first.before.as_str());
    let after = chunks.last().map_or("", |last| last.after.as_str());
    operand.before = format!("{}{before}", operand.before);
    operand.after = format!("{after}{}", operand.after);
    operand.kind = OperandKind::Constant(Constant::Text(text));
}

/// The call Excel writes for `A1#`, the spilled range (spec §5.2).
const ANCHOR_ARRAY: &str = "_xlfn.ANCHORARRAY";
/// The call Excel writes for `@x`, the implicit intersection, inside a
/// Formula that spills (spec §5.2).
const SINGLE: &str = "_xlfn.SINGLE";

/// `call` as Excel shows it, if it is `_xlfn.ANCHORARRAY` or `_xlfn.SINGLE`
/// of one argument (spec §5.2, user decision 4.23): `#` after a Cell or a
/// name, `@` before an operand or a range, `@( )` around anything else.
/// `None` keeps the call.
fn spill_or_single(call: &Call) -> Option<OperandKind> {
    let [Argument::Expr(argument)] = call.args.as_slice() else {
        return None;
    };
    if call.name.eq_ignore_ascii_case(ANCHOR_ARRAY) {
        let Expr::Operand(inner) = argument else {
            return None;
        };
        return parser::can_spill(&inner.kind)
            .then(|| OperandKind::Spill(Box::new(inner.kind.clone())));
    }
    if !call.name.eq_ignore_ascii_case(SINGLE) {
        return None;
    }
    let argument = argument.clone();
    let bare = match &argument {
        Expr::Operand(_) => true,
        Expr::Infix { rest, .. } => rest.iter().all(|(op, _)| *op == ast::InfixOp::Range),
        Expr::Prefix { .. } | Expr::Percent { .. } => false,
    };
    Some(OperandKind::Single(Box::new(if bare {
        argument
    } else {
        Expr::Operand(ast::Operand {
            before: String::new(),
            at: At::default(),
            kind: OperandKind::Paren(Box::new(argument)),
            after: String::new(),
        })
    })))
}

/// Rewrites as `#` and `@` every call of `expr` that [`spill_or_single`]
/// converts, inner calls first, except a `_xlfn.ANCHORARRAY` after `:`
/// whose `#` would join the operand before it: `A1:B1#` reads as
/// `(A1:B1)#`, as Excel reads it when typed, and `A1:Sheet1!B1#` as a
/// reference across Sheets (user decision, #523 8.16; spill-probes). The
/// calls inside one that stays stay too.
fn to_spills_and_singles(expr: &mut Expr) {
    match expr {
        Expr::Operand(operand) => {
            inner_exprs_mut(&mut operand.kind).for_each(to_spills_and_singles);
            to_spill_or_single(operand);
        }
        Expr::Prefix { expr, .. } | Expr::Percent { expr, .. } => to_spills_and_singles(expr),
        Expr::Infix { first, rest } => {
            to_spills_and_singles(first);
            let mut left: &Expr = first;
            for (op, right) in rest.iter_mut() {
                // A copy of every operand, kept while its inner ones are
                // rewritten, would cost the Formula once for each level of
                // nesting (#821).
                let kept = (*op == ast::InfixOp::Range && may_spill(right)).then(|| right.clone());
                to_spills_and_singles(right);
                if let Some(kept) = kept
                    && joins(left, right)
                {
                    *right = kept;
                }
                left = right;
            }
        }
    }
}

/// Whether [`to_spills_and_singles`] can leave `expr` a `#` or the immediate
/// call of one, the only operands [`joins`] looks at.
fn may_spill(expr: &Expr) -> bool {
    let Expr::Operand(operand) = expr else {
        return false;
    };
    match &operand.kind {
        OperandKind::Spill(_) => true,
        OperandKind::Call(call) => call.name.eq_ignore_ascii_case(ANCHOR_ARRAY),
        OperandKind::ImmediateCall(immediate) => may_spill(&immediate.called),
        _ => false,
    }
}

/// Whether `left:right` does not parse back as `left` and `right`, when
/// `right` is a `#` or the immediate call of one: the parser joins the two,
/// as in `A1:B1#`.
fn joins(left: &Expr, right: &Expr) -> bool {
    let spilled = |expr: &Expr| matches!(expr, Expr::Operand(operand) if matches!(operand.kind, OperandKind::Spill(_)));
    let called = match right {
        Expr::Operand(ast::Operand {
            kind: OperandKind::ImmediateCall(immediate),
            ..
        }) => &*immediate.called,
        right => right,
    };
    if !spilled(called) {
        return false;
    }
    let pair = ast::Formula {
        expr: Expr::Infix {
            first: Box::new(left.clone()),
            rest: vec![(ast::InfixOp::Range, right.clone())],
        },
    };
    parser::parse(&emit::canonical(&pair)).ok() != Some(pair)
}

/// Rewrites `operand`, if a call [`spill_or_single`] converts, as `#` or
/// `@`, with the whitespace after it where the parser puts it: inside `@`.
fn to_spill_or_single(operand: &mut ast::Operand) {
    let OperandKind::Call(call) = &operand.kind else {
        return;
    };
    let Some(mut kind) = spill_or_single(call) else {
        return;
    };
    if let OperandKind::Single(inner) = &mut kind {
        inner
            .trailing_space()
            .push_str(&std::mem::take(&mut operand.after));
    }
    operand.kind = kind;
}

/// A Formula ready for `<f>` of xlsx or `table:formula` of ods.
pub(crate) struct WrittenFormula {
    /// The text of `<f>` or `table:formula`.
    pub(crate) text: String,
    /// The Sheets it cites, possibly repeated, to check at `finish` (spec
    /// §5.2).
    pub(crate) sheets: Vec<CitedSheet>,
    /// Whether it calls `LET` or `LAMBDA`, which xlsx declares (spec §9.1).
    pub(crate) has_parameters: bool,
}

impl WrittenFormula {
    /// The heap bytes it holds, for the row buffer of a Writer (spec §10).
    pub(crate) fn bytes(&self) -> usize {
        self.text
            .capacity()
            .saturating_add(crate::cited_sheets::bytes(&self.sheets))
    }
}

/// The Sheets of this Workbook that `formula`, parsed from `text`, cites:
/// both ends of a 3D reference, and the Sheet of a Sheet-scoped name.
pub(crate) fn cited_sheets(text: &str, formula: &Formula) -> Vec<CitedSheet> {
    let mut sheets = Vec::new();
    let mut add = |at: At, prefix: &Sheets| {
        if prefix.workbook.is_none() {
            let position = at.character(text);
            let names = std::iter::once(&prefix.first).chain(&prefix.last);
            sheets.extend(names.map(|name| CitedSheet {
                name: name.clone(),
                position,
            }));
        }
    };
    let Ok(()) = walk_at(&formula.expr, &mut |at, kind| {
        match kind {
            OperandKind::Reference(Reference {
                sheets: Some(prefix),
                ..
            })
            | OperandKind::Name(Name {
                scope: Scope::Sheet(prefix),
                ..
            }) => add(at, prefix),
            _ => {}
        }
        Ok::<_, Infallible>(())
    });
    sheets
}

/// The limits every File Format shares (spec §5.2): text constants of at
/// most 255 characters in an array constant, which cannot hold
/// `_xlfn._LONGTEXT` (#575 575.5).
fn check_common(text: &str, formula: &Formula) -> Result<()> {
    check(text, formula, |kind| match kind {
        OperandKind::Array(rows) => rows.iter().flatten().try_for_each(refuse_long_text),
        // User decision (#523 8.17 R23): 255 as Excel's limits page, not the
        // 254 of the [MS-XLSX] grammar.
        OperandKind::Call(call) if call.args.len() > MAX_ARGUMENTS => Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("{} has more than the 255 arguments of Excel", call.name),
        )),
        OperandKind::ImmediateCall(immediate)
            if immediate
                .calls
                .iter()
                .any(|(args, _)| args.len() > MAX_ARGUMENTS) =>
        {
            Err(Error::new(
                ErrorKind::LimitExceeded,
                "an immediate call has more than the 255 arguments of Excel",
            ))
        }
        _ => Ok(()),
    })
}

/// [`ErrorKind::LimitExceeded`] for a text constant of more than 255
/// characters where `_xlfn._LONGTEXT` cannot hold it (spec §5.2, #575 Q3).
fn refuse_long_text(constant: &Constant) -> Result<()> {
    match constant {
        Constant::Text(text) if is_long_text(text) => Err(Error::new(
            ErrorKind::LimitExceeded,
            "text constant longer than the 255 characters a formula allows",
        )),
        _ => Ok(()),
    }
}

fn is_long_text(text: &str) -> bool {
    text.encode_utf16().count() > MAX_TEXT_CONSTANT_UNITS
}

/// [`walk`] over `formula`, parsed from `text`, with a `visit` that refuses
/// an operand: the error gets the position of that operand (spec §8.1).
fn check(text: &str, formula: &Formula, visit: impl Fn(&OperandKind) -> Result<()>) -> Result<()> {
    walk_at(&formula.expr, &mut |at, kind| {
        visit(kind).map_err(|error| error.in_formula(Some(at.character(text))))
    })
}

/// Calls `visit` on every operand of `expr`, depth first, also inside `@`
/// and `#`; stops at the first error. A visit that cannot fail returns
/// `Ok::<_, Infallible>`.
pub(crate) fn walk<E>(
    expr: &Expr,
    visit: &mut impl FnMut(&OperandKind) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    walk_at(expr, &mut |_, kind| visit(kind))
}

/// [`walk`] that also tells `visit` where the operand starts.
fn walk_at<E>(
    expr: &Expr,
    visit: &mut impl FnMut(At, &OperandKind) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    match expr {
        Expr::Operand(operand) => walk_kind(operand.at, &operand.kind, visit),
        Expr::Prefix { expr, .. } | Expr::Percent { expr, .. } => walk_at(expr, visit),
        Expr::Infix { first, rest } => {
            walk_at(first, visit)?;
            rest.iter()
                .try_for_each(|(_, operand)| walk_at(operand, visit))
        }
    }
}

/// [`walk_at`] from an operand, which starts at `at`: `kind`, then the
/// operands inside it.
fn walk_kind<E>(
    at: At,
    kind: &OperandKind,
    visit: &mut impl FnMut(At, &OperandKind) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    visit(at, kind)?;
    match kind {
        OperandKind::Paren(inner) | OperandKind::Single(inner) => walk_at(inner, visit),
        OperandKind::Spill(inner) => walk_kind(at, inner, visit),
        OperandKind::Call(call) => walk_arguments(&call.args, visit),
        OperandKind::ImmediateCall(immediate) => {
            walk_at(&immediate.called, visit)?;
            immediate
                .calls
                .iter()
                .try_for_each(|(args, _)| walk_arguments(args, visit))
        }
        OperandKind::Constant(_)
        | OperandKind::Array(_)
        | OperandKind::Reference(_)
        | OperandKind::Name(_)
        | OperandKind::StructuredReference(_)
        | OperandKind::OptionalParameter(_) => Ok(()),
    }
}

/// [`walk_at`] of the arguments of a call.
fn walk_arguments<E>(
    args: &[Argument],
    visit: &mut impl FnMut(At, &OperandKind) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    args.iter().try_for_each(|argument| match argument {
        Argument::Expr(inner) => walk_at(inner, visit),
        Argument::Empty(_) => Ok(()),
    })
}

/// Calls `visit` on every operand of `expr`, the operands inside it first,
/// so `visit` sees an operand already rewritten inside; stops at the first
/// `None`. The reference or name of a `#` is not an operand of its own and
/// is not visited.
fn walk_mut(
    expr: &mut Expr,
    visit: &mut impl FnMut(&mut ast::Operand) -> Option<()>,
) -> Option<()> {
    match expr {
        Expr::Operand(operand) => {
            for inner in inner_exprs_mut(&mut operand.kind) {
                walk_mut(inner, visit)?;
            }
            visit(operand)
        }
        Expr::Prefix { expr, .. } | Expr::Percent { expr, .. } => walk_mut(expr, visit),
        Expr::Infix { first, rest } => {
            walk_mut(first, visit)?;
            rest.iter_mut()
                .try_for_each(|(_, operand)| walk_mut(operand, visit))
        }
    }
}

/// The expressions right inside `kind`, in order: those of `(…)`, of `@`,
/// the called expression and the arguments of a call. The reference or name
/// of a `#` is not an expression, but an immediate call has some inside.
fn inner_exprs_mut(mut kind: &mut OperandKind) -> impl Iterator<Item = &mut Expr> {
    while let OperandKind::Spill(inner) = kind {
        kind = inner;
    }
    let (one, arguments, calls) = match kind {
        OperandKind::Paren(inner) | OperandKind::Single(inner) => (Some(&mut **inner), None, None),
        OperandKind::Call(call) => (None, Some(call.args.iter_mut()), None),
        OperandKind::ImmediateCall(immediate) => (
            Some(&mut *immediate.called),
            None,
            Some(immediate.calls.iter_mut().flat_map(|(args, _)| args)),
        ),
        OperandKind::Constant(_)
        | OperandKind::Array(_)
        | OperandKind::Reference(_)
        | OperandKind::Name(_)
        | OperandKind::StructuredReference(_)
        | OperandKind::OptionalParameter(_)
        | OperandKind::Spill(_) => (None, None, None),
    };
    one.into_iter().chain(
        arguments
            .into_iter()
            .flatten()
            .chain(calls.into_iter().flatten())
            .filter_map(|argument| match argument {
                Argument::Expr(inner) => Some(inner),
                Argument::Empty(_) => None,
            }),
    )
}
