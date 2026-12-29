//! The Editor of xls (spec §9.2, §9.6): copy of the Compound File, path and
//! signatures.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use cellstream::{
    CellInput, CellRange, EditOptions, Editor, ErrorKind, Format, ReadOptions, Reader, SaveOptions,
    Style, edit_path,
};

#[path = "common/files.rs"]
mod files;
#[path = "common/parallel.rs"]
mod parallel;

use files::{files, fixture};

const PASSWORD: &str = "pàss€1";

fn open(file: Vec<u8>, options: EditOptions) -> cellstream::Result<Editor<Cursor<Vec<u8>>>> {
    Editor::open(Cursor::new(file), options)
}

fn save(file: Vec<u8>) -> Vec<u8> {
    let editor = open(file, EditOptions::default()).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

/// An entry of a Compound File: its path, its content, and, of a storage, its
/// class, its state bits and its times.
type Entry = (
    String,
    Vec<u8>,
    Option<([u8; 16], u32, SystemTime, SystemTime)>,
);

/// The entries of a Compound File; an error of the `cfb` crate is its text.
fn entries(file: &[u8]) -> Result<Vec<Entry>, String> {
    let mut source = cfb::CompoundFile::open(Cursor::new(file)).map_err(|e| e.to_string())?;
    let walked: Vec<_> = source.walk().collect();
    let entry = |entry: cfb::Entry| {
        let mut data = Vec::new();
        if entry.is_stream() {
            let mut stream = source.open_stream(entry.path())?;
            stream.read_to_end(&mut data)?;
        }
        let of_storage = (!entry.is_stream()).then(|| {
            let bits = entry.state_bits();
            let class = *entry.clsid().as_bytes();
            (class, bits, entry.created(), entry.modified())
        });
        let path = entry.path().to_string_lossy().replace('\\', "/");
        Ok((path, data, of_storage))
    };
    let read: std::io::Result<Vec<_>> = walked.into_iter().map(entry).collect();
    read.map_err(|e| e.to_string())
}

/// The xls of `name` with what `change` does to its Compound File.
fn changed(
    name: &str,
    change: impl FnOnce(&mut cfb::CompoundFile<Cursor<Vec<u8>>>) -> std::io::Result<()>,
) -> Vec<u8> {
    let bytes = fs::read(fixture(name)).unwrap();
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
    change(&mut file).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

// Spec §9.6: what is not touched stays as it is: every stream and storage of
// every xls of Excel and of the corpus, but for the `Book` of Excel 95 next
// to a `Workbook`.
#[test]
fn every_stream_of_an_unchanged_xls_is_identical() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/files");
    let mut paths = files(&fixture(""), &["xls", "xlt"]);
    paths.extend(files(&corpus, &["xls", "xlt"]));
    let copied = parallel::map(&paths, |path| {
        let bytes = fs::read(path).unwrap();
        // Not an xls, encrypted or broken.
        let Ok(editor) = open(bytes.clone(), EditOptions::default()) else {
            return false;
        };
        assert_eq!(editor.format(), Format::Xls);
        let saved = editor.save(Vec::new(), SaveOptions::default());
        let (Ok(copy), Ok(mut before)) = (&saved, entries(&bytes)) else {
            let error = saved.err().map(|error| error.kind());
            assert!(
                matches!(error, None | Some(ErrorKind::Corrupt)),
                "{}: {error:?}",
                path.display()
            );
            return false;
        };
        // One of them has a `WorkBook`.
        let is = |path: &str, name| path.eq_ignore_ascii_case(name);
        if before.iter().any(|(path, ..)| is(path, "/Workbook")) {
            before.retain(|(path, ..)| !is(path, "/Book"));
        }
        let after = entries(copy).unwrap();
        // Not printed whole: the streams are long.
        assert!(after == before, "{}", path.display());
        true
    });
    let copied = copied.into_iter().filter(|copied| *copied).count();
    assert!(copied > 50, "{copied}");
    if corpus.is_dir() {
        assert!(copied > 550, "{copied}");
    }
}

// Spec §9.6 (12.0c, D25): the Workbook of Excel 5.0/95 goes, so that its old
// Cells are not left in the file; alone, `Book` is the Workbook.
#[test]
fn the_book_of_excel_95_goes_only_next_to_a_workbook() {
    let dual = changed("excel-02-values.xls", |file| {
        file.create_stream("/BOOK")?.write_all(b"old Cells")?;
        file.create_storage("/_VBA_PROJECT_CUR")?;
        file.create_stream("/_VBA_PROJECT_CUR/Book")?
            .write_all(b"a macro")
    });
    let names = |file: &[u8]| -> Vec<String> {
        let entries = entries(file).unwrap().into_iter();
        entries.map(|(path, ..)| path).collect()
    };
    assert!(names(&dual).contains(&"/BOOK".to_owned()));
    let copy = names(&save(dual));
    assert!(!copy.contains(&"/BOOK".to_owned()), "{copy:?}");
    assert!(copy.contains(&"/_VBA_PROJECT_CUR/Book".to_owned()));

    let alone = changed("excel-02-values.xls", |file| {
        let mut data = Vec::new();
        file.open_stream("/Workbook")?.read_to_end(&mut data)?;
        file.remove_stream("/Workbook")?;
        file.create_stream("/Book")?.write_all(&data)
    });
    assert_eq!(entries(&save(alone.clone())), entries(&alone));
}

// Spec §9.6 (12.0c, D6): any change breaks the signature.
#[test]
fn a_signed_xls_is_refused() {
    let stream = changed("excel-02-values.xls", |file| {
        file.create_stream("/_signatures")?.write_all(b"s")
    });
    let storage = changed("excel-02-values.xls", |file| {
        file.create_storage("/_xmlsignatures")
    });
    for signed in [stream, storage] {
        let error = open(signed, EditOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        assert!(error.to_string().contains("digital signature"), "{error}");
    }
}

#[test]
fn the_sheets_of_an_xls_are_those_of_the_reader() {
    let path = fixture("sheet-kinds.xls");
    let mut editor = edit_path(&path, EditOptions::default()).unwrap();
    let mut reader = cellstream::open_path(&path, ReadOptions::default()).unwrap();
    assert_eq!(editor.sheets(), reader.sheets().unwrap());
    let sheets = editor.sheets().to_vec();
    for (index, sheet) in sheets.iter().enumerate() {
        let selected = editor.select_sheet(sheet.name());
        if sheet.kind() == cellstream::SheetKind::Worksheet {
            assert_eq!(selected.unwrap(), index);
        } else {
            assert_eq!(selected.unwrap_err().kind(), ErrorKind::Usage);
        }
    }
    let error = editor.select_sheet("no such Sheet").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.6 (12.0c, D4): `xls` and `xlt` hold for every xls.
#[test]
fn an_extension_that_says_something_else_than_xls_is_usage() {
    let file = fs::read(fixture("excel-02-values.xls")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.xls", "a.XLT", "a.dat", "a"] {
        let editor = open(file.clone(), EditOptions::default()).unwrap();
        let path = dir.path().join(name);
        editor.save_path(&path, SaveOptions::default()).unwrap();
        assert_eq!(entries(&fs::read(path).unwrap()), entries(&file), "{name}");
    }
    for name in ["xlsx", "xlsm", "xltx", "xltm", "ods", "ots", "csv"] {
        let editor = open(file.clone(), EditOptions::default()).unwrap();
        let target = dir.path().join(format!("b.{name}"));
        let error = editor.save_path(&target, SaveOptions::default());
        assert_eq!(error.unwrap_err().kind(), ErrorKind::Usage, "{name}");
        assert!(!target.exists());
    }
}

#[test]
fn an_xls_is_replaced_on_the_path_it_was_opened_from() {
    let dir = tempfile::tempdir().unwrap();
    // Opened from a name that says another format: it had it already.
    let path = dir.path().join("book.xlsx");
    let file = fs::read(fixture("excel-02-values.xls")).unwrap();
    fs::write(&path, &file).unwrap();
    let editor = edit_path(&path, EditOptions::default()).unwrap();
    editor.save_path(&path, SaveOptions::default()).unwrap();
    assert_eq!(entries(&fs::read(&path).unwrap()), entries(&file));
}

// Spec §9.5, §9.6: cellstream writes no encrypted xls, and an encrypted one
// cannot be edited yet; one without a password ignores what opens it.
#[test]
fn the_passwords_of_an_xls() {
    let clear = fs::read(fixture("excel-02-values.xls")).unwrap();
    let options = EditOptions::default().password(PASSWORD);
    let editor = open(clear.clone(), options).unwrap();
    let options = SaveOptions::default().remove_password(true);
    let copy = editor.save(Vec::new(), options).unwrap();
    assert_eq!(entries(&copy), entries(&clear));

    let editor = open(clear, EditOptions::default()).unwrap();
    let mut sink = Vec::new();
    let options = SaveOptions::default().password(PASSWORD);
    let error = editor.save(&mut sink, options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(sink.len(), 0);

    let encrypted = fs::read(fixture("protection-encrypted.xls")).unwrap();
    let error = open(encrypted.clone(), EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Encrypted);
    // Excel's own password opens it, without one given.
    let encrypted = fs::read(fixture("velvet-sweatshop.xls")).unwrap();
    let error = open(encrypted, EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
}

// Spec §9.6: an operation whose box is open.
#[test]
fn the_changes_of_an_xls_are_unsupported_for_now() {
    let file = fs::read(fixture("excel-02-values.xls")).unwrap();
    let mut editor = open(file, EditOptions::default()).unwrap();
    let range = CellRange::new(0, 0, 0, 0).unwrap();
    for result in [
        editor.set_cell(0, 0, CellInput::new(1.0)),
        editor.append_row([(0, CellInput::new(1.0))]),
        editor.add_style(&Style::default()).map(drop),
        editor.set_style(range, &Style::default()),
        editor.clear_style(range),
    ] {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::UnsupportedFormat);
    }
}

// Spec §9.2, §9.6: a stream longer than its chain, also one that cellstream
// does not read, stops the save.
#[test]
fn a_broken_stream_is_corrupt_in_save() {
    let mut file = changed("excel-02-values.xls", |file| {
        file.create_stream("/Last")?.write_all(&[1; 9000])
    });
    // [MS-CFB] 2.6.1: the name starts the directory entry, the size is at
    // 0x78.
    let name: Vec<u8> = "Last\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let entry = file.windows(name.len()).position(|at| at == name).unwrap();
    file[entry + 0x78..entry + 0x7C].copy_from_slice(&90_000_u32.to_le_bytes());
    let options = ReadOptions::default();
    assert!(Reader::open(Cursor::new(file.clone()), options).is_ok());
    let editor = open(file, EditOptions::default()).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
}
