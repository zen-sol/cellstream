//! Service scripts of cellstream, run with `cargo xtask <command>`.
//!
//! - `corpus fetch`: downloads the files of `corpus/manifest.toml` missing
//!   from `corpus/files/` and checks their sha256 (spec §12);
//! - `corpus pin <owner/repo> [SPDX]`: pins a GitHub repo in the manifest,
//!   with every xlsx, xlsm and xls of its default branch; the license is
//!   needed when GitHub cannot tell it.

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
        ["corpus", "pin", repo] => corpus::pin_command(&root, repo, None),
        ["corpus", "pin", repo, license] => corpus::pin_command(&root, repo, Some(license)),
        _ => Err("usage: cargo xtask corpus fetch | corpus pin <owner/repo> [SPDX]".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
