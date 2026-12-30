//! The csv Editor on any input (spec §12): the first byte chooses the
//! CsvOptions, as for the target `csv`, the rest is the csv.
#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if let Some((&byte, csv)) = data.split_first() {
        cellstream_fuzz::editor::edit_csv(csv, cellstream_fuzz::csv_options(byte));
    }
});
