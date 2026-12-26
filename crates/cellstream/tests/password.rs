//! Spec §6, §8.1: the `password` of `ReadOptions` and `WriteOptions` (#32).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    ErrorKind, Format, ReadOptions, Reader, Value, WriteOptions, Writer, create_path, open_path,
};

const PASSWORD: &str = "pàss€1";

// #32, user decision: never in a message, in `Debug` or in a log.
#[test]
fn debug_never_shows_the_password() {
    let read = ReadOptions::default().password(PASSWORD);
    let write = WriteOptions::default().password(PASSWORD);
    for text in [format!("{read:?}"), format!("{write:#?}")] {
        assert!(text.contains("Password(..)"), "{text}");
        assert!(!text.contains("ss€1"), "{text}");
    }
}

// #32, user decision: an error, never a file in clear.
#[test]
fn a_csv_with_a_password_is_usage() {
    let options = WriteOptions::default().password(PASSWORD);
    let error = Writer::create(Vec::new(), Format::Csv, options.clone()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(error.to_string(), "a csv cannot have a password");
    let error = cellstream::csv::Writer::create(Vec::new(), options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// #32, user decision: an empty password is what a form left blank gives, and
// Excel saves such a file in clear (`generation-log-password-limits.json`).
#[test]
fn an_empty_password_to_write_is_usage() {
    for format in [Format::Xls, Format::Xlsx, Format::Ods] {
        let options = WriteOptions::default().password("");
        let error = Writer::create(Vec::new(), format, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{format:?}");
        assert_eq!(error.to_string(), "the password is empty", "{format:?}");
    }
}

// #32, user decision: beyond 255 characters Excel refuses to save. It counts
// UTF-16 units: it takes 127 emoji and refuses 128
// (`generation-log-password-limits.json`).
#[test]
fn a_password_over_255_utf16_units_is_a_limit() {
    let create = |format, password: String| {
        let options = WriteOptions::default().password(password);
        Writer::create(Vec::new(), format, options).unwrap_err()
    };
    for format in [Format::Xlsx, Format::Ods] {
        for password in ["a".repeat(256), "😀".repeat(128)] {
            let error = create(format, password);
            assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{format:?}");
            assert_eq!(
                error.to_string(),
                "the password is longer than 255 UTF-16 code units"
            );
        }
        for password in ["a".repeat(255), "😀".repeat(127)] {
            assert_ne!(create(format, password).kind(), ErrorKind::LimitExceeded);
        }
    }
}

// #32, user decision: as Excel does (`generation-log-password-limits.json`).
#[test]
fn a_workbook_in_clear_opens_with_any_password() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/excel");
    for name in ["values.xlsx", "values.xls", "values.ods"] {
        let options = ReadOptions::default().password("a".repeat(300));
        let mut reader = open_path(format!("{fixtures}/{name}"), options).unwrap();
        assert!(!reader.sheets().unwrap().is_empty(), "{name}");
    }
    let options = ReadOptions::default()
        .format(Format::Csv)
        .password(PASSWORD);
    assert!(Reader::open(Cursor::new("a,b"), options).is_ok());
}

// #32, user decision: a missing password keeps its kind, and is not a wrong
// one; to read, an empty password is one not given.
#[test]
fn a_missing_password_is_encrypted_and_not_wrong() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/excel");
    for name in [
        "protection-encrypted.xlsx",
        "protection-encrypted-255.xlsx",
        "protection-encrypted.xls",
    ] {
        for options in [
            ReadOptions::default(),
            ReadOptions::default().password(String::new()),
        ] {
            let error = open_path(format!("{fixtures}/{name}"), options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Encrypted, "{name}");
            assert!(!error.is_wrong_password(), "{name}");
        }
    }
}

// Spec §9.5: RC4 CryptoAPI of 128 bits, as Excel 16 writes it.
#[test]
fn an_encrypted_xls_opens_with_its_password() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/excel/protection-encrypted.xls"
    );
    let mut reader = open_path(path, ReadOptions::default().password("cellstream")).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let cell = row.get(0).unwrap();
    assert_eq!(cell.value(), Value::String("encrypted"));
    assert!(reader.next_row().unwrap().is_none());
    for password in ["Cellstream", "cellstream ", PASSWORD, &"a".repeat(300)] {
        let error = open_path(path, ReadOptions::default().password(password)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Encrypted, "{password}");
        assert!(error.is_wrong_password(), "{password}");
        assert_eq!(error.to_string(), "the password is wrong");
    }
}

// Spec §9.5: Agile with AES-256 and SHA-512, as Excel 16 writes it, through
// the facade and through the Reader of xlsx.
#[test]
fn an_encrypted_xlsx_opens_with_its_password() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/excel");
    let longest = format!("{}b", "a".repeat(254));
    for (name, right) in [
        ("protection-encrypted.xlsx", "cellstream"),
        ("protection-encrypted-255.xlsx", &longest),
    ] {
        let path = format!("{fixtures}/{name}");
        let options = |password: &str| ReadOptions::default().password(password);
        let mut reader = open_path(&path, options(right)).unwrap();
        assert_eq!(reader.format(), Format::Xlsx);
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_some(), "{name}");
        let file = fs::File::open(&path).unwrap();
        assert!(cellstream::xlsx::Reader::open(file, options(right)).is_ok());

        for password in ["Cellstream", &right[1..], PASSWORD, &"a".repeat(300)] {
            let error = open_path(&path, options(password)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Encrypted, "{name}");
            assert!(error.is_wrong_password(), "{name}");
            assert_eq!(error.to_string(), "the password is wrong");
        }
        let declared = options(right).format(Format::Xls);
        let error = open_path(&path, declared).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
}

/// The Cells of every Sheet of the Workbook at `path`, with their Style, and
/// its title.
fn read_all(path: &str, options: ReadOptions) -> Vec<String> {
    let mut reader = open_path(path, options).unwrap();
    assert_eq!(reader.format(), Format::Ods);
    let mut all = vec![format!("{:?}", reader.properties().unwrap().title)];
    for sheet in 0..reader.sheets().unwrap().len() {
        reader.select_sheet(sheet).unwrap();
        all.push(reader.sheets().unwrap()[sheet].name().to_owned());
        while let Some(row) = reader.next_row().unwrap() {
            for (column, cell) in row.cells() {
                all.push(format!("{} {column} {:?}", row.index(), cell.value()));
            }
        }
    }
    all
}

// Spec §9.5: the three encryptions of LibreOffice 26.8, of the same Workbook
// as `libreoffice/properties.ods`.
#[test]
fn an_encrypted_ods_opens_with_its_password() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/libreoffice");
    let clear = read_all(
        &format!("{fixtures}/properties.ods"),
        ReadOptions::default(),
    );
    assert!(clear[0].starts_with("Some("), "{clear:?}");
    assert!(clear.len() > 2, "{clear:?}");
    for name in ["aes256-cbc", "argon2id", "blowfish"] {
        let path = format!("{fixtures}/encrypted/{name}.ods");
        let options = |password: &str| ReadOptions::default().password(password);
        assert_eq!(read_all(&path, options(PASSWORD)), clear, "{name}");

        for password in ["Pàss€1", "pàss€1 ", "VelvetSweatshop", &"a".repeat(300)] {
            let error = open_path(&path, options(password)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Encrypted, "{name}");
            assert!(error.is_wrong_password(), "{name}");
            assert_eq!(error.to_string(), "the password is wrong");
        }
        for options in [ReadOptions::default(), options("")] {
            let error = open_path(&path, options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Encrypted, "{name}");
            assert!(!error.is_wrong_password(), "{name}");
        }
    }
}

#[test]
fn a_refused_password_leaves_the_path_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    for extension in ["csv", "xls", "xlsx", "ods"] {
        let path = dir.path().join(format!("old.{extension}"));
        fs::write(&path, "before").unwrap();
        let options = WriteOptions::default().password(PASSWORD);
        let error = create_path(&path, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{extension}");
        assert!(!format!("{error} {error:?}").contains("ss€1"));
        assert_eq!(fs::read(&path).unwrap(), b"before", "{extension}");
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
}
