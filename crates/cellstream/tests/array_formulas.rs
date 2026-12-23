//! Array Formulas (spec §5.2, #176) through the public API, in every File
//! Format.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{
    ArrayKind, CellInput, CellRange, ErrorKind, Format, Result, Value, WriteOptions, Writer,
};

const WORKBOOKS: [Format; 3] = [Format::Xls, Format::Xlsx, Format::Ods];

fn range(text: &str) -> CellRange {
    text.parse().unwrap()
}

fn total() -> CellInput<'static> {
    CellInput::new(1.0).with_formula("=SUM(A1:A3)")
}

/// Writes `input` in B3 of a Workbook in `format`.
fn write_in_b3(format: Format, input: CellInput<'_>) -> Result<Vec<u8>> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default())?;
    writer.start_sheet("S", &[])?;
    writer.add_row(2, [(1, input)], None)?;
    writer.finish()
}

// Spec §5.2: the kind and the range are optional data of the Cell; without a
// range the array is the Cell alone.
#[test]
fn a_formula_takes_a_kind_and_a_range_from_its_cell() {
    for format in WORKBOOKS {
        for kind in [ArrayKind::Dynamic, ArrayKind::Classic] {
            let alone = total().with_array_kind(kind);
            for input in [
                alone.clone(),
                alone.clone().with_array_range(range("B3")),
                alone.with_array_range(range("B3:C5")),
            ] {
                assert!(write_in_b3(format, input).is_ok(), "{format:?} {kind:?}");
            }
        }
    }
}

// Spec §5.2 (user decisions, 10.7 and 10.7b): a kind without a Formula and a
// range without a kind are a misuse, not a Formula of another kind.
#[test]
fn a_kind_without_a_formula_and_a_range_without_a_kind_are_usage() {
    let value = CellInput::new(1.0);
    let bad = [
        value.clone().with_array_kind(ArrayKind::Dynamic),
        value.clone().with_array_range(range("B3:B5")),
        total().with_array_range(range("B3:B5")),
        CellInput::new(Value::Empty).with_array_kind(ArrayKind::Classic),
    ];
    for format in WORKBOOKS {
        for input in &bad {
            let error = write_in_b3(format, input.clone()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?} {input:?}");
            assert_eq!(error.location().row(), Some(2));
            assert_eq!(error.location().column(), Some(1));
        }
    }
}

// Spec §5.2 (user decision, 10.7): the range starts at the Cell of the
// Formula.
#[test]
fn a_range_that_starts_at_another_cell_is_an_invalid_value() {
    for format in WORKBOOKS {
        for bad in ["B2:B5", "A3:B3", "C3:C4", "B4", "A1"] {
            let input = total()
                .with_array_kind(ArrayKind::Classic)
                .with_array_range(range(bad));
            let error = write_in_b3(format, input).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?} {bad}");
        }
    }
}

// Spec §5.2 (user decision, 10.7b): the range stays in the grid of the File
// Format.
#[test]
fn a_range_past_the_grid_is_limit_exceeded() {
    for (format, last, past) in [
        (Format::Xls, "B3:IV65536", ["B3:B65537", "B3:IW3"]),
        (Format::Xlsx, "B3:XFD1048576", ["B3:B1048577", "B3:XFE3"]),
        (Format::Ods, "B3:XFD1048576", ["B3:B1048577", "B3:XFE3"]),
    ] {
        let input = |text| {
            total()
                .with_array_kind(ArrayKind::Dynamic)
                .with_array_range(range(text))
        };
        assert!(write_in_b3(format, input(last)).is_ok(), "{format:?}");
        for past in past {
            let error = write_in_b3(format, input(past)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{format:?} {past}");
        }
    }
}

// Spec §9.4: a csv ignores the kind and the range as it ignores the Formula,
// without checking them.
#[test]
fn a_csv_ignores_the_kind_and_the_range() {
    for input in [
        CellInput::new(1.0).with_array_kind(ArrayKind::Dynamic),
        CellInput::new(1.0).with_array_range(range("A1:CRXP4294967296")),
    ] {
        let bytes = write_in_b3(Format::Csv, input).unwrap();
        assert_eq!(bytes, b"\r\n\r\n,1\r\n");
    }
}
