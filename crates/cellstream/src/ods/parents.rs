//! The chain of `style:parent-style-name` that the cell styles and the
//! column styles of an ods share (ODF 1.4 Part 3 §19.510; spec §9.3).

use std::collections::BTreeSet;

/// The names of a style and of its parents, nearest first. The chain stops
/// at a parent that `parent_of` does not give, or that it has already met
/// (spec §9.3, user decision in 6.11): A→B→A gives A, B.
pub(super) struct Parents<'a, F> {
    start: Option<&'a str>,
    last: Option<&'a str>,
    met: BTreeSet<&'a str>,
    parent_of: F,
    again: Option<&'a str>,
}

impl<'a, F: FnMut(&'a str) -> Option<&'a str>> Parents<'a, F> {
    /// The chain from `name`, where `parent_of` gives the parent of a style.
    pub(super) fn new(name: &'a str, parent_of: F) -> Self {
        Self {
            start: Some(name),
            last: None,
            met: BTreeSet::new(),
            parent_of,
            again: None,
        }
    }

    /// The parent met again that ended the chain, once the chain has
    /// ended on it.
    pub(super) fn again(&self) -> Option<&'a str> {
        self.again
    }
}

impl<'a, F: FnMut(&'a str) -> Option<&'a str>> Iterator for Parents<'a, F> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let name = if let Some(start) = self.start.take() {
            start
        } else {
            let parent = (self.parent_of)(self.last?)?;
            if self.met.contains(parent) {
                self.again = Some(parent);
                self.last = None;
                return None;
            }
            parent
        };
        self.met.insert(name);
        self.last = Some(name);
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn chain<'a>(
        parents: &'a BTreeMap<&str, &str>,
        name: &'a str,
    ) -> (Vec<&'a str>, Option<&'a str>) {
        let mut chain = Parents::new(name, |name| parents.get(name).copied());
        let names = chain.by_ref().collect();
        (names, chain.again())
    }

    // Spec §9.3 (user decision in 6.11): the chain stops at a parent that
    // does not exist or that it has already met.
    #[test]
    fn chains_stop_at_a_missing_parent_or_at_one_met_again() {
        let parents = BTreeMap::from([("A", "B"), ("B", "C"), ("X", "Y"), ("Y", "X"), ("S", "S")]);
        assert_eq!(chain(&parents, "A"), (vec!["A", "B", "C"], None));
        assert_eq!(chain(&parents, "C"), (vec!["C"], None));
        assert_eq!(chain(&parents, "X"), (vec!["X", "Y"], Some("X")));
        assert_eq!(chain(&parents, "Y"), (vec!["Y", "X"], Some("Y")));
        assert_eq!(chain(&parents, "S"), (vec!["S"], Some("S")));
    }

    // Spec §9.3 (user decision in 6.11): a caller that stops early has met
    // no cycle, even if the next parent would close one.
    #[test]
    fn a_chain_left_early_has_no_cycle() {
        let parents = BTreeMap::from([("X", "Y"), ("Y", "X")]);
        let mut chain = Parents::new("X", |name| parents.get(name).copied());
        assert_eq!(chain.find(|name| *name == "Y"), Some("Y"));
        assert_eq!(chain.again(), None);
    }
}
