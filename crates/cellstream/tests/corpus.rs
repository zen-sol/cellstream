//! Spec §12: every xlsx, xlsm, xls, ods and csv of the corpus reads as its `insta`
//! snapshot, a typed dump of the Workbook; a file that fails ends with the
//! error, so that a `Corrupt` is a case to look at, not a broken test.
//! Runs only when `cargo xtask corpus fetch` has filled `corpus/files/`.

use std::fmt::Write as _;
use std::path::Path;

use sha2::{Digest, Sha256};

#[path = "common/dump.rs"]
mod dump;
#[path = "common/options.rs"]
mod options;

/// The Cells shown in a snapshot (user decision: whole dumps weigh 282 MB).
const SHOWN_CELLS: usize = 200;

/// The dump of the Workbook at `path`: its lines up to the 200th Cell, then
/// one line with the count of the lines and Cells left out and the sha256
/// of their text, then the error, if any. Each distinct Style is written
/// once, as `style N …` before the first Cell that has it, and the Cells
/// name it `sN`: still by value, N counts the Styles in the order of the
/// dump.
fn snapshot(path: &Path) -> String {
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
    let result = dump::dump(path, options::read_options(path), |line| {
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
    }
    text
}

#[test]
fn the_corpus_reads_as_its_snapshots() {
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path("snapshots/corpus");
    settings.set_prepend_module_to_snapshot(false);
    settings.set_omit_expression(true);
    // Without `corpus/files/` there is nothing to read.
    settings.set_allow_empty_glob(true);
    settings.bind(|| {
        insta::glob!(
            "../../../corpus/files",
            "**/*.{xlsx,xlsm,xls,ods,csv}",
            |path| {
                insta::assert_snapshot!(snapshot(path));
            }
        );
    });
}
