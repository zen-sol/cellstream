//! Writes the xlsx files of the phase 2 and phase 3 checklists in Excel
//! desktop.
//!
//! ```text
//! cargo run --release --example xlsx_checklist -- <directory>
//! ```
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`.

use std::path::PathBuf;

#[path = "common/formulas.rs"]
mod formulas;
#[path = "common/xlsx_checklist.rs"]
mod xlsx_checklist;

fn main() -> xlsx_checklist::Result {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return Err("usage: xlsx_checklist <directory>".into());
    };
    xlsx_checklist::write_all(&dir)?;
    println!("written to {}", dir.display());
    Ok(())
}
