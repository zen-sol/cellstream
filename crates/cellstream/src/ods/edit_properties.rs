//! Editing of the Document Properties of an ods (spec §5.6, §9.6): in
//! `meta.xml` the elements of the properties given or taken away go, the new
//! ones are added at the end of `office:meta`, and everything else stays.

use std::io::BufRead;

use super::meta::LAYOUT;
use super::package::Out;
use super::writer::DECLARATION;
use super::{META_NS, OFFICE_NS, corrupt};
use crate::memory::MemoryBudget;
use crate::sheet_name::caseless_key;
use crate::xlsx::edit_properties::PropertyEdit;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::CHUNK;
use crate::{DocumentProperties, Location, Result};

/// `true` if a property is given, so a file without `meta.xml` needs it.
pub(super) fn adds(edit: &PropertyEdit) -> bool {
    edit.set != DocumentProperties::default()
}

/// `meta.xml` without any property, for a file that does not have it.
pub(super) fn empty() -> String {
    LAYOUT.xml(&DocumentProperties::default(), DECLARATION)
}

/// The declaration of the namespace of `element`, so that the prefixes of the
/// file do not reach the new elements.
fn declaration(element: &str) -> String {
    let prefix = element.split_once(':').map_or("", |(prefix, _)| prefix);
    let namespace = LAYOUT.namespaces.iter().find(|(known, _)| *known == prefix);
    namespace.map_or_else(String::new, |(prefix, uri)| {
        format!(" xmlns:{prefix}=\"{uri}\"")
    })
}

/// Gives to `write` the `meta.xml`, the part `name` read by `xml`, with the
/// changes of `edit`.
pub(super) fn meta<B: BufRead>(
    mut xml: XmlReader<B, true>,
    name: &str,
    write: &mut Out<'_>,
    edit: &PropertyEdit,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut fields = String::new();
    for &(field, element) in LAYOUT.properties {
        let declarations = declaration(element);
        LAYOUT.push_property(&mut fields, (field, element), &edit.set, &declarations);
    }
    let declarations = LAYOUT.custom.map_or_else(String::new, declaration);
    LAYOUT.push_named(&mut fields, &edit.set, &declarations);
    // Each until it takes the place of the one of the file with its name.
    let mut custom: Vec<(String, String)> = edit
        .set
        .custom
        .iter()
        .map(|(name, value)| {
            let mut element = String::new();
            LAYOUT.push_custom(&mut element, name, value, &declarations);
            (caseless_key(name), element)
        })
        .collect();
    let added = |fields: &mut String, custom: &mut Vec<(String, String)>| {
        let mut added = std::mem::take(fields);
        added.extend(custom.iter_mut().map(|(_, one)| std::mem::take(one)));
        added
    };
    let mut out = Vec::with_capacity(CHUNK);
    let mut depth = 0_usize;
    let (mut in_meta, mut found, mut skipping) = (false, false, false);
    // The end tags that an empty root and `office:meta` need.
    let mut ends: Vec<String> = Vec::new();
    loop {
        if out.len() >= CHUNK {
            write(&out, budget)?;
            out.clear();
        }
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth = depth.saturating_add(1);
                if depth == 1 && !element.is(OFFICE_NS, "document-meta") {
                    let at = Location::in_part(name);
                    return Err(corrupt(at, "the root is not document-meta"));
                }
                if depth == 2 {
                    in_meta = element.is(OFFICE_NS, "meta");
                    found |= in_meta;
                }
                if (depth == 1 || depth == 2 && in_meta) && element.is_self_closing() {
                    ends.push(format!("</{}>", element.name()));
                    out.extend_from_slice(element.start_tag(&[], &[])?.as_bytes());
                    continue;
                }
                if depth == 3
                    && in_meta
                    && let Some(new) = replace(&element, edit, &mut custom)?
                {
                    out.extend_from_slice(new.as_bytes());
                    skipping = true;
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if closed == 3 && std::mem::take(&mut skipping) {
                    continue;
                }
                if closed == 2 && std::mem::take(&mut in_meta) {
                    out.extend_from_slice(added(&mut fields, &mut custom).as_bytes());
                    if let Some(end) = ends.pop_if(|end| end.ends_with("meta>")) {
                        out.extend_from_slice(end.as_bytes());
                        continue;
                    }
                }
                if closed == 1 {
                    if !found {
                        let added = added(&mut fields, &mut custom);
                        let meta = format!(
                            "<office:meta xmlns:office=\"{OFFICE_NS}\">{added}</office:meta>"
                        );
                        out.extend_from_slice(meta.as_bytes());
                    }
                    if let Some(end) = ends.pop() {
                        out.extend_from_slice(end.as_bytes());
                        continue;
                    }
                }
            }
            XmlEvent::Eof => {
                out.extend_from_slice(xml.raw());
                break;
            }
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
        if !skipping {
            out.extend_from_slice(xml.raw());
        }
    }
    xml.release(budget);
    write(&out, budget)
}

/// What takes the place of `element`, a child of `office:meta`: `None` to
/// keep it. A custom property of `custom` takes the place of the first with
/// its name.
fn replace(
    element: &Element<'_>,
    edit: &PropertyEdit,
    custom: &mut [(String, String)],
) -> Result<Option<String>> {
    if !element.is(META_NS, "user-defined") {
        let gone = LAYOUT
            .property_of(element)
            .is_some_and(|field| edit.clear || field.is_set(&edit.set));
        return Ok(gone.then(String::new));
    }
    if edit.clear {
        return Ok(Some(String::new()));
    }
    let name = element.attribute(Some(META_NS), "name")?;
    let key = caseless_key(&name.unwrap_or_default());
    if let Some((_, new)) = custom.iter_mut().find(|(given, _)| *given == key) {
        return Ok(Some(std::mem::take(new)));
    }
    let named = LAYOUT
        .named
        .iter()
        .any(|&(field, name)| field.is_set(&edit.set) && caseless_key(name) == key);
    Ok(named.then(String::new))
}
