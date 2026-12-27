//! A written ZIP package with one part replaced, through the `zip` crate, for
//! the tests that read a part the Writers never write.

use std::io::{Cursor, Read, Write};

/// A copy of the ZIP `file` with the part `name` holding `text`.
pub(crate) fn with_part(file: &[u8], name: &str, text: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        out.start_file(&*entry_name, zip::write::SimpleFileOptions::default())
            .unwrap();
        if entry_name == name {
            out.write_all(text.as_bytes()).unwrap();
        } else {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            out.write_all(&bytes).unwrap();
        }
    }
    out.finish().unwrap().into_inner()
}
