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
pub(crate) mod files;

use files::{files, fixture};

/// An entry of an archive: its name, method, CRC, size and stored bytes.
pub(crate) type RawEntry = (Vec<u8>, String, u32, u64, Vec<u8>);

/// The entries of the package `file` in order, as the archive stores them.
pub(crate) fn raw(file: &[u8]) -> Vec<RawEntry> {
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
pub(crate) fn same(one: &[u8], other: &[u8]) -> bool {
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

/// An xlsx whose `[Content_Types].xml` is what `change` makes of it.
fn with_types(change: impl Fn(&str) -> String) -> Vec<u8> {
    with_part("[Content_Types].xml", change)
}

/// An xlsx whose part `part` is what `change` makes of it.
pub(crate) fn with_part(part: &str, change: impl Fn(&str) -> String) -> Vec<u8> {
    changed_part(xlsx(&["Data"], None), part, change)
}

/// `file` with the text of its part `part` changed.
pub(crate) fn changed_part(file: Vec<u8>, part: &str, change: impl Fn(&str) -> String) -> Vec<u8> {
    let mut source = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..source.len() {
        let mut entry = source.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        // Only the part to change must be text.
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        if name == part {
            data = change(&String::from_utf8(data).unwrap()).into_bytes();
        }
        target
            .start_file(name, zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        target.write_all(&data).unwrap();
    }
    target.finish().unwrap().into_inner()
}

/// The error of saving `file` as `name`, in a directory where a file of that
/// name is already there: a refusal leaves it as it was.
fn save_as(file: &[u8], name: &str) -> Option<ErrorKind> {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join(name);
    fs::write(&target, b"old").unwrap();
    let editor = open(file.to_vec(), EditOptions::default()).unwrap();
    match editor.save_path(&target, SaveOptions::default()) {
        Ok(()) => {
            assert!(same(&fs::read(&target).unwrap(), file), "{name}");
            None
        }
        Err(error) => {
            assert_eq!(fs::read(&target).unwrap(), b"old", "{name}");
            assert_eq!(names(dir.path()), [name]);
            Some(error.kind())
        }
    }
}

// Spec §9.6: the type written in the file decides, not the macros.
#[test]
fn an_extension_that_says_something_else_is_usage() {
    let sheet = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
    let types = [
        ("xlsx", sheet),
        (
            "xlsm",
            "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
        ),
        (
            "xltx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
        ),
        (
            "xltm",
            "application/vnd.ms-excel.template.macroEnabled.main+xml",
        ),
    ];
    for (own, media_type) in types {
        let file = with_types(|xml| {
            assert!(xml.contains(sheet));
            xml.replace(sheet, media_type)
        });
        for name in ["a.dat", "a.tmp", "a", &format!("a.{own}")] {
            assert_eq!(save_as(&file, name), None, "{own} as {name}");
        }
        let upper = format!("a.{}", own.to_uppercase());
        assert_eq!(save_as(&file, &upper), None, "{upper}");
        let others = [
            "xlsx", "xlsm", "xltx", "xltm", "ods", "ots", "xls", "xlt", "csv",
        ];
        for other in others.into_iter().filter(|&other| other != own) {
            let name = format!("a.{other}");
            assert_eq!(
                save_as(&file, &name),
                Some(ErrorKind::Usage),
                "{own} as {name}"
            );
        }
    }
}

// [ECMA-376-2] §7.3: without an `Override`, the `Default` of the extension;
// part names in any case. With neither, the file says no type.
#[test]
fn the_type_of_the_workbook_part_is_found_as_opc_gives_it() {
    let upper = with_types(|xml| xml.replace("/xl/workbook.xml", "/XL/Workbook.XML"));
    assert_eq!(save_as(&upper, "a.xlsx"), None);
    let by_default = with_types(|xml| {
        let start = xml.find("<Override PartName=\"/xl/workbook.xml\"").unwrap();
        let end = start + xml[start..].find("/>").unwrap() + 2;
        let mut changed = xml.to_owned();
        changed.replace_range(start..end, "");
        changed.replace(
            "ContentType=\"application/xml\"",
            "ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"",
        )
    });
    assert_eq!(save_as(&by_default, "a.xlsx"), None);
    assert_eq!(save_as(&by_default, "a.xlsm"), Some(ErrorKind::Usage));
    let none = with_types(|xml| xml.replace("sheet.main+xml", "other+xml"));
    assert_eq!(save_as(&none, "a.xlsx"), Some(ErrorKind::Usage));
    assert_eq!(save_as(&none, "a.dat"), None);
}

/// A copy of the fixture `editing/<name>` in `dir`.
fn copy_of(name: &str, dir: &Path) -> std::path::PathBuf {
    let target = dir.join(name);
    fs::copy(fixture("editing").join(name), &target).unwrap();
    target
}

// Spec §9.6: on the path it was opened from the extension is not checked, the
// file had that name already.
#[test]
fn the_opened_path_keeps_its_wrong_extension() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["macro-as.xlsx", "template-as.xlsx", "plain-as.xlsm"] {
        let path = copy_of(name, dir.path());
        for target in [path.clone(), dir.path().join(".").join(name)] {
            let editor = edit_path(&path, EditOptions::default()).unwrap();
            editor.save_path(target, SaveOptions::default()).unwrap();
        }
    }
    // Another path is checked, also with the same extension.
    for (name, own) in [("macro-as.xlsx", "xlsm"), ("template-as.xlsx", "xltx")] {
        let path = dir.path().join(name);
        let editor = edit_path(&path, EditOptions::default()).unwrap();
        let error = editor
            .save_path(dir.path().join("other.xlsx"), SaveOptions::default())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{name}");
        let editor = edit_path(&path, EditOptions::default()).unwrap();
        let target = dir.path().join(format!("other.{own}"));
        editor.save_path(target, SaveOptions::default()).unwrap();
    }
    // An Editor from a source has no opened path.
    let path = dir.path().join("macro-as.xlsx");
    let editor = Editor::open(File::open(&path).unwrap(), EditOptions::default()).unwrap();
    let error = editor.save_path(&path, SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.6: on the opened path a link is followed to the file that was read.
#[cfg(unix)]
#[test]
fn a_link_is_followed_on_the_opened_path() {
    use std::os::unix::fs::{MetadataExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let real = copy_of("recalc.xlsx", dir.path());
    let other = dir.path().join("other.xlsx");
    fs::write(&other, b"old").unwrap();
    let link = dir.path().join("link.xlsx");
    symlink(&real, &link).unwrap();
    let inode = |path: &Path| fs::metadata(path).unwrap().ino();

    let before = inode(&real);
    let editor = edit_path(&link, EditOptions::default()).unwrap();
    editor.save_path(&link, SaveOptions::default()).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_ne!(inode(&real), before);

    // Retargeted after the opening: what was not read is not written.
    let before = inode(&real);
    let editor = edit_path(&link, EditOptions::default()).unwrap();
    fs::remove_file(&link).unwrap();
    symlink(&other, &link).unwrap();
    editor.save_path(&link, SaveOptions::default()).unwrap();
    assert_ne!(inode(&real), before);
    assert_eq!(fs::read(&other).unwrap(), b"old");

    // Another path that is a link: the link is replaced (spec §10.4).
    let second = dir.path().join("second.xlsx");
    symlink(&other, &second).unwrap();
    let editor = edit_path(&real, EditOptions::default()).unwrap();
    editor.save_path(&second, SaveOptions::default()).unwrap();
    assert!(!fs::symlink_metadata(&second).unwrap().is_symlink());
    assert_eq!(fs::read(&other).unwrap(), b"old");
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
    let error = edit_path(fixture("excel-02-values.xls"), EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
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

/// An xlsx with one more package relationship, of type `kind`.
fn related(kind: &str) -> Vec<u8> {
    with_part("_rels/.rels", |xml| {
        let more = format!(r#"<Relationship Id="s" Type="{kind}" Target="more.bin"/>"#);
        let changed = xml.replace("</Relationships>", &(more + "</Relationships>"));
        assert_ne!(changed, xml);
        changed
    })
}

// Spec §9.6: any change breaks the signature of the Workbook
// ([ECMA-376-2] §6.5.4.3), which the Reader ignores.
#[test]
fn a_signed_workbook_is_refused() {
    let signed = related(
        "http://schemas.openxmlformats.org/package/2006/relationships/digital-signature/origin",
    );
    let error = open(signed.clone(), EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::EditRefused);
    assert!(error.to_string().contains("digital signature"), "{error}");
    let options = cellstream::ReadOptions::default();
    assert!(cellstream::Reader::open(Cursor::new(signed), options).is_ok());
}

// Spec §9.6: the signature of the VBA project is copied with it.
#[test]
fn a_signed_vba_project_is_copied() {
    let macros = fs::read(fixture("editing/macro-as.xlsx")).unwrap();
    let mut zip = zip::ZipWriter::new_append(Cursor::new(macros)).unwrap();
    let relationships = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProjectSignature" Target="vbaProjectSignature.bin"/></Relationships>"#;
    for (name, data) in [
        ("xl/_rels/vbaProject.bin.rels", relationships),
        ("xl/vbaProjectSignature.bin", "signature"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    let file = zip.finish().unwrap().into_inner();
    let editor = open(file.clone(), EditOptions::default()).unwrap();
    let copy = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(same(&copy, &file));
}

/// What saving `file`, opened with `password`, as `options` say gives.
fn resave(file: &[u8], password: &str, options: SaveOptions) -> cellstream::Result<Vec<u8>> {
    let edit = EditOptions::default().password(password);
    open(file.to_vec(), edit).unwrap().save(Vec::new(), options)
}

/// The package in `file`, which opens only with `password`.
fn decrypted(file: &[u8], password: &str) -> Vec<u8> {
    assert!(!file.starts_with(b"PK"));
    let error = open(file.to_vec(), EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Encrypted);
    let clear = SaveOptions::default().remove_password(true);
    resave(file, password, clear).unwrap()
}

// Spec §9.6: with the password it was opened with, in Agile with AES-256
// also a file that LibreOffice encrypted with AES-128.
#[test]
fn an_encrypted_workbook_keeps_its_password() {
    let excel = fs::read(fixture("protection-encrypted.xlsx")).unwrap();
    let standard = fs::read(fixture("../libreoffice/encrypted/standard.xlsx")).unwrap();
    for (file, password) in [(excel, "cellstream"), (standard, "pàss€1")] {
        let saved = resave(&file, password, SaveOptions::default()).unwrap();
        assert!(same(
            &decrypted(&saved, password),
            &decrypted(&file, password)
        ));
        let agile = b"keyBits=\"256\"";
        assert!(saved.windows(agile.len()).any(|bytes| bytes == agile));
    }
}

#[test]
fn an_encrypted_workbook_is_saved_on_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.xlsx");
    fs::write(&path, xlsx(&["Data"], Some("secret"))).unwrap();
    let editor = edit_path(&path, EditOptions::default().password("secret")).unwrap();
    editor.save_path(&path, SaveOptions::default()).unwrap();
    let saved = fs::read(&path).unwrap();
    assert!(same(&decrypted(&saved, "secret"), &xlsx(&["Data"], None)));
    assert_eq!(names(dir.path()), ["a.xlsx"]);
}

// Spec §9.6: another password, also for a Workbook in clear, whose password
// at the opening is ignored.
#[test]
fn a_workbook_is_saved_with_another_password() {
    let clear = xlsx(&["Data"], None);
    let save = SaveOptions::default().password("other");
    for file in [clear.clone(), xlsx(&["Data"], Some("secret"))] {
        let saved = resave(&file, "secret", save.clone()).unwrap();
        assert!(same(&decrypted(&saved, "other"), &clear));
        let wrong = open(saved, EditOptions::default().password("secret")).unwrap_err();
        assert!(wrong.is_wrong_password());
    }
    for save in [
        SaveOptions::default(),
        SaveOptions::default().remove_password(true),
    ] {
        assert!(same(&resave(&clear, "secret", save).unwrap(), &clear));
    }
}

// Spec §9.6 (user decision, #889 12.0c, D7): the password that opened the
// Workbook is the one that stays, not a wrong one given for it.
#[test]
fn the_fixed_password_of_excel_stays() {
    let file = fs::read(fixture("velvet-sweatshop.xlsx")).unwrap();
    let clear = |file: &[u8]| {
        assert!(!file.starts_with(b"PK"));
        resave(file, "", SaveOptions::default().remove_password(true)).unwrap()
    };
    for given in ["", "wrong"] {
        let saved = resave(&file, given, SaveOptions::default()).unwrap();
        assert!(same(&clear(&saved), &clear(&file)), "{given}");
    }
}

// Spec §9.5, §9.6: refused before anything is written.
#[test]
fn a_wrong_choice_of_the_password_leaves_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a.xlsx");
    fs::write(&target, b"old").unwrap();
    let password = |text: &str| SaveOptions::default().password(text);
    let long = "a".repeat(256);
    for file in [xlsx(&["Data"], None), xlsx(&["Data"], Some("secret"))] {
        for (save, kind) in [
            (password("other").remove_password(true), ErrorKind::Usage),
            (password("").remove_password(true), ErrorKind::Usage),
            (password(""), ErrorKind::Usage),
            (password(&long), ErrorKind::LimitExceeded),
        ] {
            let edit = EditOptions::default().password("secret");
            let editor = open(file.clone(), edit).unwrap();
            let error = editor.save_path(&target, save).unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(fs::read(&target).unwrap(), b"old");
            assert_eq!(names(dir.path()), ["a.xlsx"]);
        }
    }
}

// Spec §9.5, §10.3: the archive to encrypt is a temporary file of the
// directory of the options; a Workbook in clear needs none.
#[test]
fn encrypting_uses_the_temporary_directory() {
    let options = EditOptions::default()
        .password("secret")
        .temp_dir("missing-directory");
    let editor = open(xlsx(&["Data"], None), options.clone()).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap();
    let editor = open(xlsx(&["Data"], Some("secret")), options).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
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
