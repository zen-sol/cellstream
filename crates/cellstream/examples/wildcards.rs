//! Criteria with wildcards in an ods of cellstream (`make-fixtures.ps1 -Only
//! wildcards`): `COUNTIF` and `MATCH` of `Ind*`, each Cached Result the wrong
//! 99, which Excel recalculates.
//!
//! `cargo run --example wildcards -- <folder>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use std::path::Path;

use cellstream::{CellInput, Result, WriteOptions, create_path};

const NAMES: [&str; 6] = ["Germany", "India", "Italy", "Indonesia", "France", "Spain"];
const FORMULAS: [&str; 2] = [r#"=COUNTIF(A2:A7,"Ind*")"#, r#"=MATCH("Ind*",A2:A7,0)"#];

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: wildcards <folder>");
    };
    let path = Path::new(folder).join("wildcards-written.ods");
    let mut writer = create_path(path, WriteOptions::default())?;
    writer.start_sheet("wildcards", &[])?;
    let formulas = (2..).zip(FORMULAS.map(|formula| CellInput::new(99.0).with_formula(formula)));
    let first = [(0, CellInput::new("country"))];
    writer.add_row(0, first.into_iter().chain(formulas), None)?;
    for (row, name) in (1..).zip(NAMES) {
        writer.add_row(row, [(0, CellInput::new(name))], None)?;
    }
    writer.finish()?;
    Ok(())
}
