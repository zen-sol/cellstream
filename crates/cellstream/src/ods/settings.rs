//! `settings.xml`, the settings of the application (ODF 1.4 Part 3
//! §3.1.3.5, §3.10), for the view of the Workbook (spec §9.3): ODF leaves
//! their names to the application, and these are those of `LibreOffice`.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Seek};

use super::{CONFIG_NS, OFFICE_NS};
use crate::columns::FrozenPanes;
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::reader::{SheetInfo, SheetSelector, find_sheet};
use crate::sheet_name::same_caseless;
use crate::xml::{push_attribute, push_text};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{ErrorKind, Result};

/// The part with the settings (ODF 1.4 Part 3 §3.1.3.5).
pub(super) const SETTINGS: &str = "settings.xml";
/// The mode of a split that is frozen, in `LibreOffice`; 1 only splits.
const FROZEN: &str = "2";

/// `settings.xml` after the declaration, for the active Sheet `active` and
/// the frozen rows and columns of `sheets`, with the names and the only view
/// that `LibreOffice` writes; `write` takes it in pieces.
///
/// # Errors
///
/// Those of `write`.
pub(super) fn write_xml<'a>(
    active: &str,
    sheets: impl Iterator<Item = (&'a str, FrozenPanes)>,
    mut write: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut xml = format!(
        "<office:document-settings xmlns:office=\"{OFFICE_NS}\" xmlns:config=\"{CONFIG_NS}\" \
         xmlns:ooo=\"http://openoffice.org/2004/office\" office:version=\"1.4\"><office:settings>\
         <config:config-item-set config:name=\"ooo:view-settings\">\
         <config:config-item-map-indexed config:name=\"Views\"><config:config-item-map-entry>\
         <config:config-item config:name=\"ViewId\" config:type=\"string\">view1</config:config-item>"
    );
    let mut frozen = sheets
        .filter(|&(_, panes)| panes != FrozenPanes::default())
        .peekable();
    if frozen.peek().is_some() {
        xml.push_str("<config:config-item-map-named config:name=\"Tables\">");
        for (name, panes) in frozen {
            push_panes(&mut xml, "", name, panes);
            write(xml.as_bytes())?;
            xml.clear();
        }
        xml.push_str("</config:config-item-map-named>");
    }
    xml.push_str("<config:config-item config:name=\"ActiveTable\" config:type=\"string\">");
    push_text(&mut xml, active);
    xml.push_str(
        "</config:config-item></config:config-item-map-entry></config:config-item-map-indexed>\
         </config:config-item-set></office:settings></office:document-settings>",
    );
    write(xml.as_bytes())
}

/// Appends the entry of the Sheet `name` in the map `Tables` of a view, with
/// its frozen rows and columns; `declared` is what declares the prefix, if
/// what is around the entry may not.
pub(super) fn push_panes(
    xml: &mut String,
    declared: &str,
    name: &str,
    FrozenPanes { rows, columns }: FrozenPanes,
) {
    let _ = write!(
        xml,
        "<config:config-item-map-entry{declared} config:name=\""
    );
    push_attribute(xml, name);
    xml.push_str("\">");
    for (split, count) in [("Horizontal", u32::from(columns)), ("Vertical", rows)] {
        if count > 0 {
            let _ = write!(
                xml,
                "<config:config-item config:name=\"{split}SplitMode\" config:type=\"short\">{FROZEN}</config:config-item>\
                 <config:config-item config:name=\"{split}SplitPosition\" config:type=\"int\">{count}</config:config-item>"
            );
        }
    }
    xml.push_str("</config:config-item-map-entry>");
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
    read(zip, budget, |xml, text, charge, budget| {
        let found = parse_active(xml, text, charge, budget)?;
        Ok(found.then(|| find_sheet(sheets, SheetSelector::Name(text)).unwrap_or(0)))
    })
}

/// The frozen rows and columns of the Sheet `name` in the first view, the
/// only one that `LibreOffice` opens; none without them or when the part is
/// broken (spec §9.3).
///
/// # Errors
///
/// Those of [`active_sheet`].
// shortcut: it reads the part again for each Sheet; keep the panes of all of
// them, in the budget, if Workbooks of thousands of Sheets turn out slow.
pub(super) fn frozen_panes<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    name: &str,
    budget: &mut MemoryBudget,
) -> Result<FrozenPanes> {
    read(zip, budget, |xml, text, charge, budget| {
        parse_panes(xml, name, text, charge, budget)
    })
}

/// What `parse` finds in the part, with a text to fill in the budget; the
/// default if it finds nothing or the part is missing or broken.
fn read<R: Read + Seek, T: Default>(
    zip: &mut ZipSource<R>,
    budget: &mut MemoryBudget,
    parse: impl FnOnce(
        &mut XmlReader<BufReader<crate::zip_source::ZipEntry<R>>>,
        &mut String,
        &mut Charge,
        &mut MemoryBudget,
    ) -> Result<Option<T>>,
) -> Result<T> {
    let found = match zip.entry(SETTINGS) {
        Ok(Some(entry)) => {
            let mut xml = XmlReader::new(BufReader::new(entry), SETTINGS);
            let mut text = String::new();
            let mut charge = Charge::default();
            let found = parse(&mut xml, &mut text, &mut charge, budget);
            charge.clear(budget);
            xml.release(budget);
            found
        }
        Ok(None) => Ok(None),
        Err(error) => Err(error),
    };
    match found {
        Err(error) if error.kind() != ErrorKind::Corrupt => Err(error),
        found => Ok(found.ok().flatten().unwrap_or_default()),
    }
}

/// Where a parser is: the views are the children of the element at depth 4,
/// their list, and their children hold the items.
#[derive(Default)]
struct Place {
    depth: usize,
    /// Whether the element open at depth 3 is the set of the view, and the
    /// one at depth 4 its list of views.
    in_set: bool,
    in_views: bool,
}

impl Place {
    /// Enters `element` and gives its depth.
    fn enter(&mut self, element: &Element<'_>) -> Result<usize> {
        self.depth += 1;
        match self.depth {
            // The prefix of the name is the application's own.
            3 => {
                self.in_set = is_named(element, "config-item-set", |name| {
                    name.rsplit(':').next() == Some("view-settings")
                })?;
            }
            4 => {
                self.in_views = self.in_set
                    && is_named(element, "config-item-map-indexed", |name| name == "Views")?;
            }
            _ => {}
        }
        Ok(self.depth)
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
}

/// Reads into `name` the `ActiveTable` of the first view that has one:
/// `false` without it.
fn parse_active<B: BufRead>(
    xml: &mut XmlReader<B>,
    name: &mut String,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let mut place = Place::default();
    let mut in_item = false;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                if place.enter(&element)? == 6 && place.in_views {
                    in_item = is_named(&element, "config-item", |name| name == "ActiveTable")?;
                }
            }
            XmlEvent::Text(piece) if in_item => charge.push_str(name, &piece, budget)?,
            XmlEvent::End if in_item && place.depth == 6 => return Ok(true),
            XmlEvent::End => place.leave(),
            XmlEvent::Eof => return Ok(false),
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
}

/// The items of a Sheet that hold its frozen panes.
const PANE_ITEMS: [&str; 4] = [
    "HorizontalSplitMode",
    "HorizontalSplitPosition",
    "VerticalSplitMode",
    "VerticalSplitPosition",
];

/// The frozen rows and columns of the Sheet `sheet` in the first view, with
/// the text of each item in `text`; none without them.
fn parse_panes<B: BufRead>(
    xml: &mut XmlReader<B>,
    sheet: &str,
    text: &mut String,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Option<FrozenPanes>> {
    let mut place = Place::default();
    let mut in_tables = false;
    // Of the open entry: whether it is of this Sheet, and by its exact name.
    let mut exact = None;
    // Spec §6: an entry equal regardless of case counts only without one of
    // the exact name, as in select_sheet.
    let mut fallback = None;
    // The place among the items of the one that is open.
    let mut item = None;
    let mut frozen = [false; 2];
    let mut positions = [0_u32; 2];
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => match place.enter(&element)? {
                6 if place.in_views => {
                    in_tables =
                        is_named(&element, "config-item-map-named", |name| name == "Tables")?;
                }
                7 if in_tables => {
                    let entry = "config-item-map-entry";
                    exact = if is_named(&element, entry, |name| name == sheet)? {
                        Some(true)
                    } else {
                        let other = fallback.is_none()
                            && is_named(&element, entry, |name| same_caseless(name, sheet))?;
                        other.then_some(false)
                    };
                    if exact.is_some() {
                        frozen = [false; 2];
                        positions = [0; 2];
                    }
                }
                8 if exact.is_some() => {
                    text.clear();
                    for (at, name) in PANE_ITEMS.iter().enumerate() {
                        if is_named(&element, "config-item", |found| found == *name)? {
                            item = Some(at);
                        }
                    }
                }
                _ => {}
            },
            XmlEvent::Text(piece) if item.is_some() => charge.push_str(text, &piece, budget)?,
            XmlEvent::End => {
                match place.depth {
                    8 => match item.take() {
                        Some(at) if at % 2 == 0 => frozen[at / 2] = text == FROZEN,
                        Some(at) => positions[at / 2] = text.parse().unwrap_or(0),
                        None => {}
                    },
                    7 if exact.is_some() => {
                        let split = |at: usize, last: u32| {
                            Some(positions[at]).filter(|&split| frozen[at] && split <= last)
                        };
                        let columns = split(0, u32::from(MAX_COLUMN)).unwrap_or(0);
                        let rows = split(1, MAX_ROW).unwrap_or(0);
                        let panes = Some(FrozenPanes {
                            rows,
                            columns: u16::try_from(columns).unwrap_or(0),
                        });
                        if exact.take() == Some(true) {
                            return Ok(panes);
                        }
                        fallback = panes;
                    }
                    6 => in_tables = false,
                    5 if place.in_views => return Ok(fallback),
                    _ => {}
                }
                place.leave();
            }
            XmlEvent::Eof => return Ok(None),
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
