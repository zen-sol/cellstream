//! The Document Properties in an XML part (spec §5.6): `docProps/core.xml`
//! of xlsx ([ECMA-376-2] §11) and `meta.xml` of ods (ODF 1.4 Part 3 §4.3)
//! hold the same properties, each in an element of text, with another root,
//! other names and another order.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Seek};

use super::{DocumentProperties, Timestamp};
use crate::iso8601;
use crate::memory::{Charge, MemoryBudget};
use crate::xml::{check_xml_text, push_text};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Error, Location, Result};

/// The Dublin Core namespace, of `core.xml` ([ECMA-376-2] Annex E) and of
/// `meta.xml` (ODF 1.4 Part 3 §3.1.3, Table 1).
pub(crate) const DC_NS: &str = "http://purl.org/dc/elements/1.1/";

/// Where a File Format keeps the Document Properties in its XML part.
pub(crate) struct Layout {
    /// The root and the elements down to the parent of the properties. In
    /// reading another root is Corrupt; the properties in another element
    /// below it are skipped.
    pub(crate) path: &'static [&'static str],
    /// The namespaces declared on the root: prefix and URI.
    pub(crate) namespaces: &'static [(&'static str, &'static str)],
    /// The attributes of the root after the namespaces, each with its
    /// leading space.
    pub(crate) root_attributes: &'static str,
    /// The element of each property, in the order written.
    pub(crate) properties: &'static [(Field, &'static str)],
    /// The attributes of the element of a date, each with its leading space.
    pub(crate) date_attributes: &'static str,
    /// How the keywords are read.
    pub(crate) keywords: Keywords,
    /// The [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) error of the
    /// File Format for a part and why.
    pub(crate) corrupt: fn(&str, &str) -> Error,
}

/// How the element of [`Field::Keywords`] is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keywords {
    /// One element with all the keywords, like any other string.
    First,
    /// One element for each keyword: they join with `", "`, each trimmed,
    /// and an empty one goes (spec §5.6).
    Joined,
}

/// A field of [`DocumentProperties`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Title,
    Subject,
    Author,
    Keywords,
    Description,
    LastModifiedBy,
    Created,
    Modified,
}

/// The value of a [`Field`].
enum Value<'a> {
    Text(Option<&'a str>),
    Date(Option<Timestamp>),
}

impl Field {
    fn of(self, properties: &DocumentProperties) -> Value<'_> {
        match self {
            Self::Title => Value::Text(properties.title.as_deref()),
            Self::Subject => Value::Text(properties.subject.as_deref()),
            Self::Author => Value::Text(properties.author.as_deref()),
            Self::Keywords => Value::Text(properties.keywords.as_deref()),
            Self::Description => Value::Text(properties.description.as_deref()),
            Self::LastModifiedBy => Value::Text(properties.last_modified_by.as_deref()),
            Self::Created => Value::Date(properties.created),
            Self::Modified => Value::Date(properties.modified),
        }
    }

    /// The place of the field in [`Texts::fields`].
    fn index(self) -> usize {
        match self {
            Self::Title => 0,
            Self::Subject => 1,
            Self::Author => 2,
            Self::Keywords => 3,
            Self::Description => 4,
            Self::LastModifiedBy => 5,
            Self::Created => 6,
            Self::Modified => 7,
        }
    }
}

impl Layout {
    /// Checks the rule of spec §9.0: every string property holds only
    /// characters of XML 1.0.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue) naming the
    /// element and the character.
    pub(crate) fn check(&self, properties: &DocumentProperties) -> Result<()> {
        for &(field, name) in self.properties {
            if let Value::Text(Some(value)) = field.of(properties) {
                check_xml_text(&format!("document property {name}"), value)?;
            }
        }
        Ok(())
    }

    /// The part for `properties`, which are not empty, after `declaration`
    /// (spec §5.6): only the properties set, an empty string empty, the
    /// dates in UTC.
    pub(crate) fn xml(&self, properties: &DocumentProperties, declaration: &str) -> String {
        let mut xml = declaration.to_owned();
        for (depth, element) in self.path.iter().enumerate() {
            let _ = write!(xml, "<{element}");
            if depth == 0 {
                for (prefix, uri) in self.namespaces {
                    let _ = write!(xml, " xmlns:{prefix}=\"{uri}\"");
                }
                xml.push_str(self.root_attributes);
            }
            xml.push('>');
        }
        for &(field, name) in self.properties {
            match field.of(properties) {
                Value::Text(Some(value)) => {
                    let _ = write!(xml, "<{name}>");
                    push_text(&mut xml, value);
                    let _ = write!(xml, "</{name}>");
                }
                Value::Date(Some(value)) => {
                    let _ = write!(
                        xml,
                        "<{name}{}>{}</{name}>",
                        self.date_attributes,
                        value.w3cdtf()
                    );
                }
                Value::Text(None) | Value::Date(None) => {}
            }
        }
        for element in self.path.iter().rev() {
            let _ = write!(xml, "</{element}>");
        }
        xml
    }

    /// Reads the Document Properties of the part `part`; a missing part
    /// gives none (spec §5.6). Of a repeated property the first counts, an
    /// empty one is the empty string, the text of its children joins its
    /// own; a date is W3CDTF in UTC, and one that cannot be read is none.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a part that is
    /// not well formed or with another root;
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if a property does not fit; [`ErrorKind::Io`](crate::ErrorKind::Io) if
    /// reading fails.
    pub(crate) fn read<R: Read + Seek>(
        &self,
        zip: &mut ZipSource<R>,
        part: &str,
        budget: &mut MemoryBudget,
    ) -> Result<DocumentProperties> {
        let Some(entry) = zip.entry(part)? else {
            return Ok(DocumentProperties::default());
        };
        let mut xml = XmlReader::new(BufReader::new(entry), part);
        let mut texts = Texts::default();
        let read = texts.parse(self, &mut xml, part, budget);
        xml.release(budget);
        texts.charge.clear(budget);
        read?;
        Ok(texts.properties())
    }

    /// `true` if `element` is the element named `name` in this layout.
    fn is(&self, element: &Element<'_>, name: &str) -> bool {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        self.namespaces
            .iter()
            .any(|&(known, namespace)| known == prefix && element.is(namespace, local))
    }
}

/// The texts of the properties read so far, in the Memory Budget.
#[derive(Default)]
struct Texts {
    /// The text of each [`Field`], at its [`Field::index`].
    fields: [Option<String>; 8],
    /// The keywords joined so far, for [`Keywords::Joined`].
    keywords: Option<String>,
    /// The keyword being read, for [`Keywords::Joined`].
    keyword: String,
    charge: Charge,
}

/// The property being read.
#[derive(Clone, Copy)]
enum Open {
    /// The first of its kind.
    Field(Field),
    /// A keyword of [`Keywords::Joined`].
    Keyword,
}

impl Texts {
    fn parse<B: BufRead>(
        &mut self,
        layout: &Layout,
        xml: &mut XmlReader<B>,
        part: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let at = || Location::default().with_part(part);
        // The depth of the properties, below the path.
        let properties = layout.path.len().saturating_add(1);
        let mut depth = 0_usize;
        // How many elements of the path are open around the current one.
        let mut inside = 0_usize;
        let mut open: Option<Open> = None;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth = depth.saturating_add(1);
                    if let Some(name) = layout.path.get(depth.saturating_sub(1)) {
                        if inside.saturating_add(1) == depth && layout.is(&element, name) {
                            inside = depth;
                        } else if depth == 1 {
                            let local = name.split_once(':').map_or(*name, |(_, local)| local);
                            return Err((layout.corrupt)(
                                part,
                                &format!("the root is not {local}"),
                            ));
                        }
                    } else if depth == properties && inside == layout.path.len() {
                        open = self.open(layout, &element);
                    }
                }
                // Spec §5.6: the text of the children of a property joins
                // its own.
                XmlEvent::Text(piece) => {
                    let text = match open {
                        Some(Open::Field(field)) => {
                            self.fields.get_mut(field.index()).and_then(Option::as_mut)
                        }
                        Some(Open::Keyword) => Some(&mut self.keyword),
                        None => None,
                    };
                    if let Some(text) = text {
                        self.charge
                            .add(budget, piece.len())
                            .map_err(|error| error.with_location(at()))?;
                        text.reserve_exact(piece.len());
                        text.push_str(&piece);
                    }
                }
                XmlEvent::End => {
                    if depth == properties
                        && let Some(Open::Keyword) = open.take()
                    {
                        self.add_keyword(budget, part)?;
                    }
                    if inside == depth {
                        inside = inside.saturating_sub(1);
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Other => {}
            }
        }
    }

    /// The property `element` opens, if any.
    fn open(&mut self, layout: &Layout, element: &Element<'_>) -> Option<Open> {
        let &(field, _) = layout
            .properties
            .iter()
            .find(|&&(_, name)| layout.is(element, name))?;
        if field == Field::Keywords && layout.keywords == Keywords::Joined {
            self.keyword.clear();
            return Some(Open::Keyword);
        }
        let text = self.fields.get_mut(field.index())?;
        // Spec §5.6, §9.1: of a repeated property the first counts.
        if text.is_some() {
            return None;
        }
        *text = Some(String::new());
        Some(Open::Field(field))
    }

    /// Joins the keyword read to the others with ", ", trimmed; an empty
    /// one goes (spec §5.6, user decision in 6.14).
    fn add_keyword(&mut self, budget: &mut MemoryBudget, part: &str) -> Result<()> {
        let keywords = self.keywords.get_or_insert_with(String::new);
        let keyword = self.keyword.trim();
        if keyword.is_empty() {
            return Ok(());
        }
        let separator = if keywords.is_empty() { "" } else { ", " };
        self.charge
            .add(budget, separator.len() + keyword.len())
            .map_err(|error| error.with_location(Location::default().with_part(part)))?;
        keywords.push_str(separator);
        keywords.push_str(keyword);
        Ok(())
    }

    /// The properties read; a date that cannot be read is none (spec §5.6).
    fn properties(self) -> DocumentProperties {
        let [
            title,
            subject,
            author,
            keywords,
            description,
            last_modified_by,
            created,
            modified,
        ] = self.fields;
        DocumentProperties {
            title,
            subject,
            author,
            // Only one of the two is read, after `Layout::keywords`.
            keywords: self.keywords.or(keywords),
            description,
            last_modified_by,
            created: created.as_deref().and_then(iso8601::instant),
            modified: modified.as_deref().and_then(iso8601::instant),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    const LAYOUT: Layout = Layout {
        path: &["r:root", "r:inner"],
        namespaces: &[("r", "urn:r"), ("p", "urn:p")],
        root_attributes: " r:version=\"1\"",
        properties: &[
            (Field::Modified, "p:modified"),
            (Field::Title, "p:title"),
            (Field::Author, "p:author"),
            (Field::Keywords, "p:keywords"),
        ],
        date_attributes: " p:type=\"date\"",
        keywords: Keywords::First,
        corrupt: |_, why| Error::new(ErrorKind::Corrupt, why),
    };

    #[test]
    fn only_the_properties_set_are_written_in_the_order_of_the_layout() {
        let properties = DocumentProperties {
            title: Some("A & B".into()),
            author: Some(String::new()),
            // Not in the layout.
            subject: Some("s".into()),
            modified: Some(Timestamp::from_unix_seconds(0)),
            ..DocumentProperties::default()
        };
        assert_eq!(
            LAYOUT.xml(&properties, "<?xml?>"),
            "<?xml?><r:root xmlns:r=\"urn:r\" xmlns:p=\"urn:p\" r:version=\"1\"><r:inner>\
             <p:modified p:type=\"date\">1970-01-01T00:00:00Z</p:modified>\
             <p:title>A &amp; B</p:title><p:author></p:author></r:inner></r:root>"
        );
    }

    #[test]
    fn a_character_outside_xml_names_the_element() {
        let properties = DocumentProperties {
            keywords: Some("a\u{FFFF}".into()),
            ..DocumentProperties::default()
        };
        let error = LAYOUT.check(&properties).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("p:keywords"), "{error}");
        LAYOUT.check(&DocumentProperties::default()).unwrap();
    }
}
