//! The parts of a written ZIP package, read back with the `zip` crate, for
//! the tests of the xlsx and ods Writers.

use std::io::{Cursor, Read};

/// The parts of `file`, in the order of the archive.
pub(crate) fn parts(file: &[u8]) -> Vec<(String, String)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            (entry.name().unwrap().into_owned(), text)
        })
        .collect()
}
