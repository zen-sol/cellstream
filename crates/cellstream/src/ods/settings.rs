//! `settings.xml`, the settings of the application (ODF 1.4 Part 3
//! §3.1.3.5, §3.10), for the view of the Workbook (spec §9.3): ODF leaves
//! their names to the application, and these are those of `LibreOffice`.

use std::io::{BufRead, BufReader, Read, Seek};

use super::OFFICE_NS;
use crate::memory::{Charge, MemoryBudget};
use crate::reader::{SheetInfo, SheetSelector, find_sheet};
use crate::xml::push_text;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{ErrorKind, Result};

/// The part with the settings (ODF 1.4 Part 3 §3.1.3.5).
pub(super) const SETTINGS: &str = "settings.xml";
/// The namespace of the settings (ODF 1.4 Part 3 §3.1.3, Table 1).
const CONFIG_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";

/// `settings.xml` after the declaration, for the active Sheet `name`, with
/// the names and the only view that `LibreOffice` writes.
pub(super) fn xml(name: &str) -> String {
    let mut table = String::new();
    push_text(&mut table, name);
    format!(
        "<office:document-settings xmlns:office=\"{OFFICE_NS}\" xmlns:config=\"{CONFIG_NS}\" \
         xmlns:ooo=\"http://openoffice.org/2004/office\" office:version=\"1.4\"><office:settings>\
         <config:config-item-set config:name=\"ooo:view-settings\">\
         <config:config-item-map-indexed config:name=\"Views\"><config:config-item-map-entry>\
         <config:config-item config:name=\"ViewId\" config:type=\"string\">view1</config:config-item>\
         <config:config-item config:name=\"ActiveTable\" config:type=\"string\">{table}</config:config-item>\
         </config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set>\
         </office:settings></office:document-settings>"
    )
}

/// The index among `sheets` of the one that the first view with an active
/// Sheet names, by the rule of `select_sheet` (spec §6); 0 without it, for
/// a name that is not there or when the part is broken, as in `LibreOffice`.
///
/// # Errors
///
/// [`ErrorKind::MemoryBudgetExceeded`] if the name does not fit;
/// [`ErrorKind::Io`] if reading fails.
pub(super) fn active_sheet<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    sheets: &[SheetInfo],
    budget: &mut MemoryBudget,
) -> Result<usize> {
    let mut name = String::new();
    let mut charge = Charge::default();
    let read = match zip.entry(SETTINGS) {
        Ok(Some(entry)) => {
            let mut xml = XmlReader::new(BufReader::new(entry), SETTINGS);
            let read = parse(&mut xml, &mut name, &mut charge, budget);
            xml.release(budget);
            read
        }
        Ok(None) => Ok(false),
        Err(error) => Err(error),
    };
    charge.clear(budget);
    match read {
        Ok(true) => Ok(find_sheet(sheets, SheetSelector::Name(&name)).unwrap_or(0)),
        Err(error) if error.kind() != ErrorKind::Corrupt => Err(error),
        Ok(false) | Err(_) => Ok(0),
    }
}

/// Reads into `name` the `ActiveTable` of the first view that has one:
/// `false` without it.
fn parse<B: BufRead>(
    xml: &mut XmlReader<B>,
    name: &mut String,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let mut depth = 0_usize;
    // Whether the element open at depth 3 is the set of the view, and the one
    // at depth 4 its list of views, whose entries hold the items.
    let mut in_set = false;
    let mut in_views = false;
    let mut in_item = false;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    // The prefix of the name is the application's own.
                    3 => {
                        in_set = is_named(&element, "config-item-set", |name| {
                            name.rsplit(':').next() == Some("view-settings")
                        })?;
                    }
                    4 => {
                        in_views = in_set
                            && is_named(&element, "config-item-map-indexed", |name| {
                                name == "Views"
                            })?;
                    }
                    6 if in_views => {
                        in_item = is_named(&element, "config-item", |name| name == "ActiveTable")?;
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(piece) if in_item => charge.push_str(name, &piece, budget)?,
            XmlEvent::End if in_item && depth == 6 => return Ok(true),
            XmlEvent::End => depth = depth.saturating_sub(1),
            XmlEvent::Eof => return Ok(false),
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
}

/// Whether `element` is the `config:` element `local` whose `config:name`
/// (ODF 1.4 Part 3 §19.29) passes `test`.
fn is_named(element: &Element<'_>, local: &str, test: impl Fn(&str) -> bool) -> Result<bool> {
    Ok(element.is(CONFIG_NS, local)
        && element
            .attribute(Some(CONFIG_NS), "name")?
            .is_some_and(|name| test(&name)))
}
