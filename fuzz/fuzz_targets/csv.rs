//! The csv Reader on any input (spec §12): the first byte chooses the
//! CsvOptions, the rest is the csv.
#![no_main]

use std::io::Cursor;

use cellstream::{ReadOptions, Reader};
use cellstream_fuzz::{BUDGET, check, csv_options};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&byte, csv)) = data.split_first() else {
        return;
    };
    let options = ReadOptions::default()
        .memory_budget(BUDGET)
        .csv(csv_options(byte));
    check(|| Reader::open_csv(Cursor::new(csv), options));
});
