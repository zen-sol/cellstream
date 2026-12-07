//! The decompiler of the Ptg tokens of xls on any `CellParsedFormula`
//! (spec §12): `cce`, then `rgce` and its `RgbExtra`.
#![no_main]

use cellstream_fuzz::within_budget;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    within_budget(|| cellstream::fuzz::rgce(data));
});
