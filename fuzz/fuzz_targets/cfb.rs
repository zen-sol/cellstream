//! The Compound File alone, seeded with xls files (spec §12): its streams
//! that the Readers look for, read to the end.
#![no_main]

use cellstream_fuzz::{BUDGET, within_budget};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    within_budget(|| {
        let _ = cellstream::fuzz::compound_file(data, BUDGET);
    });
});
