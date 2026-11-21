//! The string store of the readers: the strings of the Shared Strings Table
//! of xlsx and xls, read by index (spec §10.2).

use crate::memory::MemoryBudget;
use crate::{Error, ErrorKind, Result};

/// The memory of one string besides its bytes: its end offset.
const ENTRY_OVERHEAD: usize = size_of::<usize>();

/// The strings of a Shared Strings Table, in order: contiguous bytes and the
/// end of each string.
///
/// The capacity of both buffers is accounted in the Memory Budget, and the
/// store grows only while the budget in use stays within half of it, so the
/// Styles, the shared Formula masters and the row buffer always find room
/// (spec §10.2).
#[derive(Debug, Default)]
pub(crate) struct StringStore {
    text: String,
    ends: Vec<usize>,
}

impl StringStore {
    /// An empty store.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Appends `text` and returns its index.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] past `u32::MAX` strings;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the string does not fit within
    /// half of the budget.
    pub(crate) fn push(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<u32> {
        let index = crate::error::fit(self.ends.len(), "shared string index")?;
        self.reserve(text.len(), budget)?;
        self.text.push_str(text);
        self.ends.push(self.text.len());
        Ok(index)
    }

    /// Makes room for one more string of `len` bytes, accounting the new
    /// capacity: doubled, or exact when doubling would pass half of the
    /// budget.
    fn reserve(&mut self, len: usize, budget: &mut MemoryBudget) -> Result<()> {
        let text_need = self.text.len().saturating_add(len);
        let ends_need = self.ends.len().saturating_add(1);
        let text_capacity = self.text.capacity();
        let ends_capacity = self.ends.capacity();
        let more = |text: usize, ends: usize| {
            (text - text_capacity)
                .saturating_add((ends - ends_capacity).saturating_mul(ENTRY_OVERHEAD))
        };
        let fits = |bytes: usize| budget.used().saturating_add(bytes) <= budget.limit() / 2;

        let mut text = grown(text_capacity, text_need);
        let mut ends = grown(ends_capacity, ends_need);
        if !fits(more(text, ends)) {
            text = text_capacity.max(text_need);
            ends = ends_capacity.max(ends_need);
        }
        let bytes = more(text, ends);
        if bytes == 0 {
            return Ok(());
        }
        if !fits(bytes) {
            return Err(Error::new(
                ErrorKind::MemoryBudgetExceeded,
                format!(
                    "the shared strings need {bytes} more bytes past half of the memory budget of {} bytes",
                    budget.limit()
                ),
            ));
        }
        budget.reserve(bytes)?;
        self.text.reserve_exact(text - self.text.len());
        self.ends.reserve_exact(ends - self.ends.len());
        Ok(())
    }

    /// The string at `index`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if no string has that index.
    pub(crate) fn get(&self, index: u32) -> Result<String> {
        let missing = || {
            Error::new(
                ErrorKind::Corrupt,
                format!("shared string {index} does not exist"),
            )
        };
        let i = usize::try_from(index).map_err(|_| missing())?;
        let end = *self.ends.get(i).ok_or_else(missing)?;
        let start = match i.checked_sub(1) {
            Some(previous) => *self.ends.get(previous).ok_or_else(missing)?,
            None => 0,
        };
        self.text
            .get(start..end)
            .map(str::to_owned)
            .ok_or_else(missing)
    }
}

/// The capacity for `need` elements: `capacity` if it is enough, otherwise
/// double it (at least `need`).
fn grown(capacity: usize, need: usize) -> usize {
    if need <= capacity {
        capacity
    } else {
        need.max(capacity.saturating_mul(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryBudget;

    fn budget() -> MemoryBudget {
        MemoryBudget::new(MemoryBudget::MIN).unwrap()
    }

    // Spec §10.2: one store for the strings of xlsx and xls, read by index.
    #[test]
    fn get_returns_each_string_by_its_index() {
        let mut budget = budget();
        let mut store = StringStore::new();
        assert_eq!(store.push("first", &mut budget).unwrap(), 0);
        assert_eq!(store.push("", &mut budget).unwrap(), 1);
        assert_eq!(store.push("città ✓", &mut budget).unwrap(), 2);
        assert_eq!(store.get(2).unwrap(), "città ✓");
        assert_eq!(store.get(0).unwrap(), "first");
        assert_eq!(store.get(1).unwrap(), "");
    }

    // Spec §6: an index past the Shared Strings Table is a malformed file.
    #[test]
    fn an_index_past_the_end_is_corrupt() {
        let mut budget = budget();
        let mut store = StringStore::new();
        assert_eq!(store.get(0).unwrap_err().kind(), ErrorKind::Corrupt);
        store.push("only", &mut budget).unwrap();
        assert_eq!(store.get(1).unwrap_err().kind(), ErrorKind::Corrupt);
        assert_eq!(store.get(u32::MAX).unwrap_err().kind(), ErrorKind::Corrupt);
    }

    // Spec §10.1: the store counts its bytes and an overhead per string.
    #[test]
    fn the_budget_counts_the_bytes_and_an_overhead_per_string() {
        let mut budget = budget();
        let mut store = StringStore::new();
        store.push(&"x".repeat(1000), &mut budget).unwrap();
        assert!(budget.used() >= 1000 + 8, "used {}", budget.used());
        let after_one = budget.used();
        for _ in 0..100 {
            store.push("", &mut budget).unwrap();
        }
        assert!(
            budget.used() >= after_one + 100 * 8,
            "used {}",
            budget.used()
        );
    }

    // Spec §10.2: the strings in RAM never take the budget past half, even
    // when doubling a buffer would.
    #[test]
    fn the_strings_stay_within_half_of_the_budget() {
        let mut budget = budget();
        let mut store = StringStore::new();
        let text = "y".repeat(1000);
        for i in 0..450 {
            assert_eq!(store.push(&text, &mut budget).unwrap(), i);
            assert!(
                budget.used() <= budget.limit() / 2,
                "used {}",
                budget.used()
            );
        }
        assert_eq!(store.get(449).unwrap(), text);
    }
}
