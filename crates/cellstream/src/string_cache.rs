//! The deduplication cache of the Shared Strings Table of the writers, xlsx
//! and xls (spec §10.2): whole strings as keys, counted in the Memory Budget
//! and never past half of it nor past 4 MiB; then it freezes.
//!
//! The count follows what the allocator holds: each string is a block of
//! glibc malloc, and the table of the map grows by doubling, with the old
//! table and the new one alive together while it grows.

use std::collections::HashMap;
use std::io;

use crate::memory::{self, MemoryBudget, buckets};
use crate::{Error, Result};

/// The error of a Shared Strings Table whose temporary file fails.
pub(crate) fn write_failed(source: io::Error) -> Error {
    Error::io(
        "cannot write the shared strings to a temporary file",
        source,
    )
}

/// What a key of the cache is: a String is never taken for a Rich Text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// The String itself.
    Text,
    /// A Rich Text, as the File Format writes it.
    Rich,
}

/// The strings already in the table, with their index. Two entries with the
/// same key do not both fit: the last one stays.
#[derive(Debug, Default)]
pub(crate) struct StringCache {
    map: HashMap<Box<str>, (u32, Entry)>,
    /// What the cache has accounted in the budget.
    bytes: usize,
    frozen: bool,
}

impl StringCache {
    /// The index of `text`, an `entry`, if the cache holds it.
    pub(crate) fn get(&self, text: &str, entry: Entry) -> Option<u32> {
        self.map
            .get(text)
            .filter(|(_, held)| *held == entry)
            .map(|&(index, _)| index)
    }

    /// The index of `text` in a Shared Strings Table of `unique` strings,
    /// referenced `total` times, this one counted: the cached one, or
    /// `unique` once `append` wrote `text` to the table, cached if there is
    /// room.
    ///
    /// # Errors
    ///
    /// The errors of `append`; then `text` is not added.
    pub(crate) fn add(
        &mut self,
        text: &str,
        entry: Entry,
        unique: &mut u32,
        total: &mut u32,
        budget: &mut MemoryBudget,
        append: impl FnOnce() -> Result<()>,
    ) -> Result<u32> {
        *total = total.saturating_add(1);
        if let Some(index) = self.get(text, entry) {
            return Ok(index);
        }
        let index = *unique;
        append()?;
        *unique += 1;
        self.insert(text, entry, index, budget);
        Ok(index)
    }

    /// Caches `text` with `index`, if the budget in use stays within half
    /// of the budget and the cache within [`MemoryBudget::STRINGS_CAP`]
    /// while it grows; otherwise the cache freezes:
    /// the strings already in it stay, no new one goes in.
    pub(crate) fn insert(
        &mut self,
        text: &str,
        entry: Entry,
        index: u32,
        budget: &mut MemoryBudget,
    ) {
        if self.frozen {
            return;
        }
        let table = table_bytes(buckets(self.map.capacity()));
        let grows = self.map.len() == self.map.capacity();
        let new_table = if grows {
            table_bytes(buckets(self.map.capacity()).saturating_mul(2).max(4))
        } else {
            table
        };
        // The old table is accounted already; the new one joins it.
        let peak = block(text.len()).saturating_add(new_table);
        if budget.used().saturating_add(peak) > budget.limit() / 2
            || self.bytes.saturating_add(peak) > MemoryBudget::STRINGS_CAP
            || !budget.try_reserve(peak)
        {
            self.frozen = true;
            return;
        }
        self.map.insert(text.into(), (index, entry));
        debug_assert!(table_bytes(buckets(self.map.capacity())) <= new_table);
        budget.release(table);
        self.bytes = self.bytes + peak - table;
    }

    /// `true` once the cache stopped growing.
    #[cfg(test)]
    pub(crate) fn is_frozen(&self) -> bool {
        self.frozen
    }
}

/// The block glibc malloc gives for `size` bytes: an 8-byte header, rounded
/// up to 16, at least 32.
fn block(size: usize) -> usize {
    size.saturating_add(8).next_multiple_of(16).max(32)
}

/// The block of a table of `buckets`.
fn table_bytes(buckets: usize) -> usize {
    if buckets == 0 {
        return 0;
    }
    let entry = size_of::<(Box<str>, (u32, Entry))>();
    block(memory::table_bytes(buckets, entry))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::string_store::long;

    // Spec §10.2: with a large budget the cache still stops at 4 MiB, so
    // writing L costs as much as writing S; then it freezes.
    #[test]
    fn the_cache_freezes_at_four_mib() {
        let mut budget = MemoryBudget::new(crate::DEFAULT_MEMORY_BUDGET).unwrap();
        let mut cache = StringCache::default();
        for i in 0..10_000 {
            cache.insert(&long(i), Entry::Text, i, &mut budget);
            assert!(
                budget.used() <= MemoryBudget::STRINGS_CAP,
                "used {}",
                budget.used()
            );
        }
        assert!(cache.is_frozen());
        assert_eq!(cache.get(&long(0), Entry::Text), Some(0));
        assert_eq!(cache.get(&long(0), Entry::Rich), None);
    }
}
