//! Array Formulas (spec §5.2, #176) through the public API, in every File
//! Format.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{
    ArrayKind, CellInput, CellRange, ErrorKind, Format, ReadOptions, Reader, Result, Value,
    WriteOptions, Writer,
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

/// Each Cell of the first Sheet of the fixture `name` with a kind, as
/// (row, column, kind, range).
fn arrays_of(name: &str) -> Vec<(u32, u16, ArrayKind, CellRange)> {
    let path = format!("{}/tests/files/excel/{name}", env!("CARGO_MANIFEST_DIR"));
    let file = std::fs::File::open(path).unwrap();
    let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut found = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            assert_eq!(cell.array_kind().is_some(), cell.array_range().is_some());
            if let (Some(kind), Some(range)) = (cell.array_kind(), cell.array_range()) {
                found.push((row.index(), column, kind, range));
            }
        }
    }
    found
}

// Spec §5.2 (#176): only the top left Cell has the kind and the range; in
// xlsx a `cm` that leads to a dynamic array makes it Dynamic.
#[test]
fn an_xlsx_gives_the_kind_and_the_range_of_its_array_formulas() {
    use ArrayKind::{Classic, Dynamic};
    assert_eq!(
        arrays_of("array-kinds.xlsx"),
        [
            (0, 2, Classic, range("C1")),
            (0, 4, Classic, range("E1:E3")),
            (0, 6, Dynamic, range("G1:G3")),
            (0, 8, Dynamic, range("I1")),
            (0, 10, Dynamic, range("K1:L2")),
        ]
    );
}

// Spec §5.2 (#176): xls and ods have only classic array Formulas.
#[test]
fn an_xls_and_an_ods_give_classic_array_formulas() {
    use ArrayKind::Classic;
    for name in ["array-kinds.xls", "array-kinds.ods"] {
        assert_eq!(
            arrays_of(name),
            [
                (0, 2, Classic, range("C1")),
                (0, 4, Classic, range("E1:E3")),
                (0, 6, Classic, range("G1:G3")),
                (0, 8, Classic, range("I1")),
                (0, 10, Classic, range("K1:L2")),
            ],
            "{name}"
        );
    }
}

// Spec §5.2 (#176): what the Writers write is read back; xls and ods have
// only classic array Formulas, and without a range the array is the Cell.
#[test]
fn a_written_array_formula_is_read_back() {
    for format in WORKBOOKS {
        for kind in [ArrayKind::Dynamic, ArrayKind::Classic] {
            let alone = total().with_array_kind(kind);
            for (input, expected) in [
                (alone.clone(), "B3"),
                (alone.with_array_range(range("B3:C5")), "B3:C5"),
            ] {
                let file = std::io::Cursor::new(write_in_b3(format, input).unwrap());
                let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
                reader.select_sheet(0).unwrap();
                let mut found = Vec::new();
                while let Some(row) = reader.next_row().unwrap() {
                    for (column, cell) in row.cells() {
                        if let Some(kind) = cell.array_kind() {
                            found.push((row.index(), column, kind, cell.array_range()));
                        }
                    }
                }
                let kind = if format == Format::Xlsx {
                    kind
                } else {
                    ArrayKind::Classic
                };
                assert_eq!(
                    found,
                    [(2, 1, kind, Some(range(expected)))],
                    "{format:?} {expected}"
                );
            }
        }
    }
}

// Spec §5.2 (10.9): the shapes of `<f>` of `array-kinds-written.xlsx`, which
// Excel opens (README of the fixtures): without `t="array"` no kind.
#[test]
fn each_shape_of_an_xlsx_array_formula_is_read() {
    use ArrayKind::{Classic, Dynamic};
    assert_eq!(
        arrays_of("array-kinds-written.xlsx"),
        [
            (0, 4, Dynamic, range("E1")),
            (0, 6, Dynamic, range("G1:G3")),
            (0, 8, Classic, range("I1:I3")),
            (0, 10, Classic, range("K1")),
        ]
    );
}

/// The Values of rows 1 to 3 of the columns `columns` of the first Sheet of
/// the fixture `name`.
fn values_of(name: &str, columns: &[u16]) -> Vec<Vec<String>> {
    let path = format!("{}/tests/files/excel/{name}", env!("CARGO_MANIFEST_DIR"));
    let file = std::fs::File::open(path).unwrap();
    let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut found = vec![vec![String::new(); 3]; columns.len()];
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            if let Some(at) = columns.iter().position(|&c| c == column) {
                found[at][row.index() as usize] = format!("{:?}", cell.value());
            }
        }
    }
    found
}

// Spec §5.2 (10.9): the array Formulas that cellstream writes, each Cached
// Result 99 (example `written_arrays`), after Excel recalculates and saves
// them again. A dynamic array without a range spills in xlsx and stays in its
// Cell in xls and ods.
#[test]
fn excel_recalculates_the_written_array_formulas() {
    use ArrayKind::{Classic, Dynamic};
    for (name, dynamic, last) in [
        ("written-arrays-resaved.xlsx", Dynamic, "M1:M3"),
        ("written-arrays-resaved.xls", Classic, "M1"),
        ("written-arrays-resaved.ods", Classic, "M1"),
    ] {
        assert_eq!(
            arrays_of(name),
            [
                (0, 2, Classic, range("C1")),
                (0, 4, Classic, range("E1:E3")),
                (0, 6, dynamic, range("G1:G3")),
                (0, 8, Classic, range("I1:K1")),
                (0, 12, dynamic, range(last)),
            ],
            "{name}"
        );
        let numbers = |values: [u8; 3]| values.map(|n| format!("Number({n}.0)")).to_vec();
        assert_eq!(
            values_of(name, &[4, 6]),
            [numbers([6, 2, 4]), numbers([9, 3, 6])],
            "{name}"
        );
        let row_1: Vec<String> = values_of(name, &[2, 8, 9, 10, 12])
            .into_iter()
            .map(|column| column[0].clone())
            .collect();
        assert_eq!(
            row_1,
            [14, 3, 1, 2, 6].map(|n| format!("Number({n}.0)")),
            "{name}"
        );
    }
}

// Spec §5.2 (10.9): a merged range over an array, which the Writers refuse
// (the script writes these). Excel shows the classic arrays widened to the
// merged range (`generation-log-written-arrays.json`) but saves the ranges it
// read; the dynamic one does not spill and is saved as `#SPILL!`.
#[test]
fn a_merged_range_over_an_array_keeps_the_ranges_excel_read() {
    use ArrayKind::{Classic, Dynamic};
    assert_eq!(
        arrays_of("merged-arrays-resaved.xlsx"),
        [
            (0, 4, Classic, range("E1:E3")),
            (0, 6, Classic, range("G1")),
            (0, 8, Dynamic, range("I1")),
        ]
    );
    assert_eq!(
        values_of("merged-arrays-resaved.xlsx", &[8])[0][0],
        "Error(Spill)"
    );
}

/// A Writer whose Sheet has the classic array `=SUM(A1:A3)` in B2:C3, its
/// first row (row 1) written.
fn writer_with_an_array(format: Format) -> Writer<Vec<u8>> {
    let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer.add_row(1, [(1, array("B2:C3"))], None).unwrap();
    writer
}

fn array(cells: &str) -> CellInput<'static> {
    total()
        .with_array_kind(ArrayKind::Classic)
        .with_array_range(range(cells))
}

// Spec §5.2 (user decision, 10.7): a Value in the range of an array is its
// Cached Result, read back without a Formula.
#[test]
fn a_value_in_the_range_of_an_array_is_its_cached_result() {
    let na = Value::Error(cellstream::ErrorValue::Na);
    for format in WORKBOOKS {
        let mut writer = writer_with_an_array(format);
        writer
            .add_row(2, [(1, CellInput::new(na.clone()))], None)
            .unwrap();
        let file = std::io::Cursor::new(writer.finish().unwrap());
        let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        reader.next_row().unwrap().unwrap();
        let row = reader.next_row().unwrap().unwrap();
        let (_, cell) = row.cells().next().unwrap();
        assert_eq!(cell.value(), na, "{format:?}");
        assert!(!cell.has_formula(), "{format:?}");
    }
}

// Spec §5.2 (user decision, 10.7): no second Formula and no other array in
// the range of an array.
#[test]
fn a_formula_or_an_array_on_the_range_of_an_array_is_an_invalid_value() {
    for format in WORKBOOKS {
        for (row, column, input) in [
            // A normal Formula in the range.
            (2, 2, total()),
            // An array that starts in it.
            (2, 1, array("B3:B4")),
            // An array that starts left of it and reaches it.
            (2, 0, array("A3:B3")),
        ] {
            let mut writer = writer_with_an_array(format);
            let error = writer.add_row(row, [(column, input)], None).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?} {column}");
        }
        // In the row of the array itself.
        for input in [total(), array("C2:D2")] {
            let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
            writer.start_sheet("S", &[]).unwrap();
            let error = writer
                .add_row(1, [(1, array("B2:C3")), (2, input)], None)
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?}");
        }
        // Next to the range, and under it.
        let mut writer = writer_with_an_array(format);
        writer.add_row(2, [(3, array("D3:D4"))], None).unwrap();
        writer
            .add_row(3, [(1, total()), (2, total())], None)
            .unwrap();
        writer.finish().unwrap();
    }
}

// Spec §5.2, §5.5 (user decision, 10.7): a merged range and an array do not
// share a Cell, whichever comes first.
#[test]
fn a_merged_range_on_an_array_is_an_invalid_value() {
    for format in WORKBOOKS {
        // Declared before the row of the array, a one-Cell array included.
        for (merged, input) in [
            ("C3:D4", array("B2:C3")),
            ("B2:C2", total().with_array_kind(ArrayKind::Dynamic)),
        ] {
            let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
            writer.start_sheet("S", &[]).unwrap();
            writer.merge_cells(range(merged)).unwrap();
            let error = writer.add_row(1, [(1, input)], None).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?} {merged}");
        }
        // Declared after it.
        let mut writer = writer_with_an_array(format);
        let error = writer.merge_cells(range("C3:D4")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?}");
        writer.merge_cells(range("D3:D4")).unwrap();
        writer.merge_cells(range("B4:C4")).unwrap();
        writer.finish().unwrap();
    }
}

// Spec §8.2: a row refused writes nothing, its arrays included.
#[test]
fn the_arrays_of_a_refused_row_are_not_kept() {
    for format in WORKBOOKS {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        writer
            .add_row(1, [(1, array("B2:C3")), (2, total())], None)
            .unwrap_err();
        writer.merge_cells(range("B3:C3")).unwrap();
        writer.add_row(1, [(2, total())], None).unwrap();
        writer.finish().unwrap();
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
