//! The Formulas of xls: the compiler and the decompiler of the Ptg tokens
//! (spec §4.4, §9.2), and the functions of the compiler: the BIFF8 table of
//! [MS-XLS] 2.5.198.17 Ftab, restricted to the functions ECMA-376-1
//! §18.17.7 defines.

mod compiler;
pub(super) use compiler::{Compiled, Holder, compile};
mod decompiler;
use decompiler::decompile;
pub(super) use decompiler::{Citation, FormulaContext, unshare, visit_citations};
#[rustfmt::skip]
mod ftab;
mod ptg;
pub(super) use ptg::EXP as PTG_EXP;
pub(super) use ptg::TBL as PTG_TBL;
#[rustfmt::skip]
mod functions;

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::memory::{Charge, MemoryBudget};
use crate::row::Translate;
use crate::{CellRange, Error, ErrorKind, FormulaErrorReason, Result};

/// Compiles `text` for xls with no Sheets known yet, for `crate::fuzz`
/// (spec §12).
#[cfg(fuzzing)]
pub(crate) fn fuzz_compile(text: &str, budget: &mut MemoryBudget) {
    let mut links = crate::xls::links::Links::default();
    let _ = compile(text, &mut links, budget, Holder::Cell);
}

/// Decodes `rgce` and its `rgb_extra` as the Formula of a Cell and as a
/// shared Formula read for another Cell, in a Workbook of two Sheets, for
/// `crate::fuzz` (spec §12).
#[cfg(fuzzing)]
pub(crate) fn fuzz_decompile(rgce: &[u8], rgb_extra: &[u8]) {
    // shortcut: no SupBook nor ExternSheet, so a Ptg with an XTI gives
    // None; build the links from records if the campaign asks for those paths.
    let workbook = FormulaContext::new(
        vec!["Sheet1".to_owned(), "Sheet2".to_owned()],
        crate::xls::link_table::LinkTable::default(),
    );
    let _ = decompile(rgce, rgb_extra, &workbook, None);
    let _ = decompile(rgce, rgb_extra, &workbook, Some((7, 3)));
}

/// Bytes accounted for a Formula master besides its Ptg tokens.
const MASTER_ESTIMATE: usize = 64;

/// The master of a shared or array Formula, or of a data table.
#[derive(Debug)]
struct Master {
    kind: MasterKind,
    /// The `rgce`, then the `RgbExtra` from `extra` on.
    ptgs: Vec<u8>,
    extra: usize,
    /// The `ref` of an `Array`.
    range: Option<CellRange>,
}

impl Master {
    /// The bytes accounted for the master.
    fn held(&self) -> usize {
        self.ptgs.capacity().saturating_add(MASTER_ESTIMATE)
    }
}

/// What a master holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MasterKind {
    /// A shared Formula ([MS-XLS] 2.4.260 `ShrFmla`), read for each Cell.
    Shared,
    /// An array Formula ([MS-XLS] 2.4.4 `Array`), whose text only its top
    /// left Cell has (spec §5.2).
    Array,
    /// A data table ([MS-XLS] 2.4.319 `Table`), whose Formula only its
    /// first Cell has, as in xlsx (spec §5.2, user decision 4.34).
    Table,
}

/// The masters of the shared and array Formulas of the current Sheet, by
/// the row and column of the Formula they follow, in RAM inside the Memory
/// Budget (spec §5.2). With the Workbook they point to, they translate the
/// Formulas of the rows of the Sheet.
#[derive(Debug)]
pub(crate) struct FormulaMasters {
    masters: HashMap<(u16, u16), Master>,
    charge: Charge,
    /// What the Formulas of the Workbook point to, shared with the Reader.
    context: Arc<FormulaContext>,
}

impl Translate for FormulaMasters {
    /// The Formula of `rgce` and its `RgbExtra`, in the Cell at `row` and
    /// `column` (0-based), in Canonical Formula Syntax, with its `=`; `None`
    /// if it cannot be translated (spec §5.2). A lone [MS-XLS] 2.5.198.58
    /// `PtgExp` gives the master it points to: a shared Formula read for
    /// this Cell, an array Formula in its top left Cell only; without one,
    /// `None`.
    fn formula(&self, rgce: &[u8], rgb_extra: &[u8], row: u32, column: u16) -> Option<String> {
        let Some((master_row, master_column)) = exp(rgce) else {
            return decompile(rgce, rgb_extra, &self.context, None);
        };
        let at = (u16::try_from(row).ok()?, column);
        match self.get(master_row, master_column)? {
            (MasterKind::Shared, rgce, rgb_extra) => {
                decompile(rgce, rgb_extra, &self.context, Some(at))
            }
            // Spec §5.2: the text of an array Formula is in its top left
            // Cell; another Cell gets here only when read before its Array
            // record (user decision 4.34).
            (MasterKind::Array, rgce, rgb_extra) if at == (master_row, master_column) => {
                decompile(rgce, rgb_extra, &self.context, None)
            }
            // A data table has no text (spec §5.2).
            (MasterKind::Array | MasterKind::Table, ..) => None,
        }
    }
}

impl FormulaMasters {
    /// No masters yet, for the Formulas pointing to `context`.
    pub(super) fn new(context: Arc<FormulaContext>) -> Self {
        Self {
            masters: HashMap::new(),
            charge: Charge::default(),
            context,
        }
    }

    /// Keeps `ptgs`, an `rgce` with its `RgbExtra` from `extra` on, and the
    /// `range` of an `Array`, as the master of kind `kind` of the Cell at
    /// `row`, `column`, in place of the master that Cell had.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the master does not fit.
    pub(super) fn keep(
        &mut self,
        kind: MasterKind,
        (row, column): (u16, u16),
        ptgs: Vec<u8>,
        extra: usize,
        range: Option<CellRange>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let master = Master {
            kind,
            ptgs,
            extra,
            range,
        };
        self.charge.add(budget, master.held())?;
        if let Some(replaced) = self.masters.insert((row, column), master) {
            self.charge.give_back(budget, replaced.held());
        }
        Ok(())
    }

    /// The kind, the `rgce` and the `RgbExtra` of the master of the Cell at
    /// `row`, `column`.
    fn get(&self, row: u16, column: u16) -> Option<(MasterKind, &[u8], &[u8])> {
        let master = self.masters.get(&(row, column))?;
        let (rgce, rgb_extra) = master.ptgs.split_at(master.extra);
        Some((master.kind, rgce, rgb_extra))
    }

    /// Whether `rgce`, the Ptg tokens of the Cell at `row`, `column`, give
    /// no Formula: a Cell of an array Formula or of a data table other than
    /// the first one (spec §5.2; the `ref` is ignored, user decisions 4.34).
    pub(super) fn not_first(&self, rgce: &[u8], row: u16, column: u16) -> bool {
        let (wanted, at) = match lone(rgce) {
            Some((ptg::EXP, at)) => (MasterKind::Array, at),
            Some((ptg::TBL, at)) => (MasterKind::Table, at),
            _ => return false,
        };
        at != (row, column)
            && self
                .get(at.0, at.1)
                .is_some_and(|(kind, ..)| kind == wanted)
    }

    /// The range of the array Formula whose top left Cell is at `row`,
    /// `column`, if `rgce`, the Ptg tokens of that Cell, point to it.
    pub(super) fn array_range(&self, rgce: &[u8], row: u16, column: u16) -> Option<CellRange> {
        if exp(rgce)? != (row, column) {
            return None;
        }
        self.masters.get(&(row, column))?.range
    }

    /// Gives back what the masters accounted in `budget`.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
        self.masters = HashMap::new();
    }
}

/// The Cell an `rgce` that is a lone [MS-XLS] 2.5.198.58 `PtgExp` points to.
fn exp(rgce: &[u8]) -> Option<(u16, u16)> {
    match lone(rgce) {
        Some((ptg::EXP, at)) => Some(at),
        _ => None,
    }
}

/// The Ptg of an `rgce` that is a lone 2.5.198.58 `PtgExp` or 2.5.198.92
/// `PtgTbl`, and the Cell it points to: `ptg` in 7 bits, the eighth
/// reserved and ignored, then the row and the column.
fn lone(rgce: &[u8]) -> Option<(u8, (u16, u16))> {
    match *rgce {
        [first, row_low, row_high, column_low, column_high]
            if matches!(first & ptg::UNCLASSED, ptg::EXP | ptg::TBL) =>
        {
            Some((
                first & ptg::UNCLASSED,
                (
                    u16::from_le_bytes([row_low, row_high]),
                    u16::from_le_bytes([column_low, column_high]),
                ),
            ))
        }
        _ => None,
    }
}

/// A function of the Ftab table.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Function {
    /// The name in Canonical Formula Syntax, uppercase.
    pub(super) name: &'static str,
    /// `iftab`.
    pub(super) index: u16,
    /// `true` for a fixed number of arguments, written with `PtgFunc`;
    /// `false` for `PtgFuncVar` ([MS-XLS] 2.5.198.17, `params-fixed` and
    /// `params-variable`).
    pub(super) fixed: bool,
    /// The arguments that cannot be left out.
    pub(super) min: u8,
    /// The class each argument position accepts; its length is the most
    /// arguments.
    pub(super) params: &'static [Param],
}

/// What an argument position of Ftab accepts ([MS-XLS] 2.5.198.17, the
/// `ref` and `val` of `Rgce`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Param {
    /// `ref`: a reference.
    R,
    /// `val`: a value.
    V,
    /// `ref / val`: either.
    RV,
}

/// The name of the function `iftab` of Ftab ([MS-XLS] 2.5.198.17), whether it
/// is a `PtgFunc` (else a `PtgFuncVar`) and how many arguments it takes, for
/// the decompiler: every function of Ftab but the user-defined 0x00FF (spec
/// §9.2, user decision 4.31).
fn ftab(iftab: u16) -> Option<(&'static str, bool, RangeInclusive<u8>)> {
    ftab::FTAB
        .binary_search_by_key(&iftab, |&(index, ..)| index)
        .ok()
        .and_then(|at| ftab::FTAB.get(at))
        .map(|(_, name, fixed, arguments)| (*name, *fixed, arguments.clone()))
}

/// The function named `name`, uppercase, if xls can call it.
pub(super) fn function(name: &str) -> Option<&'static Function> {
    functions::FUNCTIONS
        .binary_search_by(|function| function.name.cmp(name))
        .ok()
        .and_then(|index| functions::FUNCTIONS.get(index))
}

impl Function {
    /// Checks that `count` arguments are in the range of the function (spec
    /// §9.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for too few arguments, which make the
    /// Formula wrong in any File Format; [`ErrorKind::LimitExceeded`] for too
    /// many, a limit of BIFF8. The message names the range.
    pub(super) fn check_arguments(&self, count: usize) -> Result<()> {
        let max = self.params.len();
        if (usize::from(self.min)..=max).contains(&count) {
            return Ok(());
        }
        let range = if usize::from(self.min) == max {
            format!("{max}")
        } else {
            format!("from {} to {max}", self.min)
        };
        let message = format!("{} takes {range} arguments in xls, not {count}", self.name);
        Err(if count < usize::from(self.min) {
            Error::invalid_formula(FormulaErrorReason::ArgumentCount, message)
        } else {
            Error::new(ErrorKind::LimitExceeded, message)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dump of formula-probes.xls that make-fixtures.ps1 writes.
    pub(in crate::xls::formula) const DUMP: &str =
        include_str!("../../tests/files/excel/formula-probes-dump.txt");

    /// A Formula of formula-spaces.xls, from the dump make-fixtures.ps1
    /// writes: the text typed in its Cell, the one Excel shows and the hex
    /// of the `rgce` it wrote.
    pub(in crate::xls::formula) struct SpacesProbe {
        pub address: &'static str,
        pub id: &'static str,
        pub typed: String,
        pub shown: String,
        pub rgce: &'static str,
    }

    /// The Formulas of formula-spaces-dump.txt.
    pub(in crate::xls::formula) fn spaces_dump() -> Vec<SpacesProbe> {
        let dump = include_str!("../../tests/files/excel/formula-spaces-dump.txt");
        // A JSON string whose only escapes are line breaks and quotes; a
        // line break is the CR LF of the Canonical Formula Syntax.
        let text = |json: &str| {
            let text = json.strip_suffix('"').unwrap();
            text.replace("\\n", "\r\n").replace("\\\"", "\"")
        };
        let mut probes: Vec<SpacesProbe> = Vec::new();
        for line in dump.lines() {
            if !line.starts_with(' ') {
                let (address, id) = line.split_once(' ').unwrap_or((line, ""));
                probes.push(SpacesProbe {
                    address,
                    id,
                    typed: String::new(),
                    shown: String::new(),
                    rgce: "",
                });
            } else if let Some(probe) = probes.last_mut() {
                if let Some(json) = line.strip_prefix("  typed  \"") {
                    probe.typed = text(json);
                } else if let Some(json) = line.strip_prefix("  shown  \"") {
                    probe.shown = text(json);
                } else if let Some(hex) = line.strip_prefix("  rgce   ") {
                    probe.rgce = hex;
                }
            }
        }
        // The defined names have no text.
        probes.retain(|probe| !probe.typed.is_empty());
        probes
    }

    /// The bytes of the line of the dump that starts with `name`, its
    /// second field.
    pub(in crate::xls::formula) fn dumped(name: &str) -> Vec<u8> {
        let line = DUMP.lines().find(|line| line.starts_with(name)).unwrap();
        let hex = line.split(' ').nth(1).unwrap();
        crate::hex::bytes(hex).unwrap()
    }

    /// The field `field` (`rgce` or `extra`) Excel wrote for probe `index`
    /// (from 0) of formula-probes.xls, from its dump.
    fn probe(index: usize, field: &str) -> Vec<u8> {
        let prefix = format!("F r{index} ");
        let line = DUMP.lines().find(|line| line.starts_with(&prefix)).unwrap();
        let hex = line
            .split(' ')
            .find_map(|field_hex| field_hex.strip_prefix(field)?.strip_prefix('='))
            .unwrap();
        crate::hex::bytes(hex).unwrap()
    }

    /// The `rgce` Excel wrote for probe `index` (from 0).
    pub(in crate::xls::formula) fn excel(index: usize) -> Vec<u8> {
        probe(index, "rgce")
    }

    /// The `RgbExtra` Excel wrote for probe `index` (from 0).
    pub(in crate::xls::formula) fn extra(index: usize) -> Vec<u8> {
        probe(index, "extra")
    }

    // [MS-XLS] 2.5.198.17, spec §9.2: the table of the compiler holds the
    // functions of Ftab defined in ECMA-376-1 §18.17.7, sorted by name.
    #[test]
    fn the_table_is_sorted_and_has_the_246_functions_of_ecma() {
        assert_eq!(functions::FUNCTIONS.len(), 246);
        assert!(
            functions::FUNCTIONS
                .windows(2)
                .all(|pair| pair[0].name < pair[1].name)
        );
        // A fixed arity has no optional argument.
        assert!(
            functions::FUNCTIONS
                .iter()
                .filter(|function| function.fixed)
                .all(|function| usize::from(function.min) == function.params.len())
        );
    }

    // [MS-XLS] 2.5.198.17: the table of the decompiler holds every function
    // of Ftab but 0x00FF, sorted by `iftab`, and agrees with the table of the
    // compiler on its 246.
    #[test]
    fn the_table_of_the_decompiler_is_all_of_ftab() {
        assert_eq!(ftab::FTAB.len(), 372);
        assert!(ftab::FTAB.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(ftab(0x00FF), None);
        for function in functions::FUNCTIONS {
            let most = u8::try_from(function.params.len()).unwrap();
            assert_eq!(
                ftab(function.index),
                Some((function.name, function.fixed, function.min..=most)),
                "{}",
                function.name
            );
        }
        assert_eq!(ftab(375), Some(("ISTHAIDIGIT", true, 1..=1)));
        assert_eq!(ftab(185), Some(("GET.CELL", false, 1..=2)));
    }

    // [MS-XLS] 2.5.198.17: indices, kinds and classes of a few functions.
    #[test]
    fn known_functions() {
        let sum = function("SUM").unwrap();
        assert_eq!(
            (sum.index, sum.fixed, sum.min, sum.params.len()),
            (4, false, 1, 30)
        );
        assert!(sum.params.iter().all(|&param| param == Param::RV));
        let pi = function("PI").unwrap();
        assert_eq!(
            (pi.index, pi.fixed, pi.min, pi.params),
            (19, true, 0, &[][..])
        );
        let if_ = function("IF").unwrap();
        assert_eq!(
            (if_.index, if_.params),
            (1, &[Param::V, Param::RV, Param::RV][..])
        );
        let offset = function("OFFSET").unwrap();
        assert_eq!(
            (offset.index, offset.min, offset.params[0]),
            (78, 3, Param::R)
        );
        assert_eq!(function("CHOOSE").map(|f| f.index), Some(0x64));
        assert_eq!(function("SUMIF").map(|f| f.index), Some(0x159));
    }

    // Spec §9.2: functions after Excel 2003, macro sheet functions and the
    // Analysis ToolPak are not in the table.
    #[test]
    fn other_functions_are_missing() {
        for name in [
            "XLOOKUP",
            "CONCAT",
            "GET.CELL",
            "FOPEN",
            "EDATE",
            "NETWORKDAYS",
            "sum",
        ] {
            assert!(function(name).is_none(), "{name}");
        }
    }

    // Spec §9.2: more arguments than the function takes in BIFF8 give
    // `LimitExceeded`, too few `InvalidValue`.
    #[test]
    fn arguments_must_be_in_range() {
        let sum = function("SUM").unwrap();
        assert!(sum.check_arguments(1).is_ok());
        assert!(sum.check_arguments(30).is_ok());
        let error = sum.check_arguments(31).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(
            error
                .to_string()
                .contains("SUM takes from 1 to 30 arguments in xls, not 31"),
            "{error}"
        );
        let abs = function("ABS").unwrap();
        assert_eq!(
            abs.check_arguments(0).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
        assert_eq!(
            abs.check_arguments(2).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
        assert!(abs.check_arguments(2).is_err());
        assert!(
            abs.check_arguments(2)
                .unwrap_err()
                .to_string()
                .contains("ABS takes 1 arguments")
        );
        assert!(function("PI").unwrap().check_arguments(0).is_ok());
    }

    // Spec §9.2 (#523 8.17 R52): a master counts what it holds in RAM, its
    // capacity, in the Memory Budget.
    #[test]
    fn a_master_counts_its_capacity() {
        let mut budget = crate::memory::budget();
        let mut masters = FormulaMasters::new(Arc::default());
        let ptgs = Vec::with_capacity(8_000);
        masters
            .keep(MasterKind::Shared, (0, 0), ptgs, 0, None, &mut budget)
            .unwrap();
        assert!(budget.used() >= 8_000, "{}", budget.used());
    }
}
