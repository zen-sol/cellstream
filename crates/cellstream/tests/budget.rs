//! Spec §12: the second pass with the smallest Memory Budget (1 MiB, spec
//! §10.1). Every fixture and every file of the corpus reads as with the
//! default budget, or stops with `MemoryBudgetExceeded` after the same
//! facts: a smaller budget never changes what is read, nor turns into
//! another error.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;
use std::path::{Path, PathBuf};

use cellstream::{
    CellInput, CellRange, ErrorKind, Format, ReadOptions, Reader, Value, WriteOptions, Writer,
};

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

/// The first error of reading every Sheet of `reader`, from its rows to its
/// merged ranges.
fn read_error(reader: &mut Reader<Cursor<Vec<u8>>>) -> Option<cellstream::Error> {
    let sheets = reader.sheets().ok()?.len();
    (0..sheets).find_map(|at| {
        reader.select_sheet(at).err().or_else(|| {
            while let Some(row) = reader.next_row().transpose() {
                if let Err(error) = row {
                    return Some(error);
                }
            }
            reader.merged_ranges().err()
        })
    })
}

// Spec §8.2, §10.1: the merged ranges count in the Memory Budget of the
// Reader; past it `MemoryBudgetExceeded` poisons the Reader, and every
// later call is a `Usage` error caused by it.
#[test]
fn memory_budget_exceeded_poisons_the_reader() {
    for format in [Format::Xlsx, Format::Xls] {
        let mut writer = Writer::create(Vec::new(), format, WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        for i in 0..200_000_u32 {
            let (row, column) = (i / 128, u16::try_from(i % 128 * 2).unwrap());
            let range = CellRange::new(row, column, row, column + 1).unwrap();
            writer.merge_cells(range).unwrap();
        }
        let file = writer.finish().unwrap();
        let options = ReadOptions::default().memory_budget(SMALLEST);
        let mut reader = Reader::open(Cursor::new(file), options).unwrap();
        let error = read_error(&mut reader).expect("the budget runs out");
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded, "{format:?}");
        let later = reader.sheets().unwrap_err();
        assert_eq!(later.kind(), ErrorKind::Usage, "{format:?}");
        let source = std::error::Error::source(&later).unwrap();
        assert!(source.to_string().contains("memory budget"), "{source}");
        assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);
    }
}

/// The text of the unique string in `row`.
fn unique(row: u32) -> String {
    format!("{row:06} {}", "x".repeat(60))
}

/// An xls whose Shared Strings Table spills to disk with the smallest
/// budget: 20,000 unique strings of 67 bytes, 1.3 MB.
fn xls_with_unique_strings() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    for row in 0..20_000 {
        let text = unique(row);
        writer
            .add_row(row, [(0, CellInput::new(text.as_str()))], None)
            .unwrap();
    }
    writer.finish().unwrap()
}

/// Workbooks whose Shared Strings Table spills to disk with the smallest
/// budget, in xlsx and xls: the 5000 long strings of the Excel fixture
/// `excel-07-shared-strings.xlsx`, and [`xls_with_unique_strings`].
fn spilling_workbooks() -> [(&'static str, Vec<u8>); 2] {
    let xlsx = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/files/excel/excel-07-shared-strings.xlsx");
    [
        ("xlsx", std::fs::read(xlsx).unwrap()),
        ("xls", xls_with_unique_strings()),
    ]
}

// Spec §10.2: past half the budget the Shared Strings Table of an xls
// spills to disk, and every string still reads back. That they did go to
// disk, `a_missing_temp_dir_poisons_the_reader_when_strings_spill` shows.
#[test]
fn the_shared_strings_of_an_xls_spill_to_disk() {
    let file = xls_with_unique_strings();
    let options = ReadOptions::default().memory_budget(SMALLEST);
    let mut reader = Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(0).unwrap();
    let mut rows = 0;
    while let Some(row) = reader.next_row().unwrap() {
        let text = unique(row.index());
        let values: Vec<Value<'_>> = row.cells().map(|(_, cell)| cell.value()).collect();
        assert_eq!(values, [Value::String(&text)]);
        rows += 1;
    }
    assert_eq!(rows, 20_000);
}

// Spec §8.2, §10.3: the spill of the Shared Strings Table is lazy, so a
// temporary directory that does not exist is an `Io` error only when the
// strings spill; it poisons the Reader.
#[test]
fn a_missing_temp_dir_poisons_the_reader_when_strings_spill() {
    for (format, file) in spilling_workbooks() {
        let dir = tempfile::tempdir().unwrap();
        let options = ReadOptions::default()
            .memory_budget(SMALLEST)
            .temp_dir(dir.path().join("missing"));
        let mut reader = Reader::open(Cursor::new(file), options).unwrap();
        let error = read_error(&mut reader).expect("the strings spill");
        assert_eq!(error.kind(), ErrorKind::Io, "{format}: {error}");
        let later = reader.sheets().unwrap_err();
        assert_eq!(later.kind(), ErrorKind::Usage, "{format}");
        let source = std::error::Error::source(&later).unwrap();
        let source = source.downcast_ref::<cellstream::Error>().unwrap();
        assert_eq!(source.kind(), ErrorKind::Io, "{format}");
    }
}

// Spec §10.3: the temporary files of the spill are anonymous: once the
// Reader is gone, none is left in the temporary directory.
#[test]
fn the_spill_leaves_no_temporary_file() {
    for (format, file) in spilling_workbooks() {
        let dir = tempfile::tempdir().unwrap();
        let options = ReadOptions::default()
            .memory_budget(SMALLEST)
            .temp_dir(dir.path());
        let mut reader = Reader::open(Cursor::new(file), options).unwrap();
        assert!(read_error(&mut reader).is_none(), "{format}");
        drop(reader);
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "{format}: {left:?}");
    }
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
