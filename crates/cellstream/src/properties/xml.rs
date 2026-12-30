//! The Document Properties in an XML part (spec §5.6): `docProps/core.xml`
//! ([ECMA-376-2] §8) and `docProps/app.xml` ([ECMA-376-1] §22.2) of xlsx and
//! `meta.xml` of ods (ODF 1.4 Part 3 §4.3) hold each property in an element
//! of text, with another root, other names and another order.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Seek};

use super::{CustomProperties, DocumentProperties, Field, FieldSlot, FieldValue, PropertyValue};
use crate::iso8601;
use crate::memory::{Charge, MemoryBudget};
use crate::number_text::number_text;
use crate::sheet_name::same_caseless;
use crate::xml::{check_xml_text, push_attribute, push_text};
use crate::xml_reader::{Element, XmlEvent, XmlReader, odf_boolean};
use crate::zip_source::ZipSource;
use crate::{Error, ErrorKind, Location, Result};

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
    /// The element of a custom property, its name in the attribute `name`
    /// and its type in `value-type` of the same namespace (ODF 1.4 Part 3
    /// §4.3.3), after the others; none where they are in another part.
    pub(crate) custom: Option<&'static str>,
    /// The texts that the File Format has no element for: each is a custom
    /// property with this name, before the others.
    pub(crate) named: &'static [(Field, &'static str)],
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

impl Layout {
    /// `true` if a property with an element of its own is set.
    pub(crate) fn has_any(&self, properties: &DocumentProperties) -> bool {
        self.properties
            .iter()
            .any(|(field, _)| field.is_set(properties))
    }

    /// Checks the rule of spec §9.0: every string property holds only
    /// characters of XML 1.0; and that no custom property has the name of one
    /// of [`named`](Self::named) that is set (spec §5.6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue) naming the
    /// element and the character, or the custom property.
    pub(crate) fn check(&self, properties: &DocumentProperties) -> Result<()> {
        for &(field, name) in self.properties.iter().chain(self.named) {
            if let FieldValue::Text(Some(value)) = field.of(properties) {
                check_xml_text(&format!("document property {name}"), value)?;
            }
        }
        for &(field, name) in self.named {
            if field.is_set(properties)
                && let Some((custom, _)) = properties
                    .custom
                    .iter()
                    .find(|(custom, _)| same_caseless(custom, name))
            {
                return Err(Error::new(
                    ErrorKind::InvalidValue,
                    format!(
                        "custom document property {custom:?} has the name of the property {} \
                         in this File Format",
                        field.name()
                    ),
                ));
            }
        }
        properties.check_custom_xml()
    }

    /// The part for `properties` after `declaration` (spec §5.6): only the
    /// properties set, an empty string empty, the dates in UTC.
    pub(crate) fn xml(&self, properties: &DocumentProperties, declaration: &str) -> String {
        let mut xml = declaration.to_owned();
        for (depth, element) in self.path.iter().enumerate() {
            let _ = write!(xml, "<{element}");
            if depth == 0 {
                for (prefix, uri) in self.namespaces {
                    let colon = if prefix.is_empty() { "" } else { ":" };
                    let _ = write!(xml, " xmlns{colon}{prefix}=\"{uri}\"");
                }
                xml.push_str(self.root_attributes);
            }
            xml.push('>');
        }
        for &(field, name) in self.properties {
            self.push_property(&mut xml, (field, name), properties, "");
        }
        self.push_named(&mut xml, properties, "");
        for (name, value) in &properties.custom {
            self.push_custom(&mut xml, name, value, "");
        }
        for element in self.path.iter().rev() {
            let _ = write!(xml, "</{element}>");
        }
        xml
    }

    /// Appends the custom properties of the [`named`](Self::named) texts that
    /// `properties` have, with `declarations` in each start tag.
    pub(crate) fn push_named(
        &self,
        xml: &mut String,
        properties: &DocumentProperties,
        declarations: &str,
    ) {
        for &(field, name) in self.named {
            if let FieldValue::Text(Some(text)) = field.of(properties) {
                let value = PropertyValue::String(text.to_owned());
                self.push_custom(xml, name, &value, declarations);
            }
        }
    }

    /// Appends the element of the custom property `name`, if the part holds
    /// them, with `declarations` in its start tag.
    pub(crate) fn push_custom(
        &self,
        xml: &mut String,
        name: &str,
        value: &PropertyValue,
        declarations: &str,
    ) {
        let Some(element) = self.custom else {
            return;
        };
        let prefix = prefix(element);
        // The type of a text is the default, as Excel leaves it.
        let (kind, text) = match value {
            PropertyValue::String(text) => (None, Cow::Borrowed(text.as_str())),
            PropertyValue::Number(value) => (Some("float"), number_text(*value).into()),
            PropertyValue::Bool(value) => (Some("boolean"), value.to_string().into()),
            PropertyValue::Timestamp(value) => (Some("date"), value.w3cdtf().into()),
        };
        let _ = write!(xml, "<{element}{declarations} {prefix}:name=\"");
        push_attribute(xml, name);
        xml.push('"');
        if let Some(kind) = kind {
            let _ = write!(xml, " {prefix}:value-type=\"{kind}\"");
        }
        xml.push('>');
        push_text(xml, &text);
        let _ = write!(xml, "</{element}>");
    }

    /// Appends the element `name` of the property `field`, with `declarations`
    /// in its start tag; nothing if `properties` do not have it.
    pub(crate) fn push_property(
        &self,
        xml: &mut String,
        (field, name): (Field, &str),
        properties: &DocumentProperties,
        declarations: &str,
    ) {
        match field.of(properties) {
            FieldValue::Text(Some(value)) => {
                let _ = write!(xml, "<{name}{declarations}>");
                push_text(xml, value);
                let _ = write!(xml, "</{name}>");
            }
            FieldValue::Date(Some(value)) => {
                let attributes = self.date_attributes;
                let value = value.w3cdtf();
                let _ = write!(xml, "<{name}{declarations}{attributes}>{value}</{name}>");
            }
            FieldValue::Text(None) | FieldValue::Date(None) => {}
        }
    }

    /// The property whose element is `element`, if any.
    pub(crate) fn property_of(&self, element: &Element<'_>) -> Option<Field> {
        self.properties
            .iter()
            .find(|&&(_, name)| self.is(element, name))
            .map(|&(field, _)| field)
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
        texts.release(budget);
        read?;
        Ok(texts.properties(self))
    }

    /// `true` if `element` is the element named `name` in this layout.
    fn is(&self, element: &Element<'_>, name: &str) -> bool {
        let (_, local) = name.split_once(':').unwrap_or(("", name));
        self.namespace(name)
            .is_some_and(|namespace| element.is(namespace, local))
    }

    /// The namespace of the element named `name` in this layout.
    fn namespace(&self, name: &str) -> Option<&'static str> {
        self.namespaces
            .iter()
            .find(|&&(known, _)| known == prefix(name))
            .map(|&(_, namespace)| namespace)
    }
}

/// The prefix of the element `name`, empty without one.
fn prefix(name: &str) -> &str {
    name.split_once(':').map_or("", |(prefix, _)| prefix)
}

/// The `meta:value-type` of a custom property, of the types Excel reads
/// (spec §5.6).
#[derive(Clone, Copy, Default)]
enum Kind {
    /// `string`, the default (ODF 1.4 Part 3 §19.387).
    #[default]
    Text,
    Float,
    Boolean,
    Date,
    Other,
}

impl Kind {
    fn of(value_type: Option<&str>) -> Self {
        match value_type {
            None | Some("string") => Self::Text,
            Some("float") => Self::Float,
            Some("boolean") => Self::Boolean,
            Some("date") => Self::Date,
            Some(_) => Self::Other,
        }
    }
}

/// The value of a custom property of type `kind`; none for another type or
/// for a text that is not of its type.
fn custom_value(kind: Kind, text: String) -> Option<PropertyValue> {
    match kind {
        Kind::Text => Some(PropertyValue::String(text)),
        Kind::Float => PropertyValue::number(&text),
        // Excel also reads `1` as Yes here, but no `0` (spec §5.6).
        Kind::Boolean if text.trim() == "1" => Some(PropertyValue::Bool(true)),
        Kind::Boolean => odf_boolean(&text).map(PropertyValue::Bool),
        Kind::Date => iso8601::instant(&text).map(PropertyValue::Timestamp),
        Kind::Other => None,
    }
}

/// A custom property being read: its name, its type and its text so far.
#[derive(Default)]
struct OpenCustom {
    name: String,
    value_type: Kind,
    text: String,
}

/// The texts of the properties read so far, in the Memory Budget.
#[derive(Default)]
struct Texts {
    /// The text of each [`Field`], at its place in [`Field::ALL`].
    fields: [Option<String>; Field::ALL.len()],
    /// The keywords joined so far, for [`Keywords::Joined`].
    keywords: Option<String>,
    /// The keyword being read, for [`Keywords::Joined`].
    keyword: String,
    /// The custom property being read.
    open_custom: OpenCustom,
    custom: CustomProperties,
    /// What each growing text holds in the Memory Budget: those of
    /// `fields`, `keywords`, `keyword` and the text of `open_custom`.
    field_charges: [Charge; Field::ALL.len()],
    keywords_charge: Charge,
    keyword_charge: Charge,
    text_charge: Charge,
}

/// The property being read.
#[derive(Clone, Copy)]
enum Open {
    /// The first of its kind.
    Field(Field),
    /// A keyword of [`Keywords::Joined`].
    Keyword,
    /// A custom property.
    Custom,
}

impl Texts {
    fn parse<B: BufRead>(
        &mut self,
        layout: &Layout,
        xml: &mut XmlReader<B>,
        part: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let at = || Location::in_part(part);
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
                        open = self.open(layout, &element, budget)?;
                    }
                }
                // Spec §5.6: the text of the children of a property joins
                // its own.
                XmlEvent::Text(piece) => {
                    let text = match open {
                        Some(Open::Field(field)) => self
                            .fields
                            .get_mut(field as usize)
                            .and_then(Option::as_mut)
                            .zip(self.field_charges.get_mut(field as usize)),
                        Some(Open::Keyword) => Some((&mut self.keyword, &mut self.keyword_charge)),
                        Some(Open::Custom) => {
                            Some((&mut self.open_custom.text, &mut self.text_charge))
                        }
                        None => None,
                    };
                    if let Some((text, charge)) = text {
                        charge
                            .push_str(text, &piece, budget)
                            .map_err(|error| error.with_location(at()))?;
                    }
                }
                XmlEvent::End => {
                    if depth == properties {
                        match open.take() {
                            Some(Open::Keyword) => self.add_keyword(budget, part)?,
                            Some(Open::Custom) => {
                                let OpenCustom {
                                    name,
                                    value_type,
                                    text,
                                } = std::mem::take(&mut self.open_custom);
                                self.custom.charge.absorb(&mut self.text_charge);
                                self.custom
                                    .add(name, custom_value(value_type, text), budget)
                                    .map_err(|error| error.with_location(at()))?;
                            }
                            Some(Open::Field(_)) | None => {}
                        }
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
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for attributes that
    /// are not well formed;
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if they do not fit.
    fn open(
        &mut self,
        layout: &Layout,
        element: &Element<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Open>> {
        if let Some(custom) = layout.custom
            && layout.is(element, custom)
        {
            let namespace = layout.namespace(custom);
            let name = element.attribute(namespace, "name")?.unwrap_or_default();
            let kind = Kind::of(element.attribute(namespace, "value-type")?.as_deref());
            self.custom.charge.add(budget, name.len())?;
            self.open_custom = OpenCustom {
                name: name.into_owned(),
                value_type: kind,
                text: String::new(),
            };
            return Ok(Some(Open::Custom));
        }
        let Some(&(field, _)) = layout
            .properties
            .iter()
            .find(|&&(_, name)| layout.is(element, name))
        else {
            return Ok(None);
        };
        if field == Field::Keywords && layout.keywords == Keywords::Joined {
            self.keyword.clear();
            return Ok(Some(Open::Keyword));
        }
        // Spec §5.6, §9.1: of a repeated property the first counts.
        Ok(match self.fields.get_mut(field as usize) {
            Some(text @ None) => {
                *text = Some(String::new());
                Some(Open::Field(field))
            }
            _ => None,
        })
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
        self.keywords_charge
            .reserve_str(keywords, separator.len() + keyword.len(), budget)
            .map_err(|error| error.at_part(part))?;
        keywords.push_str(separator);
        keywords.push_str(keyword);
        Ok(())
    }

    /// Gives back what the texts read hold in the Memory Budget.
    fn release(&mut self, budget: &mut MemoryBudget) {
        self.custom.release(budget);
        for charge in self.field_charges.iter_mut().chain([
            &mut self.keywords_charge,
            &mut self.keyword_charge,
            &mut self.text_charge,
        ]) {
            charge.clear(budget);
        }
    }

    /// The properties read; a date that cannot be read is none (spec §5.6),
    /// and a custom text with a name of [`Layout::named`] is that property.
    fn properties(self, layout: &Layout) -> DocumentProperties {
        let mut properties = DocumentProperties::default();
        for (&field, text) in Field::ALL.iter().zip(self.fields) {
            match field.slot(&mut properties) {
                FieldSlot::Text(slot) => *slot = text,
                FieldSlot::Date(slot) => *slot = text.as_deref().and_then(iso8601::instant),
            }
        }
        // Only one of the two is read, after `Layout::keywords`.
        if self.keywords.is_some() {
            properties.keywords = self.keywords;
        }
        let mut custom = self.custom.values;
        for &(field, name) in layout.named {
            let named = custom.iter().position(|(custom, value)| {
                custom == name && matches!(value, PropertyValue::String(_))
            });
            if let Some(at) = named
                && let (_, PropertyValue::String(text)) = custom.remove(at)
                && let FieldSlot::Text(slot) = field.slot(&mut properties)
            {
                *slot = Some(text);
            }
        }
        properties.custom = custom;
        properties
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Timestamp;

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
        custom: None,
        named: &[],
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
