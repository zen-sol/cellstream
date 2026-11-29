//! Number Format → ods data style (spec §5.3.1; ODF 1.4 Part 3 §16.29).

use std::fmt::Write as _;

use super::lcids::LANGUAGE_TAGS;

/// The attributes of the language of `[$-LCID]` on a data style or a
/// `number:currency-symbol`, with a space before each: `number:language`,
/// `number:script` and `number:country` (ODF 1.4 Part 3 §19.351, §19.361,
/// §19.342), from the tag of [MS-LCID] 2.2 without its sort suffix
/// (`es-ES_tradnl`). A tag with other subtags (`ca-ES-valencia`) adds
/// `number:rfc-language-tag` (§19.360). `None` for an LCID outside the
/// table, bits beyond the 16 of the Language ID included (spec §5.3.1, Q27).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the data styles from 6.7b")
)]
pub(super) fn language_attributes(lcid: u32) -> Option<String> {
    let lcid = u16::try_from(lcid).ok()?;
    let at = LANGUAGE_TAGS
        .binary_search_by_key(&lcid, |&(id, _)| id)
        .ok()?;
    let tag = LANGUAGE_TAGS[at].1;
    let tag = tag.split_once('_').map_or(tag, |(tag, _sort)| tag);
    let mut subtags = tag.split('-');
    let language = subtags.next()?;
    let (mut script, mut country, mut other) = (None, None, false);
    for subtag in subtags {
        let letters = subtag.bytes().all(|b| b.is_ascii_alphabetic());
        let digits = subtag.bytes().all(|b| b.is_ascii_digit());
        match subtag.len() {
            4 if letters && script.is_none() && country.is_none() => script = Some(subtag),
            2 if letters && country.is_none() => country = Some(subtag),
            3 if digits && country.is_none() => country = Some(subtag),
            _ => other = true,
        }
    }
    let mut attributes = format!(r#" number:language="{language}""#);
    // Writing to a String does not fail.
    if let Some(script) = script {
        let _ = write!(attributes, r#" number:script="{script}""#);
    }
    if let Some(country) = country {
        let _ = write!(attributes, r#" number:country="{country}""#);
    }
    if other {
        let _ = write!(attributes, r#" number:rfc-language-tag="{tag}""#);
    }
    Some(attributes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The attributes Excel writes in `number-formats.ods` for `[$-410]`,
    /// `[$-409]`, `[$-407]`, `[$-411]` and `[$£-809]`.
    #[test]
    fn an_lcid_gives_language_and_country() {
        for (lcid, attributes) in [
            (0x0410, r#" number:language="it" number:country="IT""#),
            (0x0409, r#" number:language="en" number:country="US""#),
            (0x0407, r#" number:language="de" number:country="DE""#),
            (0x0411, r#" number:language="ja" number:country="JP""#),
            (0x0809, r#" number:language="en" number:country="GB""#),
        ] {
            assert_eq!(
                language_attributes(lcid).as_deref(),
                Some(attributes),
                "{lcid:X}"
            );
        }
    }

    /// `[$-1FFF]` is not in [MS-LCID]; `[$-1010409]` carries a calendar
    /// beyond the 16 bits of the Language ID; 0x0C00 has no tag.
    #[test]
    fn an_lcid_outside_the_table_has_no_language() {
        for lcid in [0x1FFF, 0x0101_0409, 0x0001_0407, 0x0C00, 0] {
            assert_eq!(language_attributes(lcid), None, "{lcid:X}");
        }
    }

    /// A neutral tag has no country; a script goes in `number:script`
    /// (ODF 1.4 Part 3 §19.361); the sort suffix of `es-ES_tradnl` is not
    /// part of the language.
    #[test]
    fn a_tag_splits_into_language_script_and_country() {
        for (lcid, attributes) in [
            (0x0010, r#" number:language="it""#),
            (0x7C04, r#" number:language="zh" number:script="Hant""#),
            (
                0x0C1A,
                r#" number:language="sr" number:script="Cyrl" number:country="CS""#,
            ),
            (0x580A, r#" number:language="es" number:country="419""#),
            (0x040A, r#" number:language="es" number:country="ES""#),
        ] {
            assert_eq!(
                language_attributes(lcid).as_deref(),
                Some(attributes),
                "{lcid:X}"
            );
        }
    }

    /// A tag that the three attributes cannot hold goes in
    /// `number:rfc-language-tag`, with the language as close as possible
    /// (ODF 1.4 Part 3 §19.360).
    #[test]
    fn a_tag_with_a_variant_or_an_extension_is_an_rfc_language_tag() {
        for (lcid, attributes) in [
            (
                0x0803,
                r#" number:language="ca" number:country="ES" number:rfc-language-tag="ca-ES-valencia""#,
            ),
            (
                0x048E,
                r#" number:language="zh" number:country="HK" number:rfc-language-tag="zh-yue-HK""#,
            ),
        ] {
            assert_eq!(
                language_attributes(lcid).as_deref(),
                Some(attributes),
                "{lcid:X}"
            );
        }
    }
}
