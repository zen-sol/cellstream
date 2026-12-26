//! How a file of the corpus is read, shared by the corpus and the budget
//! tests (spec §12).

use std::path::Path;

use cellstream::{CsvOptions, Format, ReadOptions};

/// The passwords of the encrypted files, by name. Those with the password
/// that Excel tries by itself open without one (spec §9.5); that of
/// `51832.xls` and `pwtest2.xls` is not known.
const PASSWORDS: [(&str, &str); 4] = [
    ("35897-type4.xls", "freedom"),
    ("password.xls", "password"),
    ("protection-encrypted.xls", "cellstream"),
    ("xor-encryption-abc.xls", "abc"),
];

/// The default options, except for a csv, which reading never recognizes:
/// declared, and read with Type Inference, so that its snapshot shows the
/// types too, not only the fields (user decision, 5.15); and for an
/// encrypted file, read with its password.
pub(crate) fn read_options(path: &Path) -> ReadOptions {
    let csv = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"));
    if csv {
        return ReadOptions::default()
            .format(Format::Csv)
            .csv(CsvOptions::default().infer_types(true));
    }
    let password = PASSWORDS
        .iter()
        .find(|(name, _)| path.file_name().is_some_and(|file| file == *name));
    match password {
        Some((_, password)) => ReadOptions::default().password(*password),
        None => ReadOptions::default(),
    }
}
