//! `meta.xml`, the metadata of the document (ODF 1.4 Part 3 §3.1.3.4,
//! §4.3), for the Document Properties (spec §5.6, §9.3).

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Seek};

use super::{OFFICE_NS, corrupt};
use crate::iso8601;
use crate::memory::{Charge, MemoryBudget};
use crate::xml::{check_xml_text, push_text};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{DocumentProperties, Location, Result};

/// The part with the metadata (ODF 1.4 Part 3 §3.1.3.4).
pub(super) const META: &str = "meta.xml";
/// The namespaces of ODF 1.4 Part 3 §3.1.3, Table 1.
const META_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:meta:1.0";
const DC_NS: &str = "http://purl.org/dc/elements/1.1/";

/// The elements of the properties other than the keywords, in the order of
/// [`DocumentProperties`] (spec §5.6): ODF 1.4 Part 3 §4.3.2.9 dc:title,
/// §4.3.2.10 dc:subject, §4.3.2.6 meta:initial-creator, §4.3.2.4
/// dc:description, §4.3.2.2 dc:creator, §4.3.2.3 meta:creation-date,
/// §4.3.2.5 dc:date.
const FIELDS: [(&str, &str); 7] = [
    (DC_NS, "title"),
    (DC_NS, "subject"),
    (META_NS, "initial-creator"),
    (DC_NS, "description"),
    (DC_NS, "creator"),
    (META_NS, "creation-date"),
    (DC_NS, "date"),
];

/// The depth of a property: `office:document-meta`, `office:meta`, the
/// property.
const FIELD_DEPTH: usize = 3;

/// The string properties with the element that holds each one, in the
/// order of the fixture `properties.ods` of Excel (ODF 1.4 Part 3 §4.3.2).
fn strings(properties: &DocumentProperties) -> [(&'static str, &Option<String>); 6] {
    [
        ("dc:title", &properties.title),
        ("dc:description", &properties.description),
        ("dc:subject", &properties.subject),
        ("meta:keyword", &properties.keywords),
        ("meta:initial-creator", &properties.author),
        ("dc:creator", &properties.last_modified_by),
    ]
}

/// Checks the rule of spec §9.0: every string property holds only
/// characters of XML 1.0.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue) naming the
/// element and the character.
pub(super) fn check(properties: &DocumentProperties) -> Result<()> {
    for (name, value) in strings(properties) {
        if let Some(value) = value {
            check_xml_text(&format!("document property {name}"), value)?;
        }
    }
    Ok(())
}

/// `meta.xml` for `properties`, which are not empty, after `declaration`
/// (spec §5.6, §9.3): only the properties set, an empty string empty, the
/// keywords in one `meta:keyword`, the dates in UTC.
pub(super) fn xml(properties: &DocumentProperties, declaration: &str) -> String {
    let mut xml = format!(
        "{declaration}<office:document-meta xmlns:office=\"{OFFICE_NS}\" \
         xmlns:meta=\"{META_NS}\" xmlns:dc=\"{DC_NS}\" office:version=\"1.4\"><office:meta>"
    );
    for (element, value) in strings(properties) {
        if let Some(value) = value {
            let _ = write!(xml, "<{element}>");
            push_text(&mut xml, value);
            let _ = write!(xml, "</{element}>");
        }
    }
    for (element, value) in [
        ("meta:creation-date", properties.created),
        ("dc:date", properties.modified),
    ] {
        if let Some(value) = value {
            let _ = write!(xml, "<{element}>{}</{element}>", value.w3cdtf());
        }
    }
    xml.push_str("</office:meta></office:document-meta>");
    xml
}

/// Reads the Document Properties of `meta.xml`; a missing part gives none
/// (spec §5.6).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a part that is not
/// well formed or with another root;
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if a property does not fit; [`ErrorKind::Io`](crate::ErrorKind::Io) if
/// reading fails.
pub(super) fn read_properties<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    budget: &mut MemoryBudget,
) -> Result<DocumentProperties> {
    let mut properties = DocumentProperties::default();
    let Some(entry) = zip.entry(META)? else {
        return Ok(properties);
    };
    let mut xml = XmlReader::new(BufReader::new(entry), META);
    let mut texts = Texts::default();
    let read = texts.parse(&mut xml, budget);
    xml.release(budget);
    texts.charge.clear(budget);
    read?;
    let [
        title,
        subject,
        author,
        description,
        last_modified_by,
        created,
        modified,
    ] = texts.fields;
    properties.title = title;
    properties.subject = subject;
    properties.author = author;
    properties.keywords = texts.keywords;
    properties.description = description;
    properties.last_modified_by = last_modified_by;
    // Spec §5.6: a date that cannot be read is none; one without a time
    // zone is UTC.
    properties.created = created.as_deref().and_then(iso8601::instant);
    properties.modified = modified.as_deref().and_then(iso8601::instant);
    Ok(properties)
}

/// The texts of the properties read so far, in the Memory Budget.
#[derive(Default)]
struct Texts {
    fields: [Option<String>; 7],
    /// The keywords joined so far.
    keywords: Option<String>,
    /// The keyword being read.
    keyword: String,
    charge: Charge,
}

/// The property being read.
#[derive(Clone, Copy)]
enum Open {
    /// The first of its kind among [`FIELDS`].
    Field(usize),
    Keyword,
}

impl Texts {
    fn parse<B: BufRead>(
        &mut self,
        xml: &mut XmlReader<B>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut depth = 0_usize;
        let mut in_meta = false;
        let mut open: Option<Open> = None;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    match depth {
                        // ODF 1.4 Part 3 §3.1.3.4 office:document-meta.
                        1 if !element.is(OFFICE_NS, "document-meta") => {
                            return Err(corrupt(META, "the root is not document-meta"));
                        }
                        // §3.3 office:meta.
                        2 => in_meta = element.is(OFFICE_NS, "meta"),
                        FIELD_DEPTH if in_meta => {
                            // §4.3.2.8 meta:keyword, each one a keyword.
                            open = if element.is(META_NS, "keyword") {
                                self.keyword.clear();
                                Some(Open::Keyword)
                            } else {
                                // Spec §5.6: of a repeated property the
                                // first counts, as in xlsx (user decision in
                                // 6.14).
                                FIELDS
                                    .iter()
                                    .position(|(namespace, name)| element.is(namespace, name))
                                    .filter(|&at| self.fields.get(at).is_some_and(Option::is_none))
                                    .map(Open::Field)
                            };
                            if let Some(Open::Field(at)) = open
                                && let Some(text) = self.fields.get_mut(at)
                            {
                                *text = Some(String::new());
                            }
                        }
                        _ => {}
                    }
                }
                // Spec §5.6: the text of the children of a property joins
                // its own, as in xlsx (user decision in 6.14).
                XmlEvent::Text(piece) => {
                    let text = match open {
                        Some(Open::Field(at)) => self.fields.get_mut(at).and_then(Option::as_mut),
                        Some(Open::Keyword) => Some(&mut self.keyword),
                        None => None,
                    };
                    if let Some(text) = text {
                        self.charge.add(budget, piece.len()).map_err(|error| {
                            error.with_location(Location::default().with_part(META))
                        })?;
                        text.reserve_exact(piece.len());
                        text.push_str(&piece);
                    }
                }
                XmlEvent::End => {
                    if depth == FIELD_DEPTH {
                        if let Some(Open::Keyword) = open.take() {
                            self.add_keyword(budget)?;
                        }
                    } else if depth == 2 {
                        in_meta = false;
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Other => {}
            }
        }
    }

    /// Joins the keyword read to the others with ", ", trimmed; an empty
    /// one goes (spec §5.6, user decision in 6.14).
    fn add_keyword(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        let keywords = self.keywords.get_or_insert_with(String::new);
        let keyword = self.keyword.trim();
        if keyword.is_empty() {
            return Ok(());
        }
        let separator = if keywords.is_empty() { "" } else { ", " };
        self.charge
            .add(budget, separator.len() + keyword.len())
            .map_err(|error| error.with_location(Location::default().with_part(META)))?;
        keywords.push_str(separator);
        keywords.push_str(keyword);
        Ok(())
    }
}
