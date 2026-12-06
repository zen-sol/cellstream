//! Spec §10.3, §12: a Writer creates its temporary files in `create`, so a
//! temporary directory that does not exist or cannot be written (here a
//! file in its place) is a clean `Io` error there, with no temporary file
//! left and, writing to a path, no final file, not even a partial one.
//! A full disk cannot be simulated portably here (user decision, #296): the
//! unit tests of `temp.rs` simulate it (#304).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::path::{Path, PathBuf};

use cellstream::{ErrorKind, Format, WriteOptions, Writer};

/// The temporary directories that cannot be used, under `dir`: one that
/// does not exist, and a file in the place of a directory.
fn bad_temp_dirs(dir: &Path) -> [(&'static str, PathBuf); 2] {
    let file = dir.join("a file");
    std::fs::write(&file, b"").unwrap();
    [("missing", dir.join("missing")), ("a file", file)]
}

/// The entries of `dir`, by name.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_bad_temp_dir_fails_create() {
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
        let dir = tempfile::tempdir().unwrap();
        for (bad, temp_dir) in bad_temp_dirs(dir.path()) {
            let options = WriteOptions::default().temp_dir(&temp_dir);
            let error = Writer::create(Vec::new(), format, options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Io, "{format:?}, {bad}: {error}");
        }
        assert_eq!(entries(dir.path()), ["a file"], "{format:?}");
    }
}

#[test]
fn a_bad_temp_dir_leaves_no_output_file() {
    for name in ["out.xlsx", "out.xls", "out.ods"] {
        let dir = tempfile::tempdir().unwrap();
        for (bad, temp_dir) in bad_temp_dirs(dir.path()) {
            let options = WriteOptions::default().temp_dir(&temp_dir);
            let error = cellstream::create_path(dir.path().join(name), options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Io, "{name}, {bad}: {error}");
        }
        assert_eq!(entries(dir.path()), ["a file"], "{name}");
    }
}
