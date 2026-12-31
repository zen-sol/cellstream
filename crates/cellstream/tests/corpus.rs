//! Spec §12: every xlsx, xlsm, xls, ods and csv of the corpus reads as its `insta`
//! snapshot, a typed dump of the Workbook; a file that fails ends with the
//! error, so that a `Corrupt` is a case to look at, not a broken test.
//! Runs only when `cargo xtask corpus fetch` has filled `corpus/files/`.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::fs::File;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher, Hash as _, Hasher as _};
use std::io::{Cursor, Read as _, Seek};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::thread;

use cellstream::export::{self, Database, ExportOptions};
use cellstream::{
    CellInput, CellRange, CellRef, ConversionReport, ConvertOptions, DocumentProperties,
    EditOptions, Editor, ErrorKind, Format, ReadOptions, Reader, SaveOptions, SheetKind,
    SheetOptions, SheetSelector, Value, convert_path, edit_path, open_path,
};
use quick_xml::events::Event;
use sha2::{Digest, Sha256};

use crate::editor::{RawEntry, raw};

#[path = "common/dump.rs"]
mod dump;
#[path = "common/files.rs"]
mod files;
#[path = "common/options.rs"]
mod options;
#[path = "common/parallel.rs"]
mod parallel;
#[path = "common/smallest_budget.rs"]
mod smallest_budget;

use smallest_budget::Facts;

/// The Cells shown in a snapshot (user decision: whole dumps weigh 282 MB).
const SHOWN_CELLS: usize = 200;

/// The dump of the Workbook at `path`: its lines up to the 200th Cell, then
/// one line with the count of the lines and Cells left out and the sha256
/// of their text, then the error, if any. Each distinct Style is written
/// once, as `style N …` before the first Cell that has it, and the Cells
/// name it `sN`: still by value, N counts the Styles in the order of the
/// dump. With it, the facts of the same read.
fn snapshot(path: &Path) -> (String, Facts) {
    let mut text = String::new();
    let (mut cells, mut rest_lines, mut rest_cells) = (0, 0, 0);
    let mut rest = Sha256::new();
    let mut styles: Vec<String> = Vec::new();
    let mut lines = |line: String, push: &mut dyn FnMut(String)| {
        let Some(at) = line.rfind(" Style {").filter(|_| line.starts_with("cell ")) else {
            return push(line);
        };
        let style = &line[at + 1..];
        let n = styles.iter().position(|s| s == style).unwrap_or_else(|| {
            styles.push(style.to_owned());
            push(format!("style {} {style}", styles.len() - 1));
            styles.len() - 1
        });
        push(format!("{} s{n}", &line[..at]));
    };
    let mut facts = Facts::default();
    let result = dump::dump(path, options::read_options(path), |line| {
        facts.push(&line);
        lines(line, &mut |line| {
            let is_cell = line.starts_with("cell ");
            if cells < SHOWN_CELLS || (rest_lines == 0 && !is_cell) {
                cells += usize::from(is_cell);
                text.push_str(&line);
                text.push('\n');
            } else {
                rest_lines += 1;
                rest_cells += usize::from(is_cell);
                rest.update(line.as_bytes());
                rest.update(b"\n");
            }
        });
    });
    if rest_lines > 0 {
        let hash = rest.finalize().iter().fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
        let _ = writeln!(
            text,
            "… {rest_lines} more lines, {rest_cells} Cells, sha256 {hash}"
        );
    }
    if let Err(error) = result {
        let _ = writeln!(text, "error {:?}: {error}", error.kind());
        facts.error = Some(error.kind());
    }
    (text, facts)
}

/// A file of the corpus, its [`snapshot`], and whether the smallest budget
/// reads it to the end: see [`smallest_budget::reads_the_same`].
type Read = (PathBuf, String, Result<bool, String>);

/// Every file of the corpus, read once for the two tests; none without
/// `corpus/files/`.
static CORPUS: LazyLock<Vec<Read>> = LazyLock::new(|| {
    let paths = files::files(&corpus_dir(), &["xlsx", "xlsm", "xls", "ods", "csv"]);
    let read = parallel::map(&paths, |path| {
        smallest_budget::reads_the_same(path, || snapshot(path))
    });
    let read = paths.into_iter().zip(read);
    read.map(|(path, (text, same))| (path, text, same))
        .collect()
});

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/files")
}

// Spec §10.1, §12: the second pass with the smallest Memory Budget, as in
// `budget.rs`. The files that stop are listed, so that a new one is a case
// to look at.
#[test]
fn the_corpus_reads_the_same_with_the_smallest_budget() {
    if CORPUS.is_empty() {
        return;
    }
    let mut stopped = Vec::new();
    let mut differ = Vec::new();
    for (path, _, same) in CORPUS.iter() {
        match same {
            Ok(true) => {}
            Ok(false) => {
                let path = path.strip_prefix(corpus_dir()).unwrap_or(path);
                stopped.push(path.to_string_lossy().replace('\\', "/"));
            }
            Err(error) => differ.push(error),
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
    assert_eq!(
        stopped,
        [
            // A Cell repeated past the grid fills the 16,384 columns of its
            // row before it is Corrupt (spec §9.0).
            "calamine/tests/dos_protection.ods",
            "phpspreadsheet/tests/data/Reader/Ods/BadRepeatCol.ods",
            // A row with Cells up to column LCC: the row buffer, doubling,
            // asks for 576 KiB more.
            "poi/test-data/spreadsheet/53105.xlsx",
            "poi/test-data/spreadsheet/CVLKRA-KYC_Download_File_Structure_V3.1.xlsx",
            // 3563 Styles.
            "poi/test-data/spreadsheet/styles-3563.xls",
        ]
    );
}

// Spec §6, #835: what each file holds and cellstream does not read, in one
// snapshot with the files that have something.
#[test]
fn the_corpus_counts_its_unread_contents() {
    let paths = files::files(&corpus_dir(), &["xlsx", "xlsm", "xls", "ods"]);
    if paths.is_empty() {
        return;
    }
    let lines = parallel::map(&paths, |path| {
        let mut reader = open_path(path, options::read_options(path)).ok()?;
        let contents = match reader.unread_contents() {
            Ok(contents) if contents.is_empty() => return None,
            Ok(contents) => contents.iter().fold(String::new(), |line, (kind, count)| {
                format!("{line} {kind:?} {count}")
            }),
            Err(error) => format!(" error {:?}: {error}", error.kind()),
        };
        let path = path.strip_prefix(corpus_dir()).unwrap_or(path);
        Some(format!(
            "{}:{contents}\n",
            path.to_string_lossy().replace('\\', "/")
        ))
    });
    insta::assert_snapshot!(lines.into_iter().flatten().collect::<String>());
}

/// The text that the Editor writes in the Cell it changes.
const EDITED: &str = "cellstream-edited";

// Spec §9.6, §12 (#889 12.4b): each xlsx and xlsm of the fixtures changed in
// one Cell. With `CELLSTREAM_EDITED` set, the changed files are written there
// too, for Excel to open them (`scripts/excel.ps1`).
#[test]
fn the_fixtures_are_edited_in_one_cell() {
    let dir = files::fixture("");
    let out = std::env::var_os("CELLSTREAM_EDITED").map(PathBuf::from);
    for (extensions, snapshot) in [
        (XLSX, "fixtures"),
        (ODS, "ods_fixtures"),
        (XLS, "xls_fixtures"),
        (CSV, "csv_fixtures"),
    ] {
        edit_every_file(&dir, extensions, snapshot, |path, saved, _| {
            let name = path.strip_prefix(&dir).unwrap_or(path);
            if let Some(out) = &out
                && name.starts_with("editing")
            {
                std::fs::create_dir_all(out).expect("the folder of CELLSTREAM_EDITED");
                let name = path.file_name().expect("a file has a name");
                std::fs::write(out.join(name), saved).expect("a changed fixture");
            }
        });
    }
}

/// A change of the Sheets of a Workbook, or of what §9.6 changes around them.
type SheetChange = fn(&mut Editor<File>) -> cellstream::Result<()>;

const SHEET_CHANGES: &[(&str, SheetChange)] = &[
    ("add", |editor| {
        let options = SheetOptions::from(&[(1, 20.0)]).active(true);
        editor.add_sheet("cellstream added", options)?;
        editor.set_cell(0, 0, CellInput::new(EDITED))
    }),
    ("rename", |editor| {
        editor.rename_sheet(0, "cellstream's renamed")
    }),
    ("remove", |editor| {
        let last = editor.sheets().len().saturating_sub(1);
        editor.remove_sheet(last)
    }),
    ("layout", |editor| {
        editor.set_column_widths(&[(0, Some(30.0)), (2, None)])?;
        editor.set_default_column_width(Some(12.0))?;
        // The far end of the grid, where no file has a table.
        let (row, column) = if editor.format() == Format::Xls {
            XLS_NEW
        } else {
            NEW
        };
        if let Some(range) = CellRange::new(row - 1, column - 1, row, column) {
            editor.merge_cells(range)?;
            editor.unmerge_cells(range)?;
            editor.merge_cells(range)?;
        }
        let mut properties = DocumentProperties::default();
        properties.title = Some(EDITED.to_owned());
        editor.set_properties(properties.clone())?;
        editor.clear_properties()?;
        editor.set_properties(properties)
    }),
];

// Spec §9.6, §12 (#889 12.8h, 12.8o, 12.8w): each file of the fixtures and of
// the corpus that the Editor changes, with its Sheets, widths, merged Cells
// and properties changed, each change by an Editor of its own. What the
// Editor refuses is the snapshot. A csv discards all but the Sheets added and
// removed, so it comes out byte for byte.
#[test]
fn the_sheets_of_the_fixtures_and_of_the_corpus_are_changed() {
    let (fixtures, corpus) = (files::fixture(""), corpus_dir());
    for (dir, extensions, snapshot) in [
        (&fixtures, XLSX, "sheet_fixtures"),
        (&corpus, XLSX, "sheet_corpus"),
        (&fixtures, ODS, "sheet_ods_fixtures"),
        (&corpus, ODS, "sheet_ods_corpus"),
        (&fixtures, XLS, "sheet_xls_fixtures"),
        (&corpus, XLS, "sheet_xls_corpus"),
        (&fixtures, CSV, "sheet_csv_fixtures"),
        (&corpus, CSV, "sheet_csv_corpus"),
    ] {
        let paths = files::files(dir, extensions);
        if paths.is_empty() {
            continue;
        }
        let results = parallel::map(&paths, |path| {
            let at = path.strip_prefix(dir).unwrap_or(path);
            let at = at.to_string_lossy().replace('\\', "/");
            let (mut refused, mut failed) = (String::new(), String::new());
            for (what, change) in SHEET_CHANGES {
                match change_sheets(path, *change) {
                    Ok(None) => {}
                    // Most files have one Sheet: not a refusal worth a line.
                    Err(error)
                        if (*what == "remove" || is_csv(path))
                            && error.kind() == ErrorKind::Usage => {}
                    Ok(Some(wrong)) => {
                        let _ = writeln!(failed, "{at}: {what}: {wrong}");
                    }
                    Err(error) => {
                        let _ = writeln!(refused, "{at}: {what} {:?}: {error}", error.kind());
                    }
                }
            }
            (refused, failed)
        });
        let (refused, failed): (Vec<_>, Vec<_>) = results.into_iter().unzip();
        let failed = failed.concat();
        assert!(failed.is_empty(), "{failed}");
        insta::assert_snapshot!(format!("edited_{snapshot}"), refused.concat());
    }
}

/// Makes `change` to the file at `path`, and says what reads wrong in what
/// comes out.
fn change_sheets(path: &Path, change: SheetChange) -> cellstream::Result<Option<String>> {
    let mut options = EditOptions::default();
    if let Some(password) = options::password(path) {
        options = options.password(password);
    }
    // A csv is not recognised by its content.
    if is_csv(path) {
        options = options.format(Format::Csv);
    }
    let mut editor = edit_path(path, options)?;
    change(&mut editor)?;
    let names: Vec<String> = editor
        .sheets()
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let bytes = editor.save(Vec::new(), SaveOptions::default().remove_password(true))?;

    let Ok(original) = std::fs::read(path) else {
        return Ok(Some("unreadable file".to_owned()));
    };
    if is_csv(path) {
        return Ok((bytes != original).then(|| "the bytes differ".to_owned()));
    }
    let mut tables = Vec::new();
    if original.starts_with(b"PK") && options::password(path).is_none() {
        tables = data_tables(&original);
    }
    let before = values(Cursor::new(original), options::read_options(path), &tables);
    let after = values(Cursor::new(bytes), ReadOptions::default(), &tables);
    let (before, after) = match (before, after) {
        (Ok(before), Ok(after)) => (before, after),
        (Err(_), _) => return Ok(None),
        (Ok(_), Err(error)) => return Ok(Some(format!("it reads no more: {error}"))),
    };
    let now: Vec<&str> = after.iter().map(|(name, _)| name.as_str()).collect();
    if now != names {
        return Ok(Some(format!("the Sheets are {now:?}, not {names:?}")));
    }
    // A Sheet added or removed is the last one: the others keep their place.
    let differs = before.iter().zip(&after).find(|(a, b)| a.1 != b.1);
    Ok(differs.map(|(sheet, _)| format!("the Values of {:?} differ", sheet.0)))
}

/// The name of each Sheet and the hash of its Values, but for those of the
/// Formulas, arrays and data tables, whose Cached Results a change drops.
fn values(
    source: impl std::io::Read + Seek,
    options: ReadOptions,
    tables: &[CellRange],
) -> cellstream::Result<Vec<(String, u64)>> {
    let mut reader = Reader::open(source, options)?;
    let sheets: Vec<(String, SheetKind)> = reader
        .sheets()?
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.kind()))
        .collect();
    let mut all = Vec::new();
    for (at, (name, kind)) in sheets.into_iter().enumerate() {
        let mut hasher = DefaultHasher::new();
        if kind == SheetKind::Worksheet {
            reader.select_sheet(at)?;
            let mut arrays = Vec::new();
            while let Some(row) = reader.next_row()? {
                for (column, cell) in row.cells() {
                    arrays.extend(cell.array_range());
                    let at = (row.index(), column);
                    let kept = !cell.has_formula() && !within(&arrays, at) && !within(tables, at);
                    if kept && cell.value() != Value::Empty {
                        format!("{at:?} {:?}", cell.value()).hash(&mut hasher);
                    }
                }
            }
        }
        all.push((name, hasher.finish()));
    }
    Ok(all)
}

/// The files that each Editor changes.
const XLSX: &[&str] = &["xlsx", "xlsm"];
const ODS: &[&str] = &["ods", "ots"];
const XLS: &[&str] = &["xls", "xlt"];
const CSV: &[&str] = &["csv"];

// The same over the corpus; `LibreOffice` opens a sample of what is saved.
#[test]
fn the_corpus_is_edited_in_one_cell() {
    let soffice = crate::soffice::Soffice::from_env();
    let sample = tempfile::tempdir().expect("a folder for the sample");
    for (extensions, snapshot) in [
        (XLSX, "corpus"),
        (ODS, "ods_corpus"),
        (XLS, "xls_corpus"),
        (CSV, "csv_corpus"),
    ] {
        edit_every_file(
            &corpus_dir(),
            extensions,
            snapshot,
            |path, saved, target| {
                // One file in 25, the same at every run. The csv of a Sheet that
                // reaches the end of the grid never ends.
                let name = path.strip_prefix(corpus_dir()).unwrap_or(path);
                let name = name.to_string_lossy().replace('\\', "/");
                let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(name);
                if target != NEW && target != XLS_NEW && hash.is_multiple_of(25) {
                    let file = sample.path().join(format!("{hash:x}.{}", extensions[0]));
                    std::fs::write(file, saved).expect("a file of the sample");
                }
            },
        );
    }
    let Some(soffice) = soffice else {
        return;
    };
    for file in files::files(sample.path(), &["xlsx", "ods", "xls"]) {
        soffice.convert("csv", &file, sample.path());
        assert!(file.with_extension("csv").is_file(), "{}", file.display());
    }
}

/// Changes one Cell of each file of `extensions` under `dir`, gives `saved`
/// what was saved and checks it. What the Editor refuses is the snapshot `name`;
/// a saved file that is not the original but for that Cell is a failure.
fn edit_every_file(
    dir: &Path,
    extensions: &[&str],
    name: &str,
    saved: impl Fn(&Path, &[u8], At) + Sync,
) {
    let paths = files::files(dir, extensions);
    if paths.is_empty() {
        return;
    }
    let results = parallel::map(&paths, |path| {
        let at = path.strip_prefix(dir).unwrap_or(path);
        let at = at.to_string_lossy().replace('\\', "/");
        let (refused, failed) = edit_one_cell(path, &saved);
        let lines = |found: Vec<String>| -> String {
            found
                .iter()
                .fold(String::new(), |text, line| format!("{text}{at}: {line}\n"))
        };
        (lines(refused), lines(failed))
    });
    let (refused, failed): (Vec<_>, Vec<_>) = results.into_iter().unzip();
    let failed = failed.concat();
    assert!(failed.is_empty(), "{failed}");
    insta::assert_snapshot!(format!("edited_{name}"), refused.concat());
}

/// The row and the column of a Cell.
type At = (u32, u16);

/// A Cell that no file of the tests has: the last one of the grid.
const NEW: At = (1_048_575, 16_383);
const XLS_NEW: At = (65_535, 255);

/// What the Editor refuses of the file at `path`, and what is wrong in what
/// it saves. The Cell it changes is the last one with a Value and without a
/// Formula of the Sheet it opens on; if that one is refused, or there is
/// none, a new Cell at the end of the grid.
fn edit_one_cell(path: &Path, saved: &impl Fn(&Path, &[u8], At)) -> (Vec<String>, Vec<String>) {
    let mut refused = Vec::new();
    let edit = || {
        let mut options = EditOptions::default();
        if let Some(password) = options::password(path) {
            options = options.password(password);
        }
        // A csv is not recognised by its content.
        if is_csv(path) {
            options = options.format(Format::Csv);
        }
        edit_path(path, options)
    };
    let name = edit().and_then(|editor| {
        let name = editor.current_sheet_name()?.to_owned();
        Ok((name, editor.format()))
    });
    let (name, format) = match name {
        Ok(found) => found,
        Err(error) => {
            refused.push(format!("open {:?}: {error}", error.kind()));
            return (refused, Vec::new());
        }
    };
    let mut targets = vec![if format == Format::Xls { XLS_NEW } else { NEW }];
    match last_value(path, &name) {
        Ok(found) => targets.extend(found),
        Err(error) => refused.push(format!("read {:?}: {error}", error.kind())),
    }
    while let Some(target) = targets.pop() {
        let edited = edit().and_then(|mut editor| {
            let sheet = editor.select_sheet(name.as_str())?;
            editor.set_cell(target.0, target.1, CellInput::new(EDITED))?;
            let options = SaveOptions::default().remove_password(true);
            Ok((sheet, editor.save(Vec::new(), options)?))
        });
        match edited {
            Ok((sheet, bytes)) => {
                saved(path, &bytes, target);
                return (refused, check_edited(path, &bytes, sheet, target));
            }
            Err(error) => refused.push(format!("save {:?}: {error}", error.kind())),
        }
    }
    (refused, Vec::new())
}

/// The last Cell of the Sheet `name` with a Value, without a Formula and
/// outside the arrays.
fn last_value(path: &Path, name: &str) -> cellstream::Result<Option<At>> {
    let mut reader = open_path(path, options::read_options(path))?;
    reader.select_sheet(name)?;
    let mut arrays = Vec::new();
    let mut last = None;
    while let Some(row) = reader.next_row()? {
        for (column, cell) in row.cells() {
            arrays.extend(cell.array_range());
            let at = (row.index(), column);
            if cell.value() != Value::Empty && !cell.has_formula() && !within(&arrays, at) {
                last = Some(at);
            }
        }
    }
    Ok(last)
}

fn within(ranges: &[CellRange], (row, column): At) -> bool {
    ranges.iter().any(|range| {
        (range.first_row()..=range.last_row()).contains(&row)
            && (range.first_column()..=range.last_column()).contains(&column)
    })
}

/// What is wrong in `bytes`, the file at `path` saved after a change of the
/// Cell `target` of the Sheet `sheet`.
#[expect(
    clippy::expect_used,
    reason = "the helper of a test: a failure is a failing test"
)]
fn check_edited(path: &Path, bytes: &[u8], sheet: usize, target: At) -> Vec<String> {
    let mut failed = Vec::new();
    let original = std::fs::read(path).expect("a file of the tests");
    // An encrypted one has no parts to compare: an xlsx is a Compound File,
    // and those of an ods are saved in clear.
    let mut tables = Vec::new();
    if original.starts_with(b"PK") && options::password(path).is_none() {
        failed.extend(changed_parts(&original, bytes));
        tables = data_tables(&original);
    }
    // An xls comes out as a Compound File, and keeps its Cached Results, as
    // a csv does.
    let csv = is_csv(path);
    let keeps = csv || !bytes.starts_with(b"PK");
    if csv && target != NEW {
        failed.extend(changed_bytes(&original, bytes));
    } else if !csv && keeps && options::password(path).is_none() {
        failed.extend(changed_streams(&original, bytes));
    }
    let before = Compared::of(
        Cursor::new(original),
        path,
        sheet,
        target,
        &tables,
        false,
        keeps,
    );
    let after = Compared::of(
        Cursor::new(bytes),
        path,
        sheet,
        target,
        &tables,
        true,
        keeps,
    );
    // A Reader that stops at a bad Cell may not get to the changed one.
    let unread = after.target.is_none() && after.error.is_some();
    let edited = format!("{:?}", Value::String(EDITED));
    if !unread && after.target != Some(edited) {
        failed.push(format!("the Cell {target:?} reads {:?}", after.target));
    }
    if before.style.is_some() && before.style != after.style {
        failed.push(format!(
            "the Style of {target:?} was {:?}, is {:?}",
            before.style, after.style
        ));
    }
    if let Some(member) = after.kept {
        failed.push(format!("a Cell of an array keeps its Value: {member}"));
    }
    if before.error != after.error {
        failed.push(format!(
            "reading ended with {:?}, now {:?}",
            before.error, after.error
        ));
    }
    let same = before
        .lines
        .iter()
        .zip(&after.lines)
        .take_while(|(a, b)| a == b);
    let same = same.count();
    let (count, now) = (before.lines.len(), after.lines.len());
    if same < count || same < now {
        failed.push(format!(
            "fact {same} differs, of {count} before and {now} after"
        ));
    }
    failed
}

fn is_csv(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"))
}

/// The bytes of a csv that a change of one field has no reason to touch: all
/// but those of the field (§9.6), at most 32 characters of 4 bytes.
fn changed_bytes(original: &[u8], saved: &[u8]) -> Option<String> {
    let same = |a: &u8, b: &u8| a == b;
    let prefix = original.iter().zip(saved).take_while(|(a, b)| same(a, b));
    let prefix = prefix.count();
    let suffix = original[prefix..].iter().rev();
    let suffix = suffix.zip(saved[prefix..].iter().rev());
    let suffix = suffix.take_while(|(a, b)| same(a, b)).count();
    let new = saved.len() - prefix - suffix;
    (new > 128).then(|| format!("{new} bytes changed from byte {prefix}"))
}

/// What the Reader gives of a Workbook but for the Cell that was changed and
/// for what a change drops: the Cached Results, and with them the other
/// Cells of the arrays (§9.6).
struct Compared {
    /// Their hashes, as in [`Facts`].
    lines: Vec<u64>,
    error: Option<ErrorKind>,
    /// The Value and the Style of the changed Cell.
    target: Option<String>,
    style: Option<String>,
    /// A Cell of an array that still has a Value, after the change.
    kept: Option<String>,
}

impl Compared {
    fn of(
        source: impl std::io::Read + Seek,
        path: &Path,
        sheet: usize,
        target: At,
        tables: &[CellRange],
        after: bool,
        keeps: bool,
    ) -> Self {
        let mut facts = Self {
            lines: Vec::new(),
            error: None,
            target: None,
            style: None,
            kept: None,
        };
        // The saved file has no password any more.
        let options = if after && !is_csv(path) {
            ReadOptions::default()
        } else {
            options::read_options(path)
        };
        let skipped = [
            format!("cell {sheet} {} {} ", target.0, target.1),
            format!("run {sheet} {} {} ", target.0, target.1),
        ];
        let mut arrays = (0, Vec::new());
        let mut style = None;
        let result = Reader::open(source, options).and_then(|mut reader| {
            let see = |at, kind, row, column, cell: CellRef<'_>| {
                if (at, row, column) == (sheet, target.0, target.1) {
                    facts.target = Some(format!("{:?}", cell.value()));
                    style = Some(cell.style());
                }
                if arrays.0 != at {
                    arrays = (at, Vec::new());
                }
                arrays.1.extend(cell.array_range());
                let member = within(&arrays.1, (row, column)) || within(tables, (row, column));
                if !keeps && !cell.has_formula() && member {
                    if after && cell.value() != Value::Empty {
                        facts.kept = Some(format!("{at} {row} {column}"));
                    }
                    None
                } else {
                    Some(keeps || after || kind != SheetKind::Worksheet || !cell.has_formula())
                }
            };
            let read = dump::dump_seeing(&mut reader, see, |line| {
                if !skipped.iter().any(|start| line.starts_with(start)) {
                    let hasher = BuildHasherDefault::<DefaultHasher>::default();
                    facts.lines.push(hasher.hash_one(&line));
                }
            });
            if let Some(style) = style {
                facts.style = Some(format!("{:?}", reader.style(style)?));
            }
            read
        });
        facts.error = result.err().map(|error| error.kind());
        facts
    }
}

/// The streams of an xls that a change of one Cell has no reason to touch:
/// all but that of the Workbook, and the second one that goes away (§9.6,
/// D25). A file that the `cfb` crate does not read is not compared.
fn changed_streams(original: &[u8], saved: &[u8]) -> Vec<String> {
    let streams = |file: &[u8]| {
        let mut source = cfb::CompoundFile::open(Cursor::new(file)).ok()?;
        let paths: Vec<_> = source
            .walk()
            .filter(cfb::Entry::is_stream)
            .map(|entry| entry.path().to_path_buf())
            .collect();
        let mut streams = HashMap::new();
        for path in paths {
            let name = path.to_string_lossy().replace('\\', "/");
            if name.eq_ignore_ascii_case("/Workbook") || name.eq_ignore_ascii_case("/Book") {
                continue;
            }
            let mut data = Vec::new();
            source.open_stream(path).ok()?.read_to_end(&mut data).ok()?;
            streams.insert(name, data);
        }
        Some(streams)
    };
    let Some(before) = streams(original) else {
        return Vec::new();
    };
    match streams(saved) {
        Some(after) if after == before => Vec::new(),
        Some(after) => {
            let mut changed: Vec<_> = before.keys().chain(after.keys()).collect();
            changed.retain(|name| before.get(*name) != after.get(*name));
            vec![format!("the streams {changed:?} changed")]
        }
        None => vec!["the saved Compound File does not read".to_owned()],
    }
}

/// The parts of `saved` that a change of one Cell has no reason to touch in
/// `original`, or to add or take away (§9.6).
#[expect(
    clippy::expect_used,
    reason = "the helper of a test: a failure is a failing test"
)]
fn changed_parts(original: &[u8], saved: &[u8]) -> Vec<String> {
    let mut now: HashMap<Vec<u8>, VecDeque<RawEntry>> = HashMap::new();
    for entry in raw(saved) {
        now.entry(entry.0.clone()).or_default().push_back(entry);
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(original)).expect("the Editor read it");
    let (mut changed, mut removed) = (Vec::new(), Vec::new());
    let mut formulas = false;
    for (at, before) in raw(original).into_iter().enumerate() {
        let after = now.get_mut(&before.0).and_then(VecDeque::pop_front);
        let name = String::from_utf8_lossy(&before.0).into_owned();
        let mut data = Vec::new();
        // A part that does not decompress can only have been copied.
        let read = zip
            .by_index(at)
            .is_ok_and(|mut entry| entry.read_to_end(&mut data).is_ok());
        let (root, formula) = if read {
            part(&data)
        } else {
            Default::default()
        };
        formulas |= formula;
        match after {
            Some(after) if after == before => {}
            Some(_) => changed.push((name, root, formula)),
            None => removed.push((name, root)),
        }
    }
    let added: Vec<(String, String)> = now
        .into_values()
        .flatten()
        .map(|entry| {
            let name = String::from_utf8_lossy(&entry.0).into_owned();
            (name, "added".to_owned())
        })
        .collect();
    let mut wrong = Vec::new();
    wrong.extend(
        removed
            .iter()
            .filter(|(_, root)| root != "calcChain")
            .map(|(name, _)| format!("part {name} is gone")),
    );
    // Only the Shared Strings Table, and what names it, can be new.
    if added.len() > 1 {
        wrong.push(format!("new parts {added:?}"));
    }
    let listed = !removed.is_empty() || !added.is_empty();
    let mut sheets = 0;
    for (name, root, formula) in changed {
        let expected = match root.as_str() {
            // The Sheets of an ods; those of its objects have a longer name.
            "document-content" => name == "content.xml",
            "worksheet" if formula => true,
            "worksheet" => {
                sheets += 1;
                sheets == 1
            }
            "sst" => true,
            "workbook" => formulas,
            "Types" | "Relationships" => listed,
            _ => false,
        };
        if !expected {
            wrong.push(format!("part {name} ({root}) changed"));
        }
    }
    wrong
}

/// The ranges of the data tables of the xlsx `file`, of any Sheet: the
/// Reader does not give them.
#[expect(
    clippy::expect_used,
    reason = "the helper of a test: a failure is a failing test"
)]
fn data_tables(file: &[u8]) -> Vec<CellRange> {
    // The 0-based row and column of an A1 reference.
    let at = |text: &str| -> Option<At> {
        let digits = text.find(|c: char| c.is_ascii_digit())?;
        let (letters, row) = text.split_at(digits);
        let column = letters.bytes().try_fold(0u16, |column, letter| {
            column
                .checked_mul(26)?
                .checked_add(u16::from(letter.checked_sub(b'A')?) + 1)
        })?;
        Some((
            row.parse::<u32>().ok()?.checked_sub(1)?,
            column.checked_sub(1)?,
        ))
    };
    let mut found = Vec::new();
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).expect("the Editor read it");
    for i in 0..zip.len() {
        let mut data = String::new();
        let Ok(mut entry) = zip.by_index(i) else {
            continue;
        };
        if entry.read_to_string(&mut data).is_err() || !data.contains("dataTable") {
            continue;
        }
        for range in data.split("t=\"dataTable\" ref=\"").skip(1) {
            let range = range.split('"').next().unwrap_or_default();
            let (first, last) = range.split_once(':').unwrap_or((range, range));
            if let (Some(first), Some(last)) = (at(first), at(last)) {
                found.extend(CellRange::new(first.0, first.1, last.0, last.1));
            }
        }
    }
    found
}

/// The local name of the root of the XML `data`, and whether it has an `f`
/// element, a Formula.
fn part(data: &[u8]) -> (String, bool) {
    let text = String::from_utf8_lossy(data);
    let mut reader = quick_xml::Reader::from_str(&text);
    let mut root = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => {
                let name = tag.local_name();
                if root.is_empty() {
                    name.as_ref().clone_into(&mut root);
                } else if name.as_ref() == "f" {
                    return (root, true);
                }
            }
            Ok(Event::Eof) | Err(_) => return (root, false),
            Ok(_) => {}
        }
    }
}

// Spec §9.6: the files that Excel signed, and the same one without signature.
#[test]
fn the_signed_workbooks_of_the_corpus_are_refused() {
    let dir = corpus_dir().join("poi/test-data/xmldsign");
    if !dir.exists() {
        return;
    }
    for (name, refused) in [
        ("hello-world-signed.xlsx", true),
        ("ms-office-2010-signed.xlsx", true),
        ("hello-world-unsigned.xlsx", false),
    ] {
        let opened = edit_path(dir.join(name), EditOptions::default());
        let kind = opened.map(drop).map_err(|error| error.kind());
        let expected = if refused {
            Err(ErrorKind::EditRefused)
        } else {
            Ok(())
        };
        assert_eq!(kind, expected, "{name}");
    }
}

// Spec §6, #473: each file converted to each File Format, without a panic,
// and read back. One line for each conversion that loses something or fails,
// with the losses counted by reason; the unread contents are above.
#[test]
fn the_corpus_converts_to_every_file_format() {
    let paths = files::files(&corpus_dir(), &["xlsx", "xlsm", "xls", "ods", "csv"]);
    if paths.is_empty() {
        return;
    }
    let lines = parallel::map(&paths, |path| {
        let dir = tempfile::tempdir().expect("a folder for the converted files");
        let name = path.strip_prefix(corpus_dir()).unwrap_or(path);
        let name = name.to_string_lossy().replace('\\', "/");
        let mut lines = String::new();
        for target in ["csv", "xls", "xlsx", "ods"] {
            let to = dir.path().join(format!("converted.{target}"));
            // The encrypted files too, whose target would need a password.
            let options = ConvertOptions::default()
                .read(options::read_options(path))
                .remove_password(true);
            let outcome = match convert_path(path, &to, options) {
                Ok(report) => {
                    let mut outcome: Vec<String> = report
                        .losses()
                        .iter()
                        .map(|loss| format!("{:?} {}", loss.reason(), loss.count()))
                        .collect();
                    if let Err(error) = read_all(&to) {
                        outcome.push(format!("unreadable {:?}: {error}", error.kind()));
                    }
                    outcome.join(", ")
                }
                Err(error) => format!("error {:?}", error.kind()),
            };
            if !outcome.is_empty() {
                let _ = writeln!(lines, "{name} -> {target}: {outcome}");
            }
        }
        lines
    });
    insta::assert_snapshot!(lines.concat());
}

// Spec §6, #645: each file exported to each format, without a panic; JSON and
// JSON Lines read back with `serde_json`, and XML with `quick_xml`. One line for
// each export that loses something or fails, as for the conversions.
#[test]
fn the_corpus_exports_to_every_format() {
    let paths = files::files(&corpus_dir(), &["xlsx", "xlsm", "xls", "ods", "csv"]);
    if paths.is_empty() {
        return;
    }
    let lines = parallel::map(&paths, |path| {
        let dir = tempfile::tempdir().expect("a folder for the exported files");
        let to = |format: &str| dir.path().join(format);
        let options = ExportOptions::default()
            .read(options::read_options(path))
            .remove_password(true);
        let (header, first, options) = (Some(0), SheetSelector::Index(0), || options.clone());
        let sqlite = Database::Sqlite;
        let exports: [(
            &str,
            &(dyn Fn() -> cellstream::Result<ConversionReport> + Sync),
        ); 6] = [
            ("json", &|| {
                export::json(path, to("json"), None, header, options())
            }),
            ("jsonl", &|| {
                export::json_lines(path, to("jsonl"), first, header, options())
            }),
            ("md", &|| {
                export::markdown(path, to("md"), None, header, options())
            }),
            ("sql", &|| {
                export::sql(path, to("sql"), first, header, sqlite, "t", options())
            }),
            ("tsv", &|| {
                export::tsv(path, to("tsv"), first, header, options())
            }),
            ("xml", &|| {
                export::xml(path, to("xml"), first, header, options())
            }),
        ];
        // At the same time: the csv of a million rows is as slow as the rest.
        let outcomes = thread::scope(|scope| {
            let running = exports.map(|(format, export)| (format, scope.spawn(export)));
            running.map(|(format, export)| {
                let outcome = export
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                (format, outcome)
            })
        });
        let name = path.strip_prefix(corpus_dir()).unwrap_or(path);
        let name = name.to_string_lossy().replace('\\', "/");
        if to("json").exists() {
            same_rows(dir.path(), &name);
        }
        // The formats with the same outcome share a line.
        let mut lines: Vec<(String, String)> = Vec::new();
        for (format, outcome) in outcomes {
            let outcome = match outcome {
                Ok(report) => report
                    .losses()
                    .iter()
                    .map(|loss| format!("{:?} {}", loss.reason(), loss.count()))
                    .collect::<Vec<_>>()
                    .join(", "),
                Err(error) => format!("error {:?}", error.kind()),
            };
            match lines.iter_mut().find(|(_, same)| *same == outcome) {
                Some((formats, _)) => *formats = format!("{formats} {format}"),
                None => lines.push((format.to_owned(), outcome)),
            }
        }
        lines.retain(|(_, outcome)| !outcome.is_empty());
        lines
            .iter()
            .fold(String::new(), |text, (formats, outcome)| {
                format!("{text}{name} -> {formats}: {outcome}\n")
            })
    });
    insta::assert_snapshot!(lines.concat());
}

/// Reads the exports in `dir` of the file `name` with the parsers of others:
/// JSON Lines and XML have the rows that JSON has of the first Sheet.
#[expect(
    clippy::expect_used,
    clippy::panic,
    reason = "the helper of a test: a failure is a failing test"
)]
fn same_rows(dir: &Path, name: &str) {
    let read = |format| std::fs::read_to_string(dir.join(format)).expect("an exported file");
    let json: serde_json::Value = serde_json::from_str(&read("json"))
        .unwrap_or_else(|error| panic!("{name}: the JSON is broken: {error}"));
    let rows = json["sheets"][0]["rows"].as_array().expect("the rows");
    // The first Sheet may be a chart, which only the other two leave out.
    if !dir.join("jsonl").exists() {
        return;
    }
    let text = read("jsonl");
    let mut count = 0;
    for (row, line) in rows.iter().zip(text.lines()) {
        let line: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("{name}: a line of JSON is broken: {error}"));
        assert_eq!(row["values"], line, "{name}");
        count += 1;
    }
    assert_eq!(
        (count, text.lines().count()),
        (rows.len(), rows.len()),
        "{name}"
    );

    let xml = read("xml");
    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut numbers = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(tag)) if tag.name().as_ref() == "row" => {
                let number = tag.try_get_attribute("number").expect("an attribute");
                let number = number.expect("the number of the row");
                numbers.push(number.value.into_owned());
            }
            Ok(_) => {}
            Err(error) => panic!("{name}: the XML is broken: {error}"),
        }
    }
    let expected: Vec<String> = rows.iter().map(|row| row["row"].to_string()).collect();
    assert_eq!(numbers, expected, "{name}");
}

/// Every row of every Sheet of the file at `path`.
fn read_all(path: &Path) -> cellstream::Result<()> {
    let mut reader = open_path(path, options::read_options(path))?;
    for index in 0..reader.sheets()?.len() {
        reader.select_sheet(index)?;
        while reader.next_row()?.is_some() {}
        reader.merged_ranges()?;
    }
    Ok(())
}

#[test]
fn the_corpus_reads_as_its_snapshots() {
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path("snapshots/corpus");
    settings.set_prepend_module_to_snapshot(false);
    settings.set_omit_expression(true);
    // Without `corpus/files/` there is nothing to read.
    settings.set_allow_empty_glob(true);
    // The dumps first, on every core; the glob, one file at a time, only
    // compares them and names the snapshots as before.
    let snapshots: HashMap<PathBuf, &String> = CORPUS
        .iter()
        .filter_map(|(path, text, _)| Some((path.canonicalize().ok()?, text)))
        .collect();
    settings.bind(|| {
        insta::glob!(
            "../../../corpus/files",
            "**/*.{xlsx,xlsm,xls,ods,csv}",
            |path| {
                let text = path
                    .canonicalize()
                    .ok()
                    .and_then(|path| snapshots.get(&path).map(ToString::to_string))
                    .unwrap_or_else(|| snapshot(path).0);
                insta::assert_snapshot!(text);
            }
        );
    });
}
