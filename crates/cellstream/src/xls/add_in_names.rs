//! The localized names of the Analysis `ToolPak` functions, which Excel writes
//! in the `ExternName` records in the language of its interface (spec §9.2,
//! user decision, #241): one table for every language, the file's unknown.
//!
//! `add_in_names.txt` pairs a localized name, in capitals as Excel writes it,
//! with the English one. Its names come from Excel in Italian, and for the
//! other languages from `LibreOffice` run in each of them, checked against the
//! syntax line of the Microsoft function pages where the two differ.

use std::collections::HashMap;
use std::sync::LazyLock;

static ENGLISH: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    include_str!("add_in_names.txt")
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect()
});

/// The English name of the function `name`, or `name` itself if unknown.
pub(super) fn english(name: String) -> String {
    match ENGLISH.get(name.as_str()) {
        Some(english) => (*english).to_owned(),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::english;

    // Spec §9.2 (user decision, #241): Excel in Italian, German, French,
    // Russian, Finnish and Hungarian; an English or unknown name stays.
    #[test]
    fn localized_names_read_in_english() {
        for (name, expected) in [
            ("DATA.MESE", "EDATE"),
            ("EFFETTIVO", "EFFECT"),
            ("EDATUM", "EDATE"),
            ("MOIS.DECALER", "EDATE"),
            ("ДАТАМЕС", "EDATE"),
            ("PÄIVÄ.KUUKAUSI", "EDATE"),
            ("ÖSSZES.KAMAT", "CUMIPMT"),
            // Turkish as LibreOffice has them, capitals only (user decision,
            // #827 11.2a).
            ("SANÇIKAR", "IMSUB"),
            ("SANTOPLA", "IMSUM"),
            ("santopla", "santopla"),
            ("Data.Mese", "Data.Mese"),
            ("NETWORKDAYS", "NETWORKDAYS"),
            ("MYFUNC", "MYFUNC"),
        ] {
            assert_eq!(english(name.to_owned()), expected, "{name}");
        }
    }
}
