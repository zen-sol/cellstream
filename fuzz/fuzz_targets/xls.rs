//! The xls Reader on any input, seeded with xls files (spec §12): the format
//! is declared, so that a mutated input always reaches the xls Reader.
#![no_main]

use std::io::Cursor;

use cellstream::{Format, ReadOptions};
use cellstream_fuzz::{BUDGET, check};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let options = ReadOptions::default().memory_budget(BUDGET);
    check(|| cellstream::fuzz::open(Cursor::new(data), Format::Xls, options));
});
