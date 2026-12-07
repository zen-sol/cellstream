//! The deduplication cache of the Shared Strings Table of the writers, xlsx
//! and xls (spec §10.2): whole strings as keys, counted in the Memory Budget
//! and never past half of it nor past 4 MiB; then it freezes.
//!
//! The count follows what the allocator holds: each string is a block of
//! glibc malloc, and the table of the map grows by doubling, with the old
//! table and the new one alive together while it grows.

use std::collections::HashMap;

use crate::memory::MemoryBudget;

/// The strings already in the table, with their index.
#[derive(Debug, Default)]
pub(crate) struct StringCache {
    map: HashMap<Box<str>, u32>,
    /// What the cache has accounted in the budget.
    bytes: usize,
    frozen: bool,
}

impl StringCache {
    /// The index of `text`, if the cache holds it.
    pub(crate) fn get(&self, text: &str) -> Option<u32> {
        self.map.get(text).copied()
    }

    /// Caches `text` with `index`, if the budget in use stays within half
    /// of the budget and the cache within [`MemoryBudget::STRINGS_CAP`]
    /// while it grows; otherwise the cache freezes:
    /// the strings already in it stay, no new one goes in.
    pub(crate) fn insert(&mut self, text: &str, index: u32, budget: &mut MemoryBudget) {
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
        self.map.insert(text.into(), index);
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

/// The buckets of the table of a `HashMap` with `capacity`: a power of two,
/// at most 7/8 full from 8 buckets up (hashbrown, the map of std).
fn buckets(capacity: usize) -> usize {
    match capacity {
        0 => 0,
        1..8 => capacity.saturating_add(1).next_power_of_two(),
        _ => capacity.saturating_mul(8).div_ceil(7).next_power_of_two(),
    }
}

/// The block of a table of `buckets`: an entry and a control byte for each,
/// and 16 more control bytes.
fn table_bytes(buckets: usize) -> usize {
    if buckets == 0 {
        return 0;
    }
    block(
        buckets
            .saturating_mul(size_of::<(Box<str>, u32)>() + 1)
            .saturating_add(16),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A string of 1,000 bytes that names `i`.
    fn long(i: u32) -> String {
        format!("{i:06}{}", "z".repeat(994))
    }

    // Spec §10.2: with a large budget the cache still stops at 4 MiB, so
    // writing L costs as much as writing S; then it freezes.
    #[test]
    fn the_cache_freezes_at_four_mib() {
        let mut budget = MemoryBudget::new(MemoryBudget::DEFAULT).unwrap();
        let mut cache = StringCache::default();
        for i in 0..10_000 {
            cache.insert(&long(i), i, &mut budget);
            assert!(budget.used() <= 4 << 20, "used {}", budget.used());
        }
        assert!(cache.is_frozen());
        assert_eq!(cache.get(&long(0)), Some(0));
    }
}
