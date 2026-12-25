//! The csv Reader on any input (spec §12): the first byte chooses the
//! CsvOptions, the rest is the csv.
#![no_main]

use std::io::Cursor;

use cellstream::{CsvOptions, DateOrder, ReadOptions, Reader};
use cellstream_fuzz::{BUDGET, check};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&byte, csv)) = data.split_first() else {
        return;
    };
    let options = ReadOptions::default()
        .memory_budget(BUDGET)
        .csv(options(byte));
    check(|| Reader::open_csv(Cursor::new(csv), options));
});

/// The options of `byte`, a bit each: `infer_types`, two bits for the
/// encoding, `;` as the delimiter instead of the one recognised, `,` as the
/// decimal separator, the local dates and thousands.
fn options(byte: u8) -> CsvOptions {
    let encoding = ["UTF-8", "UTF-16LE", "UTF-16BE", "windows-1252"][usize::from(byte >> 1 & 3)];
    let mut options = CsvOptions::default()
        .infer_types(byte & 1 != 0)
        .encoding(encoding);
    if byte & 8 != 0 {
        options = options.delimiter(';');
    }
    if byte & 16 != 0 {
        options = options.decimal_separator(',');
    }
    if byte & 32 != 0 {
        options = options
            .date_order(DateOrder::DayMonthYear, '/')
            .thousands_separator('\u{a0}');
    }
    options
}
