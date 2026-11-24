//! Spec §12, errors of I/O: a source that fails at byte N gives a clean
//! `Io` error, never a panic nor another kind of error.

use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use cellstream::{ErrorKind, ReadOptions, Reader};
use proptest::prelude::*;

#[path = "common/dump.rs"]
#[expect(dead_code, reason = "the sources here are not paths")]
mod dump;

/// A Workbook in memory that fails at byte `fail_at`: once it has given
/// `fail_at` bytes, counted over every read wherever it seeks, a read that
/// would give one more is an error, as from a source that breaks.
struct FailingRead {
    data: Cursor<Vec<u8>>,
    fail_at: u64,
}

impl Read for FailingRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = (self.data.get_ref().len() as u64).saturating_sub(self.data.position());
        let given = left.min(buf.len() as u64);
        if given > self.fail_at {
            self.fail_at = 0;
            return Err(io::Error::other("injected failure"));
        }
        self.fail_at -= given;
        self.data.read(buf)
    }
}

impl Seek for FailingRead {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.data.seek(to)
    }
}

/// The fixture `name` saved by Excel desktop.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/files/excel")
        .join(name)
}

/// Fixtures with Document Properties, Shared Strings, Styles, Formulas and
/// several Sheets, in xlsx and xls.
const FIXTURES: [&str; 6] = [
    "excel-01-properties.xlsx",
    "excel-01-properties.xls",
    "values.xlsx",
    "values.xls",
    "formulas.xlsx",
    "formulas.xls",
];

/// What reading a Workbook from a [`FailingRead`] gave.
struct Outcome {
    /// The facts read, up to the error if any.
    lines: Vec<String>,
    /// The error that stopped the read.
    error: Option<cellstream::Error>,
    /// The bytes the source had left to give before failing.
    left: u64,
}

/// Every fact of the Workbook in `bytes`, read from a source that fails at
/// byte `fail_at`.
fn read(bytes: Vec<u8>, fail_at: u64) -> Outcome {
    let mut source = FailingRead {
        data: Cursor::new(bytes),
        fail_at,
    };
    let mut lines = Vec::new();
    let result = Reader::open(&mut source, ReadOptions::default())
        .and_then(|mut reader| dump::dump_reader(&mut reader, |line| lines.push(line)));
    Outcome {
        lines,
        error: result.err(),
        left: source.fail_at,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    // Reading every fact of a Workbook whose source fails at byte N, with N
    // anywhere in the bytes that a whole read asks for, gives what the
    // whole file gives, or stops at an `Io` error after the same facts.
    #[test]
    fn a_source_failing_at_byte_n_is_an_io_error(
        name in proptest::sample::select(&FIXTURES[..]),
        at in 0.0..1.0_f64,
    ) {
        let bytes = std::fs::read(fixture(name)).unwrap();
        let whole = read(bytes.clone(), u64::MAX);
        prop_assert!(whole.error.is_none());
        let given = u64::MAX - whole.left;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a fraction of the bytes of a small file"
        )]
        let fail_at = (given as f64 * at) as u64;
        let failing = read(bytes, fail_at);
        match failing.error {
            None => prop_assert_eq!(&failing.lines, &whole.lines),
            Some(error) => {
                prop_assert_eq!(error.kind(), ErrorKind::Io, "{} at {}: {}", name, fail_at, error);
                prop_assert!(whole.lines.starts_with(&failing.lines), "{} at {}", name, fail_at);
            }
        }
    }
}
