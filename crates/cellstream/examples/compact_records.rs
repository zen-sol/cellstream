//! The compact Cell records of cellstream that Excel opens and saves again
//! (`make-fixtures.ps1 -Only compact-records`).
//!
//! `cargo run --example compact_records -- <folder>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use std::path::Path;

#[path = "common/compact_records.rs"]
mod compact_records;

fn main() -> cellstream::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: compact_records <folder>");
    };
    compact_records::write(Path::new(folder))
}
