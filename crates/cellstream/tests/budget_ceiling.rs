//! Spec §10.1 and §10.2: what the Memory Budget accounts is what the Writer
//! holds, and the csv Reader with Type Inference (§9.4), measured by the
//! counting allocator of `common/blocks.rs`.
//!
//! The allocator counts every thread of the test binary: this file has one
//! test only, so that no other test allocates while it measures.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs::File;
use std::io::Seek;

use cellstream::{
    CellInput, ConvertOptions, DEFAULT_MEMORY_BUDGET, ErrorKind, Format, MIN_MEMORY_BUDGET,
    ReadOptions, Style, Value, WriteOptions, Writer, convert_path, create_path,
};

#[path = "common/blocks.rs"]
mod blocks;

use blocks::peak;

const MIB: usize = 1024 * 1024;

/// What a Writer holds outside the budget, of fixed size (spec §10.1): the
/// deflate compressor, the buffers of the sink and of the temporary files.
const FIXED: usize = MIB;

/// Writes `rows` rows of 20 distinct Strings with a budget of `budget`.
fn distinct_strings(format: Format, budget: usize, rows: u32) {
    let file = tempfile::tempfile().unwrap();
    let options = WriteOptions::default().memory_budget(budget);
    let mut writer = Writer::create(file, format, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..rows {
        let texts: Vec<String> = (0..20).map(|column| format!("{row}:{column}")).collect();
        let cells = (0..)
            .zip(&texts)
            .map(|(column, text)| (column, CellInput::new(Value::String(text))));
        writer.add_row(row, cells, None).unwrap();
    }
    writer.finish().unwrap();
}

/// Writes 4 rows of `columns` Numbers with a budget of `budget`; gives the
/// kind of the error that stopped it, if any.
fn wide_rows(format: Format, budget: usize, columns: u16) -> Option<ErrorKind> {
    let file = tempfile::tempfile().unwrap();
    let options = WriteOptions::default().memory_budget(budget);
    let mut writer = Writer::create(file, format, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..4 {
        let cells = (0..columns).map(|column| {
            (
                column,
                CellInput::new(Value::Number(f64::from(column) + 0.5)),
            )
        });
        if let Err(error) = writer.add_row(row, cells, None) {
            return Some(error.kind());
        }
    }
    writer.finish().err().map(|error| error.kind())
}

#[test]
fn the_writer_holds_what_the_budget_accounts() {
    // Spec §12 (#523 8.18 R20): a realloc counts the difference between the
    // new block and the old one, so growing 2 MiB to 4 MiB peaks at 4 MiB,
    // not at 6.
    let grown = peak(|| {
        let mut buffer = Vec::<u8>::with_capacity(2 * MIB);
        buffer.reserve_exact(4 * MIB);
        assert!(buffer.capacity() >= 4 * MIB);
    });
    assert!(grown < 5 * MIB, "{grown} bytes");
    // Spec §10.1 (#827 11.11 R14): a Conversion of a row of 256 new Styles
    // on a Sheet with the longest name stays within the budget.
    let peak_of_styles = convert_styled_row(&"S".repeat(31));
    assert!(
        peak_of_styles <= MIN_MEMORY_BUDGET + FIXED,
        "{peak_of_styles} bytes"
    );
    // Spec §10.1: the row buffer is in the budget, so a row as wide as the
    // grid either fits the smallest budget or stops the Writer.
    let budget = MIN_MEMORY_BUDGET;
    for (format, columns) in [
        (Format::Xlsx, 16_384),
        (Format::Ods, 16_384),
        (Format::Xls, 256),
        (Format::Csv, 16_384),
    ] {
        let mut error = None;
        let peak = peak(|| error = wide_rows(format, budget, columns));
        assert!(
            matches!(error, None | Some(ErrorKind::MemoryBudgetExceeded)),
            "{format:?}: {error:?}"
        );
        assert!(peak <= budget + FIXED, "{format:?}: {peak} bytes");
    }
    // Spec §10.2: the deduplication cache, here the only structure that
    // grows, never goes past half of the budget nor past 4 MiB.
    for (budget, cache) in [(4 * MIB, 2 * MIB), (DEFAULT_MEMORY_BUDGET, 4 * MIB)] {
        for format in [Format::Xlsx, Format::Xls] {
            let peak = peak(|| distinct_strings(format, budget, 20_000));
            assert!(
                peak <= cache + FIXED,
                "{format:?}: {peak} bytes with a cache of at most {cache}"
            );
        }
    }
    // Spec §10.1 (#523 8.17 R76): the row buffer of the csv Writer is
    // counted before it grows, the bytes in the encoding and the text that
    // a WHATWG encoding reads back included: a String of 900 KB in UTF-32
    // (3.6 MB of bytes) or in Shift_JIS stops the Writer within the budget.
    let long = "表".repeat(300_000);
    for encoding in ["UTF-8", "UTF-32LE", "Shift_JIS"] {
        let mut error = None;
        let peak = peak(|| error = long_csv_row(encoding, budget, &long));
        assert!(
            matches!(error, None | Some(ErrorKind::MemoryBudgetExceeded)),
            "{encoding}: {error:?}"
        );
        assert!(peak <= budget + FIXED, "{encoding}: {peak} bytes");
    }
    // Spec §9.4 (#523 8.17 R77): a field is in the budget of the Reader, and
    // Type Inference copies none outside it: an Error Value is looked up as
    // it is, a Number with `,` or with thousands copied within the budget.
    // The field takes 4 MiB: a copy of it would go past budget + FIXED.
    let budget = 6 * MIB;
    for (field, decimal_separator) in [
        (format!("#{}", "A".repeat(4_000_000)), '.'),
        (format!("1,{}", "0".repeat(4_000_000)), ','),
        (format!("1{}", "'000".repeat(1_000_000)), '.'),
    ] {
        let mut error = None;
        let peak = peak(|| error = inferred_csv(&field, decimal_separator, budget));
        assert!(
            matches!(error, None | Some(ErrorKind::MemoryBudgetExceeded)),
            "{decimal_separator}: {error:?}"
        );
        assert!(peak <= budget + FIXED, "{decimal_separator}: {peak} bytes");
    }
    // #821: a Formula nested on the right of its operators costs its
    // length, not its length for each of its 35 levels. Excel takes in xls
    // 40 operands pending at once and 1,800 bytes of tokens.
    let budget = MIN_MEMORY_BUDGET;
    for (format, terms) in [
        (Format::Xls, 380),
        (Format::Xlsx, 1_800),
        (Format::Ods, 1_800),
    ] {
        let nested = format!(
            "={}1{}{}",
            "1+(".repeat(35),
            "+1".repeat(terms),
            ")".repeat(35)
        );
        let mut file = tempfile::tempfile().unwrap();
        let written = peak(|| write_formula(&file, format, budget, &nested));
        assert!(written <= budget + FIXED, "{format:?}: {written} bytes");
        file.rewind().unwrap();
        let mut read = None;
        let peak = peak(|| read = read_formula(&file, budget));
        assert_eq!(read.as_ref(), Some(&nested), "{format:?}");
        assert!(peak <= budget + FIXED, "{format:?}: {peak} bytes");
    }
}

/// Writes one Cell with `formula` with a budget of `budget`.
fn write_formula(file: &File, format: Format, budget: usize, formula: &str) {
    let options = WriteOptions::default().memory_budget(budget);
    let mut writer = Writer::create(file, format, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cell = CellInput::new(Value::Number(1.0)).with_formula(formula);
    writer.add_row(0, [(0, cell)], None).unwrap();
    writer.finish().unwrap();
}

/// The Formula of the first Cell of `file`, read with a budget of `budget`.
fn read_formula(file: &File, budget: usize) -> Option<String> {
    let options = cellstream::ReadOptions::default().memory_budget(budget);
    let mut reader = cellstream::Reader::open(file, options).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap()?;
    row.get(0)?.formula().map(std::borrow::Cow::into_owned)
}

/// Reads a csv of one `field` with Type Inference, `decimal_separator` and
/// `'` for the thousands, with a budget of `budget`; gives the kind of the error that stopped it,
/// if any.
fn inferred_csv(field: &str, decimal_separator: char, budget: usize) -> Option<ErrorKind> {
    let csv = cellstream::CsvOptions::default()
        .infer_types(true)
        .decimal_separator(decimal_separator)
        .thousands_separator('\'')
        .delimiter(';');
    let options = cellstream::ReadOptions::default()
        .memory_budget(budget)
        .csv(csv);
    let read = || -> cellstream::Result<()> {
        let mut reader = cellstream::csv::Reader::open(field.as_bytes(), options)?;
        reader.select_sheet(0)?;
        while reader.next_row()?.is_some() {}
        Ok(())
    };
    read().err().map(|error| error.kind())
}

/// Converts, with the smallest budget, an xls of one row of 256 Cells of as
/// many Styles on the Sheet `sheet`; gives the peak of the conversion.
fn convert_styled_row(sheet: &str) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("from.xls"), dir.path().join("to.xls"));
    let mut writer = create_path(&from, WriteOptions::default()).unwrap();
    writer.start_sheet(sheet, &[]).unwrap();
    let cells: Vec<_> = (0..256)
        .map(|column| {
            let mut style = Style::default();
            style.font.size = Some(f64::from(column) + 1.0);
            let style = writer.add_style(style).unwrap();
            (column, CellInput::new(Value::Number(1.0)).with_style(style))
        })
        .collect();
    writer.add_row(0, cells, None).unwrap();
    writer.finish().unwrap();
    let small = ReadOptions::default().memory_budget(MIN_MEMORY_BUDGET);
    let write = WriteOptions::default().memory_budget(MIN_MEMORY_BUDGET);
    let options = ConvertOptions::default().read(small).write(write);
    peak(|| {
        convert_path(&from, &to, options).unwrap();
    })
}

/// Writes a csv of one row with `text` in `encoding` with a budget of
/// `budget`; gives the kind of the error that stopped it, if any.
fn long_csv_row(encoding: &str, budget: usize, text: &str) -> Option<ErrorKind> {
    let csv = cellstream::CsvOptions::default().encoding(encoding);
    let options = WriteOptions::default().memory_budget(budget).csv(csv);
    let mut writer = Writer::create(std::io::sink(), Format::Csv, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [(0, CellInput::new(Value::String(text)))];
    match writer.add_row(0, cells, None) {
        Ok(()) => writer.finish().err().map(|error| error.kind()),
        Err(error) => Some(error.kind()),
    }
}
