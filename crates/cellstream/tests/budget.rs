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

use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::io::Cursor;
use std::path::Path;

use cellstream::{
    CellInput, CellRange, CsvOptions, ErrorKind, Format, ReadOptions, Reader, Value, WriteOptions,
    Writer,
};

#[path = "common/dump.rs"]
mod dump;
#[path = "common/files.rs"]
mod files;
#[path = "common/options.rs"]
mod options;
#[path = "common/parallel.rs"]
mod parallel;

use cellstream::MIN_MEMORY_BUDGET as SMALLEST;
use files::files;
use options::read_options;

/// Calls `line` with the position and the text of each fact of the Workbook
/// at `path` read with `options`; the kind of the error that stopped them,
/// if any.
fn facts(
    path: &Path,
    options: ReadOptions,
    mut line: impl FnMut(usize, String),
) -> Option<ErrorKind> {
    let mut at = 0;
    let result = dump::dump(path, options, |fact| {
        line(at, fact);
        at += 1;
    });
    result.err().map(|error| error.kind())
}

/// Fails unless the Workbook at `path` reads with the smallest budget as
/// with the default one, or stops with `MemoryBudgetExceeded` after a
/// prefix of the same facts. Gives whether it read to the end.
fn reads_the_same(path: &Path) -> bool {
    let options = read_options(path);
    // Hashes, not texts: those of 16 files at a time took 10 GB (#838).
    let hash = |fact: &str| BuildHasherDefault::<DefaultHasher>::default().hash_one(fact);
    let mut default = Vec::new();
    let default_error = facts(path, options.clone(), |_, fact| default.push(hash(&fact)));
    let mut read = 0;
    let mut differs = None;
    let small_options = options.clone().memory_budget(SMALLEST);
    let small_error = facts(path, small_options, |at, fact| {
        read = at + 1;
        if differs.is_none() && default.get(at) != Some(&hash(&fact)) {
            differs = Some((at, fact));
        }
    });
    let name = path.display();
    let stopped = small_error == Some(ErrorKind::MemoryBudgetExceeded)
        && default_error != Some(ErrorKind::MemoryBudgetExceeded);
    if !stopped {
        assert_eq!(small_error, default_error, "{name}");
    }
    if let Some((differs_at, small)) = differs {
        let mut text = None;
        facts(path, options, |at, fact| {
            if at == differs_at {
                text = Some(fact);
            }
        });
        panic!("{name}: {text:?} became {small:?}");
    }
    if !stopped {
        assert_eq!(read, default.len(), "{name}");
    }
    !stopped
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
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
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

// Spec §9.4, §10.1: the growth of a csv field is limited by the Memory
// Budget: a field of 2 MiB reads with the default budget, and with the
// smallest one is `MemoryBudgetExceeded`, which poisons the Reader.
#[test]
fn a_csv_field_past_the_budget_poisons_the_reader() {
    let mut file = b"a\r\n\"".to_vec();
    file.extend(std::iter::repeat_n(b'x', 2 * SMALLEST));
    file.extend(b"\"\r\n");
    let options = ReadOptions::default().format(Format::Csv);
    let mut reader = Reader::open(Cursor::new(file.clone()), options.clone()).unwrap();
    assert!(read_error(&mut reader).is_none());

    let mut reader = Reader::open(Cursor::new(file), options.memory_budget(SMALLEST)).unwrap();
    reader.select_sheet(0).unwrap();
    assert!(reader.next_row().unwrap().is_some());
    let error = reader.next_row().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    // Spec §8, §9.4 Q5: the record, the field and the physical line.
    assert_eq!(error.location().row(), Some(1));
    assert_eq!(error.location().column(), Some(0));
    assert_eq!(error.location().line(), Some(1));
    assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);
}

// Spec §10.1: the row buffer of the csv Writer counts in its Memory
// Budget: a row of 2 MiB writes with the default budget, and with the
// smallest one is `MemoryBudgetExceeded`, which poisons the Writer.
#[test]
fn a_csv_row_past_the_budget_poisons_the_writer() {
    let long = "x".repeat(2 * SMALLEST);
    let write = |options: WriteOptions| {
        let mut writer = Writer::create(Vec::new(), Format::Csv, options).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        let result = writer.add_row(0, [(0, CellInput::new(long.as_str()))], None);
        (writer, result)
    };
    let (writer, result) = write(WriteOptions::default());
    result.unwrap();
    assert_eq!(writer.finish().unwrap().len(), long.len() + 2);

    let (mut writer, result) = write(WriteOptions::default().memory_budget(SMALLEST));
    assert_eq!(result.unwrap_err().kind(), ErrorKind::MemoryBudgetExceeded);
    let later = writer.add_row(1, [(0, CellInput::new("a"))], None);
    assert_eq!(later.unwrap_err().kind(), ErrorKind::Usage);
    assert_eq!(writer.finish().unwrap_err().kind(), ErrorKind::Usage);
}

// Spec §10.1 (#523 8.17 R76): the csv Writer counts the text of each Cell
// before it is held: a row of 3,000 Strings of 500 bytes stops at the
// Cell past the smallest budget, which the error names.
#[test]
fn a_csv_row_stops_at_the_cell_past_the_budget() {
    let text = "x".repeat(500);
    let options = WriteOptions::default().memory_budget(SMALLEST);
    let mut writer = Writer::create(Vec::new(), Format::Csv, options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let cells = (0..3000).map(|c| (c, CellInput::new(text.as_str())));
    let error = writer.add_row(0, cells, None).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    assert!(error.location().column().is_some());
}

/// A Sheet name of 31 characters, 93 bytes in UTF-8.
fn long_sheet() -> String {
    "漢".repeat(31)
}

/// A Formula citing [`long_sheet`] 60 times, 13 KB of text and cited
/// Sheets, within the 1,800 weighted bytes of xls.
fn long_formula() -> String {
    let argument = format!("'{0}:{0}'!A1", long_sheet());
    format!("=SUM({})", vec![argument; 30].join(","))
}

// Spec §10: the row buffer of the xlsx, xls and ods Writers counts the
// Formulas of its Cells and the Sheets they cite (#523 8.17 R60): a row of
// 200 long Formulas, 2.6 MB, stops at the Cell beyond the smallest budget,
// before the row is serialized.
#[test]
fn the_row_buffer_counts_the_formulas() {
    let text = long_formula();
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
        let options = WriteOptions::default().memory_budget(SMALLEST);
        let mut writer = Writer::create(Vec::new(), format, options).unwrap();
        writer.start_sheet(&long_sheet(), &[]).unwrap();
        let cells = (0..200).map(|c| (c, CellInput::new(1.0).with_formula(&text)));
        let error = writer.add_row(0, cells, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded, "{format:?}");
        assert!(error.location().column().is_some(), "{format:?}");
    }
}

// Spec §10: the Formulas of a row are given back with it: ten rows of 20
// long Formulas, 2.6 MB in all, fit in the smallest budget.
#[test]
fn the_formulas_of_a_row_are_given_back() {
    let text = long_formula();
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
        let options = WriteOptions::default().memory_budget(SMALLEST);
        let mut writer = Writer::create(Vec::new(), format, options).unwrap();
        writer.start_sheet(&long_sheet(), &[]).unwrap();
        for row in 0..10 {
            let cells = (0..20).map(|c| (c, CellInput::new(1.0).with_formula(&text)));
            writer.add_row(row, cells, None).unwrap();
        }
        writer.finish().unwrap();
    }
}

// Spec §9.4 Q10, §10.1: the missing rows are empty records, written
// without a buffer that grows with them: 600,000 missing rows, 1.2 MB of
// line endings, fit in the smallest budget, also before the first row
// and in UTF-16LE with the BOM and the `sep=` line.
#[test]
fn missing_csv_rows_fit_in_the_smallest_budget() {
    let gap = 600_000;
    let utf16 = CsvOptions::default()
        .encoding("UTF-16LE")
        .bom(true)
        .sep_line(true);
    // The options, and whether they write the BOM and the `sep=` line.
    for (csv, utf16) in [(CsvOptions::default(), false), (utf16, true)] {
        let options = WriteOptions::default().memory_budget(SMALLEST).csv(csv);
        for first in [Some(0), None] {
            let mut writer = Writer::create(Vec::new(), Format::Csv, options.clone()).unwrap();
            writer.start_sheet("S", &[]).unwrap();
            let mut text = if utf16 { "sep=,\r\n" } else { "" }.to_owned();
            if let Some(row) = first {
                writer
                    .add_row(row, [(0, CellInput::new("a"))], None)
                    .unwrap();
                text.push_str("a\r\n");
            }
            let last = gap + first.map_or(0, |row| row + 1);
            writer
                .add_row(last, [(0, CellInput::new("b"))], None)
                .unwrap();
            text.push_str(&"\r\n".repeat(usize::try_from(gap).unwrap()));
            text.push_str("b\r\n");
            let expected = if utf16 {
                let mut bytes = vec![0xFF, 0xFE];
                bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
                bytes
            } else {
                text.into_bytes()
            };
            assert!(writer.finish().unwrap() == expected, "{first:?} {utf16}");
        }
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
    let xlsx = files::fixture("excel-07-shared-strings.xlsx");
    [
        ("xlsx", std::fs::read(xlsx).unwrap()),
        ("xls", xls_with_unique_strings()),
    ]
}

// Spec §10.2: past half the budget the Shared Strings Table of an xls
// spills to disk, and every string still reads back. That they did go to
// disk, `a_bad_temp_dir_poisons_the_reader_when_strings_spill` shows.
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

// Spec §8.2, §10.3, §12: the spill of the Shared Strings Table is lazy, so
// a temporary directory that does not exist, or that cannot be written (a
// file in its place), is an `Io` error only when the strings spill; it
// poisons the Reader and leaves nothing in the directory around it.
#[test]
fn a_bad_temp_dir_poisons_the_reader_when_strings_spill() {
    for (format, file) in spilling_workbooks() {
        for bad in ["missing", "a file"] {
            let dir = tempfile::tempdir().unwrap();
            let temp_dir = dir.path().join(bad);
            if bad == "a file" {
                std::fs::write(&temp_dir, b"").unwrap();
            }
            let options = ReadOptions::default()
                .memory_budget(SMALLEST)
                .temp_dir(&temp_dir);
            let mut reader = Reader::open(Cursor::new(file.clone()), options).unwrap();
            let error = read_error(&mut reader).expect("the strings spill");
            assert_eq!(error.kind(), ErrorKind::Io, "{format}, {bad}: {error}");
            let later = reader.sheets().unwrap_err();
            assert_eq!(later.kind(), ErrorKind::Usage, "{format}, {bad}");
            let source = std::error::Error::source(&later).unwrap();
            let source = source.downcast_ref::<cellstream::Error>().unwrap();
            assert_eq!(source.kind(), ErrorKind::Io, "{format}, {bad}");
            drop(reader);
            let left = std::fs::read_dir(dir.path()).unwrap().count();
            assert_eq!(left, usize::from(bad == "a file"), "{format}, {bad}");
        }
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

#[test]
fn the_fixtures_read_the_same_with_the_smallest_budget() {
    let mut fixtures = files(&files::fixture(""), &["xlsx", "xls", "ods", "csv"]);
    let libreoffice = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/libreoffice");
    fixtures.extend(files(&libreoffice, &["ods"]));
    assert!(fixtures.len() >= 150, "{}", fixtures.len());
    let read = parallel::map(&fixtures, reads_the_same);
    for (path, read) in fixtures.iter().zip(read) {
        // Excel's fixtures are small: none stops for the budget.
        assert!(read, "{}", path.display());
    }
}

// Runs only when `cargo xtask corpus fetch` has filled `corpus/files/`.
// The files that stop are listed, so that a new one is a case to look at.
#[test]
fn the_corpus_reads_the_same_with_the_smallest_budget() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/files");
    let corpus = files(&dir, &["xlsx", "xlsm", "xls", "ods", "csv"]);
    if corpus.is_empty() {
        return;
    }
    let read = parallel::map(&corpus, reads_the_same);
    let stopped: Vec<_> = corpus
        .iter()
        .zip(read)
        .filter(|(_, read)| !read)
        .map(|(path, _)| {
            let path = path.strip_prefix(&dir).unwrap().to_string_lossy();
            path.replace('\\', "/")
        })
        .collect();
    assert_eq!(
        stopped,
        [
            // A Cell repeated past the grid fills the 16,384 columns of its
            // row before it is Corrupt (spec §9.0).
            "calamine/tests/dos_protection.ods",
            "phpspreadsheet/tests/data/Reader/Ods/BadRepeatCol.ods",
            // A row with Cells up to column LCC: the row buffer, doubling,
            // asks for 576 KiB more.
            "poi/test-data/spreadsheet/53105.xlsx",
            "poi/test-data/spreadsheet/CVLKRA-KYC_Download_File_Structure_V3.1.xlsx",
            // 3563 Styles.
            "poi/test-data/spreadsheet/styles-3563.xls",
        ]
    );
}
