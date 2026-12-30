//! Editing of the Document Properties of an xlsx (spec §5.6, §9.6): in the
//! three parts that hold them, the elements of the properties given or taken
//! away go, the new ones are added at the end, and everything else stays.

use std::collections::HashMap;
use std::io::{BufRead, Write};

use super::custom::{self, CUSTOM_NS, VT_NS};
use super::edit_strings::{Added, Root, edit_root};
use super::edit_titles::Titles;
use super::package::{CORE_PROPERTIES, CUSTOM_PROPERTIES, DECLARATION, EXTENDED_PROPERTIES, Part};
use super::strict::property_uri;
use super::{core, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::properties::xml::Layout;
use crate::properties::{Field, FieldSlot};
use crate::sheet_name::caseless_key;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::{DocumentProperties, PropertyValue, Result};

/// A part with Document Properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PropertyPart {
    Core,
    App,
    Custom,
}

impl PropertyPart {
    /// In the order of the three targets of the package relationships.
    pub(super) const ALL: [Self; 3] = [Self::Core, Self::App, Self::Custom];

    pub(super) fn package(self) -> &'static Part {
        match self {
            Self::Core => &CORE_PROPERTIES,
            Self::App => &EXTENDED_PROPERTIES,
            Self::Custom => &CUSTOM_PROPERTIES,
        }
    }

    /// The layout of the part, none for the custom properties.
    fn layout(self) -> Option<&'static Layout> {
        match self {
            Self::Core => Some(&core::CORE),
            Self::App => Some(&core::APP),
            Self::Custom => None,
        }
    }

    /// The part without any property, for a file that does not have it.
    pub(super) fn empty(self, strict: bool) -> String {
        let root = match self {
            Self::Core => return core::CORE.xml(&DocumentProperties::default(), DECLARATION),
            Self::App => core::EXTENDED_NS,
            Self::Custom => CUSTOM_NS,
        };
        let namespace = property_uri(root, strict);
        format!("{DECLARATION}<Properties xmlns=\"{namespace}\"></Properties>")
    }
}

/// What `set_properties` and `clear_properties` have asked for, in xlsx and
/// ods.
#[derive(Debug, Default)]
pub(crate) struct PropertyEdit {
    /// The properties of the file go.
    pub(crate) clear: bool,
    /// Those given since, each once.
    pub(crate) set: DocumentProperties,
    /// The texts of `set` in the budget.
    charge: Charge,
}

impl PropertyEdit {
    /// Adds `properties`, checked already, over those given before. `named`
    /// has the properties that the File Format keeps as custom ones with a
    /// name: of one and of a custom one with that name the last given counts.
    pub(crate) fn set(
        &mut self,
        properties: DocumentProperties,
        named: &[(Field, &str)],
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let held = bytes(&self.set) + bytes(&properties);
        self.charge.add(budget, bytes(&properties))?;
        let mut before = std::mem::take(&mut self.set);
        let mut given: Vec<String> = properties
            .custom
            .iter()
            .map(|(name, _)| caseless_key(name))
            .collect();
        for &(field, name) in named {
            let key = caseless_key(name);
            if given.contains(&key) {
                match field.slot(&mut before) {
                    FieldSlot::Text(slot) => *slot = None,
                    FieldSlot::Date(slot) => *slot = None,
                }
            }
            if field.is_set(&properties) {
                given.push(key);
            }
        }
        before
            .custom
            .retain(|(name, _)| !given.contains(&caseless_key(name)));
        let mut custom = std::mem::take(&mut before.custom);
        let mut merged = properties.or(before);
        custom.append(&mut merged.custom);
        merged.custom = custom;
        // What was replaced is held no more.
        self.charge
            .give_back(budget, held.saturating_sub(bytes(&merged)));
        self.set = merged;
        Ok(())
    }

    /// Takes every property away, also those given before.
    pub(crate) fn clear(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
        self.set = DocumentProperties::default();
        self.clear = true;
    }

    /// `true` if `part` takes a property, so a file without it needs it.
    pub(super) fn adds(&self, part: PropertyPart) -> bool {
        part.layout().map_or(!self.set.custom.is_empty(), |layout| {
            layout.has_any(&self.set)
        })
    }

    /// `true` if `part` of the file may change.
    pub(super) fn changes(&self, part: PropertyPart) -> bool {
        self.clear || self.adds(part)
    }

    /// Writes to the entry `name` of `zip` the part `part` read by `xml`,
    /// changed; `before` has the `pid` of each custom property of the file,
    /// by the key of its name, and `titles` the list of the Sheets, if it
    /// changes too.
    pub(super) fn write<B: BufRead, W: Write>(
        &self,
        part: PropertyPart,
        xml: XmlReader<B, true>,
        zip: &mut ZipArchive<W>,
        name: &str,
        (strict, before, titles): (bool, &HashMap<String, u64>, Option<&Titles>),
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some(layout) = part.layout() else {
            return self.write_custom(xml, zip, name, (strict, before), budget);
        };
        let mut added = String::new();
        for &(field, element) in layout.properties {
            let prefix = element.split_once(':').map_or("", |(prefix, _)| prefix);
            let mut declarations = String::new();
            for &(known, namespace) in layout.namespaces {
                let namespace = property_uri(namespace, strict);
                // `xsi` for the type of a date, `dcterms` in its value.
                if known == prefix || (known == "xsi" && !layout.date_attributes.is_empty()) {
                    let colon = if known.is_empty() { "" } else { ":" };
                    declarations.extend([" xmlns", colon, known, "=\"", namespace, "\""]);
                }
            }
            layout.push_property(&mut added, (field, element), &self.set, &declarations);
        }
        let is = match part {
            PropertyPart::App => (core::EXTENDED_NS, "Properties"),
            PropertyPart::Core | PropertyPart::Custom => (core::CORE_NS, "coreProperties"),
        };
        let root = Root {
            is,
            drop: &[],
            set: &[],
            add: Added::Verbatim(&added),
        };
        edit_root(xml, zip, name, &root, budget, |child| {
            if let Some(titles) = titles {
                if child.is(core::EXTENDED_NS, "HeadingPairs") {
                    return Ok(Some(titles.headings.clone()));
                }
                if child.is(core::EXTENDED_NS, "TitlesOfParts") {
                    return Ok(Some(titles.titles.clone()));
                }
            }
            let gone = layout
                .property_of(child)
                .is_some_and(|field| self.clear || field.is_set(&self.set));
            Ok(gone.then(String::new))
        })
    }

    fn write_custom<B: BufRead, W: Write>(
        &self,
        xml: XmlReader<B, true>,
        zip: &mut ZipArchive<W>,
        name: &str,
        (strict, before): (bool, &HashMap<String, u64>),
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let declarations = format!(
            " xmlns=\"{}\" xmlns:vt=\"{}\"",
            property_uri(CUSTOM_NS, strict),
            property_uri(VT_NS, strict)
        );
        // The one of the file keeps its place and its `pid`, unless all go.
        let element = |pid, (name, value): &(String, PropertyValue)| {
            let mut xml = String::new();
            custom::push_property(&mut xml, pid, name, value, &declarations);
            xml
        };
        let kept = |key: &str| (!self.clear).then(|| before.get(key).copied()).flatten();
        // [ECMA-376-1] §22.3.2.2: `pid` starts from 2.
        let mut next = if self.clear {
            2
        } else {
            before.values().max().map_or(2, |pid| pid.saturating_add(1))
        };
        let mut added = String::new();
        let mut in_place = HashMap::new();
        for property in &self.set.custom {
            let key = caseless_key(&property.0);
            if let Some(pid) = kept(&key) {
                in_place.insert(key, element(pid, property));
            } else {
                added.push_str(&element(next, property));
                next = next.saturating_add(1);
            }
        }
        let root = Root {
            is: (CUSTOM_NS, "Properties"),
            drop: &[],
            set: &[],
            add: Added::Verbatim(&added),
        };
        edit_root(xml, zip, name, &root, budget, |child| {
            if !child.is(CUSTOM_NS, "property") {
                return Ok(None);
            }
            if self.clear {
                return Ok(Some(String::new()));
            }
            let key = caseless_key(&child.attribute(None, "name")?.unwrap_or_default());
            // Of two with the same name the first is replaced, the other goes.
            Ok(in_place.get_mut(&key).map(std::mem::take))
        })
    }
}

/// The bytes of the texts of `properties`.
fn bytes(properties: &DocumentProperties) -> usize {
    let fields = crate::properties::Field::ALL.iter();
    let texts = fields.map(|field| match field.of(properties) {
        crate::properties::FieldValue::Text(text) => text.map_or(0, str::len),
        crate::properties::FieldValue::Date(_) => 0,
    });
    let custom = properties.custom.iter().map(|(name, value)| {
        let text = match value {
            PropertyValue::String(text) => text.len(),
            _ => 0,
        };
        std::mem::size_of::<(String, PropertyValue)>() + name.len() + text
    });
    texts.chain(custom).sum()
}

/// The `pid` of each custom property of the part `name` read by `xml`, by the
/// key of its name, in the budget of `charge`; of two with a name the first.
pub(super) fn custom_ids<B: BufRead>(
    mut xml: XmlReader<B>,
    name: &str,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<HashMap<String, u64>> {
    let mut ids = HashMap::new();
    let mut depth = 0_usize;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth = depth.saturating_add(1);
                if depth == 1 && !element.is(CUSTOM_NS, "Properties") {
                    return Err(corrupt(name, "the root is not Properties"));
                }
                if depth == 2 && element.is(CUSTOM_NS, "property") {
                    let (key, pid) = id_of(&element)?;
                    charge.add(budget, key.len() + std::mem::size_of::<(String, u64)>())?;
                    ids.entry(key).or_insert(pid);
                }
            }
            XmlEvent::End => depth = depth.saturating_sub(1),
            XmlEvent::Eof => break,
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
    xml.release(budget);
    Ok(ids)
}

/// The key of the name of the custom property `element`, and its `pid`, 2
/// without one.
fn id_of(element: &Element<'_>) -> Result<(String, u64)> {
    let key = caseless_key(&element.attribute(None, "name")?.unwrap_or_default());
    let pid = element.attribute(None, "pid")?;
    Ok((key, pid.and_then(|pid| pid.parse().ok()).unwrap_or(2)))
}
