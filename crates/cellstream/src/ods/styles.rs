//! The cell styles of an ods: the default style and the common styles of
//! `styles.xml`, with their inheritance (ODF 1.4 Part 3 §16.2, §16.4; spec
//! §5.3, §9.3).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Seek};

use super::{OFFICE_NS, STYLE_NS, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::style::difference;
use crate::style::from_ods::{Properties, font_face};
use crate::xml_reader::{OwnedElement, XmlEvent, XmlReader};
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
    /// What these hold in the Memory Budget.
    charge: Charge,
}

/// A common cell style as written.
struct Named {
    parent: Option<String>,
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
                            let family = element.attribute(Some(STYLE_NS), "family")?;
                            let cell = family.as_deref() == Some("table-cell");
                            open = Some(if !cell {
                                Open::Skipped
                            } else if element.is(STYLE_NS, "default-style") {
                                Open::Default
                            } else if element.is(STYLE_NS, "style") {
                                let name = element.attribute(Some(STYLE_NS), "name")?;
                                match name {
                                    // ODF 1.4 Part 3 §19.502.2: one name per
                                    // family; the first wins (my choice).
                                    Some(name) if !self.named.contains_key(name.as_ref()) => {
                                        let parent = element
                                            .attribute(Some(STYLE_NS), "parent-style-name")?
                                            .map(std::borrow::Cow::into_owned);
                                        Open::Named(
                                            name.into_owned(),
                                            Named {
                                                parent,
                                                elements: Vec::new(),
                                            },
                                        )
                                    }
                                    _ => Open::Skipped,
                                }
                            } else {
                                Open::Skipped
                            });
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
                                let parent = named.parent.as_ref().map_or(0, String::len);
                                self.charge
                                    .add(budget, name.len() + parent + ENTRY_ESTIMATE)?;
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
        let default = resolved
            .get("Default")
            .map_or(&base, |found| &found.properties)
            .style();
        let mut styles = CellStyles {
            styles: vec![Style::default()],
            ..CellStyles::default()
        };
        styles
            .charge
            .add(budget, size_of::<Style>() + ENTRY_ESTIMATE)?;
        for (name, found) in resolved {
            let style = difference(found.properties.style(), &default);
            let strings = style.font.name.as_ref().map_or(0, String::len) + name.len();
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

    /// The properties of the common style `name` with its parents, into
    /// `resolved`. The chain stops at a parent that does not exist or that
    /// it has already met (spec §9.3, user decision in 6.11).
    fn resolve<'a>(
        &'a self,
        name: &'a str,
        base: &Properties,
        resolved: &mut BTreeMap<&'a str, Resolved>,
    ) -> Result<()> {
        if resolved.contains_key(name) {
            return Ok(());
        }
        let mut chain = vec![name];
        let mut met = BTreeSet::from([name]);
        let mut start = base;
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
            }
            // Without a cycle, each parent of the chain is resolved too.
            if again.is_none() && position > 0 {
                links.push((*link, properties.clone()));
            }
        }
        for (link, properties) in links {
            resolved.entry(link).or_insert(Resolved {
                properties,
                cyclic: false,
            });
        }
        let cyclic = again == Some(name);
        resolved.insert(name, Resolved { properties, cyclic });
        Ok(())
    }
}

/// The properties of a common style with its parents, and whether the
/// style is on a cycle of parents.
struct Resolved {
    properties: Properties,
    cyclic: bool,
}
