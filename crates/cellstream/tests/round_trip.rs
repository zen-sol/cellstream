//! The round trip of spec §12 for each File Format: what cellstream writes
//! reads back alike, but for the losses that `normalize_for` declares.

#[path = "common/round_trip.rs"]
mod round_trip;

use std::collections::BTreeMap;
use std::io::Cursor;

use cellstream::{
    CellInput, EditOptions, Editor, ErrorKind, Format, ReadOptions, Reader, SaveOptions, Value,
    WriteOptions, Writer,
};
use proptest::prelude::*;

const FORMATS: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];

/// A piece of a csv, or the text of one of its fields.
fn csv_piece() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "", "a", "b", ",", "\"", "\r", "\n", " ", ";", "sep=", "sep=;", "=1",
    ])
}

/// The fields of `file` that are not empty, by row and column.
fn csv_fields(file: &[u8]) -> cellstream::Result<BTreeMap<(u32, u16), String>> {
    let options = ReadOptions::default().format(Format::Csv);
    let mut reader = Reader::open(Cursor::new(file), options)?;
    let mut fields = BTreeMap::new();
    while let Some(row) = reader.next_row()? {
        for (column, cell) in row.cells() {
            if let cellstream::Value::String(text) = cell.value() {
                fields.insert((row.index(), column), text.to_owned());
            }
        }
    }
    Ok(fields)
}

// Spec §5.1, precision: the last microsecond of 9999 still reads back as a
// DateTime, at the precision of its serial, not as the Number of 10000-01-01.
#[test]
fn the_last_date_time_reads_back_as_a_date_time() {
    for format in FORMATS {
        let last = round_trip::last_date_time();
        let result = round_trip::check(format, &round_trip::one_cell(last));
        assert!(result.is_ok(), "{format:?}: {result:?}");
    }
}

// Spec §5.2 (#807): a Formula received shorter than 8,192 characters and
// written longer is refused at its Cell, and the Writer goes on.
#[test]
fn a_formula_written_too_long_is_refused_at_its_cell() {
    let grown = format!("=4E17{}", "+4E17".repeat(439));
    for format in [Format::Xlsx, Format::Ods] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        let input = CellInput::new(Value::Empty).with_formula(&grown);
        let error = writer.add_row(3, [(4, input)], None).unwrap_err();
        assert_eq!(
            error.kind(),
            ErrorKind::LimitExceeded,
            "{format:?}: {error}"
        );
        assert_eq!(error.location().sheet(), Some("Data"));
        assert_eq!(error.location().row(), Some(3));
        assert_eq!(error.location().column(), Some(4));
        assert!(writer.finish().is_ok(), "{format:?}");
    }
}

// Spec §5.2 (#807): the 8,192 characters of xlsx are those before the
// `_xHHHH_` escape, as Excel counts them.
#[test]
fn a_formula_too_long_only_once_escaped_is_written_and_read_back() {
    // `_x0041_` goes in `<f>` as `_x005F_x0041_`: 1,152 of them add 6,912.
    let constant = format!("\"{}\"", "_x0041_".repeat(36));
    let text = format!("={}&\"{}\"", vec![constant; 32].join("&"), "a".repeat(30));
    assert_eq!(text.len(), 1 + 8_192);
    let mut workbook = round_trip::one_cell(round_trip::Owned::Empty);
    for sheet in &mut workbook.sheets {
        for cell in sheet.cells.values_mut() {
            cell.formula = Some(round_trip::Formula {
                text: text.clone(),
                canonical: text.clone(),
                array: None,
            });
        }
    }
    let result = round_trip::check(Format::Xlsx, &workbook);
    assert!(result.is_ok(), "{result:?}");
}

// Spec §5.3, §9.0: an Empty Cell whose Style holds only the defaults of the
// Workbook is not a present Cell, like one that was never written.
#[test]
fn an_empty_cell_with_a_default_style_reads_like_no_cell() {
    for format in FORMATS {
        let mut workbook = round_trip::one_cell(round_trip::Owned::Empty);
        let mut style = cellstream::Style::default();
        style.font.bold = Some(false);
        style.locked = Some(true);
        for sheet in &mut workbook.sheets {
            for cell in sheet.cells.values_mut() {
                cell.style = Some(style.clone());
            }
        }
        let result = round_trip::check(format, &workbook);
        assert!(result.is_ok(), "{format:?}: {result:?}");
    }
}

// Spec §5.2 (#203): what Excel refuses to call, no Writer writes.
#[test]
fn what_excel_cannot_call_at_once_is_refused() {
    for format in FORMATS {
        for formula in [
            "=SUM(1)(1)",
            "=ABS(1)(1)",
            "=LOG10(1)(1)",
            "='S1'!SUM(1)",
            "=1(1)",
            "=\"a\"(1)",
            "={1,2}(1)",
            "=LAMBDA(x,x) (1)",
        ] {
            let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
            writer.start_sheet("S1", &[]).unwrap();
            let input = CellInput::new(Value::Empty).with_formula(formula);
            let error = writer.add_row(0, [(0, input)], None).unwrap_err();
            assert_eq!(
                error.kind(),
                ErrorKind::InvalidValue,
                "{format:?} {formula}"
            );
        }
    }
}

// Spec §9.3, §12: a Bool in a Formula reads back as the call `TRUE()`
// through ods, whichever of the pair it is, and xlsx and xls keep the
// call.
#[test]
fn a_bool_in_a_formula_reads_back_as_a_call_through_ods() {
    for (from, to) in [
        (Format::Xlsx, Format::Ods),
        (Format::Ods, Format::Xlsx),
        (Format::Xls, Format::Ods),
        (Format::Ods, Format::Xls),
    ] {
        let mut workbook = round_trip::one_cell(round_trip::Owned::Bool(true));
        for sheet in &mut workbook.sheets {
            for cell in sheet.cells.values_mut() {
                cell.formula = Some(round_trip::Formula {
                    text: "=true".to_owned(),
                    canonical: "=TRUE()".to_owned(),
                    array: None,
                });
            }
        }
        let result = round_trip::check_cross(from, to, &workbook);
        assert!(result.is_ok(), "{from:?} → {to:?}: {result:?}");
    }
}

proptest! {
    // Spec §12, round trip: an xlsx written by cellstream reads back as it
    // was written, but for the losses that `normalize_for` declares: Values
    // (§5.1, §9.1), Styles (§5.3), Formulas with their Cached Result (§5.2),
    // Sheets, column widths (§5.4), merged ranges (§5.5) and Document
    // Properties (§5.6).
    #[test]
    fn xlsx_reads_back_what_it_wrote(workbook in round_trip::workbook(Format::Xlsx)) {
        round_trip::check(Format::Xlsx, &workbook)?;
    }

    // Spec §12, round trip: the same for xls (§9.2), with its grid of
    // 65,536 × 256, its font sizes in twips, its palette of 56 colours and
    // its Formulas: BIFF8 functions only, read back without spaces, with the
    // ranges turned around and the Sheet's own name.
    #[test]
    fn xls_reads_back_what_it_wrote(workbook in round_trip::workbook(Format::Xls)) {
        round_trip::check(Format::Xls, &workbook)?;
    }

    // Spec §12, round trip: the same for ods (§9.3): any date of the model,
    // the subnormal Numbers, only the 7 codes of §5.1 and the characters of
    // XML 1.0; the text reads back with LF for CR LF and CR, and an Error
    // Value with the Formula of its code.
    #[test]
    fn ods_reads_back_what_it_wrote(workbook in round_trip::workbook(Format::Ods)) {
        round_trip::check(Format::Ods, &workbook)?;
    }

    // Spec §12, round trip of Editing (§9.6): what the Editor changes in an
    // xlsx reads back changed, and the rest as it was.
    #[test]
    fn xlsx_reads_back_what_the_editor_changed(
        workbook in round_trip::workbook(Format::Xlsx),
        edits in round_trip::workbook(Format::Xlsx),
    ) {
        round_trip::check_edited(Format::Xlsx, &workbook, &edits)?;
    }

    // Spec §9.6: a Sheet takes any other name and then its own again.
    #[test]
    fn xlsx_cites_a_sheet_by_its_new_name(workbook in round_trip::workbook(Format::Xlsx)) {
        round_trip::check_renamed(Format::Xlsx, &workbook)?;
    }

    // Spec §9.6: the same for ods.
    #[test]
    fn ods_cites_a_sheet_by_its_new_name(workbook in round_trip::workbook(Format::Ods)) {
        round_trip::check_renamed(Format::Ods, &workbook)?;
    }

    // Spec §9.6: the same for xls.
    #[test]
    fn xls_cites_a_sheet_by_its_new_name(workbook in round_trip::workbook(Format::Xls)) {
        round_trip::check_renamed(Format::Xls, &workbook)?;
    }

    // Spec §9.6: the Sheets left are as they were.
    #[test]
    fn xlsx_loses_a_sheet_and_nothing_else(workbook in round_trip::workbook(Format::Xlsx)) {
        round_trip::check_removed(Format::Xlsx, &workbook)?;
    }

    // The same for ods.
    #[test]
    fn ods_loses_a_sheet_and_nothing_else(workbook in round_trip::workbook(Format::Ods)) {
        round_trip::check_removed(Format::Ods, &workbook)?;
    }

    // The same for xls, where the Cached Results stay.
    #[test]
    fn xls_loses_a_sheet_and_nothing_else(workbook in round_trip::workbook(Format::Xls)) {
        round_trip::check_removed(Format::Xls, &workbook)?;
    }

    #[test]
    fn ods_reads_back_what_the_editor_changed(
        workbook in round_trip::workbook(Format::Ods),
        edits in round_trip::workbook(Format::Ods),
    ) {
        round_trip::check_edited(Format::Ods, &workbook, &edits)?;
    }

    // The same for xls, whose Cells without a Formula keep their Values.
    #[test]
    fn xls_reads_back_what_the_editor_changed(
        workbook in round_trip::workbook(Format::Xls),
        edits in round_trip::workbook(Format::Xls),
    ) {
        round_trip::check_edited(Format::Xls, &workbook, &edits)?;
    }

    // The same for csv, on any file of its delimiters, enclosures, line ends
    // and `sep=` lines, well formed or not.
    #[test]
    fn csv_reads_back_what_the_editor_changed(
        file in prop::collection::vec(csv_piece(), 0..30),
        edits in prop::collection::vec(((0..6_u32, 0..4_u16), csv_piece()), 0..8),
        rows in prop::collection::vec(prop::collection::btree_map(0..4_u16, csv_piece(), 0..3), 0..3),
    ) {
        let file = file.concat();
        // A file the Reader refuses is not one to compare.
        let Ok(mut expected) = csv_fields(file.as_bytes()) else {
            return Ok(());
        };
        let options = EditOptions::default().format(Format::Csv);
        let mut editor = Editor::open(Cursor::new(file.as_bytes()), options).unwrap();
        for (at, text) in edits {
            editor.set_cell(at.0, at.1, CellInput::new(text)).unwrap();
            if text.is_empty() {
                expected.remove(&at);
            } else {
                expected.insert(at, text.to_owned());
            }
        }
        // D27: after the last row with a field that is not empty.
        let next = expected.keys().next_back().map_or(0, |&(row, _)| row + 1);
        for (row, fields) in (next..).zip(rows) {
            let cells = fields.iter().map(|(&at, &text)| (at, CellInput::new(text)));
            editor.append_row(cells).unwrap();
            let fields = fields.into_iter().filter(|(_, text)| !text.is_empty());
            expected.extend(fields.map(|(at, text)| ((row, at), text.to_owned())));
        }
        let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
        let read = csv_fields(&saved).unwrap();
        prop_assert_eq!(read, expected, "saved {:?}", String::from_utf8_lossy(&saved));
    }

    // Spec §12, the cross-format matrix: an xls read back and written as
    // xlsx keeps what xls kept and loses what xlsx loses. The Workbooks are
    // those of xls, within the limits of both File Formats.
    #[test]
    fn xls_reads_back_through_xlsx(workbook in round_trip::workbook(Format::Xls)) {
        round_trip::check_cross(Format::Xls, Format::Xlsx, &workbook)?;
    }

    // Spec §12, the cross-format matrix: the same from xlsx to xls.
    #[test]
    fn xlsx_reads_back_through_xls(workbook in round_trip::workbook(Format::Xls)) {
        round_trip::check_cross(Format::Xlsx, Format::Xls, &workbook)?;
    }

    // Spec §12, the cross-format matrix: an ods read back and written as
    // xlsx keeps what ods kept and loses what xlsx loses. The Workbooks are
    // within the limits of both: dates from 1900, no subnormal Numbers,
    // the 7 codes of §5.1 and the characters of XML 1.0.
    #[test]
    fn ods_reads_back_through_xlsx(workbook in round_trip::pair(Format::Ods, Format::Xlsx)) {
        round_trip::check_cross(Format::Ods, Format::Xlsx, &workbook)?;
    }

    // Spec §12, the cross-format matrix: the same from xlsx to ods, which
    // reads again what xlsx normalized: a Style without the defaults of
    // Excel, a Value retyped by its Number Format.
    #[test]
    fn xlsx_reads_back_through_ods(workbook in round_trip::pair(Format::Xlsx, Format::Ods)) {
        round_trip::check_cross(Format::Xlsx, Format::Ods, &workbook)?;
    }

    // Spec §12, the cross-format matrix: an ods read back and written as
    // xls, within the limits of both: the grid, the palette and the
    // functions of BIFF8, dates from 1900 and the 7 codes of §5.1.
    #[test]
    fn ods_reads_back_through_xls(workbook in round_trip::pair(Format::Ods, Format::Xls)) {
        round_trip::check_cross(Format::Ods, Format::Xls, &workbook)?;
    }

    // Spec §12, the diagonal of the matrix: a Workbook read back and
    // written again in the same File Format reads back alike, so the
    // losses of `normalize_for` happen once.
    #[test]
    fn xlsx_reads_back_through_xlsx(workbook in round_trip::workbook(Format::Xlsx)) {
        round_trip::check_cross(Format::Xlsx, Format::Xlsx, &workbook)?;
    }

    // Spec §12, the diagonal of the matrix: the same for xls.
    #[test]
    fn xls_reads_back_through_xls(workbook in round_trip::workbook(Format::Xls)) {
        round_trip::check_cross(Format::Xls, Format::Xls, &workbook)?;
    }

    // Spec §12, the diagonal of the matrix: the same for ods.
    #[test]
    fn ods_reads_back_through_ods(workbook in round_trip::workbook(Format::Ods)) {
        round_trip::check_cross(Format::Ods, Format::Ods, &workbook)?;
    }

    // Spec §12, the diagonal of the matrix: the same for the csv, read with
    // Type Inference: one Sheet, the Values alone, a String that has the
    // form of another Value read back as that Value (§9.4).
    #[test]
    fn csv_reads_back_through_csv(workbook in round_trip::workbook(Format::Csv)) {
        round_trip::check_cross(Format::Csv, Format::Csv, &workbook)?;
    }

    // Spec §12, the cross-format matrix: the pairs with the csv, one Sheet
    // within the limits of both. To the csv, the Values alone; from the
    // csv, the Values its Type Inference reads (§9.4).
    #[test]
    fn xlsx_reads_back_through_csv(workbook in round_trip::pair(Format::Xlsx, Format::Csv)) {
        round_trip::check_cross(Format::Xlsx, Format::Csv, &workbook)?;
    }

    #[test]
    fn csv_reads_back_through_xlsx(workbook in round_trip::pair(Format::Csv, Format::Xlsx)) {
        round_trip::check_cross(Format::Csv, Format::Xlsx, &workbook)?;
    }

    #[test]
    fn xls_reads_back_through_csv(workbook in round_trip::pair(Format::Xls, Format::Csv)) {
        round_trip::check_cross(Format::Xls, Format::Csv, &workbook)?;
    }

    #[test]
    fn csv_reads_back_through_xls(workbook in round_trip::pair(Format::Csv, Format::Xls)) {
        round_trip::check_cross(Format::Csv, Format::Xls, &workbook)?;
    }

    #[test]
    fn ods_reads_back_through_csv(workbook in round_trip::pair(Format::Ods, Format::Csv)) {
        round_trip::check_cross(Format::Ods, Format::Csv, &workbook)?;
    }

    #[test]
    fn csv_reads_back_through_ods(workbook in round_trip::pair(Format::Csv, Format::Ods)) {
        round_trip::check_cross(Format::Csv, Format::Ods, &workbook)?;
    }

    // Spec §12, the cross-format matrix: the same from xls to ods.
    #[test]
    fn xls_reads_back_through_ods(workbook in round_trip::pair(Format::Xls, Format::Ods)) {
        round_trip::check_cross(Format::Xls, Format::Ods, &workbook)?;
    }
}
