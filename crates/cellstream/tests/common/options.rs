//! How a file of the corpus is read, shared by the corpus and the budget
//! tests (spec §12).

use std::path::Path;

use cellstream::{CsvOptions, Format, ReadOptions};

/// The default options, except for a csv, which reading never recognizes:
/// declared, and read with Type Inference, so that its snapshot shows the
/// types too, not only the fields (user decision, 5.15).
pub(crate) fn read_options(path: &Path) -> ReadOptions {
    let csv = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"));
    if !csv {
        return ReadOptions::default();
    }
    ReadOptions::default()
        .format(Format::Csv)
        .csv(CsvOptions::default().infer_types(true))
}
