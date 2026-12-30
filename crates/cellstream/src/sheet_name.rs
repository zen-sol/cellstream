//! The rule of Sheet names shared by xls and xlsx, and the Sheets that the
//! Editor renames.

use std::collections::HashMap;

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

/// The Sheets that the Editor has renamed, in order: the file cites them by
/// the names they had before all of them, and a Formula given to the Editor by
/// those they had then (spec §9.6).
#[derive(Debug, Default)]
pub(crate) struct Renames {
    new: Vec<String>,
    /// Where in `new` each old name is, by its [`caseless_key`].
    old: HashMap<String, Vec<usize>>,
}

impl Renames {
    /// The estimated bytes of one, from `old` to `new`.
    pub(crate) fn estimate(old: &str, new: &str) -> usize {
        old.len() + new.len() + 128
    }

    pub(crate) fn push(&mut self, old: &str, new: &str) {
        let places = self.old.entry(caseless_key(old)).or_default();
        places.push(self.new.len());
        self.new.push(new.to_owned());
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.new.is_empty()
    }

    /// How many there are.
    pub(crate) fn len(&self) -> usize {
        self.new.len()
    }

    /// The name now of the Sheet that was `name` after the first `known`
    /// ones; `None` if no later one changed it.
    pub(crate) fn now(&self, name: &str, known: usize) -> Option<&str> {
        let mut found = None;
        let mut known = known;
        let mut key = caseless_key(name);
        while let Some(places) = self.old.get(&key)
            && let Some(&at) = places.iter().find(|&&at| at >= known)
            && let Some(new) = self.new.get(at)
        {
            found = Some(new.as_str());
            key = caseless_key(new);
            known = at + 1;
        }
        found
    }

    /// Whether `text` has an old name anywhere, also as a part of a word.
    pub(crate) fn is_mentioned(&self, text: &str) -> bool {
        let text = caseless_key(&text.replace("''", "'"));
        self.old.keys().any(|old| text.contains(old.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_follows_the_renames_after_it_was_given() {
        let mut renames = Renames::default();
        renames.push("A", "B");
        renames.push("C", "a");
        renames.push("b", "D");
        // As the file has them.
        assert_eq!(renames.now("a", 0), Some("D"));
        assert_eq!(renames.now("C", 0), Some("a"));
        assert_eq!(renames.now("E", 0), None);
        // Given between them.
        assert_eq!(renames.now("B", 1), Some("D"));
        assert_eq!(renames.now("A", 2), None);
        assert_eq!(renames.now("B", 3), None);
        assert!(renames.is_mentioned("'xC'!A1"));
        assert!(!renames.is_mentioned("E1"));
    }
}
