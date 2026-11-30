//! Streaming Write of ods, read back with the `zip` crate and with
//! [`ods::Reader`].
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Read};

use cellstream::{ErrorKind, ReadOptions, SheetVisibility, WriteOptions, ods};

/// The parts of `file`, in the order of the archive.
fn parts(file: &[u8]) -> Vec<(String, String)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            (entry.name().unwrap().into_owned(), text)
        })
        .collect()
}

fn writer() -> ods::Writer<Vec<u8>> {
    ods::Writer::create(Vec::new(), WriteOptions::default()).unwrap()
}

fn reader(file: Vec<u8>) -> ods::Reader<Cursor<Vec<u8>>> {
    ods::Reader::open(Cursor::new(file), ReadOptions::default()).unwrap()
}

#[test]
fn the_package_has_the_parts_of_the_spec_in_order() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let file = writer.finish().unwrap();
    let names: Vec<String> = parts(&file).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "mimetype",
            "META-INF/manifest.xml",
            "styles.xml",
            "content.xml"
        ]
    );
}

#[test]
fn the_mimetype_is_at_the_fixed_positions_of_odf() {
    // ODF 1.4 Part 2 §3.3: first, not compressed, without an extra field.
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let file = writer.finish().unwrap();
    let media_type = b"application/vnd.oasis.opendocument.spreadsheet";
    assert_eq!(&file[..2], b"PK");
    // LibreOffice cannot open a stored entry with a data descriptor.
    assert_eq!(file[6] & 0x08, 0, "general purpose flag: data descriptor");
    assert_eq!(&file[8..10], &[0, 0], "compression method: stored");
    assert_eq!(&file[28..30], &[0, 0], "extra field length");
    assert_eq!(&file[30..38], b"mimetype");
    assert_eq!(&file[38..38 + media_type.len()], media_type);
}

#[test]
fn the_sheets_are_read_back_in_order() {
    let mut writer = writer();
    for name in [
        "One",
        "Two & <three>",
        "A name longer than the thirty-one characters of Excel",
    ] {
        writer.start_sheet(name, &[]).unwrap();
    }
    let mut reader = reader(writer.finish().unwrap());
    let sheets: Vec<(String, SheetVisibility)> = reader
        .sheets()
        .unwrap()
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    assert_eq!(
        sheets,
        [
            ("One".to_owned(), SheetVisibility::Visible),
            ("Two & <three>".to_owned(), SheetVisibility::Visible),
            (
                "A name longer than the thirty-one characters of Excel".to_owned(),
                SheetVisibility::Visible
            ),
        ]
    );
    reader.select_sheet(1).unwrap();
    assert!(reader.next_row().unwrap().is_none());
}

#[test]
fn sheet_names_must_be_unique_and_not_empty() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    for (name, kind) in [
        ("", ErrorKind::LimitExceeded),
        ("DATA", ErrorKind::LimitExceeded),
        ("a\u{1}b", ErrorKind::InvalidValue),
    ] {
        let error = writer.start_sheet(name, &[]).unwrap_err();
        assert_eq!(error.kind(), kind, "{name:?}: {error}");
    }
    // The Writer stays usable, and the characters Excel refuses are fine.
    writer
        .start_sheet("[Other]: * ? / \\ 'quoted'", &[])
        .unwrap();
    let mut reader = reader(writer.finish().unwrap());
    assert_eq!(reader.sheets().unwrap().len(), 2);
}

#[test]
fn finish_without_a_sheet_is_a_usage_error() {
    let error = writer().finish().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}
