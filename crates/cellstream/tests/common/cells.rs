//! Cells of the integration tests: the input of a row for the Writers and
//! the A1 reference of a Cell, written by hand so that it does not reuse the
//! code under test.

use cellstream::{CellInput, Value};

/// The Cells of a row to write, one per `(column, value)`, without Style
/// or Formula.
pub(crate) fn cells<'a>(
    values: impl IntoIterator<Item = (u16, Value<'a>)>,
) -> Vec<(u16, CellInput<'a>)> {
    values
        .into_iter()
        .map(|(column, value)| (column, CellInput::new(value)))
        .collect()
}

/// The A1 reference of `row`, `column`, from 0.
pub(crate) fn a1(row: u32, column: u16) -> String {
    let mut letters = Vec::new();
    let mut n = usize::from(column) + 1;
    while n > 0 {
        n -= 1;
        letters.push(char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ"[n % 26]));
        n /= 26;
    }
    letters.iter().rev().collect::<String>() + &(row + 1).to_string()
}
