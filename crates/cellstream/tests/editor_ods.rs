//! The Editor of ods (spec §9.3, §9.5, §9.6): copy, path, password and
//! signatures.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};

use cellstream::{
    CellInput, CellRange, EditOptions, Editor, Error, ErrorKind, Format, ReadOptions, Reader,
    SaveOptions, Style, Value, WriteOptions, Writer, edit_path,
};

#[path = "common/files.rs"]
mod files;

use files::{files, fixture};

const PASSWORD: &str = "pàss€1";
const SPREADSHEET: &str = "application/vnd.oasis.opendocument.spreadsheet";

fn open(file: Vec<u8>, options: EditOptions) -> cellstream::Result<Editor<Cursor<Vec<u8>>>> {
    Editor::open(Cursor::new(file), options)
}

fn save(file: Vec<u8>, opened: Option<&str>, options: SaveOptions) -> Vec<u8> {
    let edit = opened.map_or_else(EditOptions::default, |p| EditOptions::default().password(p));
    open(file, edit).unwrap().save(Vec::new(), options).unwrap()
}

/// An ods written by cellstream with one Cell, encrypted with `password`.
fn written(password: Option<&str>) -> Vec<u8> {
    let mut options = WriteOptions::default();
    if let Some(password) = password {
        options = options.password(password);
    }
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new("secret"))], None)
        .unwrap();
    writer.finish().unwrap()
}

/// The entries of the package: their names in order, and each one as it is
/// stored.
fn raw(file: &[u8]) -> Vec<(String, u32, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index_raw(i).unwrap();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            (entry.name().unwrap().into_owned(), entry.crc32(), data)
        })
        .collect()
}

/// Whether two packages hold the same entries, without printing them.
fn same(one: &[u8], other: &[u8]) -> bool {
    raw(one) == raw(other)
}

/// The content of each entry of a package in clear.
fn content(file: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            (entry.name().unwrap().into_owned(), data)
        })
        .collect()
}

/// `file` with the entries of `more` at its end.
fn with_entries(file: &[u8], more: &[(&str, &str)]) -> Vec<u8> {
    let mut source = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..source.len() {
        target
            .raw_copy_file(source.by_index_raw(i).unwrap())
            .unwrap();
    }
    for (name, data) in more {
        target
            .start_file(*name, zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        target.write_all(data.as_bytes()).unwrap();
    }
    target.finish().unwrap().into_inner()
}

/// The first Cell of an ods, read with `password`.
fn first_cell(file: &[u8], password: Option<&str>) -> cellstream::Result<String> {
    let options =
        password.map_or_else(ReadOptions::default, |p| ReadOptions::default().password(p));
    let mut reader = Reader::open(Cursor::new(file.to_vec()), options)?;
    reader.select_sheet(0)?;
    let row = reader.next_row()?.unwrap();
    let text = match row.cells().next().unwrap().1.value() {
        Value::String(text) => (*text).to_owned(),
        other => format!("{other:?}"),
    };
    Ok(text)
}

fn is_encrypted(file: &[u8]) -> bool {
    Reader::open(Cursor::new(file.to_vec()), ReadOptions::default())
        .is_err_and(|error| error.kind() == ErrorKind::Encrypted)
}

// Spec §9.6: what is not touched stays as it is, the manifest, the anchored
// shapes and charts too, in every ods that Excel and LibreOffice saved.
#[test]
fn every_part_of_an_unchanged_ods_is_identical() {
    let dir = fixture("").join("..");
    let mut saved = 0;
    for path in files(&dir, &["ods"]) {
        let bytes = fs::read(&path).unwrap();
        let Ok(editor) = open(bytes.clone(), EditOptions::default()) else {
            continue;
        };
        assert_eq!(editor.format(), Format::Ods);
        let copy = editor.save(Vec::new(), SaveOptions::default()).unwrap();
        assert!(same(&copy, &bytes), "{}", path.display());
        saved += 1;
    }
    assert!(saved > 50, "{saved}");
}

#[test]
fn the_sheets_of_an_ods_are_those_of_the_reader() {
    let path = fixture("sheets.ods");
    let mut editor = edit_path(&path, EditOptions::default()).unwrap();
    let mut reader = cellstream::open_path(&path, ReadOptions::default()).unwrap();
    assert_eq!(editor.sheets(), reader.sheets().unwrap());
    let name = editor.sheets()[1].name().to_owned();
    assert_eq!(editor.select_sheet(name.as_str()).unwrap(), 1);
    let error = editor.select_sheet("no such Sheet").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.6: an operation whose box is open is UnsupportedFormat.
#[test]
fn an_ods_takes_no_change_of_its_cells_yet() {
    let mut editor = open(written(None), EditOptions::default()).unwrap();
    let range: CellRange = "A1".parse().unwrap();
    let style = Style::default();
    let errors: [Result<(), Error>; 5] = [
        editor.set_cell(0, 0, CellInput::new(1.0)),
        editor.append_row([(0, CellInput::new(1.0))]),
        editor.add_style(&style).map(drop),
        editor.set_style(range, &style),
        editor.clear_style(range),
    ];
    for error in errors {
        assert_eq!(error.unwrap_err().kind(), ErrorKind::UnsupportedFormat);
    }
}

// Spec §9.6: any change breaks the signature of the document; that of the
// macros goes with them.
#[test]
fn a_signed_ods_is_refused_and_signed_macros_are_copied() {
    let signed = with_entries(
        &written(None),
        &[("META-INF/documentsignatures.xml", "<s/>")],
    );
    let error = open(signed, EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert!(error.to_string().contains("digital signature"), "{error}");

    let macros = with_entries(
        &written(None),
        &[
            ("Basic/script-lc.xml", "<b/>"),
            ("META-INF/macrosignatures.xml", "<s/>"),
        ],
    );
    let copy = save(macros.clone(), None, SaveOptions::default());
    assert!(same(&copy, &macros));
}

// Spec §9.6: the mimetype decides which extension the file takes.
#[test]
fn an_extension_that_says_something_else_than_the_ods_is_usage() {
    let sheet = written(None);
    let template = {
        let mut source = zip::ZipArchive::new(Cursor::new(&sheet)).unwrap();
        let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::DEFAULT
            .compression_method(zip::CompressionMethod::Stored);
        target.start_file("mimetype", stored).unwrap();
        write!(target, "{SPREADSHEET}-template").unwrap();
        for i in 1..source.len() {
            target
                .raw_copy_file(source.by_index_raw(i).unwrap())
                .unwrap();
        }
        target.finish().unwrap().into_inner()
    };
    for (file, own, other) in [(sheet, "ods", "ots"), (template, "ots", "ods")] {
        let dir = tempfile::tempdir().unwrap();
        for name in [format!("a.{own}"), "a.dat".to_owned(), "a".to_owned()] {
            let editor = open(file.clone(), EditOptions::default()).unwrap();
            editor
                .save_path(dir.path().join(name), SaveOptions::default())
                .unwrap();
        }
        for name in [other, "xlsx", "xlsm", "xltx", "xltm", "xls", "xlt", "csv"] {
            let editor = open(file.clone(), EditOptions::default()).unwrap();
            let target = dir.path().join(format!("b.{name}"));
            let error = editor
                .save_path(&target, SaveOptions::default())
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{own} as {name}");
            assert!(!target.exists());
        }
    }
}

#[test]
fn an_ods_is_replaced_on_the_path_it_was_opened_from() {
    let dir = tempfile::tempdir().unwrap();
    // Opened from a name that says another format: it had it already.
    let path = dir.path().join("book.xlsx");
    let bytes = written(None);
    fs::write(&path, &bytes).unwrap();
    let editor = edit_path(&path, EditOptions::default()).unwrap();
    editor.save_path(&path, SaveOptions::default()).unwrap();
    assert!(same(&fs::read(&path).unwrap(), &bytes));
}

// Spec §9.6: saved with the password that opened it, another one or none, in
// the encryption of the Writers (§9.5), whatever LibreOffice encrypted it
// with: part by part or whole.
#[test]
fn an_encrypted_ods_keeps_changes_or_loses_its_password() {
    let dir = fixture("").join("../libreoffice/encrypted");
    for name in ["aes256-cbc", "argon2id", "blowfish"] {
        let bytes = fs::read(dir.join(format!("{name}.ods"))).unwrap();
        let cell = first_cell(&bytes, Some(PASSWORD)).unwrap();

        let kept = save(bytes.clone(), Some(PASSWORD), SaveOptions::default());
        assert!(is_encrypted(&kept), "{name}");
        assert_eq!(first_cell(&kept, Some(PASSWORD)).unwrap(), cell, "{name}");

        let other = save(
            bytes.clone(),
            Some(PASSWORD),
            SaveOptions::default().password("another"),
        );
        assert_eq!(first_cell(&other, Some("another")).unwrap(), cell, "{name}");
        assert!(first_cell(&other, Some(PASSWORD)).is_err(), "{name}");

        let clear = save(
            bytes,
            Some(PASSWORD),
            SaveOptions::default().remove_password(true),
        );
        assert!(!is_encrypted(&clear), "{name}");
        assert_eq!(first_cell(&clear, None).unwrap(), cell, "{name}");
        let manifest = String::from_utf8(content(&clear)["META-INF/manifest.xml"].clone()).unwrap();
        assert!(!manifest.contains("encryption-data"), "{name}: {manifest}");
        assert!(!manifest.contains("manifest:size"), "{name}: {manifest}");
    }
}

// Every part is encrypted and comes back, also those that cellstream does
// not read, such as the chart objects, and one that the manifest misses.
#[test]
fn every_part_goes_through_the_encryption() {
    let original = with_entries(
        &fs::read(fixture("unread-contents.ods")).unwrap(),
        &[
            ("Pictures/not listed.png", "picture"),
            ("META-INF/macrosignatures.xml", "<s/>"),
        ],
    );
    let encrypted = save(
        original.clone(),
        None,
        SaveOptions::default().password(PASSWORD),
    );
    assert!(is_encrypted(&encrypted));
    let stored = raw(&encrypted);
    let names: Vec<_> = stored.iter().map(|(name, ..)| name.clone()).collect();
    assert_eq!(names[0], "mimetype");
    for (name, _, data) in &stored {
        let before = &content(&original)[name];
        if name == "mimetype" || name.ends_with('/') {
            assert_eq!(data, before, "{name}");
        } else if name != "META-INF/manifest.xml" {
            assert!(data != before, "{name}");
        }
    }

    let clear = save(
        encrypted.clone(),
        Some(PASSWORD),
        SaveOptions::default().remove_password(true),
    );
    let (before, after) = (content(&original), content(&clear));
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    for (name, data) in &before {
        if name != "META-INF/manifest.xml" {
            assert!(&after[name] == data, "{name}");
        }
    }
    // Encrypted once more, from a file that cellstream itself encrypted.
    let again = save(encrypted, Some(PASSWORD), SaveOptions::default());
    assert_eq!(
        first_cell(&again, Some(PASSWORD)).unwrap(),
        first_cell(&original, None).unwrap()
    );
}

#[test]
fn the_password_rules_hold_for_an_ods() {
    let encrypted = written(Some(PASSWORD));
    for options in [
        EditOptions::default(),
        EditOptions::default().password("no"),
    ] {
        let error = open(encrypted.clone(), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Encrypted);
    }
    // A password given for a file in clear is ignored.
    let clear = written(None);
    let copy = save(clear.clone(), Some(PASSWORD), SaveOptions::default());
    assert!(same(&copy, &clear));
    let options = SaveOptions::default().remove_password(true);
    let copy = save(clear.clone(), None, options);
    assert!(same(&copy, &clear));

    let editor = open(clear, EditOptions::default()).unwrap();
    let options = SaveOptions::default().password("a").remove_password(true);
    let mut sink = Vec::new();
    let error = editor.save(&mut sink, options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(sink.len(), 0);
}
