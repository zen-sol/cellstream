//! Small helpers that more than one test file needs.

use std::io::Cursor;

use cellstream::{CellRange, Error, ReadOptions, Reader};

#[path = "package.rs"]
mod package;

pub(crate) use package::parts;

/// Where `error` is: its Sheet, row and column.
pub(crate) fn place(error: &Error) -> (Option<&str>, Option<u32>, Option<u16>) {
    let location = error.location();
    (location.sheet(), location.row(), location.column())
}

/// The text of the part `name` of the package `file`.
pub(crate) fn part(file: &[u8], name: &str) -> String {
    package::parts(file)
        .into_iter()
        .find(|(part, _)| part == name)
        .map(|(_, text)| text)
        .expect("part missing")
}

/// A Reader of the Workbook in `file`.
pub(crate) fn open(file: Vec<u8>) -> Reader<Cursor<Vec<u8>>> {
    Reader::open(Cursor::new(file), ReadOptions::default()).unwrap()
}

/// The range written as `text`, like `A1:C2`.
pub(crate) fn text_range(text: &str) -> CellRange {
    text.parse().unwrap()
}

/// The range from (`first_row`, `first_column`) to (`last_row`,
/// `last_column`).
pub(crate) fn range(
    first_row: u32,
    first_column: u16,
    last_row: u32,
    last_column: u16,
) -> CellRange {
    CellRange::new(first_row, first_column, last_row, last_column).unwrap()
}
