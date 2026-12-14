//! Writes the xls files of the phase 1 and phase 3 checklists in Excel
//! desktop.
//!
//! ```text
//! cargo run --release --example xls_checklist -- <directory>
//! ```
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`.

use std::path::PathBuf;

#[path = "common/formulas.rs"]
mod formulas;
#[path = "common/xls_checklist.rs"]
mod xls_checklist;
#[expect(dead_code, reason = "only what the xls files share with xlsx")]
#[path = "common/xlsx_checklist.rs"]
mod xlsx_checklist;

fn main() -> xlsx_checklist::Result {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return Err("usage: xls_checklist <directory>".into());
    };
    xls_checklist::write_all(&dir)?;
    println!("written to {}", dir.display());
    Ok(())
}
