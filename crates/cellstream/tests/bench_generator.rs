//! §11: the Rust port of the generator of the datasets, used by the
//! `criterion` benches, gives the same numbers and rows as the PHP one: the
//! expected values are the ones fixed in `bench/tests/generator_test.php`.

#[path = "../benches/common/rows.rs"]
mod rows;

use rows::{Generated, Rng, Rows, Shape};
use sha2::{Digest, Sha256};
use std::fmt::Write;

/// The SHA-256 of the rows as text, as `digest` in `bench/tests/helpers.php`:
/// a line per row, the Cells separated by tabs, a float with 2 decimals, a
/// bool as 1 or 0, a date as Y-m-d, the Style index after a #.
fn digest(rows: Rows) -> String {
    let mut hash = Sha256::new();
    for (values, styles) in rows {
        let cells: Vec<String> = values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                let text = match value {
                    Generated::Integer(n) => n.to_string(),
                    Generated::Float(x) => format!("{x:.2}"),
                    Generated::String(s) => s.clone(),
                    Generated::Bool(b) => u8::from(*b).to_string(),
                    Generated::Date(d) => {
                        format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
                    }
                };
                match styles.get(i) {
                    Some(style) => format!("{text}#{style}"),
                    None => text,
                }
            })
            .collect();
        hash.update(cells.join("\t"));
        hash.update("\n");
    }
    hash.finalize().iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

#[test]
fn xorshift128_plus_from_seed_1() {
    let mut rng = Rng::new(1);
    let numbers: Vec<String> = (0..4).map(|_| format!("{:016x}", rng.next())).collect();
    assert_eq!(
        numbers,
        [
            "9e3779b97f4a7c15",
            "38fe3c2e337aabe9",
            "775efab7082a3fc2",
            "577844067d4737d8"
        ]
    );
}

#[test]
fn dataset_s() {
    assert_eq!(
        digest(Rows::new(1, 1000, 20, Shape::default())),
        "557ab871cfb7e19e8a3ffb9f9c61d577761ba4f9dd11ef364f50a65706766f22"
    );
}

#[test]
fn dataset_s_with_repeated_strings() {
    assert_eq!(
        digest(Rows::new(
            1,
            1000,
            20,
            Shape {
                pool: true,
                ..Shape::default()
            }
        )),
        "b803536f430eec1dce5ac3b9b2bad0c37a97e21e655220383cd75ec4936ba00e"
    );
}

#[test]
fn dataset_s_with_styled_cells() {
    assert_eq!(
        digest(Rows::new(
            1,
            1000,
            20,
            Shape {
                styled: true,
                ..Shape::default()
            }
        )),
        "b87e255489cf850818462ab884847471f525ee455ed8b49415980ae2bea2cfab"
    );
}
