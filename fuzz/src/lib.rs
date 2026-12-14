//! What every fuzz target shares (spec §12): an allocator that keeps the
//! peak of the live memory, and the read of a whole Workbook that touches
//! every Value.
//!
//! The allocator counts each block at its cost in glibc malloc, as
//! `crates/cellstream/tests/budget_ceiling.rs` does: the bytes asked plus an
//! 8-byte header, rounded up to 16, at least 32. libFuzzer's own memory,
//! the input included, is not Rust's and is not counted.

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::io::{Read, Seek};
use std::sync::atomic::{AtomicUsize, Ordering};

use cellstream::{MIN_MEMORY_BUDGET, Reader, Result};

/// The Memory Budget of every target: the smallest.
pub const BUDGET: usize = MIN_MEMORY_BUDGET;

/// What a Reader may hold past its budget, for the structures outside it of
/// spec §10.1; kept after the first campaign (#523, 8.16).
const TOLERANCE: usize = 4 * 1024 * 1024;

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

/// Opens a Reader with `open` and reads all of it: an `Err` is fine, a panic
/// is a crash, and so is a peak of the live memory past the budget plus the
/// tolerance.
pub fn check<R: Read + Seek>(open: impl FnOnce() -> Result<Reader<R>>) {
    within_budget(|| {
        let _ = open().and_then(|mut reader| read_all(&mut reader));
    });
}

/// Runs `run`: a peak of the live memory past the budget plus the tolerance
/// is a crash.
pub fn within_budget(run: impl FnOnce()) {
    let start = LIVE.load(Ordering::Relaxed);
    PEAK.store(start, Ordering::Relaxed);
    run();
    let peak = PEAK.load(Ordering::Relaxed) - start;
    assert!(
        peak <= BUDGET + TOLERANCE,
        "a peak of {peak} bytes, past {BUDGET} + {TOLERANCE}"
    );
}

/// Everything the Reader gives: the Document Properties, then for each
/// Sheet its column widths, each Cell with its Value, Formula and Style, and
/// its merged ranges.
fn read_all<R: Read + Seek>(reader: &mut Reader<R>) -> Result<()> {
    black_box(reader.properties()?);
    // The Row borrows the Reader: its Styles are asked once it is gone.
    let mut styles = Vec::new();
    for at in 0..reader.sheets()?.len() {
        reader.select_sheet(at)?;
        black_box(reader.column_widths()?);
        loop {
            {
                let Some(row) = reader.next_row()? else {
                    break;
                };
                styles.clear();
                for (column, cell) in row.cells() {
                    black_box((column, cell.value(), cell.formula()));
                    styles.push(cell.style());
                }
            }
            for &style in &styles {
                black_box(reader.style(style));
            }
        }
        black_box(reader.merged_ranges()?);
    }
    Ok(())
}
