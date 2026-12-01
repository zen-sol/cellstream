//! The global counter of native memory (§10.1): the allocator of the whole
//! extension, so it sees Core, Binding and ext-php-rs alike (§7.2).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use ext_php_rs::prelude::*;

static USAGE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// `System` with the bytes it holds counted.
struct Counting;

impl Counting {
    fn grow(by: usize) {
        let usage = USAGE.fetch_add(by, Ordering::Relaxed) + by;
        PEAK.fetch_max(usage, Ordering::Relaxed);
    }

    fn shrink(by: usize) {
        USAGE.fetch_sub(by, Ordering::Relaxed);
    }
}

// SAFETY: every call goes to `System` unchanged; the counters only observe.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            Self::grow(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let ptr = unsafe { System.alloc_zeroed(layout) };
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
            if new_size > layout.size() {
                Self::grow(new_size - layout.size());
            } else {
                Self::shrink(layout.size() - new_size);
            }
        }
        new
    }
}

/// Adds the functions of this module: `wrap_function!` needs the private
/// types `#[php_function]` generates next to each function.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .function(wrap_function!(memory_usage))
        .function(wrap_function!(memory_peak_usage))
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The bytes of native memory cellstream holds now.
#[php_function]
#[php(name = "CellStream\\memory_usage")]
pub fn memory_usage() -> i64 {
    i64::try_from(USAGE.load(Ordering::Relaxed)).unwrap_or(i64::MAX)
}

/// The most bytes of native memory cellstream has held since it loaded.
#[php_function]
#[php(name = "CellStream\\memory_peak_usage")]
pub fn memory_peak_usage() -> i64 {
    i64::try_from(PEAK.load(Ordering::Relaxed)).unwrap_or(i64::MAX)
}
