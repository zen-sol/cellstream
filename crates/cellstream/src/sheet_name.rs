//! The rule of Sheet names shared by xls and xlsx, and the Sheets that the
//! Editor renames or removes.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::moves::Moves;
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

/// What became of the Sheets that a text cites.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Cited<T> {
    /// The text stays as it is.
    Same,
    /// The text that takes its place.
    New(T),
    /// It cites a removed Sheet or deleted Cells, or a name that goes with
    /// them.
    Gone,
}

impl Cited<String> {
    /// The bytes of the new text.
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::New(text) => text.len(),
            Self::Same | Self::Gone => 0,
        }
    }
}

/// The Sheets that the Editor has renamed or removed, in order: the file cites
/// them by the names they had before all of them, and a Formula given to the
/// Editor by those they had then (spec §9.6).
#[derive(Debug, Default)]
pub(crate) struct Renames {
    new: Vec<Now<String>>,
    /// Where in `new` each old name is, by its [`caseless_key`].
    old: HashMap<String, Vec<usize>>,
    /// The Sheets that are there in the end, in order, each with its number:
    /// they grow with the place of the Sheet, removed ones included. Known
    /// once `save` starts.
    pub(crate) sheets: Vec<(usize, String)>,
    pub(crate) gone_names: GoneNames,
    /// The rows and the columns inserted and deleted in the Sheets, which the
    /// same texts cite.
    pub(crate) moves: Moves,
}

/// What the Sheet of a name is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Now<T> {
    Named(T),
    /// Removed, with the number that it had.
    Gone(usize),
}

/// The defined names, the tables and the columns of tables that go with the
/// removed Sheets and the deleted Cells.
#[derive(Debug, Default)]
pub(crate) struct GoneNames {
    /// Those of the whole Workbook, by [`caseless_key`].
    global: HashSet<String>,
    /// Whether each name that a Sheet has for itself goes, by its key and the
    /// number of the Sheet: there it hides the one of the Workbook.
    local: BTreeMap<(String, usize), bool>,
    /// The columns that go from each table that stays, by the key of the
    /// table, with the number of its Sheet.
    columns: HashMap<String, (usize, HashSet<String>)>,
}

impl GoneNames {
    /// The estimated bytes of one.
    pub(crate) fn estimate(name: &str) -> usize {
        name.len() + 128
    }

    /// Adds `name`, of the Sheet numbered `sheet` or of the Workbook, which
    /// `goes` or not.
    pub(crate) fn push(&mut self, name: &str, sheet: Option<usize>, goes: bool) {
        let key = caseless_key(name);
        match sheet {
            Some(sheet) => drop(self.local.insert((key, sheet), goes)),
            None if goes => drop(self.global.insert(key)),
            None => {}
        }
    }

    /// Adds the column `column` of the table `table`, in the Sheet numbered
    /// `sheet`.
    pub(crate) fn push_column(&mut self, (table, sheet): (&str, usize), column: &str) {
        let columns = self.columns.entry(caseless_key(table)).or_default();
        columns.0 = sheet;
        columns.1.insert(caseless_key(column));
    }

    /// Whether the column `column` of `table` goes; without the name of the
    /// table, for a text of the Sheet numbered `sheet`, that of any table
    /// there.
    pub(crate) fn has_column(
        &self,
        table: Option<&str>,
        sheet: Option<usize>,
        column: &str,
    ) -> bool {
        let column = caseless_key(column);
        if let Some(table) = table {
            let columns = self.columns.get(&caseless_key(table));
            return columns.is_some_and(|(_, columns)| columns.contains(&column));
        }
        let mut tables = self.columns.values();
        tables.any(|(of, columns)| {
            sheet.is_none_or(|sheet| sheet == *of) && columns.contains(&column)
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.global.is_empty() && self.columns.is_empty() && !self.local.values().any(|goes| *goes)
    }

    /// Whether `name` is that of one of the Workbook that goes.
    pub(crate) fn has_global(&self, name: &str) -> bool {
        self.global.contains(&caseless_key(name))
    }

    /// Whether `name` is that of one that goes, for a text of the Sheet
    /// numbered `sheet`; without it, whether it can be.
    pub(crate) fn has(&self, name: &str, sheet: Option<usize>) -> bool {
        let key = caseless_key(name);
        let global = self.global.contains(&key);
        let range = match sheet {
            Some(sheet) => (key.clone(), sheet)..=(key, sheet),
            None => (key.clone(), 0)..=(key, usize::MAX),
        };
        let mut local = self.local.range(range).map(|(_, goes)| *goes);
        match sheet {
            Some(_) => local.next().unwrap_or(global),
            None => global || local.any(|goes| goes),
        }
    }
}

impl Renames {
    /// The estimated bytes of one, from `old` to `new`.
    pub(crate) fn estimate(old: &str, new: &str) -> usize {
        old.len() + new.len() + 128
    }

    pub(crate) fn push(&mut self, old: &str, new: &str) {
        self.add(old, Now::Named(new.to_owned()));
    }

    /// Removes the Sheet `old`, numbered `sheet`.
    pub(crate) fn remove(&mut self, old: &str, sheet: usize) {
        self.add(old, Now::Gone(sheet));
    }

    fn add(&mut self, old: &str, new: Now<String>) {
        let places = self.old.entry(caseless_key(old)).or_default();
        places.push(self.new.len());
        self.new.push(new);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.new.is_empty()
    }

    /// How many there are.
    pub(crate) fn len(&self) -> usize {
        self.new.len()
    }

    /// What the Sheet that was `name` after the first `known` ones is now;
    /// `None` if no later one changed it.
    pub(crate) fn now(&self, name: &str, known: usize) -> Option<Now<&str>> {
        let mut found = None;
        let mut known = known;
        let mut key = caseless_key(name);
        while let Some(places) = self.old.get(&key)
            && let Some(&at) = places.iter().find(|&&at| at >= known)
            && let Some(new) = self.new.get(at)
        {
            let new = match new {
                Now::Named(new) => new.as_str(),
                Now::Gone(sheet) => return Some(Now::Gone(*sheet)),
            };
            found = Some(Now::Named(new));
            key = caseless_key(new);
            known = at + 1;
        }
        found
    }

    /// The new name of the Sheet that was `name` in the file, if it is there
    /// under another one.
    pub(crate) fn new_name(&self, name: &str) -> Option<&str> {
        self.name_after(name, 0)
    }

    /// The same for the Sheet that was `name` after the first `known` ones.
    pub(crate) fn name_after(&self, name: &str, known: usize) -> Option<&str> {
        match self.now(name, known)? {
            Now::Named(new) => Some(new),
            Now::Gone(_) => None,
        }
    }

    /// The number of the Sheet that was `name` after the first `known` ones,
    /// also a removed one; `None` if there is none.
    pub(crate) fn number(&self, name: &str, known: usize) -> Option<usize> {
        let name = match self.now(name, known) {
            Some(Now::Gone(sheet)) => return Some(sheet),
            Some(Now::Named(new)) => new,
            None => name,
        };
        // Most have the case of the Sheet, and this is quicker.
        let same = self.sheets.iter().find(|(_, sheet)| sheet == name);
        let caseless = || {
            let mut sheets = self.sheets.iter();
            sheets.find(|(_, sheet)| same_caseless(sheet, name))
        };
        same.or_else(caseless).map(|(number, _)| *number)
    }

    /// The numbers of the Sheets from `first` to `last`, or of `first` alone,
    /// cited after the first `known` ones, that are there in the end.
    pub(crate) fn numbers(&self, first: &str, last: Option<&str>, known: usize) -> Vec<usize> {
        let Some(from) = self.number(first, known) else {
            return Vec::new();
        };
        let Some(to) = last.map_or(Some(from), |last| self.number(last, known)) else {
            return Vec::new();
        };
        let between = from.min(to)..=from.max(to);
        let numbers = self.sheets.iter().map(|(number, _)| *number);
        numbers.filter(|number| between.contains(number)).collect()
    }

    /// The Sheet in the place of the removed one that was `name` after the
    /// first `known` ones: the next, or the last of all.
    pub(crate) fn near(&self, name: &str, known: usize) -> Option<&str> {
        let Some(Now::Gone(gone)) = self.now(name, known) else {
            return None;
        };
        let next = self.sheets.iter().find(|(number, _)| *number > gone);
        next.or(self.sheets.last()).map(|(_, name)| name.as_str())
    }

    /// What becomes of the Sheets from `first` to `last`, or of `first` alone,
    /// cited after the first `known` ones. As in Excel, a range that starts or
    /// ends at a removed Sheet has those left between them, also one alone
    /// (`remove-sheets.xlsx`).
    pub(crate) fn cited(
        &self,
        first: &str,
        last: Option<&str>,
        known: usize,
    ) -> Cited<(String, Option<String>)> {
        let new_first = self.now(first, known);
        let new_last = last.and_then(|last| self.now(last, known));
        let ends = match (new_first, new_last) {
            (None, None) => return Cited::Same,
            (Some(Now::Gone(_)), _) | (_, Some(Now::Gone(_))) => {
                let last = last.and_then(|last| self.number(last, known));
                self.number(first, known).zip(last)
            }
            _ => {
                let name = |new, old: &str| match new {
                    Some(Now::Named(new)) => str::to_owned(new),
                    _ => old.to_owned(),
                };
                let last = last.map(|last| name(new_last, last));
                return Cited::New((name(new_first, first), last));
            }
        };
        let Some((from, to)) = ends else {
            return Cited::Gone;
        };
        let between = from.min(to)..=from.max(to);
        let mut left = self.sheets.iter().filter(|(at, _)| between.contains(at));
        let Some((_, low)) = left.next() else {
            return Cited::Gone;
        };
        let (first, last) = match left.next_back() {
            None => (low, None),
            Some((_, high)) if from <= to => (low, Some(high)),
            Some((_, high)) => (high, Some(low)),
        };
        Cited::New((first.clone(), last.cloned()))
    }

    /// Whether `text` has an old name, or one that goes, anywhere, also as a
    /// part of a word.
    pub(crate) fn is_mentioned(&self, text: &str) -> bool {
        let text = caseless_key(&text.replace("''", "'"));
        let local = self.gone_names.local.iter();
        let local = local.filter(|(_, goes)| **goes).map(|((name, _), _)| name);
        let mut names = self.old.keys().chain(&self.gone_names.global).chain(local);
        names.any(|name| text.contains(name.as_str()))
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
        assert_eq!(renames.now("a", 0), Some(Now::Named("D")));
        assert_eq!(renames.now("C", 0), Some(Now::Named("a")));
        assert_eq!(renames.now("E", 0), None);
        // Given between them.
        assert_eq!(renames.now("B", 1), Some(Now::Named("D")));
        assert_eq!(renames.now("A", 2), None);
        assert_eq!(renames.now("B", 3), None);
        assert!(renames.is_mentioned("'xC'!A1"));
        assert!(!renames.is_mentioned("E1"));
    }

    #[test]
    fn a_range_of_sheets_keeps_those_left() {
        let mut renames = Renames::default();
        // One, Two, Three, Four, Five.
        renames.push("two", "Deux");
        renames.remove("One", 0);
        renames.remove("Five", 4);
        renames.push("Four", "One");
        renames.sheets = [(1, "Deux"), (2, "Three"), (3, "One"), (5, "Five")]
            .map(|(at, name)| (at, name.to_owned()))
            .into();
        let new = |first: &str, last: Option<&str>| {
            Cited::New((first.to_owned(), last.map(str::to_owned)))
        };
        assert_eq!(
            renames.cited("One", Some("Five"), 0),
            new("Deux", Some("One"))
        );
        assert_eq!(
            renames.cited("Five", Some("Three"), 0),
            new("One", Some("Three"))
        );
        assert_eq!(renames.cited("ONE", Some("Two"), 0), new("Deux", None));
        assert_eq!(renames.cited("One", Some("One"), 0), Cited::Gone);
        assert_eq!(renames.cited("One", None, 0), Cited::Gone);
        assert_eq!(renames.cited("One", Some("None"), 0), Cited::Gone);
        assert_eq!(renames.cited("Three", Some("Three"), 0), Cited::Same);
        // Given after the changes, they are the new ones.
        assert_eq!(renames.cited("One", Some("Five"), 4), Cited::Same);
    }

    #[test]
    fn a_name_of_a_sheet_hides_that_of_the_workbook() {
        let mut names = GoneNames::default();
        names.push("Total", None, true);
        names.push("total", Some(1), false);
        names.push("Own", Some(1), true);
        names.push("Kept", None, false);
        for (name, sheet, gone) in [
            ("TOTAL", Some(0), true),
            ("total", Some(1), false),
            ("total", None, true),
            ("own", Some(1), true),
            ("own", Some(0), false),
            ("own", None, true),
            ("kept", None, false),
        ] {
            assert_eq!(names.has(name, sheet), gone, "{name} {sheet:?}");
        }
    }
}
