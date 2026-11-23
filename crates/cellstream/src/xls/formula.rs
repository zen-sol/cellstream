//! The Formulas of xls: the compiler and the decompiler of the Ptg tokens
//! (spec §4.4, §9.2), and the functions of the compiler: the BIFF8 table of
//! [MS-XLS] 2.5.198.17 Ftab, restricted to the functions ECMA-376-1
//! §18.17.7 defines.

mod compiler;
pub(super) use compiler::{Compiled, compile};
mod decompiler;
pub(crate) use decompiler::FormulaContext;
#[rustfmt::skip]
mod ftab;
mod ptg;
#[rustfmt::skip]
mod functions;

use std::collections::HashMap;

use crate::memory::MemoryBudget;
use crate::{Error, ErrorKind, Result};

/// Bytes accounted for a shared Formula master besides its Ptg tokens.
const MASTER_ESTIMATE: usize = 64;

/// The masters of the shared Formulas of the current Sheet ([MS-XLS]
/// 2.4.260 `ShrFmla`), by the row and column of the Formula they follow,
/// in RAM inside the Memory Budget (spec §5.2).
#[derive(Debug, Default)]
pub(crate) struct SharedFormulas {
    /// The `rgce` and the `RgbExtra` of each master, split at the index.
    masters: HashMap<(u16, u16), (Vec<u8>, usize)>,
    reserved: usize,
}

impl SharedFormulas {
    /// Keeps `ptgs`, an `rgce` with its `RgbExtra` from `extra` on, as the
    /// master of the Cell at `row`, `column`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the master does not fit.
    pub(super) fn keep(
        &mut self,
        row: u16,
        column: u16,
        ptgs: Vec<u8>,
        extra: usize,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let bytes = ptgs.len().saturating_add(MASTER_ESTIMATE);
        budget.reserve(bytes)?;
        self.reserved = self.reserved.saturating_add(bytes);
        self.masters.insert((row, column), (ptgs, extra));
        Ok(())
    }

    /// The `rgce` and the `RgbExtra` of the master of the Cell at `row`,
    /// `column`.
    fn get(&self, row: u16, column: u16) -> Option<(&[u8], &[u8])> {
        let (ptgs, extra) = self.masters.get(&(row, column))?;
        Some(ptgs.split_at(*extra))
    }

    /// Gives back what the masters accounted in `budget`.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        budget.release(self.reserved);
        self.reserved = 0;
        self.masters = HashMap::new();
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

/// The name of the function `iftab` of Ftab ([MS-XLS] 2.5.198.17) and the
/// arguments of its `PtgFunc` (`None` for a function of `PtgFuncVar`), for
/// the decompiler: every function of Ftab but the user-defined 0x00FF (spec
/// §9.2, user decision 4.31).
fn ftab(iftab: u16) -> Option<(&'static str, Option<u8>)> {
    ftab::FTAB
        .binary_search_by_key(&iftab, |&(index, ..)| index)
        .ok()
        .and_then(|at| ftab::FTAB.get(at))
        .map(|&(_, name, count)| (name, count))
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
        let kind = if count < usize::from(self.min) {
            ErrorKind::InvalidValue
        } else {
            ErrorKind::LimitExceeded
        };
        Err(Error::new(
            kind,
            format!("{} takes {range} arguments in xls, not {count}", self.name),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let count = function
                .fixed
                .then(|| u8::try_from(function.params.len()).unwrap());
            assert_eq!(
                ftab(function.index),
                Some((function.name, count)),
                "{}",
                function.name
            );
        }
        assert_eq!(ftab(375), Some(("ISTHAIDIGIT", Some(1))));
        assert_eq!(ftab(185), Some(("GET.CELL", None)));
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
}
