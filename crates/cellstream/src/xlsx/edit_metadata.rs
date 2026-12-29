//! The Metadata part of an edited xlsx that takes its first dynamic array: a
//! block of `<cellMetadata>` with `fDynamic`, which the `cm` of the new Cells
//! name (spec §9.1, §9.6).

use std::io::{BufRead, Read, Seek, Write};

use super::corrupt;
use super::package::{DYNAMIC_ARRAY_TYPE, MAIN_NS, dynamic_array_block, dynamic_array_type};
use super::rewrite::Part;
use crate::Result;
use crate::memory::MemoryBudget;
use crate::unread::each_element;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::zip_source::ZipSource;

/// The children of `metadata`, in their order ([ECMA-376-1] §18.9.9).
const CHILDREN: [&str; 7] = [
    "metadataTypes",
    "metadataStrings",
    "mdxMetadata",
    "futureMetadata",
    "cellMetadata",
    "valueMetadata",
    "extLst",
];

/// The lists that a dynamic array has an entry in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    /// The metadata type.
    Types,
    /// The properties of the array, in the `<futureMetadata>` of its type.
    Properties,
    /// The block that `cm` names, with the two before.
    Cells,
}

impl List {
    const ALL: [Self; 3] = [Self::Types, Self::Properties, Self::Cells];

    /// The place of its element among [`CHILDREN`].
    fn place(self) -> usize {
        match self {
            Self::Types => 0,
            Self::Properties => 3,
            Self::Cells => 4,
        }
    }
}

/// What the part has, while it is read.
#[derive(Default)]
struct Has {
    /// The prefix of the root, which the new elements take.
    prefix: String,
    /// The lists passed, or written.
    lists: usize,
    /// The metadata types, and which of them is that of the dynamic arrays,
    /// from 1.
    types: usize,
    own_type: Option<usize>,
    /// The blocks of properties of that type.
    properties: usize,
}

impl Has {
    /// The new entry of `list`; none for a type that the part has.
    fn entry(&mut self, list: List) -> String {
        let p = &self.prefix;
        match list {
            List::Types if self.own_type.is_some() => String::new(),
            List::Types => {
                self.own_type = Some(self.types + 1);
                dynamic_array_type(p)
            }
            List::Properties => dynamic_array_block(p, true),
            List::Cells => format!(
                "<{p}bk><{p}rc t=\"{}\" v=\"{}\"/></{p}bk>",
                self.own_type.unwrap_or(1),
                self.properties
            ),
        }
    }

    /// The lists that the part lacks, of those that go before the child at
    /// `place` of [`CHILDREN`].
    fn missing(&mut self, place: usize) -> String {
        let mut new = String::new();
        while let Some(list) = List::ALL.get(self.lists).filter(|l| l.place() < place) {
            self.lists += 1;
            let entry = self.entry(*list);
            let p = &self.prefix;
            let name = CHILDREN.get(list.place()).unwrap_or(&"");
            let of = match list {
                List::Properties => format!(" name=\"{DYNAMIC_ARRAY_TYPE}\""),
                _ => String::new(),
            };
            new.extend(["<", p, name, &of, " count=\"1\">"]);
            new.extend([&entry, "</", p, name, ">"]);
        }
        new
    }
}

/// Whether the Metadata part `part` has the metadata type of the dynamic
/// arrays.
pub(super) fn has_type<R: Read + Seek>(
    part: &str,
    zip: &mut ZipSource<R>,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let mut found = false;
    each_element(zip, part, budget, |element, _| {
        if element.is(MAIN_NS, "metadataType") {
            let name = element.attribute(None, "name")?;
            found |= name.as_deref() == Some(DYNAMIC_ARRAY_TYPE);
        }
        Ok(element.is(MAIN_NS, "metadata") || element.is(MAIN_NS, "metadataTypes"))
    })?;
    Ok(found)
}

/// Writes to the entry `name` of `zip` the Metadata part read by `xml`, which
/// has no block of a dynamic array, with one at the end of its
/// `<cellMetadata>`; `has_type` is what [`has_type`] says of it.
pub(super) fn add_dynamic<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    has_type: bool,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut out = Part::start(zip, name)?;
    let mut has = Has::default();
    let mut depth = 0_usize;
    // The list being read, until it takes its entry.
    let mut open = None::<List>;
    // The end tag of an empty element that takes new ones.
    let mut end = None::<String>;
    loop {
        let mut before = String::new();
        let mut tag = None;
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 1 {
                    if !element.is(MAIN_NS, "metadata") {
                        return Err(corrupt(name, "the root is not metadata"));
                    }
                    let prefix = element.name().strip_suffix("metadata");
                    prefix.unwrap_or_default().clone_into(&mut has.prefix);
                    if element.is_self_closing() {
                        end = Some(format!("</{}>", element.name()));
                        tag = Some(element.start_tag(&[], &[])?);
                    }
                } else if depth == 2 {
                    let place = CHILDREN.iter().position(|c| element.is(MAIN_NS, c));
                    before = has.missing(place.unwrap_or(0));
                    open = list(&element, place)?;
                    if let Some(list) = open {
                        has.lists = List::ALL.iter().take_while(|l| **l != list).count() + 1;
                        // The schema gives it a default, but Excel refuses a
                        // file without the right one.
                        let count = element.attribute(None, "count")?;
                        let count = count.and_then(|count| count.trim().parse::<u32>().ok());
                        let new = u32::from(list != List::Types || !has_type);
                        let count = count.unwrap_or(0).saturating_add(new).to_string();
                        tag = Some(element.start_tag(&[], &[("count", &count)])?);
                        if element.is_self_closing() {
                            end = Some(format!("</{}>", element.name()));
                        }
                    }
                } else if depth == 3 {
                    match open {
                        Some(List::Types) if element.is(MAIN_NS, "metadataType") => {
                            has.types += 1;
                            let kind = element.attribute(None, "name")?;
                            if kind.as_deref() == Some(DYNAMIC_ARRAY_TYPE) {
                                has.own_type = has.own_type.or(Some(has.types));
                            }
                        }
                        Some(List::Properties) if element.is(MAIN_NS, "bk") => {
                            has.properties += 1;
                        }
                        Some(list) if element.is(MAIN_NS, "extLst") => {
                            open = None;
                            before = has.entry(list);
                        }
                        _ => {}
                    }
                }
            }
            XmlEvent::End => {
                match depth {
                    2 => before = open.take().map_or(String::new(), |list| has.entry(list)),
                    1 => before = has.missing(CHILDREN.len()),
                    _ => {}
                }
                if depth <= 2 {
                    tag = end.take();
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => {
                out.write(xml.raw())?;
                break;
            }
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
        out.write(before.as_bytes())?;
        match tag {
            Some(tag) => out.write(tag.as_bytes())?,
            None => out.write(xml.raw())?,
        }
    }
    xml.release(budget);
    out.finish()
}

/// The list that `element`, at `place` of [`CHILDREN`], is.
fn list(element: &Element<'_>, place: Option<usize>) -> Result<Option<List>> {
    let list = List::ALL.into_iter().find(|l| Some(l.place()) == place);
    Ok(match list {
        Some(List::Properties)
            if element.attribute(None, "name")?.as_deref() != Some(DYNAMIC_ARRAY_TYPE) =>
        {
            None
        }
        list => list,
    })
}
