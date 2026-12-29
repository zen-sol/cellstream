//! The xlsx Editor on any input (spec §12): [`cellstream_fuzz::editor`].
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| cellstream_fuzz::editor::edit(data));
