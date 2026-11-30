//! Spec §12, errors of I/O: a source that fails at byte N gives a clean
//! `Io` error, never a panic nor another kind of error; so does an output
//! that fails at byte N, for the csv Writer, which has no temporary files.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use cellstream::{CellInput, ErrorKind, Format, Reader, WriteOptions, Writer};
use proptest::prelude::*;

#[path = "common/dump.rs"]
#[expect(dead_code, reason = "the sources here are not paths")]
mod dump;
#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures")]
mod files;
#[path = "common/options.rs"]
mod options;

use files::fixture;
use options::read_options;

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

/// Fixtures with Document Properties, Shared Strings, Styles, Formulas and
/// several Sheets, in xlsx and xls; Excel's ods with Document Properties,
/// every type of Value, Formulas and Styles; csv with every type of Value,
/// and with line endings inside enclosures.
const FIXTURES: [&str; 12] = [
    "excel-01-properties.xlsx",
    "excel-01-properties.xls",
    "values.xlsx",
    "values.xls",
    "formulas.xlsx",
    "formulas.xls",
    "properties.ods",
    "values.ods",
    "formulas.ods",
    "styles.ods",
    "values-utf8.csv",
    "csv-probes/quoted-newlines.csv",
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

/// Every fact of the Workbook `name` in `bytes`, read from a source that
/// fails at byte `fail_at`.
fn read(name: &str, bytes: Vec<u8>, fail_at: u64) -> Outcome {
    let mut source = FailingRead {
        data: Cursor::new(bytes),
        fail_at,
    };
    let mut lines = Vec::new();
    let result = Reader::open(&mut source, read_options(Path::new(name)))
        .and_then(|mut reader| dump::dump_reader(&mut reader, |line| lines.push(line)));
    Outcome {
        lines,
        error: result.err(),
        left: source.fail_at,
    }
}

/// An output that fails at byte `fail_at`: it keeps the bytes before, and
/// a write that would go past them is an error, as from a full disk.
struct FailingWrite {
    written: Arc<Mutex<Vec<u8>>>,
    fail_at: usize,
}

impl Write for FailingWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = self.written.lock().unwrap();
        let room = self.fail_at - written.len();
        if room == 0 && !buf.is_empty() {
            return Err(io::Error::other("injected failure"));
        }
        let given = room.min(buf.len());
        written.extend_from_slice(&buf[..given]);
        Ok(given)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What writing a csv to a [`FailingWrite`] gave.
struct Written {
    bytes: Vec<u8>,
    /// The kind of the first error, and of every call after it.
    errors: Vec<ErrorKind>,
}

/// Writes rows with a long field and a gap of more empty records than the
/// Writer holds, to an output that fails at byte `fail_at`.
fn write_csv(fail_at: usize) -> Written {
    let written = Arc::new(Mutex::new(Vec::new()));
    let sink = FailingWrite {
        written: Arc::clone(&written),
        fail_at,
    };
    let mut writer = Writer::create(sink, Format::Csv, WriteOptions::default()).unwrap();
    writer.start_sheet("Sheet1", &[]).unwrap();
    let long = "x".repeat(20_000);
    let rows: [(u32, Vec<(u16, CellInput<'_>)>); 3] = [
        (
            0,
            vec![(0, CellInput::new("a,b")), (2, CellInput::new(1.5))],
        ),
        (1, vec![(0, CellInput::new(long.as_str()))]),
        (10_000, vec![(1, CellInput::new(true))]),
    ];
    let mut errors = Vec::new();
    for (row, cells) in rows {
        if let Err(error) = writer.add_row(row, cells, None) {
            errors.push(error.kind());
        }
    }
    if let Err(error) = writer.finish() {
        errors.push(error.kind());
    }
    let bytes = written.lock().unwrap().clone();
    Written { bytes, errors }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    // Spec §8.2, §12: writing a csv to an output that fails at byte N,
    // with N anywhere in the file, gives the whole file, or an `Io` error
    // that poisons the Writer, after a prefix of the file.
    #[test]
    fn an_output_failing_at_byte_n_is_an_io_error(at in 0.0..1.0_f64) {
        let whole = write_csv(usize::MAX);
        prop_assert!(whole.errors.is_empty());
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a fraction of the bytes of a small file"
        )]
        let fail_at = (whole.bytes.len() as f64 * at) as usize;
        let failing = write_csv(fail_at);
        prop_assert!(!failing.errors.is_empty(), "at {}", fail_at);
        prop_assert_eq!(failing.errors[0], ErrorKind::Io, "at {}", fail_at);
        prop_assert!(failing.errors[1..].iter().all(|&kind| kind == ErrorKind::Usage));
        prop_assert!(whole.bytes.starts_with(&failing.bytes), "at {}", fail_at);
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
        let whole = read(name, bytes.clone(), u64::MAX);
        prop_assert!(whole.error.is_none());
        let given = u64::MAX - whole.left;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a fraction of the bytes of a small file"
        )]
        let fail_at = (given as f64 * at) as u64;
        let failing = read(name, bytes, fail_at);
        match failing.error {
            None => prop_assert_eq!(&failing.lines, &whole.lines),
            Some(error) => {
                prop_assert_eq!(error.kind(), ErrorKind::Io, "{} at {}: {}", name, fail_at, error);
                prop_assert!(whole.lines.starts_with(&failing.lines), "{} at {}", name, fail_at);
            }
        }
    }
}
