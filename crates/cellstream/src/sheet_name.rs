//! The rule of Sheet names shared by xls and xlsx.

use crate::{Error, ErrorKind, Result};

/// The most UTF-16 code units in a Sheet name ([MS-XLS] 2.4.28).
const MAX_SHEET_NAME: usize = 31;

/// The characters a Sheet name cannot hold ([MS-XLS] 2.4.28).
pub(crate) const NOT_IN_SHEET_NAME: &str = "[]:*?/\\\u{0}\u{3}";

/// Checks a Sheet name against the rule of xls and xlsx (spec §9.1,
/// §9.2), from [MS-XLS] 2.4.28 `BoundSheet8`: 1 to 31 characters, none of
/// `[ ] : * ? / \`, 0x0000 or 0x0003, no `'` at either end, unique
/// regardless of case among `others`.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a name that breaks the rule.
pub(crate) fn check_sheet_name<'a>(
    name: &str,
    others: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let units = name.encode_utf16().count();
    let invalid = |why: &str| {
        Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("Sheet name {name:?} {why}"),
        ))
    };
    if units == 0 || units > MAX_SHEET_NAME {
        return invalid("must have 1 to 31 characters");
    }
    if let Some(c) = name.chars().find(|c| NOT_IN_SHEET_NAME.contains(*c)) {
        return invalid(&format!("cannot contain {c:?}"));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return invalid("cannot start or end with an apostrophe");
    }
    if let Some(other) = others
        .into_iter()
        .find(|other| same_sheet_name(name, other))
    {
        return invalid(&format!("is already used by Sheet {other:?}"));
    }
    Ok(())
}

/// Whether two Sheet names are equal regardless of case: the comparison of
/// the uniqueness of names and of the selection by name (spec §6).
pub(crate) fn same_sheet_name(a: &str, b: &str) -> bool {
    sheet_name_key(a) == sheet_name_key(b)
}

/// The key of a Sheet name under [`same_sheet_name`]: two names are the
/// same exactly when their keys are equal. Each character becomes its
/// lowercase, as Excel compares names but for rare letters (spec §5.2,
/// `sheet-names.xlsx`): `ς` is `σ`, and `İ`, whose lowercase is two
/// characters, stays as it is.
pub(crate) fn sheet_name_key(name: &str) -> String {
    name.chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some('ς'), None) => 'σ',
                (Some(lower), None) => lower,
                _ => c,
            }
        })
        .collect()
}
