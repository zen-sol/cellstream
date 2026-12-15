//! An allocator that keeps the peak of the live memory at every allocation,
//! each block at its cost in glibc malloc: the bytes asked plus an 8-byte
//! header, rounded up to 16, at least 32. Included with `#[path]` by
//! `tests/budget_ceiling.rs` and by `fuzz/src/lib.rs`, which is outside the
//! workspace; it counts every thread of the binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// The size of the block glibc malloc gives for `size` bytes.
fn block(size: usize) -> usize {
    (size + 8).next_multiple_of(16).max(32)
}

/// `System`, with the blocks it holds counted.
struct Blocks;

impl Blocks {
    fn grow(size: usize) {
        let live = LIVE.fetch_add(block(size), Ordering::Relaxed) + block(size);
        PEAK.fetch_max(live, Ordering::Relaxed);
    }

    fn shrink(size: usize) {
        LIVE.fetch_sub(block(size), Ordering::Relaxed);
    }
}

// SAFETY: every call goes to `System` unchanged; the counters only observe.
unsafe impl GlobalAlloc for Blocks {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            Self::grow(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) };
        Self::shrink(layout.size());
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            Self::grow(new_size);
            Self::shrink(layout.size());
        }
        new
    }
}

#[global_allocator]
static GLOBAL: Blocks = Blocks;

/// The peak of the live memory while `run` runs, above where it started.
pub(crate) fn peak(run: impl FnOnce()) -> usize {
    let start = LIVE.load(Ordering::Relaxed);
    PEAK.store(start, Ordering::Relaxed);
    run();
    PEAK.load(Ordering::Relaxed) - start
}
