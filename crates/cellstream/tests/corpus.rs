//! Spec §12: every xlsx, xlsm, xls, ods and csv of the corpus reads as its `insta`
//! snapshot, a typed dump of the Workbook; a file that fails ends with the
//! error, so that a `Corrupt` is a case to look at, not a broken test.
//! Runs only when `cargo xtask corpus fetch` has filled `corpus/files/`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use cellstream::{ConvertOptions, convert_path, open_path};
use sha2::{Digest, Sha256};

#[path = "common/dump.rs"]
mod dump;
#[expect(dead_code, reason = "only `files` is used here")]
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
