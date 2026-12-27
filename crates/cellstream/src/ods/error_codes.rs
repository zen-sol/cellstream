//! The Error Value codes in the interface language of LibreOffice, which it
//! writes in the text of a Cell without the English code (spec §9.3, #800).
//! Observed by running LibreOffice 26.8.3.1 in 29 languages (ADR 0001); no
//! text stands for two codes.

use crate::ErrorValue;

const LOCALIZED: &[(&str, ErrorValue)] = &[
    ("#BOŞ!", ErrorValue::Null),
    ("#LEEG!", ErrorValue::Null),
    ("#NULL !", ErrorValue::Null),
    ("#NULLA!", ErrorValue::Null),
    ("#NULO!", ErrorValue::Null),
    ("#ZERO!", ErrorValue::Null),
    ("#¡NULO!", ErrorValue::Null),
    ("#BÖLÜ/0!", ErrorValue::Div0),
    ("#DELING.DOOR.0!", ErrorValue::Div0),
    ("#DIV/0 !", ErrorValue::Div0),
    ("#DZIEL/0!", ErrorValue::Div0),
    ("#JAKO/0!", ErrorValue::Div0),
    ("#ZÉRÓOSZTÓ!", ErrorValue::Div0),
    ("#¡DIV/0!", ErrorValue::Div0),
    ("#ДЕЛ/0!", ErrorValue::Div0),
    ("#ARG!", ErrorValue::Value),
    ("#ARVO!", ErrorValue::Value),
    ("#DEĞER!", ErrorValue::Value),
    ("#VALEUR !", ErrorValue::Value),
    ("#VALOR!", ErrorValue::Value),
    ("#VALORE!", ErrorValue::Value),
    ("#VERDI!", ErrorValue::Value),
    ("#VÄRDE!", ErrorValue::Value),
    ("#VÆRDI!", ErrorValue::Value),
    ("#WAARDE!", ErrorValue::Value),
    ("#WERT!", ErrorValue::Value),
    ("#¡VALOR!", ErrorValue::Value),
    ("#ÉRTÉK!", ErrorValue::Value),
    ("#ЗНАЧ!", ErrorValue::Value),
    ("#ЗНАЧЕННЯ!", ErrorValue::Value),
    ("#ADR!", ErrorValue::Ref),
    ("#BAŞV!", ErrorValue::Ref),
    ("#BEZUG!", ErrorValue::Ref),
    ("#HIV!", ErrorValue::Ref),
    ("#RIF!", ErrorValue::Ref),
    ("#RÉF\u{a0}!", ErrorValue::Ref),
    ("#VERW!", ErrorValue::Ref),
    ("#VIITTAUS!", ErrorValue::Ref),
    ("#¡REF!", ErrorValue::Ref),
    ("#ΑΝΑΦ!", ErrorValue::Ref),
    ("#ПОСИЛ!", ErrorValue::Ref),
    ("#ССЫЛ!", ErrorValue::Ref),
    ("#AD?", ErrorValue::Name),
    ("#NAAM?", ErrorValue::Name),
    ("#NAMN?", ErrorValue::Name),
    ("#NAVN?", ErrorValue::Name),
    ("#NAZWA?", ErrorValue::Name),
    ("#NIMI?", ErrorValue::Name),
    ("#NOM ?", ErrorValue::Name),
    ("#NOME?", ErrorValue::Name),
    ("#NÉV?", ErrorValue::Name),
    ("#¿NOMBRE?", ErrorValue::Name),
    ("#ΟΝΟΜΑ?", ErrorValue::Name),
    ("#ИМЯ?", ErrorValue::Name),
    ("#НАЗВА?", ErrorValue::Name),
    ("#GETAL!", ErrorValue::Num),
    ("#LICZBA!", ErrorValue::Num),
    ("#NUM !", ErrorValue::Num),
    ("#NÚM!", ErrorValue::Num),
    ("#SAYI!", ErrorValue::Num),
    ("#SZÁM!", ErrorValue::Num),
    ("#ZAHL!", ErrorValue::Num),
    ("#¡NUM!", ErrorValue::Num),
    ("#ЧИСЛО!", ErrorValue::Num),
    ("#HIÁNYZIK", ErrorValue::Na),
    ("#IT", ErrorValue::Na),
    ("#N/B", ErrorValue::Na),
    ("#N/D", ErrorValue::Na),
    ("#N/DISP", ErrorValue::Na),
    ("#NV", ErrorValue::Na),
    ("#SAKNAS", ErrorValue::Na),
    ("#YOK", ErrorValue::Na),
    ("#Н/Д", ErrorValue::Na),
    ("#DERRAME!", ErrorValue::Spill),
    ("#ESPANSIONE!", ErrorValue::Spill),
    ("#KITÖLTÉS!", ErrorValue::Spill),
    ("#LEVITTYMINEN!", ErrorValue::Spill),
    ("#OVERLOPEN!", ErrorValue::Spill),
    ("#OVERLØB!", ErrorValue::Spill),
    ("#ROZLANIE!", ErrorValue::Spill),
    ("#SPILL! (#VĂRSARE!)", ErrorValue::Spill),
    ("#SØLE!", ErrorValue::Spill),
    ("#¡DESBORDAMIENTO!", ErrorValue::Spill),
    ("#ÜBERLAUF!", ErrorValue::Spill),
    ("#ПЕРЕНОС!", ErrorValue::Spill),
];

/// The Error Value of `code`, in English or localized.
pub(super) fn error_value(code: &str) -> ErrorValue {
    LOCALIZED
        .iter()
        .find(|(localized, _)| *localized == code)
        .map_or_else(|| ErrorValue::from_code(code), |(_, value)| value.clone())
}

#[cfg(test)]
mod tests {
    use super::{LOCALIZED, error_value};
    use crate::ErrorValue;

    // Spec §9.3 (#800, #827 11.11): the codes that `LibreOffice` writes in 29
    // languages, one line each (language, English code, localized code). The
    // table has them all and no other.
    #[test]
    fn the_codes_of_libreoffice_in_every_language_read() {
        let codes =
            include_str!("../../tests/files/libreoffice/error-codes-by-language.txt").lines();
        let mut met = std::collections::HashSet::new();
        for line in codes {
            let mut fields = line.split('\t').skip(1);
            let (english, code) = (fields.next().unwrap(), fields.next().unwrap());
            assert_eq!(error_value(code), ErrorValue::from_code(english), "{line}");
            if code != english {
                met.insert(code);
            }
        }
        assert_eq!(met.len(), LOCALIZED.len());
    }
}
