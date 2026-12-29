//! The Editor of xls (spec §9.2, §9.6): copy of the Compound File, path and
//! signatures.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use cellstream::{
    CellInput, CellRange, Color, EditOptions, Editor, ErrorKind, ErrorValue, Font, Format,
    ReadOptions, Reader, RichText, SaveOptions, Style, TextRun, Value, WriteOptions, edit_path,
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

/// Whether the Workbook stream of an xls has a `FilePass` among the first
/// records of its Globals ([MS-XLS] 2.4.117).
fn has_file_pass(entries: &[Entry]) -> bool {
    let workbook =
        |path: &str| path.eq_ignore_ascii_case("/Workbook") || path.eq_ignore_ascii_case("/Book");
    let Some((_, data, _)) = entries.iter().find(|(path, ..)| workbook(path)) else {
        return false;
    };
    let mut rest = data.as_slice();
    for _ in 0..4 {
        let Some((head, tail)) = rest.split_first_chunk::<4>() else {
            break;
        };
        if head[..2] == [0x2F, 0] {
            return true;
        }
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        rest = tail.get(len..).unwrap_or_default();
    }
    false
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
        // Those with the password `VelvetSweatshop` come out in clear.
        if has_file_pass(&before) {
            assert!(!has_file_pass(&entries(copy).unwrap()));
            let options = ReadOptions::default;
            // Not printed whole: the Workbooks are long.
            let same = content(copy, options()) == content(&bytes, options());
            assert!(same, "{}", path.display());
            return true;
        }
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

/// The Cells of every worksheet and the Document Properties of an xls.
fn content(file: &[u8], options: ReadOptions) -> (Vec<String>, cellstream::DocumentProperties) {
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    let sheets = reader.sheets().unwrap().to_vec();
    let mut cells = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        if sheet.kind() != cellstream::SheetKind::Worksheet {
            continue;
        }
        reader.select_sheet(index).unwrap();
        while let Some(row) = reader.next_row().unwrap() {
            cells.extend(row.cells().map(|(_, cell)| format!("{:?}", cell.value())));
        }
    }
    (cells, reader.properties().unwrap())
}

// Spec §9.6: every encryption of an xls opens with its password; it is saved
// only in clear, and only on purpose, without the FilePass and the
// `encryption` stream.
#[test]
fn an_encrypted_xls_is_saved_in_clear_only_on_purpose() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a.xls");
    for (name, password) in [
        ("protection-encrypted.xls", "cellstream"),
        ("protection-encrypted-rc4.xls", PASSWORD),
        ("protection-encrypted-xor.xls", PASSWORD),
        ("../libreoffice/encrypted/rc4.xls", PASSWORD),
    ] {
        let file = fs::read(fixture(name)).unwrap();
        let editor = || open(file.clone(), EditOptions::default().password(password)).unwrap();
        let clear = SaveOptions::default().remove_password(true);

        fs::write(&target, b"old").unwrap();
        let mut sink = Vec::new();
        let error = editor()
            .save(&mut sink, SaveOptions::default())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{name}");
        assert!(error.to_string().contains("remove_password"), "{error}");
        assert_eq!(sink.len(), 0);
        let error = editor().save_path(&target, SaveOptions::default());
        assert_eq!(error.unwrap_err().kind(), ErrorKind::Usage, "{name}");
        assert_eq!(fs::read(&target).unwrap(), b"old");

        let saved = editor().save(Vec::new(), clear).unwrap();
        let expected = content(&file, ReadOptions::default().password(password));
        assert!(!expected.0.is_empty(), "{name}");
        let found = content(&saved, ReadOptions::default());
        assert!(found == expected, "{name}: {found:?} {expected:?}");
        let entries = entries(&saved).unwrap();
        assert!(entries.iter().all(|(path, ..)| path != "/encryption"));
    }
}

// Spec §9.6 (12.0c, D7): `VelvetSweatshop` protects nothing: the xls is saved
// in clear without asking, whatever password was given to open it.
#[test]
fn an_xls_with_the_fixed_password_of_excel_is_saved_in_clear() {
    let file = fs::read(fixture("velvet-sweatshop.xls")).unwrap();
    for options in [
        EditOptions::default(),
        EditOptions::default().password("wrong"),
    ] {
        let editor = open(file.clone(), options).unwrap();
        let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
        let expected = content(&file, ReadOptions::default());
        assert_eq!(content(&saved, ReadOptions::default()), expected);
    }
}

// Spec §9.5, §9.6: cellstream writes no encrypted xls; one without a password
// ignores what opens it.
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
    let error = open(encrypted, EditOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Encrypted);
}

/// An xls with a Sheet of Numbers: A1:D1 (a `MulRk`), A2 (a `Number`), A3:C3
/// blank with a Style (a `MulBlank`), then rows 34 and 200, two more blocks.
fn numbers() -> Vec<u8> {
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    let bold = writer.add_style(bold).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let row = (0..4).map(|c| (c, CellInput::new(f64::from(c + 1))));
    writer.add_row(0, row, None).unwrap();
    writer
        .add_row(1, [(0, CellInput::new(0.123_456_7))], None)
        .unwrap();
    let blanks = (0..3).map(|c| (c, CellInput::new(Value::Empty).with_style(bold)));
    writer.add_row(2, blanks, None).unwrap();
    writer
        .add_row(33, [(1, CellInput::new(5.0))], None)
        .unwrap();
    writer
        .add_row(199, [(0, CellInput::new(true))], None)
        .unwrap();
    writer.start_sheet("Other", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new(9.0))], None).unwrap();
    writer.finish().unwrap()
}

/// The Value of each Cell of a Sheet, and whether it is bold.
fn values(file: &[u8], sheet: &str) -> Vec<((u32, u16), String, bool)> {
    let options = ReadOptions::default();
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).unwrap();
    reader.select_sheet(sheet).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let index = row.index();
        cells.extend(row.cells().map(|(column, cell)| {
            let value = format!("{:?}", cell.value());
            ((index, column), value, cell.style())
        }));
    }
    let bold = |id| reader.style(id).unwrap().font.bold == Some(true);
    cells
        .into_iter()
        .map(|(at, v, id)| (at, v, bold(id)))
        .collect()
}

/// The records of the Workbook stream of an xls: position, kind, data.
fn records(file: &[u8]) -> Vec<(u64, u16, Vec<u8>)> {
    let entries = entries(file).unwrap();
    let (_, stream, _) = entries.iter().find(|e| e.0 == "/Workbook").unwrap();
    let mut records = Vec::new();
    let mut at = 0;
    while let Some(head) = stream.get(at..at + 4) {
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let data = stream[at + 4..at + 4 + len].to_vec();
        records.push((at as u64, u16::from_le_bytes([head[0], head[1]]), data));
        at += 4 + len;
    }
    records
}

fn u16_of(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_of(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

const DB_CELL: u16 = 0x00D7;
const INDEX: u16 = 0x020B;
const ROW: u16 = 0x0208;
const DIMENSIONS: u16 = 0x0200;
/// The cell records of [MS-XLS] that the Writer and Excel write.
const CELLS: [u16; 8] = [
    0x0006, 0x00BD, 0x00BE, 0x00FD, 0x0201, 0x0203, 0x0205, 0x027E,
];

/// Checks what [MS-XLS] 2.4.78, 2.4.90, 2.4.144 and 2.4.221 say of the cell
/// table of every worksheet.
fn assert_cell_tables(file: &[u8]) {
    let records = records(file);
    let at = |position: u64| records.iter().position(|r| r.0 == position).unwrap();
    for (start, (_, kind, _)) in records.iter().enumerate() {
        if *kind != INDEX {
            continue;
        }
        let index = &records[start].2;
        let end = start + records[start..].iter().position(|r| r.1 == 0x000A).unwrap();
        let sheet = &records[start..end];
        let db_cells: Vec<u64> = sheet
            .iter()
            .filter(|r| r.1 == DB_CELL)
            .map(|r| r.0)
            .collect();
        let listed: Vec<u64> = (16..index.len())
            .step_by(4)
            .map(|i| u64::from(u32_of(index, i)))
            .collect();
        assert_eq!(listed, db_cells, "rgibRw");
        // Every cell, in order, with the extent of its row.
        let mut cells = Vec::new();
        for (position, kind, data) in sheet {
            if CELLS.contains(kind) {
                let (row, first) = (u16_of(data, 0), u16_of(data, 2));
                let last = match kind {
                    0x00BD | 0x00BE => u16_of(data, data.len() - 2),
                    _ => first,
                };
                assert_eq!(
                    usize::from(last - first) + 1,
                    match kind {
                        0x00BD => (data.len() - 6) / 6,
                        0x00BE => (data.len() - 6) / 2,
                        _ => 1,
                    }
                );
                cells.push((row, first, last, *position));
            }
        }
        assert!(cells.is_sorted_by_key(|c| (c.0, c.1)), "{cells:?}");
        let rows: Vec<_> = sheet.iter().filter(|r| r.1 == ROW).collect();
        for &(row, first, last, _) in &cells {
            let (_, _, data) = rows.iter().find(|r| u16_of(&r.2, 0) == row).unwrap();
            assert!(
                u16_of(data, 2) <= first && last < u16_of(data, 4),
                "row {row}"
            );
        }
        let dimensions = &sheet.iter().find(|r| r.1 == DIMENSIONS).unwrap().2;
        for &(row, first, last, _) in &cells {
            let row = u32::from(row);
            assert!(u32_of(dimensions, 0) <= row && row < u32_of(dimensions, 4));
            assert!(u16_of(dimensions, 8) <= first && last < u16_of(dimensions, 10));
            assert!(u32_of(index, 4) <= row && row < u32_of(index, 8));
        }
        // Each DBCell leads back to the first Row of its block, then to the
        // first cell of each row.
        let mut block = start;
        for position in db_cells {
            let db = at(position);
            let data = &records[db].2;
            let first_row = at(position - u64::from(u32_of(data, 0)));
            assert_eq!(records[first_row].1, ROW);
            assert!(block <= first_row);
            let mut expected = Vec::new();
            let mut previous = records[first_row + 1].0;
            let mut row = None;
            for (position, kind, data) in &records[first_row..db] {
                if CELLS.contains(kind) && row != Some(u16_of(data, 0)) {
                    row = Some(u16_of(data, 0));
                    expected.push(u16::try_from(position - previous).unwrap());
                    previous = *position;
                }
            }
            let rgdb: Vec<u16> = (4..data.len())
                .step_by(2)
                .map(|i| u16_of(data, i))
                .collect();
            assert_eq!(rgdb, expected, "DBCell at {position}");
            block = db;
        }
    }
}

// Spec §9.6: a Value in any Cell, there or not, also inside a `MulRk` or a
// `MulBlank`; a Cell keeps its Style, and an emptied one only that.
#[test]
fn the_values_of_the_cells_of_an_xls_are_changed() {
    let file = numbers();
    assert_cell_tables(&file);
    let mut editor = open(file.clone(), EditOptions::default()).unwrap();
    let changes: [(u32, u16, Value<'_>); 12] = [
        (0, 1, Value::Number(1.5e300)),
        (0, 2, Value::Empty),
        (1, 0, Value::Bool(false)),
        (1, 3, Value::Number(7.0)),
        (2, 1, Value::Number(-2.0)),
        (3, 0, Value::Error(ErrorValue::Na)),
        // In the block of the first row, in a new one between two, in one
        // past the last, and one that is not made.
        (30, 5, Value::Number(30.0)),
        (100, 0, Value::Number(100.0)),
        (65_535, 255, Value::Number(1.0)),
        (33, 0, Value::Number(0.5)),
        (199, 0, Value::String("")),
        (500, 0, Value::Empty),
    ];
    for (row, column, value) in changes {
        editor.set_cell(row, column, CellInput::new(value)).unwrap();
    }
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_cell_tables(&saved);

    let number = |n: f64| format!("{:?}", Value::Number(n));
    let empty = format!("{:?}", Value::Empty);
    let expected = vec![
        ((0, 0), number(1.0), false),
        ((0, 1), number(1.5e300), false),
        ((0, 3), number(4.0), false),
        ((1, 0), format!("{:?}", Value::Bool(false)), false),
        ((1, 3), number(7.0), false),
        ((2, 1), number(-2.0), true),
        ((3, 0), format!("{:?}", Value::Error(ErrorValue::Na)), false),
        ((30, 5), number(30.0), false),
        ((33, 0), number(0.5), false),
        ((33, 1), number(5.0), false),
        ((100, 0), number(100.0), false),
        ((65_535, 255), number(1.0), false),
    ];
    // The blanks are not Cells for the Reader, but they stay in the file.
    let found: Vec<_> = values(&saved, "Data")
        .into_iter()
        .filter(|cell| cell.1 != empty)
        .collect();
    assert_eq!(found, expected);
    assert_eq!(values(&saved, "Other"), values(&file, "Other"));
    let blank = |row, column| {
        records(&saved).iter().any(|(_, kind, data)| {
            matches!(kind, 0x00BE | 0x0201)
                && u16_of(data, 0) == row
                && (u16_of(data, 2)
                    ..=u16_of(data, if *kind == 0x00BE { data.len() - 2 } else { 2 }))
                    .contains(&column)
        })
    };
    assert!(blank(0, 2) && blank(199, 0) && blank(2, 0) && blank(2, 2));
    assert!(!blank(2, 1) && !blank(500, 0));
}

// Spec §9.6: the Sheet chosen, also an empty one, and in any order; an
// encrypted xls too, saved in clear.
#[test]
fn the_cells_of_any_sheet_of_an_xls_are_changed() {
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Empty", &[]).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(5, [(2, CellInput::new(1.0))], None).unwrap();
    let file = writer.finish().unwrap();
    let mut editor = open(file, EditOptions::default()).unwrap();
    editor.select_sheet("Data").unwrap();
    editor.set_cell(5, 2, CellInput::new(2.0)).unwrap();
    editor.select_sheet("Empty").unwrap();
    editor.set_cell(40, 1, CellInput::new(3.0)).unwrap();
    editor.set_cell(0, 0, CellInput::new(4.0)).unwrap();
    editor.set_cell(0, 0, CellInput::new(5.0)).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_cell_tables(&saved);
    let cells = |sheet| {
        let found = values(&saved, sheet).into_iter();
        found.map(|cell| (cell.0, cell.1)).collect::<Vec<_>>()
    };
    let number = |n: f64| format!("{:?}", Value::Number(n));
    assert_eq!(
        cells("Empty"),
        [((0, 0), number(5.0)), ((40, 1), number(3.0))]
    );
    assert_eq!(cells("Data"), [((5, 2), number(2.0))]);

    let file = fs::read(fixture("protection-encrypted.xls")).unwrap();
    let options = EditOptions::default().password("cellstream");
    let mut editor = open(file, options).unwrap();
    editor.set_cell(9, 9, CellInput::new(8.0)).unwrap();
    let options = SaveOptions::default().remove_password(true);
    let saved = editor.save(Vec::new(), options).unwrap();
    assert!(!has_file_pass(&entries(&saved).unwrap()));
    let (cells, _) = content(&saved, ReadOptions::default());
    assert!(cells.contains(&number(8.0)));
}

/// The Values of the Cells of the first worksheet of an xls but the empty
/// ones, `None` if it cannot be read.
fn first_worksheet(file: &[u8], sheet: usize) -> Option<BTreeMap<(u32, u16), String>> {
    // A Number in a Cell with a date format stays a Number.
    let options = ReadOptions::default().raw_dates(true);
    let mut reader = cellstream::xls::Reader::open(Cursor::new(file), options).ok()?;
    reader.select_sheet(sheet).ok()?;
    let mut cells = BTreeMap::new();
    while let Some(row) = reader.next_row().ok()? {
        let index = row.index();
        let found = row.cells().filter(|(_, cell)| cell.value() != Value::Empty);
        cells.extend(found.map(|(column, cell)| ((index, column), format!("{:?}", cell.value()))));
    }
    Some(cells)
}

// Spec §9.6: in every xls of Excel and of the corpus, whatever the program
// that wrote it, only the changed Cells change.
#[test]
fn only_the_changed_cells_of_any_xls_change() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/files");
    let mut paths = files(&fixture(""), &["xls", "xlt"]);
    paths.extend(files(&corpus, &["xls", "xlt"]));
    let changed = parallel::map(&paths, |path| {
        let bytes = fs::read(path).unwrap();
        let Ok(mut editor) = open(bytes.clone(), EditOptions::default()) else {
            return false;
        };
        let worksheet = |s: &cellstream::SheetInfo| s.kind() == cellstream::SheetKind::Worksheet;
        let Some(sheet) = editor.sheets().iter().position(worksheet) else {
            return false;
        };
        let Some(mut expected) = first_worksheet(&bytes, sheet) else {
            return false;
        };
        editor.select_sheet(sheet).unwrap();
        // Cells that are there, and cells that are not.
        let mut targets: Vec<(u32, u16)> = expected.keys().copied().step_by(7).take(20).collect();
        targets.extend([
            (0, 0),
            (1, 200),
            (31, 1),
            (32, 2),
            (5_000, 3),
            (65_535, 255),
        ]);
        for (i, &(row, column)) in targets.iter().enumerate() {
            let value = f64::from(u32::try_from(i).unwrap()) + 0.25;
            let added = format!("added € {}", i % 3);
            let value = match i % 5 {
                4 => Value::Empty,
                3 => Value::String(&added),
                _ => Value::Number(value),
            };
            if value == Value::Empty {
                expected.remove(&(row, column));
            } else {
                expected.insert((row, column), format!("{value:?}"));
            }
            editor.set_cell(row, column, CellInput::new(value)).unwrap();
        }
        // A Rich Text with a Font of its own, which moves those of the charts.
        let mut font = Font::default();
        font.name = Some("Courier New".to_owned());
        let rich = RichText::new([TextRun::new("new"), TextRun::new("run").with_font(font)]);
        editor.set_cell(12, 7, CellInput::new(&rich)).unwrap();
        expected.insert((12, 7), text("newrun"));
        let password = SaveOptions::default().remove_password(true);
        let saved = match editor.save(Vec::new(), password) {
            Ok(saved) => saved,
            Err(error) => {
                let kind = error.kind();
                let known = matches!(kind, ErrorKind::Corrupt | ErrorKind::UnsupportedFormat);
                assert!(known, "{}: {error}", path.display());
                return false;
            }
        };
        let found = first_worksheet(&saved, sheet);
        // Not printed whole: the Sheets are long.
        let wrong = found.as_ref().map(|found| {
            let differs = |at: &&(u32, u16)| found.get(at) != expected.get(at);
            let all = expected.keys().chain(found.keys());
            all.filter(differs)
                .take(5)
                .map(|at| (*at, found.get(at), expected.get(at)))
                .collect::<Vec<_>>()
        });
        assert_eq!(wrong, Some(Vec::new()), "{}", path.display());
        true
    });
    let changed = changed.into_iter().filter(|changed| *changed).count();
    assert!(changed > 40, "{changed}");
    if corpus.is_dir() {
        assert!(changed > 400, "{changed}");
    }
}

// Spec §9.6: the errors of the value come at once.
#[test]
fn a_value_that_an_xls_cannot_hold_is_refused_at_once() {
    let mut editor = open(numbers(), EditOptions::default()).unwrap();
    for (row, column, value, kind) in [
        (65_536, 0, 1.0, ErrorKind::LimitExceeded),
        (0, 256, 1.0, ErrorKind::LimitExceeded),
        (0, 0, f64::NAN, ErrorKind::InvalidValue),
        (0, 0, 5e-324, ErrorKind::InvalidValue),
    ] {
        let error = editor.set_cell(row, column, CellInput::new(value));
        assert_eq!(error.unwrap_err().kind(), kind);
    }
    let error = editor.set_cell(0, 0, CellInput::new(ErrorValue::Spill));
    assert_eq!(error.unwrap_err().kind(), ErrorKind::InvalidValue);
}

// Until their box, a Cell of a shared or array Formula is not changed, which
// would break the other ones.
#[test]
fn a_cell_of_a_shared_or_array_formula_is_refused_in_save() {
    let file = fs::read(fixture("excel-12-formulas.xls")).unwrap();
    // [MS-XLS] 2.4.127: the Formulas that start with a PtgExp.
    let (row, column) = records(&file)
        .iter()
        .find(|(_, kind, data)| *kind == 0x0006 && data[22] == 0x01)
        .map(|(_, _, data)| (u16_of(data, 0), u16_of(data, 2)))
        .unwrap();
    let mut editor = open(file, EditOptions::default()).unwrap();
    let sheets = editor.sheets().len();
    let refused = (0..sheets).any(|sheet| {
        if sheet > 0 {
            let file = fs::read(fixture("excel-12-formulas.xls")).unwrap();
            editor = open(file, EditOptions::default()).unwrap();
        }
        if editor.select_sheet(sheet).is_err() {
            return false;
        }
        let cell = CellInput::new(1.0);
        editor.set_cell(u32::from(row), column, cell).unwrap();
        let next = open(numbers(), EditOptions::default()).unwrap();
        let editor = std::mem::replace(&mut editor, next);
        match editor.save(Vec::new(), SaveOptions::default()) {
            Ok(_) => false,
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::UnsupportedFormat, "{error}");
                assert_eq!(error.location().row(), Some(u32::from(row)));
                true
            }
        }
    });
    assert!(refused);
}

const SST: u16 = 0x00FC;
const CONTINUE: u16 = 0x003C;
const EXT_SST: u16 = 0x00FF;
const FONT: u16 = 0x0031;
const LABEL_SST: u16 = 0x00FD;

/// The strings of the SST of an xls ([MS-XLS] 2.5.293), each with the stream
/// position of its header and that of its record.
fn shared(file: &[u8]) -> Vec<(u64, u64, String)> {
    let mut fragments = records(file).into_iter().skip_while(|r| r.1 != SST);
    let mut fragment = fragments.next().unwrap();
    let mut fragments = fragments.take_while(|r| r.1 == CONTINUE);
    let count = u32_of(&fragment.2, 4);
    let mut at = 8;
    let mut strings = Vec::new();
    for _ in 0..count {
        if at == fragment.2.len() {
            fragment = fragments.next().unwrap();
            at = 0;
        }
        let header = (fragment.0 + 4 + at as u64, fragment.0);
        let data = &fragment.2;
        let (cch, flags) = (usize::from(u16_of(data, at)), data[at + 2]);
        at += 3;
        let mut runs = 0;
        if flags & 0x08 != 0 {
            runs = usize::from(u16_of(data, at));
            at += 2;
        }
        let mut high = flags & 0x01 != 0;
        let mut units = Vec::new();
        while units.len() < cch {
            if at == fragment.2.len() {
                fragment = fragments.next().unwrap();
                high = fragment.2[0] != 0;
                at = 1;
            }
            if high {
                units.push(u16_of(&fragment.2, at));
                at += 2;
            } else {
                units.push(u16::from(fragment.2[at]));
                at += 1;
            }
        }
        for _ in 0..runs {
            if at == fragment.2.len() {
                fragment = fragments.next().unwrap();
                at = 0;
            }
            at += 4;
        }
        strings.push((header.0, header.1, String::from_utf16(&units).unwrap()));
    }
    assert!(at == fragment.2.len() && fragments.next().is_none());
    strings
}

/// Checks the `ExtSST` of an xls ([MS-XLS] 2.4.107, 2.5.167).
fn assert_ext_sst(file: &[u8]) {
    let strings = shared(file);
    let records = records(file);
    let ext = &records.iter().find(|r| r.1 == EXT_SST).unwrap().2;
    let dsst = usize::from(u16_of(ext, 0));
    assert!(dsst >= 8);
    assert_eq!((ext.len() - 2) / 8, strings.len().div_ceil(dsst));
    for (i, info) in ext[2..].chunks(8).enumerate() {
        let (header, record, _) = &strings[i * dsst];
        assert_eq!(u64::from(u32_of(info, 0)), *header, "ib {i}");
        assert_eq!(u64::from(u16_of(info, 4)), header - record, "cbOffset {i}");
    }
}

/// The Values of the Cells of the Sheet `sheet`, and their Style.
fn cells_of(file: &[u8], sheet: &str) -> BTreeMap<(u32, u16), String> {
    let found = values(file, sheet).into_iter();
    found.map(|cell| (cell.0, cell.1)).collect()
}

fn edited(file: Vec<u8>, changes: &[(u32, u16, Value<'_>)]) -> Vec<u8> {
    let mut editor = open(file, EditOptions::default()).unwrap();
    for (row, column, value) in changes {
        let cell = CellInput::new(value.clone());
        editor.set_cell(*row, *column, cell).unwrap();
    }
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

fn text(value: &str) -> String {
    format!("{:?}", Value::String(value))
}

// Spec §9.6: the new Strings go after those of the table, one entry for equal
// ones, and `Index`, `ExtSST` and `lbPlyPos` follow.
#[test]
fn strings_are_written_at_the_end_of_the_shared_strings_table() {
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let old = [(0, CellInput::new("kept")), (1, CellInput::new("old"))];
    writer.add_row(0, old, None).unwrap();
    writer.start_sheet("Other", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new("kept"))], None)
        .unwrap();
    let file = writer.finish().unwrap();
    let saved = edited(
        file,
        &[
            (0, 1, Value::String("new €")),
            (5, 0, Value::String("new €")),
            (5, 1, Value::String("kept")),
            (40, 2, Value::String("é")),
        ],
    );
    assert_cell_tables(&saved);
    assert_ext_sst(&saved);
    let strings: Vec<String> = shared(&saved).into_iter().map(|s| s.2).collect();
    // Only the new ones are deduplicated; "old", which no Cell has any more,
    // is emptied where it is.
    assert_eq!(strings, ["kept", "", "new €", "kept", "é"]);
    let total = records(&saved).into_iter().find(|r| r.1 == SST).unwrap().2;
    // cstTotal: the two of the file but the one replaced, and the four new.
    assert_eq!(u32_of(&total, 0), 6);
    let expected = [
        ((0, 0), text("kept")),
        ((0, 1), text("new €")),
        ((5, 0), text("new €")),
        ((5, 1), text("kept")),
        ((40, 2), text("é")),
    ];
    assert_eq!(cells_of(&saved, "Data"), BTreeMap::from(expected));
    assert_eq!(
        cells_of(&saved, "Other"),
        BTreeMap::from([((0, 0), text("kept"))])
    );
}

// Spec §9.6: the table of Excel, with its `Continue` records and rich Strings,
// takes new ones after them; also one that goes over several `Continue`.
#[test]
fn strings_are_appended_after_the_continue_records_of_excel() {
    let long = "x€".repeat(16_000);
    let narrow = "y".repeat(30_000);
    for name in ["excel-07-sst-continue.xls", "sst-rich-continue.xls"] {
        let file = fs::read(fixture(name)).unwrap();
        let sheet = open(file.clone(), EditOptions::default()).unwrap().sheets()[0]
            .name()
            .to_owned();
        let mut expected = cells_of(&file, &sheet);
        let mut changes = vec![
            (20_000, 0, Value::String(&long)),
            (20_000, 1, Value::String(&narrow)),
        ];
        let many: Vec<String> = (0..2_000).map(|i| format!("added {i}")).collect();
        for (i, value) in (0..).zip(&many) {
            changes.push((30_000 + i, 0, Value::String(value)));
        }
        for (row, column, value) in &changes {
            expected.insert((*row, *column), format!("{value:?}"));
        }
        let before = shared(&file).len();
        let saved = edited(file, &changes);
        assert_eq!(shared(&saved).len(), before + changes.len());
        assert_ext_sst(&saved);
        assert_cell_tables(&saved);
        // Not printed whole: the Sheets are long.
        assert!(cells_of(&saved, &sheet) == expected, "{name}");
    }
}

// Spec §9.6 (user decision, D10): a text that no Cell has any more leaves
// nothing in the file; one that any Cell of any Sheet keeps stays.
#[test]
fn a_text_that_no_cell_of_an_xls_has_any_more_is_emptied() {
    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let row = [
        (0, CellInput::new("Mario Rossi")),
        (1, CellInput::new("twice")),
        (2, CellInput::new("elsewhere")),
    ];
    writer.add_row(0, row, None).unwrap();
    writer
        .add_row(1, [(0, CellInput::new("twice"))], None)
        .unwrap();
    writer.start_sheet("Other", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new("elsewhere"))], None)
        .unwrap();
    let file = writer.finish().unwrap();
    let changes = [
        (0, 0, Value::Empty),
        (0, 1, Value::Number(1.0)),
        (0, 2, Value::Empty),
    ];
    let saved = edited(file.clone(), &changes);
    assert_cell_tables(&saved);
    assert_ext_sst(&saved);
    let strings: Vec<String> = shared(&saved).into_iter().map(|s| s.2).collect();
    assert_eq!(strings, ["", "twice", "elsewhere"]);
    assert!(!saved.windows(11).any(|bytes| bytes == b"Mario Rossi"));
    assert_eq!(cells_of(&saved, "Data")[&(1, 0)], text("twice"));
    assert_eq!(cells_of(&saved, "Other")[&(0, 0)], text("elsewhere"));
    let table = records(&saved).into_iter().find(|r| r.1 == SST).unwrap().2;
    assert_eq!(u32_of(&table, 0), 2, "cstTotal");

    // The last Cell that has each goes too.
    let mut editor = open(file, EditOptions::default()).unwrap();
    for (row, column) in [(0, 0), (0, 1), (0, 2), (1, 0)] {
        editor
            .set_cell(row, column, CellInput::new(Value::Empty))
            .unwrap();
    }
    editor.select_sheet("Other").unwrap();
    editor.set_cell(0, 0, CellInput::new("new")).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_ext_sst(&saved);
    let strings: Vec<String> = shared(&saved).into_iter().map(|s| s.2).collect();
    assert_eq!(strings, ["", "", "", "new"]);
}

// Spec §9.6: the strings of Excel that go over several `Continue` records, rich
// ones too, are emptied and the others stay.
#[test]
fn texts_are_emptied_across_the_continue_records_of_excel() {
    for name in ["excel-07-sst-continue.xls", "sst-rich-continue.xls"] {
        let file = fs::read(fixture(name)).unwrap();
        let sheet = open(file.clone(), EditOptions::default()).unwrap().sheets()[0]
            .name()
            .to_owned();
        let found: Vec<_> = records(&file)
            .into_iter()
            .filter(|r| r.1 == LABEL_SST)
            .map(|r| (u16_of(&r.2, 0), u16_of(&r.2, 2), u32_of(&r.2, 6)))
            .collect();
        let before: Vec<String> = shared(&file).into_iter().map(|s| s.2).collect();
        // Every text, every other one, and only the first: each cuts the
        // records in other places.
        for (every, only_first) in [(1, false), (2, false), (1, true)] {
            let gone = |index: u32| index.is_multiple_of(every) && (!only_first || index == 0);
            let mut expected = cells_of(&file, &sheet);
            let mut changes = Vec::new();
            for &(row, column, _) in found.iter().filter(|cell| gone(cell.2)) {
                expected.remove(&(u32::from(row), column));
                changes.push((u32::from(row), column, Value::Empty));
            }
            assert_ne!(changes.len(), 0, "{name}");
            let saved = edited(file.clone(), &changes);
            assert_cell_tables(&saved);
            assert_ext_sst(&saved);
            let strings: Vec<String> = shared(&saved).into_iter().map(|s| s.2).collect();
            let left: Vec<String> = (0..)
                .zip(&before)
                .map(|(index, text)| {
                    let used = found.iter().any(|cell| cell.2 == index);
                    let goes = used && gone(index);
                    if goes { String::new() } else { text.clone() }
                })
                .collect();
            // Not printed whole: the strings are long.
            assert!(strings == left, "{name} {every} {only_first}");
            let mut cells = cells_of(&saved, &sheet);
            cells.retain(|_, value| *value != format!("{:?}", Value::Empty));
            assert!(cells == expected, "{name} {every} {only_first}");
        }
    }
}

// Spec §9.6: a Rich Text is what the Writer writes with the Style of the Cell,
// its Fonts added after those of the file once; `FontX` and the like of a
// chart, which count past them, move.
#[test]
fn a_rich_text_takes_the_font_of_its_cell_in_xls() {
    let mut italic = Font::default();
    italic.italic = Some(true);
    italic.color = Some(Color::rgb(1, 2, 3));
    let rich = RichText::new([
        TextRun::new("a"),
        TextRun::new("b").with_font(italic),
        TextRun::new("c"),
    ]);
    let written = |value: CellInput<'_>| {
        let mut writer =
            cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        let mut bold = Style::default();
        bold.font.bold = Some(true);
        let bold = writer.add_style(bold).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        writer
            .add_row(0, [(0, value.with_style(bold))], None)
            .unwrap();
        writer.finish().unwrap()
    };
    let saved = edited(written(CellInput::new(1.0)), &[(0, 0, (&rich).into())]);
    assert_ext_sst(&saved);
    let expected = written(CellInput::new(&rich));
    assert_eq!(cells_of(&saved, "Data"), cells_of(&expected, "Data"));
    let fonts = |file: &[u8]| records(file).iter().filter(|r| r.1 == FONT).count();
    let again = edited(saved.clone(), &[(0, 0, (&rich).into())]);
    assert_eq!(fonts(&again), fonts(&saved));
    assert_eq!(cells_of(&again, "Data"), cells_of(&expected, "Data"));
}

/// The xls of `numbers` without its table and `ExtSST`, as some programs
/// write a Workbook without Strings.
fn without_a_table() -> Vec<u8> {
    let file = numbers();
    let records = records(&file);
    let gone = |kind| kind == SST || kind == CONTINUE || kind == EXT_SST;
    let removed: u64 = records
        .iter()
        .filter(|r| gone(r.1))
        .map(|r| 4 + r.2.len() as u64)
        .sum();
    let mut stream = Vec::new();
    for (_, kind, mut data) in records {
        if gone(kind) {
            continue;
        }
        // BoundSheet8, then `ibXF` and `rgibRw` of Index.
        let positions: Vec<usize> = match kind {
            0x0085 => vec![0],
            INDEX => (12..data.len()).step_by(4).collect(),
            _ => Vec::new(),
        };
        for at in positions {
            let moved = u64::from(u32_of(&data, at)) - removed;
            data[at..at + 4].copy_from_slice(&u32::try_from(moved).unwrap().to_le_bytes());
        }
        stream.extend(kind.to_le_bytes());
        stream.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
        stream.extend(data);
    }
    let mut compound = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    let mut workbook = compound.create_stream("/Workbook").unwrap();
    workbook.write_all(&stream).unwrap();
    drop(workbook);
    compound.flush().unwrap();
    compound.into_inner().into_inner()
}

// Spec §9.6: a file without the Shared Strings Table takes one.
#[test]
fn an_xls_without_a_shared_strings_table_takes_one() {
    let file = without_a_table();
    assert!(!records(&file).iter().any(|r| r.1 == SST));
    let saved = edited(file, &[(0, 0, Value::String("first"))]);
    assert_ext_sst(&saved);
    assert_cell_tables(&saved);
    assert_eq!(cells_of(&saved, "Data")[&(0, 0)], text("first"));
}

/// The `iFont` of each `FontX` of a chart ([MS-XLS] 2.4.123) and the Fonts of
/// the Globals.
fn chart_fonts(file: &[u8]) -> (Vec<u16>, u16) {
    let records = records(file);
    let fonts = records.iter().take_while(|r| r.1 != 0x000A);
    let fonts = fonts.filter(|r| r.1 == FONT).count();
    let found = records.iter().filter(|r| r.1 == 0x1026);
    let found = found.map(|r| u16_of(&r.2, 0)).collect();
    (found, u16::try_from(fonts).unwrap())
}

// Spec §9.6: a chart counts its own Fonts after those of the Globals.
#[test]
fn the_fonts_of_a_chart_follow_the_new_ones() {
    let mut file = fs::read(fixture("unread-contents.xls")).unwrap();
    let (before, count) = chart_fonts(&file);
    assert_ne!(before.len(), 0);
    // The first `FontX` takes a Font of the chart.
    let at = records(&file).into_iter().find(|r| r.1 == 0x1026).unwrap();
    let pattern = [&[0x26, 0x10, 2, 0][..], &at.2].concat();
    let start = file.windows(6).position(|w| w == pattern).unwrap();
    file[start + 4..start + 6].copy_from_slice(&(count + 1).to_le_bytes());
    let mut font = Font::default();
    font.name = Some("Courier New".to_owned());
    let rich = RichText::new([TextRun::new("a").with_font(font)]);
    let saved = edited(file, &[(100, 0, (&rich).into())]);
    let (after, now) = chart_fonts(&saved);
    assert_eq!(now, count + 1);
    assert_eq!(after[0], count + 2);
    assert_eq!(after[1..], before[1..]);
}

// Spec §9.6: what is wrong in the value comes at once; a Cell that points past
// the table would take a new String, so the file is refused.
#[test]
fn strings_that_an_xls_cannot_take_are_refused() {
    let mut editor = open(numbers(), EditOptions::default()).unwrap();
    let long = "a".repeat(32_768);
    let mut huge = Font::default();
    huge.size = Some(500.0);
    let rich = RichText::new([TextRun::new("a").with_font(huge)]);
    for cell in [CellInput::new(long.as_str()), CellInput::new(&rich)] {
        let error = editor.set_cell(0, 0, cell).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{error}");
    }

    let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new("a"))], None).unwrap();
    let mut file = writer.finish().unwrap();
    // [MS-XLS] 2.4.149 LabelSst: `isst` after the Cell.
    let label = records(&file)
        .into_iter()
        .find(|r| r.1 == LABEL_SST)
        .unwrap();
    let data: Vec<u8> = [&[0xFD, 0, 10, 0][..], &label.2].concat();
    let at = file.windows(data.len()).position(|w| w == data).unwrap();
    file[at + 10] = 1;
    // Without new ones it shows none.
    edited(file.clone(), &[(3, 3, Value::Number(1.0))]);
    let mut editor = open(file, EditOptions::default()).unwrap();
    editor.set_cell(3, 3, CellInput::new("b")).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    assert_eq!(error.location().sheet(), Some("Data"));
    assert_eq!(error.location().row(), Some(0));
}

// Spec §9.6: an operation whose box is open.
#[test]
fn the_changes_of_an_xls_are_unsupported_for_now() {
    let file = fs::read(fixture("excel-02-values.xls")).unwrap();
    let mut editor = open(file, EditOptions::default()).unwrap();
    let range = CellRange::new(0, 0, 0, 0).unwrap();
    let date = cellstream::Date::new(2026, 1, 2).unwrap();
    for result in [
        editor.set_cell(0, 0, CellInput::new(date)),
        editor.set_cell(0, 0, CellInput::new(2.0).with_formula("=1+1")),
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
