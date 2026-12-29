//! How a file of the corpus is read, shared by the corpus and the budget
//! tests (spec §12).

use std::path::Path;

use cellstream::{CsvOptions, Format, ReadOptions};

/// The passwords of the encrypted files, by name. Those with the password
/// that Excel tries by itself open without one (spec §9.5); that of
/// `51832.xls`, `pwtest2.xls`, `60320-protected.xlsx`,
/// `agile-encrypted-excel.xlsx`, `protected_sha512.xlsx` and
/// `encrypted_standard_libreoffice_unicode_password.xlsx` is not known.
const PASSWORDS: [(&str, &str); 15] = [
    ("protection-encrypted-written-resaved.xlsx", "pàss€1"),
    ("35897-type4.xls", "freedom"),
    ("encryptAES.xlsx", "password"),
    ("encryptSHA1.xlsx", "password"),
    ("encryptSHA512.xlsx", "password"),
    ("encrypted_standard_libreoffice.xlsx", "password"),
    ("extenxls_pwd123.xlsx", "pwd123"),
    ("mtcars-xlsx-encrypted-with-cars.xlsx", "cars"),
    ("password.xls", "password"),
    ("password_protected.ods", "1234"),
    ("password_protected.xlsx", "123"),
    ("protected_passtika.xlsx", "tika"),
    ("protection-encrypted.xls", "cellstream"),
    ("protection-encrypted.xlsx", "cellstream"),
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
    match password(path) {
        Some(password) => ReadOptions::default().password(password),
        None => ReadOptions::default(),
    }
}

/// The password of the file at `path`, if it is a known encrypted one.
pub(crate) fn password(path: &Path) -> Option<&'static str> {
    PASSWORDS
        .iter()
        .find(|(name, _)| path.file_name().is_some_and(|file| file == *name))
        .map(|&(_, password)| password)
}
