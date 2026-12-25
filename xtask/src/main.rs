//! Service scripts of cellstream, run with `cargo xtask <command>`.
//!
//! - `corpus fetch`: downloads the files of `corpus/manifest.toml` missing
//!   from `corpus/files/` and checks their sha256 (spec §12);
//! - `corpus pin <owner/repo> [SPDX]`: pins a GitHub repo in the manifest,
//!   with every xlsx, xlsm, xls, ods and csv of its default branch; the license is
//!   needed when GitHub cannot tell it;
//! - `corpus compare`: compares the Values cellstream reads with the csv
//!   export of `LibreOffice` (`CELLSTREAM_SOFFICE`), report in
//!   `target/libreoffice-compare.txt`;
//! - `excel compare <list> [known]`: compares the Values and the Formulas of
//!   the files `scripts/excel.ps1` opened in Excel with the copies Excel
//!   saved, but for the known differences (`scripts/excel-known.txt`);
//! - `libreoffice fixtures [name...]`: converts the xlsx fixtures of
//!   `crates/cellstream/tests/files/excel/` (only the named ones, when
//!   given) into ods in `crates/cellstream/tests/files/libreoffice/` with
//!   `LibreOffice` (`CELLSTREAM_SOFFICE`), an error at the end listing the
//!   files not converted;
//! - `libreoffice written-formulas`: writes the Formulas of the fixtures
//!   `function-names` and `formulas` to ods with cellstream and converts
//!   them into xlsx with `LibreOffice`, in
//!   `crates/cellstream/tests/files/libreoffice/written/`;
//! - `stub --check <extension.so>`: compares the shape of
//!   `crates/cellstream-php/cellstream.stub.php` with the stub that
//!   `cargo php stubs` generates from the built extension (§14), only on
//!   Linux; docblocks, `final` and bodies are left out.

mod corpus;
mod excel;
mod fixtures;
mod libreoffice;
mod soffice;
mod stub;
mod written;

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
        ["corpus", "compare"] => {
            let target = root.join("../target");
            libreoffice::compare_command(
                &root,
                &target.join("libreoffice-compare"),
                &target.join("libreoffice-compare.txt"),
            )
        }
        ["excel", "compare", list] => excel::compare_command(Path::new(list), None),
        ["excel", "compare", list, known] => {
            excel::compare_command(Path::new(list), Some(Path::new(known)))
        }
        ["libreoffice", "fixtures", only @ ..] => {
            let files = root.join("../crates/cellstream/tests/files");
            fixtures::fixtures_command(
                &files.join("excel"),
                &files.join("libreoffice"),
                &root.join("../target/libreoffice-fixtures"),
                only,
            )
        }
        ["stub", "--check", extension] => stub::check_command(
            // Not through corpus/, which scripts/php does not copy to WSL.
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../crates/cellstream-php/cellstream.stub.php"),
            extension,
        ),
        ["libreoffice", "written-formulas"] => {
            let files = root.join("../crates/cellstream/tests/files");
            written::written_formulas_command(
                &files.join("excel"),
                &files.join("libreoffice/written"),
                &root.join("../target/libreoffice-fixtures"),
            )
        }
        _ => Err(
            "usage: cargo xtask corpus fetch | corpus pin <owner/repo> [SPDX] \
                  | corpus compare | excel compare <list> [known] \
                  | libreoffice fixtures [name...] \
                  | libreoffice written-formulas | stub --check <extension.so>"
                .to_owned(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
