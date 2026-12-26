//! What an encrypted Workbook says of its encryption, before any password
//! (spec §9.5, §12): the `FilePass` record of xls, the `EncryptionInfo`
//! stream of xlsx and the manifest of ods, each on any input.
#![no_main]

use cellstream_fuzz::{BUDGET, within_budget};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    within_budget(|| {
        let _ = cellstream::fuzz::encryption(data, BUDGET);
    });
});
