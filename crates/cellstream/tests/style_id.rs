//! A `StyleId` holds only for the Writer or the Reader that gave it (spec
//! §6; decision of the user, #827 11.4e, #55).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, ErrorKind, Format, ReadOptions, Reader, Style, StyleId, WriteOptions, Writer,
};

const STYLED: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];

fn writer(format: Format) -> Writer<Cursor<Vec<u8>>> {
    let sink = Cursor::new(Vec::new());
    Writer::create(sink, format, WriteOptions::default()).unwrap()
}

fn bold() -> Style {
    let mut style = Style::default();
    style.font.bold = Some(true);
    style
}

/// A Workbook with a bold Cell and one without a Style.
fn workbook(format: Format) -> Vec<u8> {
    let mut writer = writer(format);
    let id = writer.add_style(bold()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let cells = [
        (0, CellInput::new(1.0).with_style(id)),
        (1, CellInput::new(2.0)),
    ];
    writer.add_row(0, cells, None).unwrap();
    writer.finish().unwrap().into_inner()
}

fn open(file: Vec<u8>) -> Reader<Cursor<Vec<u8>>> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    reader
}

/// The `StyleId` of the two Cells of [`workbook`].
fn read_ids(format: Format) -> [StyleId; 2] {
    let mut reader = open(workbook(format));
    let row = reader.next_row().unwrap().unwrap();
    [0, 1].map(|column| row.get(column).unwrap().style())
}

// Each id has a position that the Writer under test knows too.
#[test]
fn a_style_id_of_another_object_is_usage_in_a_writer() {
    for format in STYLED {
        let mut other = writer(format);
        let mut foreign = vec![
            other.add_style(Style::default()).unwrap(),
            other.add_style(bold()).unwrap(),
            writer(Format::Csv).add_style(bold()).unwrap(),
        ];
        foreign.extend(read_ids(format));

        let mut writer = writer(format);
        let own = writer.add_style(bold()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        for id in foreign {
            let on_the_cell = [(0, CellInput::new(1.0).with_style(id))];
            let error = writer.add_row(0, on_the_cell, None).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?} {id:?}");
            assert_eq!(error.location().column(), Some(0), "{format:?}");
            let on_the_row = [(0, CellInput::new(1.0))];
            let error = writer.add_row(0, on_the_row, Some(id)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?} {id:?}");
        }
        // The error does not poison: the row is written with its own ids.
        let cells = [(0, CellInput::new(1.0).with_style(own))];
        writer.add_row(0, cells, Some(own)).unwrap();
        let mut reader = open(writer.finish().unwrap().into_inner());
        let id = reader.next_row().unwrap().unwrap().get(0).unwrap().style();
        assert_eq!(
            reader.style(id).unwrap().font.bold,
            Some(true),
            "{format:?}"
        );
    }
}

// Two Readers of the same file too: each id has a position that the Reader
// under test knows.
#[test]
fn a_style_id_of_another_object_is_usage_in_a_reader() {
    for format in [Format::Csv, Format::Xlsx, Format::Xls, Format::Ods] {
        let read = |file: Vec<u8>| {
            let options = ReadOptions::default().format(format);
            let mut reader = Reader::open(Cursor::new(file), options).unwrap();
            reader.select_sheet(0).unwrap();
            let id = reader.next_row().unwrap().unwrap().get(0).unwrap().style();
            (reader, id)
        };
        let (reader, own) = read(workbook(format));
        let (_, of_a_reader) = read(workbook(format));
        let of_a_writer = writer(format).add_style(bold()).unwrap();
        for id in [of_a_reader, of_a_writer] {
            let error = reader.style(id).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{format:?} {id:?}");
        }
        let bold = (format != Format::Csv).then_some(true);
        assert_eq!(reader.style(own).unwrap().font.bold, bold, "{format:?}");
    }
}

// The ids are of the Reader, not of the Sheet they were read from.
#[test]
fn a_style_id_holds_after_another_sheet_is_selected() {
    for format in STYLED {
        let mut reader = open(workbook(format));
        let id = reader.next_row().unwrap().unwrap().get(0).unwrap().style();
        reader.select_sheet(0).unwrap();
        let again = reader.next_row().unwrap().unwrap().get(0).unwrap().style();
        assert_eq!(id, again, "{format:?}");
        assert_eq!(reader.style(id).unwrap().font.bold, Some(true));
    }
}

// A csv discards the Styles, so no id can give a wrong one (spec §9.4).
#[test]
fn a_csv_writer_takes_the_style_id_of_another_object() {
    let mut csv = writer(Format::Csv);
    csv.start_sheet("S", &[]).unwrap();
    for (row, id) in (0..).zip(read_ids(Format::Xlsx)) {
        let cells = [(0, CellInput::new(1.0).with_style(id))];
        csv.add_row(row, cells, Some(id)).unwrap();
    }
    assert_eq!(csv.finish().unwrap().into_inner(), b"1\r\n1\r\n");
}

// An `Option<StyleId>` in each `CellInput` costs what it did as a `u32`.
#[test]
fn an_optional_style_id_is_eight_bytes() {
    assert_eq!(size_of::<Option<StyleId>>(), 8);
}
