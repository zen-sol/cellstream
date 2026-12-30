//! `docProps/core.xml`, the Core File Properties part ([ECMA-376-2] §8,
//! spec §5.6), with the elements in the order Excel writes them (fixture
//! `properties.xlsx`), and `docProps/app.xml` with the manager and the
//! company.

use super::corrupt;
use crate::properties::Field;
use crate::properties::xml::{DC_NS, Keywords, Layout};

/// The namespaces of the Core Properties part ([ECMA-376-2] Annex E).
pub(super) const CORE_NS: &str =
    "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
const DCTERMS_NS: &str = "http://purl.org/dc/terms/";
/// The namespace of `docProps/app.xml` ([ECMA-376-1] §22.2), Transitional.
pub(super) const EXTENDED_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/extended-properties";

/// The Core Properties part, written as Excel does (fixture
/// `properties.xlsx`): the strings, then the dates as `dcterms:W3CDTF`.
pub(super) const CORE: Layout = Layout {
    path: &["cp:coreProperties"],
    namespaces: &[
        ("cp", CORE_NS),
        ("dc", DC_NS),
        ("dcterms", DCTERMS_NS),
        ("xsi", "http://www.w3.org/2001/XMLSchema-instance"),
    ],
    root_attributes: "",
    properties: &[
        (Field::Title, "dc:title"),
        (Field::Subject, "dc:subject"),
        (Field::Author, "dc:creator"),
        (Field::Keywords, "cp:keywords"),
        (Field::Description, "dc:description"),
        (Field::LastModifiedBy, "cp:lastModifiedBy"),
        (Field::Created, "dcterms:created"),
        (Field::Modified, "dcterms:modified"),
        (Field::Category, "cp:category"),
        (Field::Status, "cp:contentStatus"),
    ],
    date_attributes: " xsi:type=\"dcterms:W3CDTF\"",
    // In `docProps/custom.xml`.
    custom: None,
    named: &[],
    keywords: Keywords::First,
    corrupt,
};

/// `docProps/app.xml`, the Extended File Properties part ([ECMA-376-1]
/// §15.2.12.3, §22.2), Transitional, with only the properties of
/// [`DocumentProperties`](crate::DocumentProperties), in the order Excel
/// writes them.
pub(super) const APP: Layout = Layout {
    path: &["Properties"],
    namespaces: &[("", EXTENDED_NS)],
    root_attributes: "",
    properties: &[
        // §22.2.2.15.
        (Field::Manager, "Manager"),
        // §22.2.2.5.
        (Field::Company, "Company"),
    ],
    date_attributes: "",
    custom: None,
    named: &[],
    keywords: Keywords::First,
    corrupt,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentProperties, ErrorKind, Timestamp};

    // [ECMA-376-2] §8.3.4: `dcterms:created` and `dcterms:modified` are
    // W3CDTF, written in UTC (spec §5.6).
    #[test]
    fn dates_are_w3cdtf_in_utc() {
        let at = |seconds| Timestamp::from_unix_seconds(seconds).w3cdtf();
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(-1), "1969-12-31T23:59:59Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_779_137_466), "2026-05-18T20:51:06Z");
        assert_eq!(at(Timestamp::MIN_UNIX_SECONDS), "1601-01-01T00:00:00Z");
        assert_eq!(at(Timestamp::MAX_UNIX_SECONDS), "9999-12-31T23:59:59Z");
    }

    // [ECMA-376-2] §8.3.3 coreProperties, §8.3.4 (spec §5.6).
    #[test]
    fn only_the_properties_set_are_written() {
        let properties = DocumentProperties {
            title: Some("A & B <c>".into()),
            author: Some(String::new()),
            description: Some("two\r\nlines".into()),
            modified: Some(Timestamp::from_unix_seconds(0)),
            ..DocumentProperties::default()
        };
        let xml = CORE.xml(&properties, "");
        assert!(
            xml.starts_with(
                "<cp:coreProperties \
                 xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
                 xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
                 xmlns:dcterms=\"http://purl.org/dc/terms/\" \
                 xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><dc:title>"
            ),
            "{xml}"
        );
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

    // Spec §9.0: the part must stay well-formed XML.
    #[test]
    fn characters_outside_xml_are_invalid() {
        let properties = DocumentProperties {
            keywords: Some("a\u{FFFF}".into()),
            ..DocumentProperties::default()
        };
        assert_eq!(
            CORE.check(&properties).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
    }
}
