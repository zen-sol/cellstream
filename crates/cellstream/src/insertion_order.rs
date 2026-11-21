//! Keys in the order they were first added, each with a value: the shape of
//! the Sheets that Formulas cite (spec §5.2) and of the `XTI` of xls (§9.2).
//! The caller counts the bytes in the Memory Budget, because it knows what
//! an entry costs.

use std::collections::BTreeMap;

/// Distinct keys in order of first insertion, each with a value, found by
/// key in logarithmic time.
#[derive(Debug)]
pub(crate) struct InsertionOrder<K, V> {
    indices: BTreeMap<K, usize>,
    entries: Vec<(K, V)>,
}

impl<K, V> Default for InsertionOrder<K, V> {
    fn default() -> Self {
        Self {
            indices: BTreeMap::new(),
            entries: Vec::new(),
        }
    }
}

impl<K: Ord + Clone, V> InsertionOrder<K, V> {
    /// The position of `key` in the order of insertion.
    pub(crate) fn index(&self, key: &K) -> Option<usize> {
        self.indices.get(key).copied()
    }

    /// Adds `key` at the end, or keeps the existing entry; its position.
    pub(crate) fn insert(&mut self, key: K, value: V) -> usize {
        if let Some(index) = self.index(&key) {
            return index;
        }
        let index = self.entries.len();
        self.indices.insert(key.clone(), index);
        self.entries.push((key, value));
        index
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries in order of insertion.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &(K, V)> {
        self.entries.iter()
    }

    /// Removes the entries from the `len`-th on and gives them back, so the
    /// caller can release their bytes.
    pub(crate) fn truncate(&mut self, len: usize) -> Vec<(K, V)> {
        let removed: Vec<(K, V)> = self.entries.drain(len.min(self.entries.len())..).collect();
        for (key, _) in &removed {
            self.indices.remove(key);
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_keep_their_first_position() {
        let mut order = InsertionOrder::default();
        assert_eq!(order.insert("b", 1), 0);
        assert_eq!(order.insert("a", 2), 1);
        assert_eq!(order.insert("b", 3), 0);
        assert_eq!(order.iter().next(), Some(&("b", 1)));
        assert_eq!(order.len(), 2);
        let keys: Vec<&str> = order.iter().map(|(key, _)| *key).collect();
        assert_eq!(keys, ["b", "a"]);
    }

    #[test]
    fn truncate_forgets_the_last_keys() {
        let mut order = InsertionOrder::default();
        order.insert("a", ());
        order.insert("b", ());
        order.insert("c", ());
        assert_eq!(order.truncate(1), [("b", ()), ("c", ())]);
        assert_eq!(order.index(&"b"), None);
        assert_eq!(order.insert("c", ()), 1);
        assert_eq!(order.truncate(5), []);
        assert!(!order.is_empty());
    }
}
