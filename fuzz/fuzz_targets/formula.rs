//! The Formula parser on any UTF-8 text (spec §12): parsed, translated as
//! xlsx and ods text and compiled for xls; what parses must parse back to
//! itself from its canonical and its xlsx text.
#![no_main]

use cellstream_fuzz::{BUDGET, within_budget};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    within_budget(|| {
        let _ = cellstream::fuzz::formula(text, BUDGET);
    });
});
