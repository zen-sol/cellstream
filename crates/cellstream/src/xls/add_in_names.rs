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

    // Spec §9.2 (user decision, #827 11.11): every name that `LibreOffice`
    // gives a component function in 29 languages, one line each (language,
    // English name, localized name). The names of `LibreOffice` alone, which
    // Excel does not write, are not in the table and stay.
    #[test]
    fn the_names_of_libreoffice_in_every_language_read_in_english() {
        const ITS_OWN: [&str; 13] = [
            "DOBBELFAKULTET",
            "INT.EFFETTIVO",
            "IPGTO.CUM",
            "KORKOMAKSU.SEURAAVA",
            "KUPONG.DAGER",
            "KUPONG.FORRIGERENTEUTB",
            "LAUFZEIT",
            "LETRA.DE.TES.EQV.A.BONO",
            "MPERIODER",
            "PERIODER",
            "PGTOPRINC",
            "TBILLQ",
            "МНИМ.ПРОИЗВ",
        ];
        let names =
            include_str!("../../tests/files/libreoffice/add-in-names-by-language.txt").lines();
        let mut met = std::collections::HashSet::new();
        for line in names {
            let mut fields = line.split('\t').skip(1);
            let (expected, name) = (fields.next().unwrap(), fields.next().unwrap());
            let expected = if ITS_OWN.contains(&name) {
                met.insert(name);
                name
            } else {
                expected
            };
            assert_eq!(english(name.to_owned()), expected, "{line}");
        }
        assert_eq!(met.len(), ITS_OWN.len());
    }
}
