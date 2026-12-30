//! The Sheets that an Editor adds to an ods (spec §9.6). Before the other
//! changes, `content.xml` receives their empty tables, and `styles.xml` and
//! `settings.xml` what their options ask for: the rest of `save` then meets
//! them as those of the file.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{BufRead, Write};

use super::page_layout;
use super::settings::push_panes;
use super::{CONFIG_NS, CONTENT, FO_NS, OFFICE_NS, STYLE_NS, TABLE_NS, corrupt};
use crate::columns::FrozenPanes;
use crate::memory::{Charge, MemoryBudget};
use crate::xml::{push_attribute, push_text};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::CHUNK;
use crate::{Error, Location, PageOrientation, Result};

/// A Sheet to add.
pub(super) struct NewSheet {
    pub(super) name: String,
    pub(super) hidden: bool,
    pub(super) orientation: Option<PageOrientation>,
    pub(super) panes: FrozenPanes,
}

/// What goes where [`splice`] is.
#[derive(Default)]
struct Put {
    /// Before the element, or before the end of the one that closes.
    text: String,
    /// The element and all it has go.
    drop: bool,
}

impl From<String> for Put {
    fn from(text: String) -> Self {
        Self { text, drop: false }
    }
}

/// Copies to `out` the part read by `xml`. `at` is asked at the start of each
/// element, with it, and at its end, without, both with its depth from 1.
fn splice<B: BufRead>(
    mut xml: XmlReader<B, true>,
    out: &mut impl Write,
    budget: &mut MemoryBudget,
    mut at: impl FnMut(usize, Option<&Element<'_>>, &mut MemoryBudget) -> Result<Put>,
) -> Result<()> {
    let failed = |error| Error::io("cannot write a temporary file", error);
    let mut bytes = Vec::with_capacity(CHUNK);
    let mut depth = 0_usize;
    // The depth of the element being dropped, and of the one without content
    // whose end is written already.
    let (mut dropped, mut written) = (None, None);
    loop {
        if bytes.len() >= CHUNK {
            out.write_all(&bytes).map_err(failed)?;
            bytes.clear();
        }
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if dropped.is_some() {
                    continue;
                }
                let put = at(depth, Some(&element), budget)?;
                bytes.extend_from_slice(put.text.as_bytes());
                if put.drop {
                    dropped = Some(depth);
                    continue;
                }
                if element.is_self_closing() {
                    let inside = at(depth, None, budget)?.text;
                    written = Some(depth);
                    if !inside.is_empty() {
                        bytes.extend_from_slice(element.start_tag(&[], &[])?.as_bytes());
                        bytes.extend_from_slice(inside.as_bytes());
                        let end = format!("</{}>", element.name());
                        bytes.extend_from_slice(end.as_bytes());
                        continue;
                    }
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if let Some(from) = dropped {
                    if closed == from {
                        dropped = None;
                    }
                    continue;
                }
                if written.take_if(|&mut at| at == closed).is_none() {
                    bytes.extend_from_slice(at(closed, None, budget)?.text.as_bytes());
                }
            }
            XmlEvent::Eof => {
                bytes.extend_from_slice(xml.raw());
                break;
            }
            XmlEvent::Text(_) | XmlEvent::Other => {
                if dropped.is_some() {
                    continue;
                }
            }
        }
        bytes.extend_from_slice(xml.raw());
    }
    xml.release(budget);
    out.write_all(&bytes).map_err(failed)
}

/// The names that the part has of one thing, to give a new one.
#[derive(Default)]
struct Names {
    taken: BTreeSet<String>,
    charge: Charge,
}

impl Names {
    fn take(&mut self, element: &Element<'_>, budget: &mut MemoryBudget) -> Result<()> {
        if let Some(name) = element.attribute(Some(STYLE_NS), "name")? {
            self.charge.add(budget, name.len())?;
            self.taken.insert(name.into_owned());
        }
        Ok(())
    }

    /// The first of `stem1`, `stem2`, ... that is free, which it takes.
    fn new_name(&mut self, stem: &str) -> String {
        let mut n = 1_usize;
        loop {
            let name = format!("{stem}{n}");
            if self.taken.insert(name.clone()) {
                return name;
            }
            n += 1;
        }
    }
}

/// `styles.xml` with a master page and its page layout for each Sheet of
/// `sheets` with an orientation, and the names of the master pages, one for
/// each Sheet.
pub(super) fn styles<B: BufRead>(
    xml: XmlReader<B, true>,
    out: &mut impl Write,
    sheets: &[NewSheet],
    budget: &mut MemoryBudget,
) -> Result<Vec<Option<String>>> {
    let wanted = || sheets.iter().filter_map(|sheet| sheet.orientation);
    let declared = format!("xmlns:office=\"{OFFICE_NS}\" xmlns:style=\"{STYLE_NS}\"");
    let (mut masters, mut layouts) = (Names::default(), Names::default());
    let mut layout_names: Vec<String> = Vec::new();
    let mut master_names = vec![None; sheets.len()];
    let (mut has_layouts, mut has_masters) = (false, false);
    // The list open at depth 2.
    let mut list = "";
    splice(xml, out, budget, |depth, element, budget| {
        let new_layouts = |layout_names: &mut Vec<String>, layouts: &mut Names| {
            let mut xml = String::new();
            for orientation in wanted() {
                let name = layouts.new_name("layout-new");
                let declared = format!(" {declared} xmlns:fo=\"{FO_NS}\"");
                xml.push_str(&page_layout::layout(&name, orientation, &declared));
                layout_names.push(name);
            }
            xml
        };
        let mut new_masters = |layout_names: &[String], masters: &mut Names| {
            let mut xml = String::new();
            let mut layouts = layout_names.iter();
            for (sheet, given) in sheets.iter().zip(&mut master_names) {
                if sheet.orientation.is_none() {
                    continue;
                }
                let name = masters.new_name("page-new");
                let layout = layouts.next().map_or("", String::as_str);
                let _ = write!(
                    xml,
                    "<style:master-page {declared} style:name=\"{name}\" \
                     style:page-layout-name=\"{layout}\"/>"
                );
                *given = Some(name);
            }
            xml
        };
        let mut put = String::new();
        match (depth, element) {
            (2, Some(element)) => {
                list = if element.is(OFFICE_NS, "automatic-styles") {
                    has_layouts = true;
                    "layouts"
                } else if element.is(OFFICE_NS, "master-styles") {
                    has_masters = true;
                    if !has_layouts {
                        has_layouts = true;
                        let new = new_layouts(&mut layout_names, &mut layouts);
                        put = format!(
                            "<office:automatic-styles {declared}>{new}</office:automatic-styles>"
                        );
                    }
                    "masters"
                } else {
                    ""
                };
            }
            (3, Some(element)) if list == "layouts" => layouts.take(element, budget)?,
            (3, Some(element)) if list == "masters" => masters.take(element, budget)?,
            (2, None) if list == "layouts" => put = new_layouts(&mut layout_names, &mut layouts),
            (2, None) if list == "masters" => put = new_masters(&layout_names, &mut masters),
            (1, None) => {
                if !has_layouts {
                    let new = new_layouts(&mut layout_names, &mut layouts);
                    let _ = write!(
                        put,
                        "<office:automatic-styles {declared}>{new}</office:automatic-styles>"
                    );
                }
                if !has_masters {
                    let new = new_masters(&layout_names, &mut masters);
                    let _ = write!(
                        put,
                        "<office:master-styles {declared}>{new}</office:master-styles>"
                    );
                }
            }
            _ => {}
        }
        Ok(put.into())
    })?;
    masters.charge.clear(budget);
    layouts.charge.clear(budget);
    Ok(master_names)
}

/// The tables that come after the sheets, ODF 1.4 Part 3 §9.1.
const AFTER_TABLES: [&str; 5] = [
    "named-expressions",
    "database-ranges",
    "data-pilot-tables",
    "consolidation",
    "dde-links",
];

/// `content.xml` with an empty table for each of `sheets`, after those that
/// it has, and their table styles; `masters` are the names of the master
/// pages, one for each Sheet.
pub(super) fn content<B: BufRead>(
    xml: XmlReader<B, true>,
    out: &mut impl Write,
    sheets: &[NewSheet],
    masters: &[Option<String>],
    budget: &mut MemoryBudget,
) -> Result<()> {
    let declared = format!("xmlns:office=\"{OFFICE_NS}\"");
    let style = format!("xmlns:style=\"{STYLE_NS}\"");
    let mut names = Names::default();
    let mut given: Vec<String> = Vec::new();
    let new_styles = |names: &mut Names, given: &mut Vec<String>| {
        let mut xml = String::new();
        for (at, sheet) in sheets.iter().enumerate() {
            let name = names.new_name("table-new");
            let _ = write!(
                xml,
                "<style:style {style} style:name=\"{name}\" style:family=\"table\""
            );
            if let Some(Some(master)) = masters.get(at) {
                let _ = write!(xml, " style:master-page-name=\"{master}\"");
            }
            let _ = write!(
                xml,
                "><style:table-properties table:display=\"{}\" \
                 xmlns:table=\"{TABLE_NS}\"/></style:style>",
                !sheet.hidden
            );
            given.push(name);
        }
        xml
    };
    let tables = |given: &[String]| {
        let mut xml = String::new();
        for (sheet, style) in sheets.iter().zip(given) {
            let _ = write!(xml, "<table:table xmlns:table=\"{TABLE_NS}\" table:name=\"");
            push_attribute(&mut xml, &sheet.name);
            let _ = write!(
                xml,
                "\" table:style-name=\"{style}\">\
                 <table:table-column table:number-columns-repeated=\"16384\"/>\
                 <table:table-row><table:table-cell/></table:table-row></table:table>"
            );
        }
        xml
    };
    let (mut has_styles, mut has_tables) = (false, false);
    let (mut in_styles, mut in_body, mut in_spreadsheet) = (false, false, false);
    splice(xml, out, budget, |depth, element, budget| {
        let mut put = String::new();
        match (depth, element) {
            (2, Some(element)) => {
                in_styles = element.is(OFFICE_NS, "automatic-styles");
                in_body = element.is(OFFICE_NS, "body");
                has_styles |= in_styles;
                if in_body && !has_styles {
                    has_styles = true;
                    let new = new_styles(&mut names, &mut given);
                    put = format!(
                        "<office:automatic-styles {declared}>{new}</office:automatic-styles>"
                    );
                }
            }
            (3, Some(element)) if in_styles => names.take(element, budget)?,
            (3, Some(element)) => {
                in_spreadsheet = in_body && element.is(OFFICE_NS, "spreadsheet");
            }
            (4, Some(element)) if in_spreadsheet && !has_tables => {
                if AFTER_TABLES.iter().any(|name| element.is(TABLE_NS, name)) {
                    has_tables = true;
                    put = tables(&given);
                }
            }
            (3, None) if in_spreadsheet => {
                in_spreadsheet = false;
                if !has_tables {
                    has_tables = true;
                    put = tables(&given);
                }
            }
            (2, None) if in_styles => {
                in_styles = false;
                put = new_styles(&mut names, &mut given);
            }
            _ => {}
        }
        Ok(put.into())
    })?;
    names.charge.clear(budget);
    if has_tables {
        return Ok(());
    }
    let why = "content.xml has no spreadsheet";
    Err(corrupt(Location::in_part(CONTENT), why))
}

/// The levels of `settings.xml` down to the first view, by depth from 2:
/// the start and the end of the element to add where one is missing.
fn view_level(depth: usize) -> (String, &'static str) {
    let declared = format!(
        "xmlns:office=\"{OFFICE_NS}\" xmlns:config=\"{CONFIG_NS}\" \
         xmlns:ooo=\"http://openoffice.org/2004/office\""
    );
    match depth {
        2 => (
            format!("<office:settings {declared}>"),
            "</office:settings>",
        ),
        3 => (
            format!("<config:config-item-set {declared} config:name=\"ooo:view-settings\">"),
            "</config:config-item-set>",
        ),
        4 => (
            format!("<config:config-item-map-indexed {declared} config:name=\"Views\">"),
            "</config:config-item-map-indexed>",
        ),
        _ => (
            format!(
                "<config:config-item-map-entry {declared}><config:config-item \
                 config:name=\"ViewId\" config:type=\"string\">view1</config:config-item>"
            ),
            "</config:config-item-map-entry>",
        ),
    }
}

/// Whether `element` is the one of the path to the first view at `depth`.
fn on_path(element: &Element<'_>, depth: usize) -> Result<bool> {
    Ok(match depth {
        1 => element.is(OFFICE_NS, "document-settings"),
        2 => element.is(OFFICE_NS, "settings"),
        // The prefix of the name is the application's own.
        3 => config_name(element, "config-item-set")?
            .is_some_and(|name| name.rsplit(':').next() == Some("view-settings")),
        4 => config_name(element, "config-item-map-indexed")?.as_deref() == Some("Views"),
        _ => element.is(CONFIG_NS, "config-item-map-entry"),
    })
}

/// The `config:name` of `element` if it is the `config:` element `local`.
fn config_name(element: &Element<'_>, local: &str) -> Result<Option<String>> {
    if !element.is(CONFIG_NS, local) {
        return Ok(None);
    }
    let name = element.attribute(Some(CONFIG_NS), "name")?;
    Ok(name.map(std::borrow::Cow::into_owned))
}

/// `settings.xml` whose first view has the frozen rows and columns of
/// `sheets`, and nothing of another Sheet with one of their names, and opens
/// on the Sheet `active`, if given.
pub(super) fn settings<B: BufRead>(
    xml: XmlReader<B, true>,
    out: &mut impl Write,
    sheets: &[NewSheet],
    active: Option<&str>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let declared = format!("xmlns:config=\"{CONFIG_NS}\"");
    let entries = || {
        let mut xml = String::new();
        for sheet in sheets {
            if sheet.panes != FrozenPanes::default() {
                push_panes(&mut xml, &format!(" {declared}"), &sheet.name, sheet.panes);
            }
        }
        xml
    };
    let item = || {
        let mut xml = format!(
            "<config:config-item {declared} config:name=\"ActiveTable\" config:type=\"string\">"
        );
        push_text(&mut xml, active.unwrap_or_default());
        xml + "</config:config-item>"
    };
    let map = |entries: String| {
        format!(
            "<config:config-item-map-named {declared} config:name=\"Tables\">\
             {entries}</config:config-item-map-named>"
        )
    };
    // How deep the path to the first view is found and open.
    let mut on = 0_usize;
    let mut done = false;
    // Of the first view: whether it has `ActiveTable` and `Tables`, and
    // whether `Tables` is open.
    let (mut has_item, mut has_map, mut in_map) = (false, false, false);
    splice(xml, out, budget, |depth, element, _| {
        let mut put = Put::default();
        if done {
            return Ok(put);
        }
        match element {
            Some(element) if depth == on + 1 && depth <= 5 => {
                if on_path(element, depth)? {
                    on = depth;
                }
            }
            Some(element) if on == 5 && depth == 6 => {
                if config_name(element, "config-item")?.as_deref() == Some("ActiveTable") {
                    has_item = true;
                    if active.is_some() {
                        put = Put {
                            text: item(),
                            drop: true,
                        };
                    }
                }
                in_map =
                    config_name(element, "config-item-map-named")?.as_deref() == Some("Tables");
                has_map |= in_map;
            }
            Some(element) if in_map && depth == 7 => {
                let name = config_name(element, "config-item-map-entry")?;
                put.drop = name.is_some_and(|name| {
                    let new =
                        |sheet: &NewSheet| crate::sheet_name::same_caseless(&sheet.name, &name);
                    sheets.iter().any(new)
                });
            }
            None if in_map && depth == 6 => {
                in_map = false;
                put.text = entries();
            }
            None if depth == on && depth == 5 => {
                if !has_map && !entries().is_empty() {
                    put.text = map(entries());
                }
                if !has_item && active.is_some() {
                    put.text.push_str(&item());
                }
                done = true;
            }
            None if depth == on => {
                let mut inside = if entries().is_empty() {
                    String::new()
                } else {
                    map(entries())
                };
                if active.is_some() {
                    inside.push_str(&item());
                }
                for level in (depth + 1..=5).rev() {
                    let (start, end) = view_level(level);
                    inside = start + &inside + end;
                }
                put.text = inside;
                done = true;
            }
            Some(_) | None => {}
        }
        Ok(put)
    })
}
