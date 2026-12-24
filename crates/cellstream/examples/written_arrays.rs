//! The array Formulas of cellstream that Excel recalculates and saves again
//! (`make-fixtures.ps1 -Only written-arrays`): `written-arrays` in xlsx, xls
//! and ods, with each kind and range, each Cached Result the wrong 99.
//!
//! `cargo run --example written_arrays -- <folder>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use std::path::Path;

use cellstream::{ArrayKind, CellInput, CellRange, Result, WriteOptions, create_path};

/// (column in row 1, Formula, kind, range); without a range the array is the
/// Cell.
type Array = (u16, &'static str, ArrayKind, Option<&'static str>);

const ARRAYS: [Array; 5] = [
    (2, "=SUM(A1:A3*A1:A3)", ArrayKind::Classic, None),
    (4, "=A1:A3*2", ArrayKind::Classic, Some("E1:E3")),
    (6, "=A1:A3*3", ArrayKind::Dynamic, Some("G1:G3")),
    (8, "=TRANSPOSE(A1:A3)", ArrayKind::Classic, Some("I1:K1")),
    (12, "=A1:A3*2", ArrayKind::Dynamic, None),
];

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: written_arrays <folder>");
    };
    for extension in ["xlsx", "xls", "ods"] {
        let path = Path::new(folder).join(format!("written-arrays.{extension}"));
        let mut writer = create_path(path, WriteOptions::default())?;
        writer.start_sheet("arrays", &[])?;
        for (row, value) in (0..).zip([3.0, 1.0, 2.0]) {
            let mut cells = vec![(0, CellInput::new(value))];
            for (column, formula, kind, range) in ARRAYS {
                let range: Option<CellRange> = range.map(str::parse).transpose()?;
                if row == 0 {
                    let mut input = CellInput::new(99.0)
                        .with_formula(formula)
                        .with_array_kind(kind);
                    if let Some(range) = range {
                        input = input.with_array_range(range);
                    }
                    cells.push((column, input));
                }
                // The other Cells of the range: their Cached Results.
                if let Some(range) = range {
                    for other in range.first_column()..=range.last_column() {
                        if (row, other) != (0, column) && row <= range.last_row() {
                            cells.push((other, CellInput::new(99.0)));
                        }
                    }
                }
            }
            cells.sort_by_key(|&(column, _)| column);
            writer.add_row(row, cells, None)?;
        }
        writer.finish()?;
    }
    Ok(())
}
