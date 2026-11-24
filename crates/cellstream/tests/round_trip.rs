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

// Spec §5.3, §9.0: an Empty Cell whose Style holds only the defaults of the
// Workbook is not a present Cell, like one that was never written.
#[test]
fn an_empty_cell_with_a_default_style_reads_like_no_cell() {
    let mut workbook = round_trip::one_cell(round_trip::Owned::Empty);
    let mut style = cellstream::Style::default();
    style.font.bold = Some(false);
    style.locked = Some(true);
    for sheet in &mut workbook.sheets {
        for cell in sheet.cells.values_mut() {
            cell.style = Some(style.clone());
        }
    }
    let result = round_trip::check(Format::Xlsx, &workbook);
    assert!(result.is_ok(), "{result:?}");
}

proptest! {
    // Spec §12, round trip: an xlsx written by cellstream reads back as it
    // was written, but for the losses that `normalize_for` declares: Values
    // (§5.1, §9.1), Styles (§5.3), Formulas with their Cached Result (§5.2),
    // Sheets, column widths (§5.4), merged ranges (§5.5) and Document
    // Properties (§5.6).
    #[test]
    fn xlsx_reads_back_what_it_wrote(workbook in round_trip::workbook()) {
        round_trip::check(Format::Xlsx, &workbook)?;
    }
}
