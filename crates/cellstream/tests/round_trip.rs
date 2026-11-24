//! The round trip of spec §12 for each File Format: what cellstream writes
//! reads back alike, but for the losses that `normalize_for` declares.

#[path = "common/round_trip.rs"]
mod round_trip;

use cellstream::Format;
use proptest::prelude::*;

// Spec §5.1, precision: the last microsecond of 9999 still reads back as a
// DateTime, at the precision of its serial, not as the Number of 10000-01-01.
#[test]
fn the_last_date_time_reads_back_as_a_date_time() {
    let last = round_trip::last_date_time();
    let result = round_trip::check(Format::Xlsx, &round_trip::one_cell(last));
    assert!(result.is_ok(), "{result:?}");
}

proptest! {
    // Spec §12, round trip: an xlsx written by cellstream reads back as it
    // was written, but for the losses that `normalize_for` declares (§5.1,
    // §9.1).
    #[test]
    fn xlsx_reads_back_what_it_wrote(workbook in round_trip::workbook()) {
        round_trip::check(Format::Xlsx, &workbook)?;
    }
}
