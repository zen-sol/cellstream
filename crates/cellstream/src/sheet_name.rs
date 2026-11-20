//! The rule of Sheet names shared by xls and xlsx.

use crate::{Error, ErrorKind, Result};

/// The most UTF-16 code units in a Sheet name ([MS-XLS] 2.4.28).
const MAX_SHEET_NAME: usize = 31;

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
    if let Some(c) = name.chars().find(|c| "[]:*?/\\\u{0}\u{3}".contains(*c)) {
        return invalid(&format!("cannot contain {c:?}"));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return invalid("cannot start or end with an apostrophe");
    }
    let upper = name.to_uppercase();
    if let Some(other) = others
        .into_iter()
        .find(|other| other.to_uppercase() == upper)
    {
        return invalid(&format!("is already used by Sheet {other:?}"));
    }
    Ok(())
}
