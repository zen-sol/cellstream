//! Spec §12: the second pass with the smallest Memory Budget (1 MiB, spec
//! §10.1). Every fixture and every file of the corpus reads as with the
//! default budget, or stops with `MemoryBudgetExceeded` after the same
//! facts: a smaller budget never changes what is read, nor turns into
//! another error.
#![expect(clippy::panic, reason = "a test crate: a failure is a failing test")]

use std::path::{Path, PathBuf};

use cellstream::{ErrorKind, ReadOptions};

#[path = "common/dump.rs"]
mod dump;

/// The smallest budget the Reader accepts (spec §10.1).
const SMALLEST: usize = 1024 * 1024;

/// The facts of the Workbook at `path` read with `options`, and the kind
/// of the error that stopped them, if any.
fn facts(path: &Path, options: ReadOptions) -> (Vec<String>, Option<ErrorKind>) {
    let mut lines = Vec::new();
    let result = dump::dump(path, options, |line| lines.push(line));
    (lines, result.err().map(|error| error.kind()))
}

/// Fails unless the Workbook at `path` reads with the smallest budget as
/// with the default one, or stops with `MemoryBudgetExceeded` after a
/// prefix of the same facts. Gives whether it read to the end.
fn reads_the_same(path: &Path) -> bool {
    let (default, default_error) = facts(path, ReadOptions::default());
    let (small, small_error) = facts(path, ReadOptions::default().memory_budget(SMALLEST));
    let name = path.display();
    if small_error == Some(ErrorKind::MemoryBudgetExceeded)
        && default_error != Some(ErrorKind::MemoryBudgetExceeded)
    {
        assert!(
            default.starts_with(&small),
            "{name}: the facts before MemoryBudgetExceeded differ"
        );
        return false;
    }
    assert_eq!(small_error, default_error, "{name}");
    if let Some(at) = default.iter().zip(&small).position(|(a, b)| a != b) {
        panic!("{name}: {} became {}", default[at], small[at]);
    }
    assert_eq!(small.len(), default.len(), "{name}");
    true
}

/// The files under `dir` with one of `extensions`, at any depth.
fn files(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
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

#[test]
fn the_fixtures_read_the_same_with_the_smallest_budget() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/excel");
    let fixtures = files(&dir, &["xlsx", "xls"]);
    assert!(fixtures.len() >= 60, "{}", fixtures.len());
    for path in fixtures {
        // Excel's fixtures are small: none stops for the budget.
        assert!(reads_the_same(&path), "{}", path.display());
    }
}

// Runs only when `cargo xtask corpus fetch` has filled `corpus/files/`.
// The files that stop are listed, so that a new one is a case to look at.
#[test]
fn the_corpus_reads_the_same_with_the_smallest_budget() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/files");
    let corpus = files(&dir, &["xlsx", "xlsm", "xls"]);
    if corpus.is_empty() {
        return;
    }
    let stopped: Vec<_> = corpus
        .iter()
        .filter(|path| !reads_the_same(path))
        .map(|path| {
            let path = path.strip_prefix(&dir).unwrap().to_string_lossy();
            path.replace('\\', "/")
        })
        .collect();
    assert_eq!(
        stopped,
        [
            // A row with Cells up to column LCC: the row buffer, doubling,
            // asks for 576 KiB more.
            "poi/test-data/spreadsheet/53105.xlsx",
            "poi/test-data/spreadsheet/CVLKRA-KYC_Download_File_Structure_V3.1.xlsx",
            // 3563 Styles.
            "poi/test-data/spreadsheet/styles-3563.xls",
        ]
    );
}
