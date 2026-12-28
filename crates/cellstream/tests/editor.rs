//! The Editor (spec §6, §9.6): opening a Workbook and saving it.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::Path;

use cellstream::{
    EditOptions, Editor, ErrorKind, Format, SaveOptions, SheetInfo, SheetKind, SheetVisibility,
    WriteOptions, Writer, edit_path,
};

#[path = "common/files.rs"]
mod files;

use files::{files, fixture};

/// An entry of an archive: its name, method, CRC, size and stored bytes.
type RawEntry = (Vec<u8>, String, u32, u64, Vec<u8>);

/// The entries of the package `file` in order, as the archive stores them.
fn raw(file: &[u8]) -> Vec<RawEntry> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index_raw(i).unwrap();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            let name = entry.name_raw().to_vec();
            let method = format!("{:?}", entry.compression());
            (name, method, entry.crc32(), entry.size(), data)
        })
        .collect()
}

/// Whether two packages hold the same entries, without printing them.
fn same(one: &[u8], other: &[u8]) -> bool {
    raw(one) == raw(other)
}

/// An xlsx with one Sheet for each of `names`, encrypted with `password`.
fn xlsx(names: &[&str], password: Option<&str>) -> Vec<u8> {
    let mut options = WriteOptions::default();
    if let Some(password) = password {
        options = options.password(password);
    }
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, options).unwrap();
    for name in names {
        writer.start_sheet(name, &[]).unwrap();
    }
    writer.finish().unwrap()
}

fn open(file: Vec<u8>, options: EditOptions) -> cellstream::Result<Editor<Cursor<Vec<u8>>>> {
    Editor::open(Cursor::new(file), options)
}

/// The names of the files in `dir`.
fn names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

// Spec §9.6: what is not touched stays as it is, in every xlsx that Excel and
// LibreOffice saved.
#[test]
fn every_part_of_an_unchanged_workbook_is_identical() {
    let mut saved = 0;
    for path in files(&fixture(""), &["xlsx", "xlsm"]) {
        let bytes = fs::read(&path).unwrap();
        // An encrypted one is a Compound File.
        if !bytes.starts_with(b"PK") {
            continue;
        }
        let editor = open(bytes.clone(), EditOptions::default()).unwrap();
        assert_eq!(editor.format(), Format::Xlsx);
        let copy = editor.save(Vec::new(), SaveOptions::default()).unwrap();
        assert!(same(&copy, &bytes), "{}", path.display());
        saved += 1;
    }
    assert!(saved > 50, "{saved}");
}

#[test]
fn the_sheets_are_those_of_the_reader() {
    for name in ["excel-02-values.xlsx", "editing/strict.xlsx"] {
        let path = fixture(name);
        let editor = edit_path(&path, EditOptions::default()).unwrap();
        let mut reader = cellstream::open_path(&path, cellstream::ReadOptions::default()).unwrap();
        assert_eq!(editor.sheets(), reader.sheets().unwrap(), "{name}");
    }
    let editor = open(xlsx(&["One", "Two"], None), EditOptions::default()).unwrap();
    let names: Vec<_> = editor.sheets().iter().map(SheetInfo::name).collect();
    assert_eq!(names, ["One", "Two"]);
    assert_eq!(editor.sheets()[1].kind(), SheetKind::Worksheet);
    assert_eq!(editor.sheets()[1].visibility(), SheetVisibility::Visible);
}

// Spec §9.6, §10.4: on a new file or on the same one, through the sibling.
#[test]
fn a_path_is_replaced_by_the_saved_workbook() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.xlsx");
    let bytes = xlsx(&["Data"], None);
    fs::write(&source, &bytes).unwrap();
    for target in ["new.xlsx", "source.xlsx"] {
        let target = dir.path().join(target);
        let editor = edit_path(&source, EditOptions::default()).unwrap();
        editor.save_path(&target, SaveOptions::default()).unwrap();
        assert!(same(&fs::read(&target).unwrap(), &bytes));
    }
    assert_eq!(names(dir.path()).len(), 2);
}

/// `file` with the data of its last entry past the end of the file: it opens,
/// and copying it fails (APPNOTE 4.4.8).
fn cut_entry(mut file: Vec<u8>) -> Vec<u8> {
    let last = file.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
    file[last + 20..last + 24].copy_from_slice(&0x00FF_FFFF_u32.to_le_bytes());
    file
}

// Spec §9.6: if anything fails, the file at the path stays as it was.
#[test]
fn a_failed_save_leaves_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.xlsx");
    let mut zip = zip::ZipWriter::new_append(Cursor::new(xlsx(&["Data"], None))).unwrap();
    zip.start_file("extra.bin", zip::write::SimpleFileOptions::DEFAULT)
        .unwrap();
    zip.write_all(b"extra").unwrap();
    let bytes = cut_entry(zip.finish().unwrap().into_inner());
    fs::write(&source, &bytes).unwrap();
    let editor = edit_path(&source, EditOptions::default()).unwrap();
    let error = editor
        .save_path(&source, SaveOptions::default())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt);
    assert_eq!(error.location().part(), Some("extra.bin"));
    assert_eq!(fs::read(&source).unwrap(), bytes);
    assert_eq!(names(dir.path()), ["source.xlsx"]);
}

/// A sink on a full disk.
struct Full;

impl Write for Full {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("disk full"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_sink_that_fails_is_io() {
    let editor = open(xlsx(&["Data"], None), EditOptions::default()).unwrap();
    let error = editor.save(Full, SaveOptions::default()).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::Io);
}

// Spec §9.6: a File Format whose box is open is `UnsupportedFormat`.
#[test]
fn the_other_file_formats_are_unsupported() {
    for name in ["excel-02-values.xls", "excel-02-values.ods"] {
        let error = edit_path(fixture(name), EditOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat, "{name}");
    }
    let csv = EditOptions::default().format(Format::Csv);
    let error = open(b"a,b\r\n".to_vec(), csv).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
    let error = open(b"a,b\r\n".to_vec(), EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
}

#[test]
fn wrong_options_are_usage() {
    let file = xlsx(&["Data"], None);
    for options in [
        EditOptions::default().format(Format::Ods),
        EditOptions::default().memory_budget(1024),
    ] {
        let error = open(file.clone(), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
    // The declared format against the content, before what is not there yet.
    let error = edit_path(
        fixture("excel-02-values.xls"),
        EditOptions::default().format(Format::Xlsx),
    )
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

#[test]
fn a_missing_file_is_io() {
    let error = edit_path("missing.xlsx", EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
}

// Spec §9.6: an encrypted Workbook is never written in clear unless asked;
// writing it encrypted is still to come (#889 12.1e).
#[test]
fn an_encrypted_workbook_is_not_saved_in_clear_by_itself() {
    let file = xlsx(&["Data"], Some("secret"));
    let error = open(file.clone(), EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Encrypted);

    let options = EditOptions::default().password("secret");
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.xlsx");
    let editor = open(file.clone(), options.clone()).unwrap();
    let error = editor
        .save_path(&target, SaveOptions::default())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
    assert_eq!(names(dir.path()), [""; 0]);

    let editor = open(file, options).unwrap();
    let save = SaveOptions::default().remove_password(true);
    let clear = editor.save(Vec::new(), save).unwrap();
    assert!(same(&clear, &xlsx(&["Data"], None)));
}

#[test]
fn a_password_to_save_with_is_never_ignored() {
    let editor = open(xlsx(&["Data"], None), EditOptions::default()).unwrap();
    let save = SaveOptions::default().password("secret");
    let error = editor.save(Vec::new(), save).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
}

#[test]
fn debug_never_shows_the_password() {
    let edit = EditOptions::default().password("secret");
    let save = SaveOptions::default().password("secret");
    for text in [format!("{edit:?}"), format!("{save:?}")] {
        assert!(text.contains("Password(..)"), "{text}");
        assert!(!text.contains("secret"), "{text}");
    }
}

// Spec §10: one Memory Budget for the index of the source and of the copy.
#[test]
fn the_index_of_the_copy_counts_in_the_memory_budget() {
    let mut zip = zip::ZipWriter::new_append(Cursor::new(xlsx(&["Data"], None))).unwrap();
    for i in 0..5_000 {
        zip.start_file(
            format!("xl/media/{i:060}"),
            zip::write::SimpleFileOptions::DEFAULT,
        )
        .unwrap();
    }
    let file = zip.finish().unwrap().into_inner();
    let small = EditOptions::default().memory_budget(cellstream::MIN_MEMORY_BUDGET);
    let editor = open(file.clone(), small).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    let editor = open(file.clone(), EditOptions::default()).unwrap();
    let copy = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(same(&copy, &file));
}

#[test]
fn an_editor_is_send() {
    fn send<T: Send>() {}
    send::<Editor<File>>();
}
