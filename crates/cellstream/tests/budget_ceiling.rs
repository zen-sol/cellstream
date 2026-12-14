//! Spec §10.1 and §10.2: what the Memory Budget accounts is what the Writer
//! holds, and the csv Reader with Type Inference (§9.4). The allocator of this binary keeps the peak of the live memory at
//! every allocation, each block at its cost in glibc malloc: the bytes asked
//! plus an 8-byte header, rounded up to 16, at least 32.
//!
//! The allocator counts every thread of the test binary: this file has one
//! test only, so that no other test allocates while it measures.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use cellstream::{
    CellInput, DEFAULT_MEMORY_BUDGET, ErrorKind, Format, MIN_MEMORY_BUDGET, Value, WriteOptions,
    Writer,
};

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

const MIB: usize = 1024 * 1024;

/// What a Writer holds outside the budget, of fixed size (spec §10.1): the
/// deflate compressor, the buffers of the sink and of the temporary files.
const FIXED: usize = MIB;

/// The peak of the live memory while `write` runs, above where it started.
fn peak(write: impl FnOnce()) -> usize {
    let start = LIVE.load(Ordering::Relaxed);
    PEAK.store(start, Ordering::Relaxed);
    write();
    PEAK.load(Ordering::Relaxed) - start
}

/// Writes `rows` rows of 20 distinct Strings with a budget of `budget`.
fn distinct_strings(format: Format, budget: usize, rows: u32) {
    let file = tempfile::tempfile().unwrap();
    let options = WriteOptions::default().memory_budget(budget);
    let mut writer = Writer::create(file, format, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..rows {
        let texts: Vec<String> = (0..20).map(|column| format!("{row}:{column}")).collect();
        let cells = (0..)
            .zip(&texts)
            .map(|(column, text)| (column, CellInput::new(Value::String(text))));
        writer.add_row(row, cells, None).unwrap();
    }
    writer.finish().unwrap();
}

/// Writes 4 rows of `columns` Numbers with a budget of `budget`; gives the
/// kind of the error that stopped it, if any.
fn wide_rows(format: Format, budget: usize, columns: u16) -> Option<ErrorKind> {
    let file = tempfile::tempfile().unwrap();
    let options = WriteOptions::default().memory_budget(budget);
    let mut writer = Writer::create(file, format, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..4 {
        let cells = (0..columns).map(|column| {
            (
                column,
                CellInput::new(Value::Number(f64::from(column) + 0.5)),
            )
        });
        if let Err(error) = writer.add_row(row, cells, None) {
            return Some(error.kind());
        }
    }
    writer.finish().err().map(|error| error.kind())
}

#[test]
fn the_writer_holds_what_the_budget_accounts() {
    // Spec §10.1: the row buffer is in the budget, so a row as wide as the
    // grid either fits the smallest budget or stops the Writer.
    let budget = MIN_MEMORY_BUDGET;
    for (format, columns) in [
        (Format::Xlsx, 16_384),
        (Format::Ods, 16_384),
        (Format::Xls, 256),
        (Format::Csv, 16_384),
    ] {
        let mut error = None;
        let peak = peak(|| error = wide_rows(format, budget, columns));
        assert!(
            matches!(error, None | Some(ErrorKind::MemoryBudgetExceeded)),
            "{format:?}: {error:?}"
        );
        assert!(peak <= budget + FIXED, "{format:?}: {peak} bytes");
    }
    // Spec §10.2: the deduplication cache, here the only structure that
    // grows, never goes past half of the budget nor past 4 MiB.
    for (budget, cache) in [(4 * MIB, 2 * MIB), (DEFAULT_MEMORY_BUDGET, 4 * MIB)] {
        for format in [Format::Xlsx, Format::Xls] {
            let peak = peak(|| distinct_strings(format, budget, 20_000));
            assert!(
                peak <= cache + FIXED,
                "{format:?}: {peak} bytes with a cache of at most {cache}"
            );
        }
    }
    // Spec §10.1 (#523 8.17 R76): the row buffer of the csv Writer is
    // counted before it grows, the bytes in the encoding and the text that
    // a WHATWG encoding reads back included: a String of 900 KB in UTF-32
    // (3.6 MB of bytes) or in Shift_JIS stops the Writer within the budget.
    let long = "表".repeat(300_000);
    for encoding in ["UTF-8", "UTF-32LE", "Shift_JIS"] {
        let mut error = None;
        let peak = peak(|| error = long_csv_row(encoding, budget, &long));
        assert!(
            matches!(error, None | Some(ErrorKind::MemoryBudgetExceeded)),
            "{encoding}: {error:?}"
        );
        assert!(peak <= budget + FIXED, "{encoding}: {peak} bytes");
    }
    // Spec §9.4 (#523 8.17 R77): a field is in the budget of the Reader, and
    // Type Inference copies none outside it: an Error Value is looked up as
    // it is, a Number with `,` copied within the budget.
    // The field takes 4 MiB, and 2 MiB more while it doubles: a copy of it
    // would go past budget + FIXED.
    let budget = 6 * MIB;
    for (field, decimal_separator) in [
        (format!("#{}", "A".repeat(4_000_000)), '.'),
        (format!("1,{}", "0".repeat(4_000_000)), ','),
    ] {
        let mut error = None;
        let peak = peak(|| error = inferred_csv(&field, decimal_separator, budget));
        assert!(
            matches!(error, None | Some(ErrorKind::MemoryBudgetExceeded)),
            "{decimal_separator}: {error:?}"
        );
        assert!(peak <= budget + FIXED, "{decimal_separator}: {peak} bytes");
    }
}

/// Reads a csv of one `field` with Type Inference and `decimal_separator`
/// with a budget of `budget`; gives the kind of the error that stopped it,
/// if any.
fn inferred_csv(field: &str, decimal_separator: char, budget: usize) -> Option<ErrorKind> {
    let csv = cellstream::CsvOptions::default()
        .infer_types(true)
        .decimal_separator(decimal_separator)
        .delimiter(';');
    let options = cellstream::ReadOptions::default()
        .memory_budget(budget)
        .csv(csv);
    let read = || -> cellstream::Result<()> {
        let mut reader = cellstream::csv::Reader::open(field.as_bytes(), options)?;
        reader.select_sheet(0)?;
        while reader.next_row()?.is_some() {}
        Ok(())
    };
    read().err().map(|error| error.kind())
}

/// Writes a csv of one row with `text` in `encoding` with a budget of
/// `budget`; gives the kind of the error that stopped it, if any.
fn long_csv_row(encoding: &str, budget: usize, text: &str) -> Option<ErrorKind> {
    let csv = cellstream::CsvOptions::default().encoding(encoding);
    let options = WriteOptions::default().memory_budget(budget).csv(csv);
    let mut writer = Writer::create(std::io::sink(), Format::Csv, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [(0, CellInput::new(Value::String(text)))];
    match writer.add_row(0, cells, None) {
        Ok(()) => writer.finish().err().map(|error| error.kind()),
        Err(error) => Some(error.kind()),
    }
}
