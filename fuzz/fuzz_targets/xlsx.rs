//! The Reader on any input, seeded with xlsx files (spec §12): the format is
//! detected from the content, as for a file of unknown origin.
#![no_main]

use std::io::Cursor;

use cellstream::{ReadOptions, Reader};
use cellstream_fuzz::{BUDGET, check};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let options = ReadOptions::default().memory_budget(BUDGET);
    check(|| Reader::open(Cursor::new(data), options));
});
