//! The cell styles of an ods: the default style and the common styles of
//! `styles.xml`, with their inheritance (ODF 1.4 Part 3 §16.2, §16.4; spec
//! §5.3, §9.3).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Seek};

use super::{OFFICE_NS, STYLE_NS, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::from_ods::DataStyles;
use crate::style::difference;
use crate::style::from_ods::{Properties, font_face};
use crate::xml_reader::{Element, OwnedElement, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Location, Result, Style, StyleId};

/// The part with the common styles (ODF 1.4 Part 3 §3.1.3.3).
const STYLES: &str = "styles.xml";

/// Bytes accounted for one style or font face besides its strings.
const ENTRY_ESTIMATE: usize = 64;

/// The Styles of the cell styles of an ods, each holding what differs from
/// the default of the Workbook, and the [`StyleId`] of each by name.
#[derive(Debug, Default)]
pub(super) struct CellStyles {
    /// The default of the Workbook first, as [`StyleId`] 0.
    styles: Vec<Style>,
    ids: BTreeMap<String, StyleId>,
    /// The Styles and their names in the Memory Budget, for the life of the
    /// Reader.
    charge: Charge,
}

impl CellStyles {
    /// Reads the cell styles of `styles.xml`; a package without it has only
    /// the default Style.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for a part that is not well formed or
    /// with another root, [`crate::ErrorKind::MemoryBudgetExceeded`] if the
    /// styles do not fit, [`crate::ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read + Seek>(
        zip: &mut ZipSource<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut common = Common::default();
        let read = match zip.entry(STYLES)? {
            Some(entry) => {
                let mut xml = XmlReader::new(BufReader::new(entry), STYLES);
                let read = common.parse(&mut xml, budget);
                xml.release(budget);
                read
            }
            None => Ok(()),
        };
        let built = read.and_then(|()| common.build(budget));
        common.charge.clear(budget);
        common.data_styles.release(budget);
        built.map_err(|error| error.with_location(Location::default().with_part(STYLES)))
    }

    /// The Style `id`, the default for an id that names none (spec §8.4).
    pub(super) fn style(&self, id: StyleId) -> Option<&Style> {
        id.index().and_then(|index| self.styles.get(index))
    }

    /// The [`StyleId`] of the cell style `name`, the default for a style
    /// that does not exist (spec §9.3).
    pub(super) fn id(&self, name: &str) -> StyleId {
        self.ids.get(name).copied().unwrap_or(StyleId::DEFAULT)
    }
}

/// The cell styles of `styles.xml` as written: the elements of properties
/// of each, kept until all are read, because a parent can come after its
/// child.
#[derive(Default)]
struct Common {
    /// The font family of each `style:font-face` (§16.23) by name.
    faces: BTreeMap<String, String>,
    /// The elements of properties of `style:default-style` (§16.4).
    default: Vec<OwnedElement>,
    /// Each `style:style` of the family `table-cell`, by name.
    named: BTreeMap<String, Named>,
    /// The data styles (§16.29), in their own charge.
    data_styles: DataStyles,
    /// What these hold in the Memory Budget.
    charge: Charge,
}

/// A common cell style as written.
struct Named {
    parent: Option<String>,
    /// `style:data-style-name` (§19.473.3).
    data_style: Option<String>,
    elements: Vec<OwnedElement>,
}

/// The style whose elements of properties are being read.
enum Open {
    Default,
    Named(String, Named),
    /// A style that does not count: of another family, without a name, or
    /// repeating a name.
    Skipped,
}

impl Common {
    fn parse<B: BufRead>(
        &mut self,
        xml: &mut XmlReader<B>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut depth = 0_usize;
        // The element open at depth 2 is `office:font-face-decls` or
        // `office:styles`.
        let mut in_faces = false;
        let mut in_styles = false;
        let mut open: Option<Open> = None;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    match depth {
                        1 if !element.is(OFFICE_NS, "document-styles") => {
                            return Err(corrupt(STYLES, "the root is not document-styles"));
                        }
                        2 => {
                            in_faces = element.is(OFFICE_NS, "font-face-decls");
                            in_styles = element.is(OFFICE_NS, "styles");
                        }
                        3 if in_faces => {
                            if let Some((name, family)) = font_face(&element)? {
                                self.charge
                                    .add(budget, name.len() + family.len() + ENTRY_ESTIMATE)?;
                                self.faces.entry(name).or_insert(family);
                            }
                        }
                        // §16.2 style:style, §16.4 style:default-style,
                        // §19.480 style:family.
                        3 if in_styles => {
                            // §16.29 a data style, read to its end.
                            if let Some(opening) = DataStyles::opening(&element)? {
                                self.data_styles.read(opening, xml, budget)?;
                                depth -= 1;
                                continue;
                            }
                            open = Some(self.open(&element)?);
                        }
                        4 => {
                            let elements = match open.as_mut() {
                                Some(Open::Default) => Some(&mut self.default),
                                Some(Open::Named(_, named)) => Some(&mut named.elements),
                                Some(Open::Skipped) | None => None,
                            };
                            if let Some(elements) = elements {
                                let owned = element.to_owned_element()?;
                                self.charge.add(budget, owned.bytes() + ENTRY_ESTIMATE)?;
                                elements.push(owned);
                            }
                        }
                        _ => {}
                    }
                }
                XmlEvent::End => {
                    match depth {
                        2 => {
                            in_faces = false;
                            in_styles = false;
                        }
                        3 => {
                            if let Some(Open::Named(name, named)) = open.take() {
                                let strings = [&named.parent, &named.data_style]
                                    .into_iter()
                                    .flatten()
                                    .map(String::len)
                                    .sum::<usize>();
                                self.charge
                                    .add(budget, name.len() + strings + ENTRY_ESTIMATE)?;
                                self.named.insert(name, named);
                            }
                        }
                        _ => {}
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    }

    /// The Styles of the default and of the common styles, each with its
    /// parents resolved.
    fn build(&self, budget: &mut MemoryBudget) -> Result<CellStyles> {
        let mut base = Properties::default();
        for element in &self.default {
            base.apply(element, &self.faces)?;
        }
        let mut resolved = BTreeMap::new();
        for name in self.named.keys() {
            self.resolve(name, &base, &mut resolved)?;
        }
        // Spec §9.3: the default style with the common style "Default".
        let default = resolved.get("Default").map_or_else(
            || self.style(&base, None),
            |found| self.style(&found.properties, found.data_style),
        );
        let mut styles = CellStyles {
            styles: vec![Style::default()],
            ..CellStyles::default()
        };
        styles
            .charge
            .add(budget, size_of::<Style>() + ENTRY_ESTIMATE)?;
        for (name, found) in resolved {
            let style = difference(self.style(&found.properties, found.data_style), &default);
            let strings = style.font.name.as_ref().map_or(0, String::len)
                + style.number_format.as_ref().map_or(0, String::len)
                + name.len();
            if let Err(error) = styles
                .charge
                .add(budget, size_of::<Style>() + strings + ENTRY_ESTIMATE)
            {
                styles.charge.clear(budget);
                return Err(error);
            }
            let index = u32::try_from(styles.styles.len()).unwrap_or(u32::MAX);
            styles
                .ids
                .insert(name.to_owned(), StyleId::from_index(index));
            styles.styles.push(style);
        }
        Ok(styles)
    }

    /// The style that `element`, a child of `office:styles`, opens.
    fn open(&self, element: &Element<'_>) -> Result<Open> {
        let family = element.attribute(Some(STYLE_NS), "family")?;
        if family.as_deref() != Some("table-cell") {
            return Ok(Open::Skipped);
        }
        if element.is(STYLE_NS, "default-style") {
            return Ok(Open::Default);
        }
        if !element.is(STYLE_NS, "style") {
            return Ok(Open::Skipped);
        }
        match element.attribute(Some(STYLE_NS), "name")? {
            // ODF 1.4 Part 3 §19.502.2: one name per family; the first wins
            // (my choice).
            Some(name) if !self.named.contains_key(name.as_ref()) => {
                let parent = element
                    .attribute(Some(STYLE_NS), "parent-style-name")?
                    .map(Cow::into_owned);
                let data_style = element
                    .attribute(Some(STYLE_NS), "data-style-name")?
                    .map(Cow::into_owned);
                let named = Named {
                    parent,
                    data_style,
                    elements: Vec::new(),
                };
                Ok(Open::Named(name.into_owned(), named))
            }
            _ => Ok(Open::Skipped),
        }
    }

    /// The full Style of `properties` with the Number Format of the data
    /// style `data_style`: General without one, or for one that is missing
    /// (spec §5.3.1).
    fn style(&self, properties: &Properties, data_style: Option<&str>) -> Style {
        let mut style = properties.style();
        style.number_format = Some(match data_style {
            Some(name) => self.data_styles.number_format(name),
            None => "General".to_owned(),
        });
        style
    }

    /// The properties of the common style `name` with its parents, into
    /// `resolved`. The chain stops at a parent that does not exist or that
    /// it has already met (spec §9.3, user decision in 6.11).
    fn resolve<'a>(
        &'a self,
        name: &'a str,
        base: &Properties,
        resolved: &mut BTreeMap<&'a str, Resolved<'a>>,
    ) -> Result<()> {
        if resolved.contains_key(name) {
            return Ok(());
        }
        let mut chain = vec![name];
        let mut met = BTreeSet::from([name]);
        let mut start = base;
        let mut data_style = None;
        // The style met again, which ends a cycle.
        let mut again = None;
        while let Some(parent) = chain
            .last()
            .and_then(|last| self.named.get(*last))
            .and_then(|named| named.parent.as_deref())
            .filter(|parent| self.named.contains_key(*parent))
        {
            if !met.insert(parent) {
                again = Some(parent);
                break;
            }
            // A style on a cycle has another chain from each of its
            // members: its properties do not stand for its parents.
            if let Some(found) = resolved.get(parent).filter(|found| !found.cyclic) {
                start = &found.properties;
                data_style = found.data_style;
                break;
            }
            chain.push(parent);
        }
        let mut properties = start.clone();
        let mut links = Vec::with_capacity(chain.len());
        for (position, link) in chain.iter().enumerate().rev() {
            if let Some(named) = self.named.get(*link) {
                for element in &named.elements {
                    properties.apply(element, &self.faces)?;
                }
                // Spec §9.3 (user decision in 6.11): inherited.
                data_style = named.data_style.as_deref().or(data_style);
            }
            // Without a cycle, each parent of the chain is resolved too.
            if again.is_none() && position > 0 {
                links.push((*link, properties.clone(), data_style));
            }
        }
        for (link, properties, data_style) in links {
            resolved.entry(link).or_insert(Resolved {
                properties,
                data_style,
                cyclic: false,
            });
        }
        let cyclic = again == Some(name);
        resolved.insert(
            name,
            Resolved {
                properties,
                data_style,
                cyclic,
            },
        );
        Ok(())
    }
}

/// The properties and the data style of a common style with its parents,
/// and whether the style is on a cycle of parents.
struct Resolved<'a> {
    properties: Properties,
    data_style: Option<&'a str>,
    cyclic: bool,
}
