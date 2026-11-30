//! The Document Properties in an XML part (spec §5.6): `docProps/core.xml`
//! of xlsx ([ECMA-376-2] §11) and `meta.xml` of ods (ODF 1.4 Part 3 §4.3)
//! hold the same properties, each in an element of text, with another root,
//! other names and another order.

use std::fmt::Write as _;

use super::{DocumentProperties, Timestamp};
use crate::Result;
use crate::xml::{check_xml_text, push_text};

/// Where a File Format keeps the Document Properties in its XML part.
pub(crate) struct Layout {
    /// The root and the elements down to the parent of the properties.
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
