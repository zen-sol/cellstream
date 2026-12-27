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
/// [`ErrorKind::LimitExceeded`] for a name too long,
/// [`ErrorKind::InvalidValue`] for one that breaks another rule (user
/// decision, #834).
pub(crate) fn check_sheet_name<'a>(
    name: &str,
    others: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let refused = |kind, why: &str| Err(Error::new(kind, format!("Sheet name {name:?} {why}")));
    let invalid = |why: &str| refused(ErrorKind::InvalidValue, why);
    let length = "must have 1 to 31 characters";
    if name.is_empty() {
        return invalid(length);
    }
    if name.encode_utf16().count() > MAX_SHEET_NAME {
        return refused(ErrorKind::LimitExceeded, length);
    }
    if let Some(c) = name.chars().find(|c| NOT_IN_SHEET_NAME.contains(*c)) {
        return invalid(&format!("cannot contain {c:?}"));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return invalid("cannot start or end with an apostrophe");
    }
    if let Some(other) = others.into_iter().find(|other| same_caseless(name, other)) {
        return invalid(&format!("is already used by Sheet {other:?}"));
    }
    Ok(())
}

/// Whether two names, of Sheets or of custom document properties, are equal
/// regardless of case: the comparison of their uniqueness and of the
/// selection of a Sheet by name (spec §5.6, §6).
pub(crate) fn same_caseless(a: &str, b: &str) -> bool {
    caseless_key(a) == caseless_key(b)
}

/// The key of a name under [`same_caseless`]: two names are the same
/// exactly when their keys are equal. Each character becomes its
/// lowercase, as Excel compares names but for rare letters (spec §5.2,
/// `sheet-names.xlsx`): `ς` is `σ`, and `İ`, whose lowercase is two
/// characters, stays as it is.
pub(crate) fn caseless_key(name: &str) -> String {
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
