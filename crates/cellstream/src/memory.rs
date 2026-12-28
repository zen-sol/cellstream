//! Accounting of the Memory Budget of one Reader or Writer.
//!
//! The structures that grow with the file report a conservative estimate of
//! their memory (allocated capacity plus an estimated overhead per entry).
//! The ones that can spill to disk ask [`MemoryBudget::try_reserve`] and spill
//! on `false`; the others call [`MemoryBudget::reserve`], which fails with
//! [`ErrorKind::MemoryBudgetExceeded`].

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::{Error, ErrorKind, Result};

/// The default Memory Budget: 64 MiB, `64M` in the notation of `memory_limit`.
pub const DEFAULT_MEMORY_BUDGET: usize = 64 * 1024 * 1024;

/// The smallest Memory Budget accepted: 1 MiB.
pub const MIN_MEMORY_BUDGET: usize = 1024 * 1024;

/// The Memory Budget of one Reader or Writer, with what is in use.
#[derive(Debug)]
pub(crate) struct MemoryBudget {
    limit: usize,
    used: usize,
}

impl MemoryBudget {
    /// The most the string store of a Reader holds on its own, whatever the
    /// budget (spec §10.2).
    pub(crate) const STRING_STORE_CAP: usize = 1024 * 1024;

    /// The most the deduplication cache of a Writer holds on its own,
    /// whatever the budget (spec §10.2): more than the store of a Reader,
    /// because a string that is not cached makes the file larger.
    pub(crate) const STRING_CACHE_CAP: usize = 2 * 1024 * 1024;

    /// A budget of `limit` bytes, nothing in use.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if `limit` is below [`MIN_MEMORY_BUDGET`].
    pub(crate) fn new(limit: usize) -> Result<Self> {
        if limit < MIN_MEMORY_BUDGET {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("memory budget of {limit} bytes is below the minimum of 1 MiB"),
            ));
        }
        Ok(Self { limit, used: 0 })
    }

    /// Accounts `bytes` more, if they fit.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if they do not fit; nothing is
    /// accounted.
    pub(crate) fn reserve(&mut self, bytes: usize) -> Result<()> {
        if self.try_reserve(bytes) {
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::MemoryBudgetExceeded,
                format!(
                    "{bytes} more bytes exceed the memory budget of {} bytes ({} in use)",
                    self.limit, self.used
                ),
            ))
        }
    }

    /// Accounts `bytes` more and returns `true` if they fit; otherwise
    /// accounts nothing and returns `false`, so the caller can spill to disk.
    pub(crate) fn try_reserve(&mut self, bytes: usize) -> bool {
        match self.used.checked_add(bytes) {
            Some(used) if used <= self.limit => {
                self.used = used;
                true
            }
            _ => false,
        }
    }

    /// Gives back `bytes` reserved earlier.
    pub(crate) fn release(&mut self, bytes: usize) {
        debug_assert!(bytes <= self.used, "releasing more than reserved");
        self.used = self.used.saturating_sub(bytes);
    }

    /// The bytes in use.
    pub(crate) fn used(&self) -> usize {
        self.used
    }

    /// The limit in bytes.
    pub(crate) fn limit(&self) -> usize {
        self.limit
    }
}

/// The bytes that one structure holds in the Memory Budget, given back
/// together when it is emptied or dropped by its owner.
#[derive(Debug, Default)]
pub(crate) struct Charge(usize);

impl Charge {
    /// Accounts `bytes` more.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if they do not fit; nothing is
    /// accounted.
    pub(crate) fn add(&mut self, budget: &mut MemoryBudget, bytes: usize) -> Result<()> {
        budget.reserve(bytes)?;
        self.0 = self.0.saturating_add(bytes);
        Ok(())
    }

    /// Gives back `bytes` of this charge, at most what it holds.
    pub(crate) fn give_back(&mut self, budget: &mut MemoryBudget, bytes: usize) {
        let bytes = bytes.min(self.0);
        budget.release(bytes);
        self.0 -= bytes;
    }

    /// Gives back everything this charge holds.
    pub(crate) fn clear(&mut self, budget: &mut MemoryBudget) {
        budget.release(self.0);
        self.0 = 0;
    }

    /// The bytes held.
    pub(crate) fn bytes(&self) -> usize {
        self.0
    }

    /// Takes over what `other` holds, which then holds nothing: the buffer
    /// of `other` is done growing and stays accounted here.
    pub(crate) fn absorb(&mut self, other: &mut Charge) {
        self.0 = self.0.saturating_add(std::mem::take(&mut other.0));
    }

    /// Appends `piece` to `buffer`, whose capacity this charge holds: the
    /// capacity grows by doubling, and exactly as accounted.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the grown capacity does not
    /// fit; `buffer` is left as it was.
    pub(crate) fn push_str(
        &mut self,
        buffer: &mut String,
        piece: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.reserve_str(buffer, piece.len(), budget)?;
        buffer.push_str(piece);
        Ok(())
    }

    /// [`push_str`](Self::push_str) on `buffer` as a closure, for the code
    /// that writes a text piece by piece.
    pub(crate) fn pusher<'a>(
        &'a mut self,
        buffer: &'a mut String,
        budget: &'a mut MemoryBudget,
    ) -> impl FnMut(&str) -> Result<()> + 'a {
        move |piece| self.push_str(buffer, piece, budget)
    }

    /// Makes room in `buffer` for `more` bytes, as
    /// [`push_str`](Self::push_str) does for a piece.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the grown capacity does not
    /// fit; `buffer` is left as it was.
    pub(crate) fn reserve_str(
        &mut self,
        buffer: &mut String,
        more: usize,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let need = buffer.len().saturating_add(more);
        let capacity = grown(self.0, need);
        if capacity > self.0 {
            self.add(budget, capacity - self.0)?;
            buffer.reserve_exact(capacity.saturating_sub(buffer.len()));
        }
        Ok(())
    }

    /// Pushes `item` to `buffer`, whose capacity this charge holds: the
    /// capacity grows by doubling, and is accounted before it grows. A
    /// charge above the capacity (a buffer dropped by an error) is used
    /// first.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the grown capacity does not
    /// fit; `buffer` is left as it was.
    pub(crate) fn push<T>(
        &mut self,
        buffer: &mut Vec<T>,
        item: T,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.reserve(buffer, 1, budget)?;
        buffer.push(item);
        Ok(())
    }

    /// Makes room in `buffer` for `more` elements, as
    /// [`push`](Self::push) does for one.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the grown capacity does not
    /// fit; `buffer` is left as it was.
    pub(crate) fn reserve<T>(
        &mut self,
        buffer: &mut Vec<T>,
        more: usize,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let need = buffer.len().saturating_add(more);
        if need > buffer.capacity() {
            let capacity = grown(buffer.capacity(), need);
            let bytes = capacity.saturating_mul(size_of::<T>());
            if bytes > self.0 {
                self.add(budget, bytes - self.0)?;
            }
            buffer.reserve_exact(capacity - buffer.len());
        }
        Ok(())
    }

    /// Inserts `key` with `value` in `map`, whose table this charge holds
    /// with what else it adds: the table doubles when the map is full, and
    /// the growth is accounted before the table grows.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the grown table does not fit;
    /// `map` is left as it was.
    pub(crate) fn insert<K: Eq + Hash, V>(
        &mut self,
        map: &mut HashMap<K, V>,
        key: K,
        value: V,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if map.len() == map.capacity() {
            let new = self.double_table(map.capacity(), size_of::<(K, V)>(), budget)?;
            map.reserve(1);
            debug_assert!(buckets(map.capacity()) <= new);
        }
        map.insert(key, value);
        Ok(())
    }

    /// [`insert`](Self::insert) in a set.
    ///
    /// # Errors
    ///
    /// As [`insert`](Self::insert).
    pub(crate) fn insert_in_set<K: Eq + Hash>(
        &mut self,
        set: &mut HashSet<K>,
        key: K,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if set.len() == set.capacity() {
            let new = self.double_table(set.capacity(), size_of::<K>(), budget)?;
            set.reserve(1);
            debug_assert!(buckets(set.capacity()) <= new);
        }
        set.insert(key);
        Ok(())
    }

    /// Accounts the doubling of a full table with `capacity` and entries of
    /// `entry` bytes; gives the new buckets.
    fn double_table(
        &mut self,
        capacity: usize,
        entry: usize,
        budget: &mut MemoryBudget,
    ) -> Result<usize> {
        let old = buckets(capacity);
        let new = old.saturating_mul(2).max(4);
        let table = |buckets: usize| {
            if buckets == 0 {
                0
            } else {
                table_bytes(buckets, entry)
            }
        };
        self.add(budget, table(new).saturating_sub(table(old)))?;
        Ok(new)
    }
}

/// The buckets of the table of a `HashMap` with `capacity`: a power of two,
/// at most 7/8 full from 8 buckets up (hashbrown, the map of std).
pub(crate) fn buckets(capacity: usize) -> usize {
    match capacity {
        0 => 0,
        1..8 => capacity.saturating_add(1).next_power_of_two(),
        _ => capacity.saturating_mul(8).div_ceil(7).next_power_of_two(),
    }
}

/// The bytes of a `HashMap` table of `buckets` entries of `entry` bytes:
/// an entry and a control byte for each, and 16 more control bytes.
pub(crate) fn table_bytes(buckets: usize, entry: usize) -> usize {
    buckets
        .saturating_mul(entry.saturating_add(1))
        .saturating_add(16)
}

/// `buffer` emptied, with its allocation kept for elements of the same size
/// and another lifetime: the row buffer of a Writer, reused across rows
/// whose Cells borrow from each call, so that wide rows do not allocate
/// and free a large block per row, which fragments the heap of glibc.
pub(crate) fn recycled<T, U>(buffer: Vec<T>) -> Vec<U> {
    // In-place collection keeps the allocation of `buffer`.
    buffer.into_iter().filter_map(|_| None).collect()
}

/// The capacity for `need` elements: `capacity` if it is enough, otherwise
/// double it, at least `need`.
pub(crate) fn grown(capacity: usize, need: usize) -> usize {
    if need <= capacity {
        capacity
    } else {
        need.max(capacity.saturating_mul(2))
    }
}

/// A Memory Budget of [`MIN_MEMORY_BUDGET`](crate::MIN_MEMORY_BUDGET), for
/// the unit tests.
#[cfg(test)]
pub(crate) fn budget() -> MemoryBudget {
    MemoryBudget::new(crate::MIN_MEMORY_BUDGET).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec §10.1: a charge holds what it added and gives it back.
    #[test]
    fn a_charge_gives_back_what_it_holds() {
        let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
        let mut charge = Charge::default();
        charge.add(&mut budget, 100).unwrap();
        charge.add(&mut budget, 50).unwrap();
        charge.give_back(&mut budget, 30);
        assert_eq!((charge.bytes(), budget.used()), (120, 120));
        charge.give_back(&mut budget, 1000);
        assert_eq!((charge.bytes(), budget.used()), (0, 0));
        charge.add(&mut budget, 10).unwrap();
        let error = charge.add(&mut budget, MIN_MEMORY_BUDGET).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(charge.bytes(), 10);
        charge.clear(&mut budget);
        assert_eq!(budget.used(), 0);
    }

    // Spec §10.1: a buffer grows by doubling, as accounted.
    #[test]
    fn a_charged_buffer_doubles() {
        let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
        let mut charge = Charge::default();
        let mut buffer = String::new();
        charge.push_str(&mut buffer, "abc", &mut budget).unwrap();
        assert_eq!(charge.bytes(), 3);
        charge.push_str(&mut buffer, "d", &mut budget).unwrap();
        assert_eq!(charge.bytes(), 6);
        assert!(buffer.capacity() <= 6 && buffer == "abcd");
        assert_eq!(budget.used(), 6);
        assert_eq!(grown(4, 3), 4);
        assert_eq!(grown(4, 5), 8);
        assert_eq!(grown(4, 20), 20);
    }

    #[test]
    fn below_one_mib_is_a_usage_error() {
        let error = MemoryBudget::new(MIN_MEMORY_BUDGET - 1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
        assert!(MemoryBudget::new(MIN_MEMORY_BUDGET).is_ok());
    }

    #[test]
    fn default_is_64_mib() {
        assert_eq!(DEFAULT_MEMORY_BUDGET, 67_108_864);
    }

    #[test]
    fn reserve_up_to_the_limit() {
        let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
        budget.reserve(MIN_MEMORY_BUDGET - 10).unwrap();
        budget.reserve(10).unwrap();
        assert_eq!(budget.used(), budget.limit());
        let error = budget.reserve(1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(budget.used(), budget.limit());
    }

    #[test]
    fn try_reserve_leaves_nothing_on_failure() {
        let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
        assert!(budget.try_reserve(100));
        assert!(!budget.try_reserve(usize::MAX));
        assert_eq!(budget.used(), 100);
    }

    #[test]
    fn release_frees_room() {
        let mut budget = MemoryBudget::new(MIN_MEMORY_BUDGET).unwrap();
        budget.reserve(MIN_MEMORY_BUDGET).unwrap();
        budget.release(MIN_MEMORY_BUDGET / 2);
        assert_eq!(budget.used(), MIN_MEMORY_BUDGET / 2);
        budget.reserve(MIN_MEMORY_BUDGET / 2).unwrap();
    }
}
