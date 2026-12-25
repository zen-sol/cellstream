//! Spec §6: `WriteOptions::compression`, the deflate level of xlsx and ods.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{CellInput, ErrorKind, Format, ReadOptions, Value, WriteOptions, Writer};

/// The text of the Cell of `row`: words that repeat, so the levels differ.
fn text(row: u32) -> String {
    format!("order {} of customer {}", row * 7919 % 1000, row * 31 % 97)
}

const ROWS: u32 = 2000;

fn written(format: Format, options: WriteOptions) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    for row in 0..ROWS {
        let text = text(row);
        let cells = [
            (0, CellInput::from(Value::Number(f64::from(row) * 1.25))),
            (1, CellInput::from(Value::from(text.as_str()))),
        ];
        writer.add_row(row, cells, None).unwrap();
    }
    writer.finish().unwrap()
}

fn at_level(format: Format, level: u8) -> Vec<u8> {
    written(format, WriteOptions::default().compression(level))
}

// #833, user decision: the default is level 5.
#[test]
fn the_default_is_level_5() {
    for format in [Format::Xlsx, Format::Ods] {
        let default = written(format, WriteOptions::default());
        assert!(default == at_level(format, 5), "{format:?}");
        assert!(default != at_level(format, 6), "{format:?}");
    }
}

#[test]
fn every_level_reads_back_and_the_fastest_gives_the_largest_file() {
    for format in [Format::Xlsx, Format::Ods] {
        let mut sizes = Vec::new();
        for level in 1..=9 {
            let file = at_level(format, level);
            sizes.push(file.len());
            let mut reader =
                cellstream::Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
            reader.select_sheet(0).unwrap();
            let mut rows = 0;
            while let Some(row) = reader.next_row().unwrap() {
                let (_, cell) = row.cells().find(|(column, _)| *column == 1).unwrap();
                assert_eq!(cell.value(), Value::from(text(rows).as_str()));
                rows += 1;
            }
            assert_eq!(rows, ROWS, "{format:?}, level {level}");
        }
        assert_eq!(sizes.iter().max(), sizes.first(), "{format:?}: {sizes:?}");
        assert!(sizes[8] < sizes[0], "{format:?}: {sizes:?}");
    }
}

// As the other invalid options (§6, §9.4).
#[test]
fn a_level_outside_1_to_9_is_usage() {
    for format in [Format::Xlsx, Format::Ods] {
        for level in [0, 10, u8::MAX] {
            let options = WriteOptions::default().compression(level);
            let error = Writer::create(Vec::new(), format, options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?}, {level}");
            assert_eq!(
                error.to_string(),
                format!("the compression level must be from 1 to 9, {level} given")
            );
        }
    }
}

// #833, user decision: ignored where nothing is compressed, as the
// `CsvOptions` of another File Format.
#[test]
fn csv_and_xls_ignore_the_level() {
    for format in [Format::Csv, Format::Xls] {
        let default = written(format, WriteOptions::default());
        for level in [0, 1, 9, 10] {
            assert!(default == at_level(format, level), "{format:?}, {level}");
        }
    }
}
