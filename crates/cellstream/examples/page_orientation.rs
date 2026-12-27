//! A landscape Sheet of cellstream in an ods, for the PDF that LibreOffice
//! prints of it (`scripts/page_orientation_probes.py`).
//!
//! `cargo run --example page_orientation -- <folder>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use std::path::Path;

use cellstream::{CellInput, PageOrientation, Result, SheetOptions, WriteOptions, create_path};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: page_orientation <folder>");
    };
    let path = Path::new(folder).join("written.ods");
    let mut writer = create_path(path, WriteOptions::default())?;
    let options = SheetOptions::default().page_orientation(PageOrientation::Landscape);
    writer.start_sheet("landscape", options)?;
    writer.add_row(0, [(0, CellInput::new(1.0))], None)?;
    writer.finish()?;
    Ok(())
}
