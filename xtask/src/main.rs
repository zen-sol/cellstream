//! Service scripts of cellstream, run with `cargo xtask <command>`.
//!
//! - `corpus fetch`: downloads the files of `corpus/manifest.toml` missing
//!   from `corpus/files/` and checks their sha256 (spec §12).

mod corpus;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // xtask/ sits at the root of the workspace.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../corpus");
    let result = match args.as_slice() {
        ["corpus", "fetch"] => corpus::fetch_command(&root),
        _ => Err("usage: cargo xtask corpus fetch".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
