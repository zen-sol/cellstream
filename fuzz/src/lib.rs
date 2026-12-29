//! What every fuzz target shares (spec §12): an allocator that keeps the
//! peak of the live memory, and the read of a whole Workbook that touches
//! every Value.
//!
//! The allocator is the one of `crates/cellstream/tests/budget_ceiling.rs`,
//! which counts each block at its cost in glibc malloc. libFuzzer's own
//! memory, the input included, is not Rust's and is not counted.

use std::hint::black_box;
use std::io::{Read, Seek};

use cellstream::{ErrorKind, MIN_MEMORY_BUDGET, Reader, Result};

#[path = "../../crates/cellstream/tests/common/blocks.rs"]
mod blocks;

use blocks::peak;

pub mod editor;

/// The Memory Budget of every target: the smallest.
pub const BUDGET: usize = MIN_MEMORY_BUDGET;

/// What a Reader may hold past its budget, for the structures outside it of
/// spec §10.1; kept after the first campaign (#523, 8.16).
const TOLERANCE: usize = 4 * 1024 * 1024;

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
    let peak = peak(run);
    assert!(
        peak <= BUDGET + TOLERANCE,
        "a peak of {peak} bytes, past {BUDGET} + {TOLERANCE}"
    );
}

/// Everything the Reader gives: the Document Properties, the active Sheet and
/// the unread contents, then for each Sheet its column widths, each Cell with its Value,
/// Formula and Style, and its merged ranges.
fn read_all<R: Read + Seek>(reader: &mut Reader<R>) -> Result<()> {
    black_box(reader.properties()?);
    black_box(reader.active_sheet()?);
    // A broken part leaves the Reader usable (spec §6).
    match reader.unread_contents() {
        Err(error) if error.kind() != ErrorKind::Corrupt => return Err(error),
        contents => drop(black_box(contents)),
    }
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
                black_box(reader.style(style)?);
            }
        }
        black_box(reader.merged_ranges()?);
        black_box(reader.frozen_panes()?);
        black_box(reader.page_orientation()?);
    }
    Ok(())
}
