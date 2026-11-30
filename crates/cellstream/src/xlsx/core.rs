//! `docProps/core.xml`, the Core File Properties part ([ECMA-376-2] §11,
//! spec §5.6), with the elements in the order Excel writes them (fixture
//! `properties.xlsx`).

use std::io::{BufRead, BufReader, Read, Seek};

use super::corrupt;
use crate::iso8601;
use crate::memory::{Charge, MemoryBudget};
use crate::properties::xml::{Field, Layout};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{DocumentProperties, Location, Result};

/// The namespaces of the Core Properties part ([ECMA-376-2] Annex E).
const CORE_NS: &str = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const DCTERMS_NS: &str = "http://purl.org/dc/terms/";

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
    ],
    date_attributes: " xsi:type=\"dcterms:W3CDTF\"",
};

/// The eight properties: namespace, local name, field (spec §5.6).
const FIELDS: [(&str, &str); 8] = [
    (DC_NS, "title"),
    (DC_NS, "subject"),
    (DC_NS, "creator"),
    (CORE_NS, "keywords"),
    (DC_NS, "description"),
    (CORE_NS, "lastModifiedBy"),
    (DCTERMS_NS, "created"),
    (DCTERMS_NS, "modified"),
];

/// Reads the Document Properties of the Core Properties part `part`; a
/// missing part gives none (spec §5.6).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that is not well formed;
/// [`ErrorKind::MemoryBudgetExceeded`] if a property does not fit;
/// [`ErrorKind::Io`] if reading fails.
pub(super) fn read_properties<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    budget: &mut MemoryBudget,
) -> Result<DocumentProperties> {
    let mut properties = DocumentProperties::default();
    let Some(entry) = zip.entry(part)? else {
        return Ok(properties);
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut texts: [Option<String>; 8] = Default::default();
    let mut charge = Charge::default();
    let read = parse_properties(&mut xml, part, &mut texts, &mut charge, budget);
    xml.release(budget);
    charge.clear(budget);
    read?;
    let [
        title,
        subject,
        author,
        keywords,
        description,
        last_modified_by,
        created,
        modified,
    ] = texts;
    properties.title = title;
    properties.subject = subject;
    properties.author = author;
    properties.keywords = keywords;
    properties.description = description;
    properties.last_modified_by = last_modified_by;
    // Spec §5.6: a date that cannot be read is none.
    properties.created = created.as_deref().and_then(iso8601::instant);
    properties.modified = modified.as_deref().and_then(iso8601::instant);
    Ok(properties)
}

fn parse_properties<B: BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    texts: &mut [Option<String>; 8],
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut depth = 0_usize;
    // The field being read, if it is the first of its kind.
    let mut field: Option<usize> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    1 if !element.is(CORE_NS, "coreProperties") => {
                        return Err(corrupt(part, "the root is not coreProperties"));
                    }
                    2 => {
                        // Spec §9.1: of a repeated property the first counts.
                        field = FIELDS
                            .iter()
                            .position(|(namespace, name)| element.is(namespace, name))
                            .filter(|&at| texts.get(at).is_some_and(Option::is_none));
                        if let Some(text) = field.and_then(|at| texts.get_mut(at)) {
                            *text = Some(String::new());
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(piece) => {
                if let Some(text) = field
                    .and_then(|at| texts.get_mut(at))
                    .and_then(Option::as_mut)
                {
                    charge.add(budget, piece.len()).map_err(|error| {
                        error.with_location(Location::default().with_part(part))
                    })?;
                    text.reserve_exact(piece.len());
                    text.push_str(&piece);
                }
            }
            XmlEvent::End => {
                if depth == 2 {
                    field = None;
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Other => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorKind, Timestamp};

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
