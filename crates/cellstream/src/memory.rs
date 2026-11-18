//! Accounting of the Memory Budget of one Reader or Writer.
//!
//! The structures that grow with the file report a conservative estimate of
//! their memory (allocated capacity plus an estimated overhead per entry).
//! The ones that can spill to disk ask [`MemoryBudget::try_reserve`] and spill
//! on `false`; the others call [`MemoryBudget::reserve`], which fails with
//! [`ErrorKind::MemoryBudgetExceeded`].

use crate::{Error, ErrorKind, Result};

/// The Memory Budget of one Reader or Writer, with what is in use.
#[derive(Debug)]
pub(crate) struct MemoryBudget {
    limit: usize,
    used: usize,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the File Formats from phase 1")
)]
impl MemoryBudget {
    /// The default budget: 64 MiB, `64M` in the notation of `memory_limit`.
    pub(crate) const DEFAULT: usize = 64 * 1024 * 1024;

    /// The smallest budget accepted: 1 MiB.
    pub(crate) const MIN: usize = 1024 * 1024;

    /// A budget of `limit` bytes, nothing in use.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if `limit` is below [`Self::MIN`].
    pub(crate) fn new(limit: usize) -> Result<Self> {
        if limit < Self::MIN {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn below_one_mib_is_a_usage_error() {
        let error = MemoryBudget::new(MemoryBudget::MIN - 1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
        assert!(MemoryBudget::new(MemoryBudget::MIN).is_ok());
    }

    #[test]
    fn default_is_64_mib() {
        assert_eq!(MemoryBudget::DEFAULT, 67_108_864);
    }

    #[test]
    fn reserve_up_to_the_limit() {
        let mut budget = MemoryBudget::new(MemoryBudget::MIN).unwrap();
        budget.reserve(MemoryBudget::MIN - 10).unwrap();
        budget.reserve(10).unwrap();
        assert_eq!(budget.used(), budget.limit());
        let error = budget.reserve(1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(budget.used(), budget.limit());
    }

    #[test]
    fn try_reserve_leaves_nothing_on_failure() {
        let mut budget = MemoryBudget::new(MemoryBudget::MIN).unwrap();
        assert!(budget.try_reserve(100));
        assert!(!budget.try_reserve(usize::MAX));
        assert_eq!(budget.used(), 100);
    }

    #[test]
    fn release_frees_room() {
        let mut budget = MemoryBudget::new(MemoryBudget::MIN).unwrap();
        budget.reserve(MemoryBudget::MIN).unwrap();
        budget.release(MemoryBudget::MIN / 2);
        assert_eq!(budget.used(), MemoryBudget::MIN / 2);
        budget.reserve(MemoryBudget::MIN / 2).unwrap();
    }
}
