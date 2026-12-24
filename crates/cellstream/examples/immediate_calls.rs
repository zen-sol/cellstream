//! The xlsx of cellstream that Excel recalculates for the `immediate-calls`
//! fixture (`make-fixtures.ps1`): the Cells of the input xlsx, each Formula
//! with the wrong Cached Result 99.
//!
//! `cargo run --example immediate_calls -- <typed.xlsx> <written.xlsx>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use cellstream::{CellInput, ReadOptions, WriteOptions, create_path, open_path};

fn main() -> cellstream::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [typed, written] = args.as_slice() else {
        panic!("usage: immediate_calls <typed.xlsx> <written.xlsx>");
    };
    let mut reader = open_path(typed, ReadOptions::default())?;
    let sheets: Vec<String> = reader
        .sheets()?
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let mut writer = create_path(written, WriteOptions::default())?;
    for (at, name) in sheets.iter().enumerate() {
        writer.start_sheet(name, &[])?;
        reader.select_sheet(at)?;
        while let Some(row) = reader.next_row()? {
            let cells: Vec<_> = row
                .cells()
                .map(|(column, cell)| (column, cell.value().clone(), cell.formula()))
                .collect();
            let inputs = cells.iter().map(|(column, value, formula)| {
                let input = match formula {
                    Some(formula) => CellInput::new(99.0).with_formula(formula),
                    None => CellInput::new(value.clone()),
                };
                (*column, input)
            });
            writer.add_row(row.index(), inputs, None)?;
        }
    }
    writer.finish()?;
    Ok(())
}
