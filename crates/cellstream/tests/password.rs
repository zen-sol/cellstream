//! Spec §6, §8.1: the `password` of `ReadOptions` and `WriteOptions` (#32).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Read, Seek, SeekFrom};

use cellstream::{
    CellInput, DocumentProperties, ErrorKind, Format, PageOrientation, ReadOptions, Reader,
    SheetOptions, Value, WriteOptions, Writer, create_path, open_path,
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
        Writer::create(Vec::new(), format, options).map(drop)
    };
    for format in [Format::Xlsx, Format::Ods] {
        for password in ["a".repeat(256), "😀".repeat(128)] {
            let error = create(format, password).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{format:?}");
            assert_eq!(
                error.to_string(),
                "the password is longer than 255 UTF-16 code units"
            );
        }
        for password in ["a".repeat(255), "😀".repeat(127)] {
            let kind = create(format, password).map_err(|error| error.kind());
            assert_ne!(kind, Err(ErrorKind::LimitExceeded), "{format:?}");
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

// Spec §9.5: the XOR obfuscation and the RC4 of 40 bits of an xls, saved by
// Excel 16, and the Standard AES-128 of an xlsx, as LibreOffice 26.8 writes it
// (`make-fixtures.ps1 -Only ciphers`, `scripts/encrypted_fixtures.py`). Agile
// with AES-128 and SHA-1 is only in the files of the corpus (`encryptAES.xlsx`,
// `encryptSHA1.xlsx`): neither Excel nor LibreOffice writes it here.
#[test]
fn the_older_encryptions_open_with_their_password() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files");
    let properties = read_all(
        &format!("{fixtures}/excel/properties.xlsx"),
        ReadOptions::default(),
    );
    let secret = ["None", "secret", "0 0 String(\"encrypted\")"].map(String::from);
    // With the start of the record or of the stream that says which one it is.
    for (name, says, clear) in [
        (
            "excel/protection-encrypted-xor.xls",
            &b"\x2f\0\x06\0\0\0"[..],
            &secret[..],
        ),
        (
            "excel/protection-encrypted-rc4.xls",
            &b"\x2f\0\x36\0\x01\0\x01\0"[..],
            &properties[..],
        ),
        (
            "libreoffice/encrypted/standard.xlsx",
            &b"\x03\0\x02\0\x24\0\0\0"[..],
            &properties[..],
        ),
    ] {
        let path = format!("{fixtures}/{name}");
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.windows(says.len()).any(|part| part == says), "{name}");
        let options = |password: &str| ReadOptions::default().password(password);
        assert_eq!(
            read_all(&path, options(PASSWORD))[1..],
            clear[1..],
            "{name}"
        );
        let error = open_path(&path, options("wrong")).unwrap_err();
        assert!(error.is_wrong_password(), "{name}");
        let error = open_path(&path, ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Encrypted, "{name}");
        assert!(!error.is_wrong_password(), "{name}");
    }
}

// #32, user decision: the limits of a password are those of Excel 16, as
// `make-fixtures.ps1 -Only password-limits` found them.
#[test]
fn the_limits_of_a_password_are_those_of_excel() {
    let log = include_str!("files/excel/generation-log-password-limits.json");
    let log: serde_json::Value = serde_json::from_str(log.trim_start_matches('\u{feff}')).unwrap();
    let outcomes = log["passwordLimits"].as_object().unwrap();
    assert_eq!(outcomes.len(), 5);
    for (case, outcome) in outcomes {
        let outcome = outcome.as_str().unwrap();
        let password = match case.as_str() {
            "empty" => String::new(),
            "255 characters" => format!("{}b", "a".repeat(254)),
            "256 characters" => format!("{}bc", "a".repeat(254)),
            "127 emoji, 254 units" => "😀".repeat(127),
            "128 emoji, 256 units" => "😀".repeat(128),
            other => panic!("a case without its password: {other}"),
        };
        let mut other = password.clone();
        other.pop();
        other.push('z');
        let options = |password: &str| WriteOptions::default().password(password.to_owned());
        let written = Writer::create(Vec::new(), Format::Xlsx, options(&password))
            .map(|_| ())
            .map_err(|error| error.kind());
        if outcome.starts_with("not saved") {
            assert_eq!(written, Err(ErrorKind::LimitExceeded), "{case}");
        } else if outcome.starts_with("saved encrypted") {
            assert!(outcome.ends_with("another last character: not opened"));
            let bytes = write_xlsx(1, options(&password));
            let read = |password: &str| {
                let options = ReadOptions::default().password(password.to_owned());
                Reader::open(Cursor::new(&bytes), options)
            };
            assert!(read(&password).is_ok(), "{case}");
            assert!(read(&other).unwrap_err().is_wrong_password(), "{case}");
        } else {
            // Excel saves in clear; cellstream refuses (user decision), and
            // reads such a file with any password, as Excel does.
            assert!(outcome.starts_with("saved in clear"), "{case}: {outcome}");
            assert!(outcome.contains("another last character: opened"));
            assert_eq!(written, Err(ErrorKind::Usage), "{case}");
            let bytes = write_xlsx(1, WriteOptions::default());
            for password in [&password, &other] {
                let options = ReadOptions::default().password(password.clone());
                assert_eq!(cells_of(&bytes, options).len(), 3, "{case}");
            }
        }
    }
}

/// As [`write_rows`], an xlsx.
fn assert_encrypted(path: &str) {
    let error = open_path(path, ReadOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Encrypted, "{path}");
}

/// What the `encrypted` example writes, as `read_all` shows it.
const WRITTEN: [&str; 5] = [
    "Some(\"a secret title\")",
    "secret",
    "0 0 String(\"segreto\")",
    "0 1 Number(1234.5)",
    "0 2 Bool(true)",
];

// Spec §9.5: LibreOffice reads what cellstream encrypts
// (`scripts/encrypted_fixtures.py`, whose conversions are in clear).
#[test]
fn libreoffice_reads_our_encrypted_files() {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/libreoffice/written-encrypted"
    );
    let password = || ReadOptions::default().password(PASSWORD);
    for (ours, theirs) in [
        ("written.xlsx", "from-xlsx.ods"),
        ("written.ods", "from-ods.xlsx"),
    ] {
        let ours = format!("{folder}/{ours}");
        assert_encrypted(&ours);
        assert_eq!(read_all(&ours, password()), WRITTEN, "{ours}");
        let theirs = read_all(&format!("{folder}/{theirs}"), ReadOptions::default());
        assert_eq!(theirs, WRITTEN, "{ours}");
    }
}

// Spec §9.5: Excel opens our xlsx and saves it back with the same password
// (`make-fixtures.ps1 -Only encrypted`).
#[test]
fn excel_saves_back_our_encrypted_xlsx() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/excel/protection-encrypted-written-resaved.xlsx"
    );
    assert_encrypted(path);
    let read = read_all(path, ReadOptions::default().password(PASSWORD));
    assert_eq!(read, WRITTEN);
}

// Spec §9.5: Excel encrypts with its own password and then asks for none,
// whatever it is given (`generation-log-encrypted.json`).
#[test]
fn the_files_of_excel_with_its_password_open_without_one() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/excel");
    for name in ["velvet-sweatshop.xlsx", "velvet-sweatshop.xls"] {
        let path = format!("{fixtures}/{name}");
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes[..4], [0xD0, 0xCF, 0x11, 0xE0], "{name}");
        for options in [
            ReadOptions::default(),
            ReadOptions::default().password("wrong"),
        ] {
            let read = read_all(&path, options);
            assert_eq!(read[1..], ["secret", "0 0 String(\"encrypted\")"], "{name}");
        }
    }
    // An xls in clear starts with the same bytes: that this one is encrypted
    // shows in its `FilePass`.
    let xls = fs::read(format!("{fixtures}/velvet-sweatshop.xls")).unwrap();
    assert!(!xls.windows(9).any(|bytes| bytes == b"encrypted"));
}

fn write_xlsx(rows: u32, options: WriteOptions) -> Vec<u8> {
    write_rows(Format::Xlsx, rows, options)
}

/// A Workbook of `rows` rows of texts that do not compress, so that the
/// encrypted package has many segments.
fn write_rows(format: Format, rows: u32, options: WriteOptions) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), format, options).unwrap();
    writer.start_sheet("Secret sheet", &[]).unwrap();
    let mut seed = 1_u64;
    for row in 0..rows {
        let texts = [0, 1, 2].map(|_| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            format!("{seed:x}")
        });
        let cells = texts.iter().map(|text| CellInput::new(text.as_str()));
        writer.add_row(row, (0..).zip(cells), None).unwrap();
    }
    writer.finish().unwrap()
}

fn cells_of(bytes: &[u8], options: ReadOptions) -> Vec<String> {
    let mut reader = Reader::open(Cursor::new(bytes), options).unwrap();
    reader.select_sheet(0).unwrap();
    let mut all = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            all.push(format!("{} {column} {:?}", row.index(), cell.value()));
        }
    }
    all
}

// Spec §9.5: the same Workbook as in clear, and only with its password. The
// Reader checks the integrity before the package.
#[test]
fn an_xlsx_written_with_a_password_opens_only_with_it() {
    for (rows, password) in [
        (1, PASSWORD),
        (3000, "😀"),
        (1, &"a".repeat(255)),
        (1, &"😀".repeat(127)),
    ] {
        let clear = write_xlsx(rows, WriteOptions::default());
        let bytes = write_xlsx(rows, WriteOptions::default().password(password));
        assert_eq!(bytes[..4], [0xD0, 0xCF, 0x11, 0xE0]);
        assert!(!bytes.windows(4).any(|window| window == b"PK\x03\x04"));

        let options = |password: &str| ReadOptions::default().password(password);
        let read = cells_of(&bytes, options(password));
        assert_eq!(read, cells_of(&clear, ReadOptions::default()));
        assert_eq!(read.len(), rows as usize * 3);

        let error = Reader::open(Cursor::new(&bytes), options("wrong")).unwrap_err();
        assert!(error.is_wrong_password());
        let error = Reader::open(Cursor::new(&bytes), ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Encrypted);
        assert!(!error.is_wrong_password());
    }
}

// Spec §9.5: the password that Excel tries by itself is taken, and protects
// nothing.
#[test]
fn an_xlsx_written_with_the_password_of_excel_opens_without_one() {
    let bytes = write_xlsx(1, WriteOptions::default().password("VelvetSweatshop"));
    assert_eq!(bytes[..4], [0xD0, 0xCF, 0x11, 0xE0]);
    let clear = cells_of(
        &write_xlsx(1, WriteOptions::default()),
        ReadOptions::default(),
    );
    for options in [
        ReadOptions::default(),
        ReadOptions::default().password("wrong"),
    ] {
        assert_eq!(cells_of(&bytes, options), clear);
    }
}

/// The streams of the Compound File in `bytes`, with their paths. The one of
/// the package is empty, and the random values of `EncryptionInfo` are
/// replaced by their lengths.
fn streams_of(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut file = cfb::CompoundFile::open_strict(Cursor::new(bytes)).unwrap();
    let paths: Vec<_> = file
        .walk()
        .filter(cfb::Entry::is_stream)
        .map(|entry| entry.path().to_owned())
        .collect();
    let mut streams = Vec::new();
    for path in paths {
        let mut bytes = Vec::new();
        let mut stream = file.open_stream(&path).unwrap();
        stream.read_to_end(&mut bytes).unwrap();
        if path.ends_with("EncryptedPackage") {
            bytes.clear();
        } else if path.ends_with("EncryptionInfo") {
            let xml = std::str::from_utf8(&bytes[8..]).unwrap();
            let blank = |(i, part): (usize, &str)| {
                // The quoted parts are the odd ones.
                let random = i % 2 == 1 && part.ends_with('=');
                if random {
                    part.len().to_string()
                } else {
                    part.to_owned()
                }
            };
            let xml: Vec<_> = xml.split('"').enumerate().map(blank).collect();
            bytes = [&bytes[..8], xml.join("\"").as_bytes()].concat();
        }
        streams.push((path.display().to_string(), bytes));
    }
    streams.sort();
    streams
}

// Spec §9.5, user decision: as Excel 16 does, down to the bytes but for the
// random values.
#[test]
fn an_encrypted_xlsx_has_the_streams_of_excel() {
    let excel = fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/excel/protection-encrypted.xlsx"
    ))
    .unwrap();
    let ours = write_xlsx(1, WriteOptions::default().password("cellstream"));
    let (ours, excel) = (streams_of(&ours), streams_of(&excel));
    assert_eq!(ours.len(), 6);
    for (ours, excel) in ours.iter().zip(&excel) {
        assert_eq!(ours.0, excel.0);
        assert_eq!(
            String::from_utf8_lossy(&ours.1),
            String::from_utf8_lossy(&excel.1)
        );
    }
    assert_eq!(ours, excel);
}

// Spec §9.5: new keys and salts for every file, or the same Workbook would
// show that it is the same.
#[test]
fn two_encrypted_xlsx_share_no_random_value() {
    let values = || {
        let bytes = write_xlsx(1, WriteOptions::default().password(PASSWORD));
        let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
        let mut xml = String::new();
        let mut info = file.open_stream("/EncryptionInfo").unwrap();
        info.seek(SeekFrom::Start(8)).unwrap();
        info.read_to_string(&mut xml).unwrap();
        let mut values: HashSet<String> = xml
            .split('"')
            // The quoted parts are the odd ones.
            .skip(1)
            .step_by(2)
            .filter(|part| part.ends_with('='))
            .map(str::to_owned)
            .collect();
        assert_eq!(values.len(), 7, "{xml}");
        let mut package = Vec::new();
        let mut stream = file.open_stream("/EncryptedPackage").unwrap();
        stream.read_to_end(&mut package).unwrap();
        values.insert(format!("{:?}", &package[8..24]));
        values
    };
    assert!(values().is_disjoint(&values()));
}

// A failed Writer leaves the file that was there, and nothing in clear.
#[test]
fn an_encrypted_xlsx_replaces_the_path_only_at_finish() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.xlsx");
    fs::write(&path, "before").unwrap();
    let options = || {
        WriteOptions::default()
            .password(PASSWORD)
            .temp_dir(dir.path())
    };
    let writer = create_path(&path, options()).unwrap();
    assert_eq!(writer.finish().unwrap_err().kind(), ErrorKind::Usage);
    assert_eq!(fs::read(&path).unwrap(), b"before");

    let mut writer = create_path(&path, options()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"before");
    writer.finish().unwrap();
    assert!(open_path(&path, ReadOptions::default().password(PASSWORD)).is_ok());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

// Spec §9.5: the same Workbook as in clear, and only with its password, with
// parts below and above the 1,024 bytes of the checksum.
#[test]
fn an_ods_written_with_a_password_opens_only_with_it() {
    for (rows, password) in [
        (1, PASSWORD),
        (3000, "😀"),
        (0, &"a".repeat(255)),
        (1, "VelvetSweatshop"),
    ] {
        let clear = write_rows(Format::Ods, rows, WriteOptions::default());
        let options = WriteOptions::default().password(password);
        let bytes = write_rows(Format::Ods, rows, options);

        let options = |password: &str| ReadOptions::default().password(password);
        let read = cells_of(&bytes, options(password));
        assert_eq!(read, cells_of(&clear, ReadOptions::default()));
        assert_eq!(read.len(), rows as usize * 3);

        let error = Reader::open(Cursor::new(&bytes), options("wrong")).unwrap_err();
        assert!(error.is_wrong_password());
        let error = Reader::open(Cursor::new(&bytes), ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Encrypted);
        assert!(!error.is_wrong_password());
    }
}

// Spec §9.5: what the Reader takes from the parts besides `content.xml`,
// `settings.xml` and `styles.xml` read again when asked for.
#[test]
fn every_part_of_an_encrypted_ods_is_read() {
    let mut properties = DocumentProperties::default();
    properties.title = Some("Secret title".into());
    let options = WriteOptions::default()
        .password(PASSWORD)
        .properties(properties.clone())
        .normal_font("Verdana", 12.0);
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    writer.start_sheet("one", &[]).unwrap();
    let sheet = SheetOptions::default()
        .active(true)
        .frozen_panes(2, 1)
        .page_orientation(PageOrientation::Landscape);
    writer.start_sheet("two", sheet).unwrap();
    let bytes = writer.finish().unwrap();

    let options = ReadOptions::default().password(PASSWORD);
    let mut reader = Reader::open(Cursor::new(&bytes), options).unwrap();
    assert_eq!(reader.active_sheet().unwrap(), 1);
    reader.select_sheet(1).unwrap();
    assert!(reader.next_row().unwrap().is_none());
    assert_eq!(reader.frozen_panes().unwrap(), (2, 1));
    let orientation = reader.page_orientation().unwrap();
    assert_eq!(orientation, Some(PageOrientation::Landscape));
    assert_eq!(reader.properties().unwrap().title, properties.title);
    assert_eq!(reader.unread_contents().unwrap(), []);
}

/// The entries of the ZIP archive in `bytes`: the name, the method and the
/// bytes.
fn entries_of(bytes: &[u8]) -> Vec<(String, zip::CompressionMethod, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..archive.len())
        .map(|at| {
            let mut entry = archive.by_index(at).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            let name = entry.name().unwrap().into_owned();
            (name, entry.compression(), bytes)
        })
        .collect()
}

// ODF 1.4 Part 2 §3.3, §3.4.1: `mimetype` first and in clear, the manifest in
// clear, and the parts STORED. The crate `zip` checks each CRC-32.
#[test]
fn an_encrypted_ods_shows_only_its_manifest() {
    let options = WriteOptions::default().password(PASSWORD);
    let bytes = write_rows(Format::Ods, 1, options);
    let entries = entries_of(&bytes);
    let names: Vec<_> = entries.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "mimetype",
            "styles.xml",
            "content.xml",
            "meta.xml",
            "META-INF/manifest.xml"
        ]
    );
    let manifest = String::from_utf8(entries[4].2.clone()).unwrap();
    assert!(!manifest.contains("Secret"), "{manifest}");
    for (name, method, bytes) in &entries[1..4] {
        assert_eq!(*method, zip::CompressionMethod::Stored, "{name}");
        assert!(bytes.len().is_multiple_of(16), "{name}");
        assert!(manifest.contains(&format!("full-path=\"{name}\"")));
    }
    assert_eq!(manifest.matches("<manifest:encryption-data").count(), 3);
}

/// The manifest of `bytes` with what changes from file to file, sizes and
/// random values, left out, for the entry of `content.xml`.
fn encryption_of_content(bytes: &[u8]) -> Vec<String> {
    let entries = entries_of(bytes);
    let (.., manifest) = entries
        .iter()
        .find(|(name, ..)| name == "META-INF/manifest.xml")
        .unwrap();
    let manifest = std::str::from_utf8(manifest).unwrap();
    let entry = manifest.split("<manifest:file-entry ");
    let entry = entry
        .filter(|entry| entry.contains("\"content.xml\""))
        .last();
    let entry = entry.unwrap().split("</manifest:file-entry>").next();
    entry
        .unwrap()
        .split(['<', '>', ' ', '\n'])
        .map(|token| {
            let (name, value) = token.split_once('=').unwrap_or((token, ""));
            let changes = ["size", "checksum", "vector", "salt"];
            let random =
                changes.iter().any(|end| name.ends_with(end)) && !name.ends_with("key-size");
            let value = if random { "" } else { value };
            format!("{name}={value}")
        })
        .filter(|token| token.len() > 2)
        .collect()
}

// Spec §9.5, user decision: a standard form, the one of LibreOffice 26.8
// with AES-256-CBC.
#[test]
fn an_encrypted_ods_says_what_libreoffice_says() {
    let libreoffice = fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/libreoffice/encrypted/aes256-cbc.ods"
    ))
    .unwrap();
    let options = WriteOptions::default().password(PASSWORD);
    let ours = encryption_of_content(&write_rows(Format::Ods, 1, options));
    assert!(ours.len() > 10, "{ours:?}");
    assert_eq!(ours, encryption_of_content(&libreoffice));
}

// ODF 1.4 Part 2 §3.4.2: a salt and a vector for each part, new in every
// file.
#[test]
fn no_part_of_an_encrypted_ods_shares_a_random_value() {
    let mut values = HashSet::new();
    for _ in 0..2 {
        let options = WriteOptions::default().password(PASSWORD);
        let entries = entries_of(&write_rows(Format::Ods, 1, options));
        let manifest = std::str::from_utf8(&entries[4].2).unwrap();
        for name in ["salt", "initialisation-vector"] {
            for value in manifest.split(&format!("manifest:{name}=\"")).skip(1) {
                let value = value.split('"').next().unwrap();
                assert_eq!(value.len(), 24, "{value}");
                values.insert(value.to_owned());
            }
        }
    }
    // Three parts, two values each, in two files.
    assert_eq!(values.len(), 12);
}

// #32, user decision: why, and what to write instead.
#[test]
fn an_xls_with_a_password_is_usage_and_says_why() {
    let options = WriteOptions::default().password(PASSWORD);
    let error = Writer::create(Vec::new(), Format::Xls, options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(
        error.to_string(),
        "an xls cannot have a password: its encryption, RC4, is weak; write an xlsx instead"
    );
}

#[test]
fn a_refused_password_leaves_the_path_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    for extension in ["csv", "xls"] {
        let path = dir.path().join(format!("old.{extension}"));
        fs::write(&path, "before").unwrap();
        let options = WriteOptions::default().password(PASSWORD);
        let error = create_path(&path, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{extension}");
        assert!(!format!("{error} {error:?}").contains("ss€1"));
        assert_eq!(fs::read(&path).unwrap(), b"before", "{extension}");
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}
