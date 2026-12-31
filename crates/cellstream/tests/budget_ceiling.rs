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
use std::io::{Cursor, Read, Seek, Write};

use cellstream::{
    CellInput, ConvertOptions, DEFAULT_MEMORY_BUDGET, DocumentProperties, EditOptions, Editor,
    ErrorKind, Font, Format, MIN_MEMORY_BUDGET, PropertyValue, ReadOptions, Reader, RichText,
    SaveOptions, Style, TextRun, Value, WriteOptions, Writer, convert_path, create_path,
};

#[path = "common/blocks.rs"]
mod blocks;
#[path = "common/package.rs"]
mod package;
#[path = "common/rezip.rs"]
mod rezip;
#[path = "common/xls_records.rs"]
mod xls_records;

use blocks::peak;

const MIB: usize = 1024 * 1024;

/// What a Writer holds outside the budget, of fixed size (spec §10.1): the
/// deflate compressor, the buffers of the sink and of the temporary files.
const FIXED: usize = MIB;

/// Writes `rows` rows of 20 distinct Strings with a budget of `budget`.
fn distinct_strings(file: &File, format: Format, budget: usize, rows: u32) {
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

/// Reads the `rows` rows of [`distinct_strings`] with a budget of `budget`.
fn read_strings(file: &File, budget: usize, rows: u32) {
    let options = ReadOptions::default().memory_budget(budget);
    let mut reader = Reader::open(file, options).unwrap();
    reader.select_sheet(0).unwrap();
    for row in 0..rows {
        let read = reader.next_row().unwrap().unwrap();
        let text = format!("{row}:19");
        assert_eq!(read.get(19).unwrap().value(), Value::String(&text));
    }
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
    // grows, never goes past half of the budget nor past 2 MiB; the string
    // store of the Reader never past 1 MiB.
    for (budget, cache) in [(2 * MIB, MIB), (DEFAULT_MEMORY_BUDGET, 2 * MIB)] {
        for format in [Format::Xlsx, Format::Xls] {
            let mut file = tempfile::tempfile().unwrap();
            let written = peak(|| distinct_strings(&file, format, budget, 20_000));
            assert!(
                written <= cache + FIXED,
                "{format:?}: {written} bytes with a cache of at most {cache}"
            );
            file.rewind().unwrap();
            let read = peak(|| read_strings(&file, budget, 20_000));
            assert!(
                read <= MIB + FIXED,
                "{format:?}: {read} bytes with a store of at most 1 MiB"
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
    many_entries_stop_within_the_budget();
    an_edit_does_not_grow_with_the_file();
    the_changes_of_the_sheets_do_not_grow_with_the_file();
}

/// The rows of the short Workbook of the edits.
const SHORT: u32 = 10_000;

/// What the peak of an edit may vary by with the length of the file or of
/// the appended rows.
const SLACK: usize = 16 * 1024;

/// Spec §10.1 (#889 12.4d, 12.5f, 12.6h, 12.7b): an edit of an xlsx, of an
/// ods, of an xls or of a csv holds no more for a file four times as long, nor
/// for four times as many appended rows. Every String is its own, so the Shared Strings Table of
/// the xlsx and of the xls grows with the rows.
fn an_edit_does_not_grow_with_the_file() {
    for format in [Format::Xlsx, Format::Ods, Format::Xls, Format::Csv] {
        let (short, long) = (editable(format, SHORT), editable(format, 4 * SHORT));
        let base = edit_peak(format, &short, SHORT);
        // An xls also keeps where each block of 32 rows is, and its `DBCell`:
        // 2,048 of them at most in the whole grid; and of each added row where
        // it waits, 65,536 at most (spec §9.6).
        let (blocks, per_row) = if format == Format::Xls {
            (48 * 1024, 96)
        } else {
            (0, 0)
        };
        for (file, appended, what) in [
            (&long, SHORT, "the file"),
            (&short, 4 * SHORT, "the appended rows"),
        ] {
            let peak = edit_peak(format, file, appended);
            let index = blocks + per_row * (appended - SHORT) as usize;
            assert!(
                peak <= base + SLACK + index,
                "{format:?}, {what} four times as long: {peak} bytes, {base} before"
            );
        }
    }
}

/// Spec §10.1 (#889 12.8h): the changes of the Sheets, the widths, the merged
/// Cells and the properties of an xlsx, of an ods (12.8o) or of an xls
/// (12.8w) hold no more for a Sheet four times as long. A rename and a removal
/// read every part, and each row has a Formula that the rename changes, but in
/// xls, where it cites the Sheet by number. A csv discards these changes, or
/// refuses them.
fn the_changes_of_the_sheets_do_not_grow_with_the_file() {
    for format in [Format::Xlsx, Format::Ods, Format::Xls] {
        let base = sheets_peak(&citing(format, SHORT));
        let peak = sheets_peak(&citing(format, 4 * SHORT));
        // Where each block of rows of an xls is, as in an edit (spec §9.6).
        let blocks = if format == Format::Xls { 48 * 1024 } else { 0 };
        assert!(
            peak <= base + SLACK + blocks,
            "{format:?}: {peak} bytes, {base} before"
        );
    }
}

/// A Workbook of a Sheet of `rows` rows, each with a String of its own and a
/// Formula that cites it, and a second Sheet.
fn citing(format: Format, rows: u32) -> File {
    let file = tempfile::tempfile().unwrap();
    let mut writer = Writer::create(&file, format, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..rows {
        let text = format!("row {row}");
        let formula = CellInput::new(1.0).with_formula("=Data!B1+1");
        let [first, second] = edit_cells(&text);
        writer
            .add_row(row, [first, second, (2, formula)], None)
            .unwrap();
    }
    writer.start_sheet("Gone", &[]).unwrap();
    writer.finish().unwrap();
    file
}

fn sheets_peak(mut file: &File) -> usize {
    file.rewind().unwrap();
    peak(|| {
        let mut editor = Editor::open(file, EditOptions::default()).unwrap();
        editor.set_column_widths(&[(0, Some(30.0))]).unwrap();
        editor.set_default_column_width(Some(12.0)).unwrap();
        editor.merge_cells("E1:F2".parse().unwrap()).unwrap();
        editor.unmerge_cells("H1".parse().unwrap()).unwrap();
        editor
            .add_sheet("New", cellstream::SheetOptions::default())
            .unwrap();
        editor.rename_sheet("Data", "Renamed data").unwrap();
        editor.remove_sheet("Gone").unwrap();
        editor.clear_properties().unwrap();
        let mut properties = DocumentProperties::default();
        properties.title = Some("title".to_owned());
        editor.set_properties(properties).unwrap();
        let saved = tempfile::tempfile().unwrap();
        editor.save(saved, SaveOptions::default()).unwrap();
    })
}

/// A row of the Workbooks of the edits.
fn edit_cells(text: &str) -> [(u16, CellInput<'_>); 2] {
    [
        (0, CellInput::new(text)),
        (1, CellInput::new(Value::Number(1.0))),
    ]
}

/// A Workbook of `rows` rows, each with a String of its own.
fn editable(format: Format, rows: u32) -> File {
    let file = tempfile::tempfile().unwrap();
    let mut writer = Writer::create(&file, format, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..rows {
        let text = format!("row {row}");
        writer.add_row(row, edit_cells(&text), None).unwrap();
    }
    writer.finish().unwrap();
    file
}

/// The peak of an edit of `file`: a String that nothing else uses is
/// replaced, `appended` rows are added, and the Workbook is saved.
fn edit_peak(format: Format, mut file: &File, appended: u32) -> usize {
    file.rewind().unwrap();
    peak(|| {
        let options = EditOptions::default().format(format);
        let mut editor = Editor::open(file, options).unwrap();
        editor.set_cell(0, 0, CellInput::new("changed")).unwrap();
        for row in 0..appended {
            // A few Strings repeated: distinct ones would fill the
            // deduplication cache, which grows up to 2 MiB (§10.2).
            let text = format!("added {}", row % 50);
            editor.append_row(edit_cells(&text)).unwrap();
        }
        let saved = tempfile::tempfile().unwrap();
        editor.save(saved, SaveOptions::default()).unwrap();
    })
}

/// Spec §10.1 (#827 11.11 R15): each structure that grows with the file,
/// filled past the smallest budget, stops within it.
fn many_entries_stop_within_the_budget() {
    let budget = MIN_MEMORY_BUDGET;
    // The custom properties of the three File Formats.
    for format in [Format::Xlsx, Format::Xls, Format::Ods] {
        let mut properties = DocumentProperties::default();
        properties.custom = (0..20_000)
            .map(|at| (format!("name {at}"), PropertyValue::Number(1.0)))
            .collect();
        let options = WriteOptions::default().properties(properties);
        let mut writer = Writer::create(Vec::new(), format, options).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        let file = writer.finish().unwrap();
        stops_within_the_budget(&format!("properties of {format:?}"), budget, || {
            read_all(&file)
        });
    }
    // The styles of an xls: its records and the Styles built from them.
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for at in 0..4_000 {
        let mut style = Style::default();
        style.font.size = Some(f64::from(at / 200) + 1.0);
        style.number_format = Some(format!("0.00 \"{:0>100}\"", at % 200));
        let style = writer.add_style(style).unwrap();
        let cell = CellInput::new(Value::Number(1.0)).with_style(style);
        writer.add_row(at, [(0, cell)], None).unwrap();
    }
    let file = writer.finish().unwrap();
    stops_within_the_budget("styles of xls", budget, || read_all(&file));
    // The record of an Array that goes on in many Continue records.
    let file = long_array(400);
    stops_within_the_budget("the Ptg of an Array", budget, || read_all(&file));
    // The text styles of the runs of an ods: all in one Cell, so that the
    // budget runs out before the body reaches the thread that compresses,
    // whose blocks are outside it (§10.1).
    let runs = (1..=4_000).map(|hundredths| {
        let mut font = Font::default();
        font.size = Some(f64::from(hundredths) / 100.0);
        TextRun::new("a").with_font(font)
    });
    let rich = RichText::new(runs);
    stops_within_the_budget("text styles of ods", budget, || {
        let options = WriteOptions::default().memory_budget(budget);
        let mut writer = Writer::create(std::io::sink(), Format::Ods, options)?;
        writer.start_sheet("Data", &[])?;
        writer.add_row(0, [(0, CellInput::new(Value::RichText(&rich)))], None)?;
        writer.finish().map(drop)
    });
    // The changed fields of a csv (#889 12.7b).
    stops_within_the_budget("changes of a csv", budget, || {
        let options = EditOptions::default()
            .format(Format::Csv)
            .memory_budget(budget);
        let mut editor = Editor::open(Cursor::new(Vec::new()), options)?;
        (0..100_000).try_for_each(|row| editor.set_cell(row, 0, CellInput::new("changed")))
    });
    // The record of a csv that the Editor writes again, as long as its file
    // and its changes make it, in UTF-32.
    let long: Vec<u8> = format!("\u{FEFF}a,{}\r\n", "x".repeat(100_000))
        .chars()
        .flat_map(|character| u32::from(character).to_le_bytes())
        .collect();
    let new = "y".repeat(400_000);
    let mut error = None;
    let peak_of_record = peak(|| {
        let options = EditOptions::default()
            .format(Format::Csv)
            .memory_budget(budget);
        error = Editor::open(Cursor::new(long.as_slice()), options)
            .and_then(|mut editor| {
                editor.set_cell(0, 0, CellInput::new(new.as_str()))?;
                editor.save(std::io::sink(), SaveOptions::default())
            })
            .err()
            .map(|error| error.kind());
    });
    assert!(
        matches!(error, None | Some(ErrorKind::MemoryBudgetExceeded)),
        "{error:?}"
    );
    assert!(
        peak_of_record <= budget + FIXED,
        "a record of a csv: {peak_of_record} bytes, {error:?}"
    );
    // A `meta:value-type` as long as what is left of the budget: it is not
    // copied, and the property of a type unknown is not there.
    let mut properties = DocumentProperties::default();
    properties.custom = vec![("a".to_owned(), PropertyValue::Number(1.0))];
    let options = WriteOptions::default().properties(properties);
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let file = writer.finish().unwrap();
    let meta = package::parts(&file)
        .into_iter()
        .find(|(name, _)| name == "meta.xml")
        .unwrap()
        .1;
    let long = format!("meta:value-type=\"{}\"", "x".repeat(400_000));
    let meta = meta.replace("meta:value-type=\"float\"", &long);
    let file = rezip::with_part(&file, "meta.xml", &meta);
    let mut read = None;
    let peak = peak(|| {
        let options = ReadOptions::default().memory_budget(budget);
        let mut reader = Reader::open(Cursor::new(file.as_slice()), options).unwrap();
        read = Some(reader.properties().unwrap().custom);
    });
    assert_eq!(read, Some(Vec::new()));
    assert!(peak <= budget + FIXED, "value-type: {peak} bytes");
}

/// Runs `work`, which must run out of `budget`, and checks its peak.
fn stops_within_the_budget(
    what: &str,
    budget: usize,
    mut work: impl FnMut() -> cellstream::Result<()>,
) {
    let mut error = None;
    let peak = peak(|| error = work().err().map(|error| error.kind()));
    assert_eq!(error, Some(ErrorKind::MemoryBudgetExceeded), "{what}");
    assert!(peak <= budget + FIXED, "{what}: {peak} bytes");
}

/// Reads the Document Properties and the rows of the first Sheet of `file`
/// with the smallest budget.
fn read_all(file: &[u8]) -> cellstream::Result<()> {
    let options = ReadOptions::default().memory_budget(MIN_MEMORY_BUDGET);
    let mut reader = Reader::open(Cursor::new(file), options)?;
    reader.properties()?;
    reader.select_sheet(0)?;
    while reader.next_row()?.is_some() {}
    Ok(())
}

/// An xls with a Formula followed by an `Array` record ([MS-XLS] 2.4.4) that
/// goes on in `continues` full `Continue` records.
fn long_array(continues: usize) -> Vec<u8> {
    const MAX_DATA: u16 = 8224;
    let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cell = CellInput::new(Value::Number(2.0)).with_formula("=1+1");
    writer.add_row(0, [(0, cell)], None).unwrap();
    let file = writer.finish().unwrap();
    let mut container = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    let mut stream = Vec::new();
    container
        .open_stream("/Workbook")
        .unwrap()
        .read_to_end(&mut stream)
        .unwrap();
    // The end of the Formula record (0x0006), in the Sheet.
    let formula = xls_records::split_records(&stream)
        .into_iter()
        .find(|&(_, kind, _)| kind == 0x0006)
        .map(|(at, _, data)| at + 4 + data.len())
        .unwrap();
    let mut records = Vec::new();
    for at in 0..=continues {
        // `Array` (0x0221), then `Continue` (0x003C).
        let kind: u16 = if at == 0 { 0x0221 } else { 0x003C };
        records.extend(kind.to_le_bytes());
        records.extend(MAX_DATA.to_le_bytes());
        records.extend([0; MAX_DATA as usize]);
    }
    stream.splice(formula..formula, records);
    container
        .create_stream("/Workbook")
        .unwrap()
        .write_all(&stream)
        .unwrap();
    container.into_inner().into_inner()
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
