//! `docProps/core.xml`, the Core File Properties part ([ECMA-376-2] §11,
//! spec §5.6), with the elements in the order Excel writes them (fixture
//! `properties.xlsx`).

use std::fmt::Write as _;

use super::package::DECLARATION;
use crate::xml::{check_xml_text, push_text};
use crate::{DocumentProperties, Result, Timestamp};

/// Checks the rule of spec §9.0: every string property holds only
/// characters of XML 1.0.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue) naming the
/// property and the character.
pub(super) fn check(properties: &DocumentProperties) -> Result<()> {
    for (name, value) in strings(properties) {
        if let Some(value) = value {
            check_xml_text(&format!("document property {name}"), value)?;
        }
    }
    Ok(())
}

/// The string properties with the element that holds each one.
fn strings(properties: &DocumentProperties) -> [(&'static str, &Option<String>); 6] {
    [
        ("dc:title", &properties.title),
        ("dc:subject", &properties.subject),
        ("dc:creator", &properties.author),
        ("cp:keywords", &properties.keywords),
        ("dc:description", &properties.description),
        ("cp:lastModifiedBy", &properties.last_modified_by),
    ]
}

/// The part for `properties`, which are not empty. Only the properties set
/// are written; an empty string is written empty.
pub(super) fn xml(properties: &DocumentProperties) -> String {
    let mut xml = format!(
        "{DECLARATION}<cp:coreProperties \
         xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">"
    );
    for (element, value) in strings(properties) {
        if let Some(value) = value {
            let _ = write!(xml, "<{element}>");
            push_text(&mut xml, value);
            let _ = write!(xml, "</{element}>");
        }
    }
    for (element, value) in [
        ("dcterms:created", properties.created),
        ("dcterms:modified", properties.modified),
    ] {
        if let Some(value) = value {
            let _ = write!(
                xml,
                "<{element} xsi:type=\"dcterms:W3CDTF\">{}</{element}>",
                w3cdtf(value)
            );
        }
    }
    xml.push_str("</cp:coreProperties>");
    xml
}

/// `YYYY-MM-DDThh:mm:ssZ`, the W3CDTF form Excel writes, in UTC.
fn w3cdtf(value: Timestamp) -> String {
    let seconds = value.unix_seconds();
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01, inverse of the
/// "days from civil" algorithm: years start in March so that the leap day
/// is the last day of the year.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn dates_are_w3cdtf_in_utc() {
        let at = |seconds| w3cdtf(Timestamp::from_unix_seconds(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(-1), "1969-12-31T23:59:59Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_779_137_466), "2026-05-18T20:51:06Z");
        assert_eq!(at(Timestamp::MIN_UNIX_SECONDS), "1601-01-01T00:00:00Z");
        assert_eq!(at(Timestamp::MAX_UNIX_SECONDS), "9999-12-31T23:59:59Z");
    }

    #[test]
    fn only_the_properties_set_are_written() {
        let properties = DocumentProperties {
            title: Some("A & B <c>".into()),
            author: Some(String::new()),
            description: Some("two\r\nlines".into()),
            modified: Some(Timestamp::from_unix_seconds(0)),
            ..DocumentProperties::default()
        };
        let xml = xml(&properties);
        assert!(
            xml.ends_with(
                "<dc:title>A &amp; B &lt;c&gt;</dc:title><dc:creator></dc:creator>\
                 <dc:description>two&#13;\nlines</dc:description>\
                 <dcterms:modified xsi:type=\"dcterms:W3CDTF\">1970-01-01T00:00:00Z\
                 </dcterms:modified></cp:coreProperties>"
            ),
            "{xml}"
        );
    }

    #[test]
    fn characters_outside_xml_are_invalid() {
        let properties = DocumentProperties {
            keywords: Some("a\u{FFFF}".into()),
            ..DocumentProperties::default()
        };
        assert_eq!(
            check(&properties).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
    }
}
