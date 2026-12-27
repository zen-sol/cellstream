//! The frozen panes of cellstream in an ods (`scripts/frozen_panes_probes.py
//! libreoffice`): one Sheet per case.
//!
//! `cargo run --example frozen_panes -- <folder>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use std::path::Path;

use cellstream::{CellInput, Result, SheetOptions, WriteOptions, create_path};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: frozen_panes <folder>");
    };
    let path = Path::new(folder).join("written.ods");
    let mut writer = create_path(path, WriteOptions::default())?;
    for (name, rows, columns) in [("row", 1, 0), ("column", 0, 1), ("both", 2, 3)] {
        let options = SheetOptions::default().frozen_panes(rows, columns);
        writer.start_sheet(name, options)?;
        writer.add_row(0, [(0, CellInput::new(1.0))], None)?;
    }
    writer.finish()?;
    Ok(())
}
