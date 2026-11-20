//! The functions of the xls formula compiler (spec §9.2): the BIFF8 table of
//! [MS-XLS] 2.5.198.17 Ftab, restricted to the functions ECMA-376-1
//! §18.17.7 defines.

mod compiler;
#[rustfmt::skip]
mod functions;

use crate::{Error, ErrorKind, Result};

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

/// The function named `name`, uppercase, if xls can call it.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the compiler uses it from sub-part 3.7")
)]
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
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the compiler uses it from sub-part 3.7")
    )]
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
