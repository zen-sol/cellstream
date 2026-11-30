//! Writes the ods files of the phase 6 checklist in Excel desktop.
//!
//! ```text
//! cargo run --release --example ods_checklist -- <directory>
//! ```
//!
//! What to look at in each file is in
//! `crates/cellstream/tests/files/excel/README.md`.

use std::path::PathBuf;

#[path = "common/formulas.rs"]
mod formulas;
#[path = "common/ods_checklist.rs"]
mod ods_checklist;
#[expect(dead_code, reason = "only what the ods files share with xlsx")]
#[path = "common/xlsx_checklist.rs"]
mod xlsx_checklist;

fn main() -> xlsx_checklist::Result {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return Err("usage: ods_checklist <directory>".into());
    };
    ods_checklist::write_all(&dir)?;
    println!("written to {}", dir.display());
    Ok(())
}
