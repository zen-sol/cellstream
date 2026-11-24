//! Where the test files are: the Excel fixtures and the files of a folder
//! tree, shared by the integration tests (spec §12).

use std::path::{Path, PathBuf};

/// The smallest Memory Budget the Reader accepts (spec §10.1).
pub(crate) const SMALLEST_BUDGET: usize = 1024 * 1024;

/// The fixture `name` of `tests/files/excel`; the folder itself for "".
pub(crate) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/files/excel")
        .join(name)
}

/// The files under `dir` with one of `extensions`, in any case, at any
/// depth, sorted.
pub(crate) fn files(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}
