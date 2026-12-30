//! The master pages of `styles.xml` and their page layouts (ODF 1.4 Part 3
//! §16.5 style:page-layout, §16.9 style:master-page), for the page
//! orientation of the Sheets (spec §9.3).

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Seek};

use super::styles::STYLES;
use super::{OFFICE_NS, STYLE_NS};
use crate::memory::{Charge, MemoryBudget};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{PageOrientation, Result};

/// The orientations written, each with its master page.
pub(super) const ORIENTATIONS: [PageOrientation; 2] =
    [PageOrientation::Portrait, PageOrientation::Landscape];

/// The name of the master page written for `orientation`.
pub(super) fn master_page(orientation: PageOrientation) -> &'static str {
    match orientation {
        PageOrientation::Portrait => "mp1",
        PageOrientation::Landscape => "mp2",
    }
}

/// The page layout `name` on A4 in `orientation`; `declared` is what declares
/// its prefixes, if what is around it may not.
pub(super) fn layout(name: &str, orientation: PageOrientation, declared: &str) -> String {
    let (width, height) = match orientation {
        PageOrientation::Portrait => ("21cm", "29.7cm"),
        PageOrientation::Landscape => ("29.7cm", "21cm"),
    };
    format!(
        "<style:page-layout{declared} style:name=\"{name}\"><style:page-layout-properties \
         fo:page-width=\"{width}\" fo:page-height=\"{height}\" \
         style:print-orientation=\"{}\"/></style:page-layout>",
        orientation.name()
    )
}

/// The end of `styles.xml` after `office:styles`: a master page on A4 for each
/// of [`ORIENTATIONS`] that is `used`, nothing without any. `LibreOffice` prints
/// in portrait a landscape page without its size (spec §9.3).
pub(super) fn xml(used: impl Fn(PageOrientation) -> bool) -> String {
    let mut layouts = String::new();
    let mut masters = String::new();
    for orientation in ORIENTATIONS.into_iter().filter(|&one| used(one)) {
        let master = master_page(orientation);
        layouts.push_str(&layout(&format!("p{master}"), orientation, ""));
        let _ = write!(
            masters,
            "<style:master-page style:name=\"{master}\" style:page-layout-name=\"p{master}\"/>"
        );
    }
    if layouts.is_empty() {
        return layouts;
    }
    format!(
        "<office:automatic-styles>{layouts}</office:automatic-styles>\
         <office:master-styles>{masters}</office:master-styles>"
    )
}

/// The orientation that the page layout of the master page `master` gives,
/// if any (§20.333 style:print-orientation). Of two with the same name the
/// first counts.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a part that is not
/// well formed, which opening the Workbook refuses;
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if the page layouts do not fit;
/// [`ErrorKind::Io`](crate::ErrorKind::Io) if reading fails.
pub(super) fn orientation<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    master: &str,
    budget: &mut MemoryBudget,
) -> Result<Option<PageOrientation>> {
    let Some(entry) = zip.entry(STYLES)? else {
        return Ok(None);
    };
    let mut xml = XmlReader::new(BufReader::new(entry), STYLES);
    let mut charge = Charge::default();
    let found = parse(&mut xml, master, &mut charge, budget);
    charge.clear(budget);
    xml.release(budget);
    found
}

fn parse<B: BufRead>(
    xml: &mut XmlReader<B>,
    master: &str,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Option<PageOrientation>> {
    let mut depth = 0_usize;
    let mut in_layouts = false;
    let mut in_masters = false;
    // The element open at depth 3 is the last of `layouts`.
    let mut in_layout = false;
    let mut layouts: Vec<(String, Option<PageOrientation>)> = Vec::new();
    // The layout of the master page, once met.
    let mut wanted: Option<String> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                let attribute = |name| {
                    let value = element.attribute(Some(STYLE_NS), name).ok().flatten();
                    value.unwrap_or_default()
                };
                match depth {
                    2 => {
                        in_layouts = element.is(OFFICE_NS, "automatic-styles");
                        in_masters = element.is(OFFICE_NS, "master-styles");
                    }
                    3 => {
                        in_layout = in_layouts && element.is(STYLE_NS, "page-layout");
                        if in_layout {
                            let name = attribute("name").into_owned();
                            charge.add(budget, name.len())?;
                            charge.push(&mut layouts, (name, None), budget)?;
                        }
                        if in_masters
                            && wanted.is_none()
                            && element.is(STYLE_NS, "master-page")
                            && attribute("name") == master
                        {
                            let name = attribute("page-layout-name").into_owned();
                            charge.add(budget, name.len())?;
                            wanted = Some(name);
                        }
                    }
                    4 if in_layout && element.is(STYLE_NS, "page-layout-properties") => {
                        if let Some((_, orientation)) = layouts.last_mut() {
                            *orientation =
                                PageOrientation::from_name(&attribute("print-orientation"));
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::End => depth = depth.saturating_sub(1),
            XmlEvent::Eof => {
                let layout = layouts
                    .into_iter()
                    .find(|(name, _)| wanted.as_ref() == Some(name));
                return Ok(layout.and_then(|(_, orientation)| orientation));
            }
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
}
