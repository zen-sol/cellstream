//! Spec §12: `stats_alloc` for the flatness of the memory (spec §10).
//! Writing and reading a Worksheet four times as long needs no more live
//! memory, but for what spec §10.1 declares: the tables of the CFB
//! container that the xls Reader keeps from `open`, in proportion to the
//! file.
//!
//! The allocator counts every thread of the test binary: this file has one
//! test only, so that no other test allocates while it measures.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::alloc::System;
use std::fs::File;
use std::io::{Seek, SeekFrom};

use cellstream::{CellInput, Format, ReadOptions, Reader, Style, Value, WriteOptions, Writer};
use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// The rows of the short Worksheet; the long one has four times as many,
/// within the 65,536 rows of xls.
const SHORT: u32 = 10_000;
const LONG: u32 = 4 * SHORT;

/// What the peak of the long Worksheet may exceed that of the short one
/// by: the growth of a `Vec` that doubles, such as the offsets of the
/// `DBCell` records of an xls Sheet ([MS-XLS] 2.4.144 Index: 4 bytes every
/// 32 rows, bounded by the grid).
const SLACK: i128 = 16 * 1024;

/// The bytes allocated and not yet freed. A realloc counts its growth as
/// allocated, its shrinking as freed.
fn live() -> i128 {
    let stats = GLOBAL.stats();
    i128::try_from(stats.bytes_allocated).unwrap()
        - i128::try_from(stats.bytes_deallocated).unwrap()
}

/// The highest live memory above where it started.
struct Peak {
    start: i128,
    peak: i128,
}

impl Peak {
    fn start() -> Self {
        Self {
            start: live(),
            peak: 0,
        }
    }

    fn sample(&mut self) {
        self.peak = self.peak.max(live() - self.start);
    }
}

/// The text of the Cell in `row`: a few strings repeated, as in a real
/// Worksheet, so that the Shared Strings Table stays small.
fn label(row: u32) -> String {
    format!("label {}", row % 50)
}

/// Writes `rows` rows of `format` to a temporary file, sampling the live
/// memory after each row; gives the file and the peak of the writing.
fn write(format: Format, rows: u32) -> (File, i128) {
    let file = tempfile::tempfile().unwrap();
    let mut peak = Peak::start();
    let mut writer = Writer::create(file, format, WriteOptions::default()).unwrap();
    let mut style = Style::default();
    style.font.bold = Some(true);
    let bold = writer.add_style(style).unwrap();
    writer.start_sheet("Data", &[(0, 20.0)]).unwrap();
    for row in 0..rows {
        let text = label(row);
        let formula = format!("=A{}*2", row + 1);
        let cells = [
            (0, CellInput::new(Value::Number(f64::from(row)))),
            (1, CellInput::new(text.as_str()).with_style(bold)),
            (2, CellInput::new(Value::Bool(row % 2 == 0))),
            (
                3,
                CellInput::new(Value::Number(f64::from(row) * 2.0)).with_formula(&formula),
            ),
        ];
        writer.add_row(row, cells, None).unwrap();
        peak.sample();
    }
    let mut file = writer.finish().unwrap();
    peak.sample();
    file.seek(SeekFrom::Start(0)).unwrap();
    (file, peak.peak)
}

/// Reads every row of `file`, sampling the live memory after each row;
/// gives the peak of the reading.
fn read(file: File, rows: u32) -> i128 {
    let mut peak = Peak::start();
    let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut read = 0;
    while let Some(row) = reader.next_row().unwrap() {
        assert_eq!(row.cells().count(), 4);
        read += 1;
        peak.sample();
    }
    assert_eq!(read, rows);
    drop(reader);
    peak.sample();
    peak.peak
}

/// The bytes of `file`.
fn len(file: &File) -> i128 {
    i128::from(file.metadata().unwrap().len())
}

#[test]
fn the_live_memory_does_not_grow_with_the_rows() {
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
        let (short, short_write) = write(format, SHORT);
        let (long, long_write) = write(format, LONG);
        assert!(
            long_write <= short_write + SLACK,
            "{format:?}, writing: {short_write} bytes for {SHORT} rows, {long_write} for {LONG}"
        );
        // Spec §10.1: the cfb crate keeps the FAT and the chains of the
        // sectors in memory, about 2.6% of the file.
        let container = if format == Format::Xls {
            (len(&long) - len(&short)) / 32
        } else {
            0
        };
        let short_read = read(short, SHORT);
        let long_read = read(long, LONG);
        assert!(
            long_read <= short_read + container + SLACK,
            "{format:?}, reading: {short_read} bytes for {SHORT} rows, {long_read} for {LONG}"
        );
    }
}
