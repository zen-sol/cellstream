//! The Shared Strings Table of an edited xlsx (spec §9.6): the new Strings go
//! after those that the file has, and the text of a changed Cell that no other
//! Cell uses is emptied where it is, so that the other indices do not move.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use super::edit_styles::CellFormats;
use super::package::{CHUNK, MAIN_NS};
use super::sheet::parse_reference;
use super::sst::{push_si, rich_si};
use super::styles::Styles;
use super::stylesheet::Stylesheet;
use super::{broken, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::{Font, Location, Result, RichText, Style};

/// Estimated bytes of one entry of a map of the strings.
const ENTRY_ESTIMATE: usize = 4 * size_of::<(String, u32)>();

/// The text that a changed Cell takes.
#[derive(Debug, Clone)]
pub(super) enum Text {
    Plain(String),
    Rich(RichText),
}

impl Text {
    /// The bytes it takes in the Memory Budget.
    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Plain(text) => text.len(),
            Self::Rich(rich) => rich.runs().iter().fold(rich.text().len(), |bytes, run| {
                let name = run.font.as_ref().and_then(|font| font.name.as_ref());
                bytes + size_of_val(run) + run.text.len() + name.map_or(0, String::len)
            }),
        }
    }
}

/// What the runs of the new Rich Texts take from the file: the Font of each
/// Cell and the Normal font (spec §9.1).
pub(super) struct RichFonts {
    styles: Vec<Style>,
    cell: Font,
    normal: Styles,
}

impl RichFonts {
    pub(super) fn new(sheet: Stylesheet) -> Result<Self> {
        Ok(Self {
            normal: Styles::new().with_normal(&sheet.run_fonts.normal)?,
            cell: sheet.run_fonts.cell,
            styles: sheet.styles,
        })
    }

    /// The whole Font of a Cell that had the cell format `own` and takes what
    /// `set` says.
    pub(super) fn of(&self, own: usize, set: Option<&Font>) -> Font {
        let own = self.styles.get(own).map(|style| &style.font);
        let own = Font::of_cell(own, &self.cell);
        match set {
            Some(set) => set.over(&own),
            None => own,
        }
    }
}

/// A set of indices of the table, one bit for each.
#[derive(Default)]
struct Bits(BTreeMap<u32, u64>);

impl Bits {
    fn insert(&mut self, index: u32, budget: &mut MemoryBudget) -> Result<()> {
        if !self.0.contains_key(&(index / 64)) {
            // Stays in the budget until the Editor closes.
            budget.reserve(2 * size_of::<(u32, u64)>())?;
        }
        *self.0.entry(index / 64).or_default() |= 1 << (index % 64);
        Ok(())
    }

    fn page(&self, page: u32) -> u64 {
        self.0.get(&page).copied().unwrap_or(0)
    }

    fn contains(&self, index: u32) -> bool {
        self.page(index / 64) & (1 << (index % 64)) != 0
    }
}

/// What a save does to the table.
#[derive(Default)]
pub(super) struct Strings {
    /// The entries the table has, 0 when no new one is added.
    existing: u32,
    /// Whether any new entry may be added.
    adding: bool,
    /// The new entries: the index of each `<si>`, without prefix.
    added: BTreeMap<String, u32>,
    /// The entries that a Cell kept as it was uses.
    used: Bits,
    /// The entries that a changed Cell used.
    dropped: Bits,
}

impl Strings {
    /// For a save that adds new entries after the `existing` ones.
    pub(super) fn adding(existing: u32) -> Self {
        Self {
            existing,
            adding: true,
            ..Self::default()
        }
    }

    /// The index of `text` in a Cell that had the cell format `own` and takes
    /// the Font `set`, added if no other changed Cell has the same entry.
    pub(super) fn index(
        &mut self,
        text: &Text,
        fonts: Option<&RichFonts>,
        (own, set): (usize, Option<&Font>),
        budget: &mut MemoryBudget,
    ) -> Result<u32> {
        let si = match (text, fonts) {
            (Text::Rich(rich), Some(fonts)) => rich_si(rich, &fonts.of(own, set), &fonts.normal)?,
            (Text::Rich(rich), None) => plain_si(rich.text()),
            (Text::Plain(text), _) => plain_si(text),
        };
        if let Some(&index) = self.added.get(&si) {
            return Ok(index);
        }
        budget.reserve(si.len() + ENTRY_ESTIMATE)?;
        let index = self.total();
        self.added.insert(si, index);
        Ok(index)
    }

    /// The entries of the table after the save, if new ones are added.
    fn total(&self) -> u32 {
        let added = u32::try_from(self.added.len()).unwrap_or(u32::MAX);
        self.existing.saturating_add(added)
    }

    /// Whether the text of the entry `index` goes.
    fn emptied(&self, index: u32) -> bool {
        self.dropped.contains(index) && !self.used.contains(index)
    }

    /// Whether any text goes.
    pub(super) fn any_emptied(&self) -> bool {
        let dropped = self.dropped.0.iter();
        dropped
            .into_iter()
            .any(|(&page, &bits)| bits & !self.used.page(page) != 0)
    }

    /// Whether the Sheets without changes have to be read too: for a text that
    /// may go, or for a Cell that points past a table which takes new entries.
    pub(super) fn needs_scan(&self) -> bool {
        self.adding || self.any_emptied()
    }

    /// Whether the table has to be written anew.
    pub(super) fn changes_table(&self) -> bool {
        !self.added.is_empty() || self.any_emptied()
    }

    /// Writes to the entry `name` of `zip` the table read by `xml`, with what
    /// the changed Cells did to it.
    pub(super) fn write<B: BufRead, W: Write>(
        &self,
        xml: XmlReader<B, true>,
        zip: &mut ZipArchive<W>,
        name: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut added: Vec<_> = self.added.iter().map(|(si, &i)| (i, si.as_str())).collect();
        added.sort_unstable();
        let added: Vec<&str> = added.into_iter().map(|(_, si)| si).collect();
        let total = self.total().to_string();
        let unique = [("uniqueCount", total.as_str())];
        let set: &[_] = if added.is_empty() { &[] } else { &unique };
        let mut next = 0_u32;
        let root = Root {
            is: (MAIN_NS, "sst"),
            // Not known without reading every Sheet, and optional.
            drop: &["count"],
            set,
            add: &added,
        };
        edit_root(xml, zip, name, &root, budget, |element| {
            if !element.is(MAIN_NS, "si") {
                return Ok(None);
            }
            let index = next;
            next = next.saturating_add(1);
            let goes = self.emptied(index) && !element.is_self_closing();
            Ok(goes.then(|| "<si><t></t></si>".to_owned()))
        })
    }
}

/// The `<si>` element of `text`.
fn plain_si(text: &str) -> String {
    let mut si = String::new();
    push_si(&mut si, text);
    si
}

/// The entries of the table read by `xml`, as the Reader counts them.
pub(super) fn count_entries<B: BufRead>(
    mut xml: XmlReader<B>,
    name: &str,
    budget: &mut MemoryBudget,
) -> Result<u32> {
    let (mut depth, mut count) = (0_usize, 0_u32);
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 1 && !element.is(MAIN_NS, "sst") {
                    return Err(corrupt(name, "the root is not sst"));
                }
                if depth == 2 && element.is(MAIN_NS, "si") {
                    count = count.saturating_add(1);
                }
            }
            XmlEvent::End => depth = depth.saturating_sub(1),
            XmlEvent::Eof => break,
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
    xml.release(budget);
    Ok(count)
}

/// A `t="s"` Cell of a Sheet part while it is read.
pub(super) struct SharedCell {
    /// Whether the changes replace it.
    dropped: bool,
    /// Inside its `<v>`.
    pub(super) in_v: bool,
    index: String,
    charge: Charge,
}

impl SharedCell {
    /// The Cell that `element` starts, if its Value is in the table.
    pub(super) fn of(element: &Element<'_>, dropped: bool) -> Result<Option<Self>> {
        let shared = element.attribute(None, "t")?.as_deref() == Some("s");
        Ok(shared.then(|| Self {
            dropped,
            in_v: false,
            index: String::new(),
            charge: Charge::default(),
        }))
    }

    /// Reads a piece of the text of the Cell.
    pub(super) fn text(&mut self, piece: &str, budget: &mut MemoryBudget) -> Result<()> {
        if self.in_v {
            self.charge.push_str(&mut self.index, piece, budget)?;
        }
        Ok(())
    }

    /// Ends the Cell, at `at`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a Cell kept as it
    /// is that points past a table which takes new entries: it would show one
    /// of them.
    pub(super) fn end(
        mut self,
        strings: &mut Strings,
        at: impl FnOnce() -> Location,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        // As the Reader, which gives `Corrupt` for an index it cannot read.
        let index = self.index.trim().parse::<u32>().ok();
        self.charge.clear(budget);
        match index {
            Some(index) if self.dropped => strings.dropped.insert(index, budget),
            Some(index) if strings.adding && index >= strings.existing => {
                Err(broken("the Cell points past the Shared Strings Table").with_location(at()))
            }
            Some(index) => strings.used.insert(index, budget),
            None => Ok(()),
        }
    }
}

/// Marks in `strings` the entries that the Sheet part read by `xml` uses, of a
/// Sheet `sheet` without changes, and in `formats` a cell format that it does
/// not have.
pub(super) fn mark_used<B: BufRead>(
    mut xml: XmlReader<B>,
    sheet: &str,
    strings: &mut Strings,
    formats: &mut CellFormats,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let location = |at: Option<(u32, u32)>| {
        let location = Location::default().with_sheet(sheet);
        match at {
            Some((row, column)) => {
                let location = location.with_row(row);
                match u16::try_from(column) {
                    Ok(column) => location.with_column(column),
                    Err(_) => location,
                }
            }
            None => location,
        }
    };
    let mut depth = 0_usize;
    let (mut in_data, mut in_row) = (false, false);
    let mut cell: Option<SharedCell> = None;
    let mut at = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    2 => in_data = element.is(MAIN_NS, "sheetData"),
                    3 => {
                        in_row = in_data && element.is(MAIN_NS, "row");
                        if in_row {
                            formats.note(&element, "s", || location(None))?;
                        } else if element.is(MAIN_NS, "col") {
                            formats.note(&element, "style", || location(None))?;
                        }
                    }
                    4 if in_row && element.is(MAIN_NS, "c") => {
                        cell = SharedCell::of(&element, false)?;
                        at = element
                            .attribute(None, "r")?
                            .and_then(|r| parse_reference(r.trim()));
                        formats.note(&element, "s", || location(at))?;
                    }
                    5 => {
                        if let Some(cell) = &mut cell {
                            cell.in_v = element.is(MAIN_NS, "v");
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(piece) => {
                if let Some(cell) = &mut cell {
                    cell.text(&piece, budget)?;
                }
            }
            XmlEvent::End => {
                if depth == 5
                    && let Some(cell) = &mut cell
                {
                    cell.in_v = false;
                }
                if depth == 4
                    && let Some(cell) = cell.take()
                {
                    cell.end(strings, || location(at), budget)?;
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => break,
            XmlEvent::Other => {}
        }
    }
    xml.release(budget);
    Ok(())
}

/// What changes under the root of a part.
pub(super) struct Root<'a> {
    /// The namespace and the local name the root has to have.
    pub(super) is: (&'a str, &'a str),
    /// The attributes of the root that go.
    pub(super) drop: &'a [&'a str],
    /// The attributes of the root that take a value.
    pub(super) set: &'a [(&'a str, &'a str)],
    /// The new children, without prefix: they take that of the root and go at
    /// its end, before an `extLst`.
    pub(super) add: &'a [&'a str],
}

/// Writes to the entry `name` of `zip` the part read by `xml` with the changes
/// of `root`; `replace` gives what takes the place of a child of the root,
/// `None` to keep it.
pub(super) fn edit_root<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    root: &Root<'_>,
    budget: &mut MemoryBudget,
    mut replace: impl FnMut(&Element<'_>) -> Result<Option<String>>,
) -> Result<()> {
    zip.start_entry(name)?;
    let mut out = Vec::with_capacity(CHUNK);
    let mut depth = 0_usize;
    let mut prefix = String::new();
    // The end tag that an empty root needs.
    let mut end = None;
    let (mut added, mut skipping) = (false, false);
    loop {
        if out.len() >= CHUNK {
            zip.write(&out)?;
            out.clear();
        }
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 1 {
                    if !element.is(root.is.0, root.is.1) {
                        let why = format!("the root is not {}", root.is.1);
                        return Err(corrupt(name, &why));
                    }
                    let own = element.name().strip_suffix(root.is.1);
                    own.unwrap_or_default().clone_into(&mut prefix);
                    let empty = element.is_self_closing();
                    end = empty.then(|| format!("</{}>", element.name()));
                    let tag = element.start_tag(root.drop, root.set)?;
                    out.extend_from_slice(tag.as_bytes());
                    continue;
                }
                if depth == 2 {
                    if !added && element.is(MAIN_NS, "extLst") {
                        push_prefixed(&mut out, root.add, &prefix);
                        added = true;
                    }
                    if let Some(new) = replace(&element)? {
                        push_prefixed(&mut out, &[&new], &prefix);
                        skipping = true;
                    }
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if closed == 1 {
                    if !added {
                        push_prefixed(&mut out, root.add, &prefix);
                        added = true;
                    }
                    if let Some(end) = end.take() {
                        out.extend_from_slice(end.as_bytes());
                        continue;
                    }
                }
                if closed == 2 && std::mem::take(&mut skipping) {
                    continue;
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
    zip.write(&out)
}

/// Appends `elements` with `prefix` before the name of each tag: their text
/// and values hold no `<`.
pub(super) fn push_prefixed(out: &mut Vec<u8>, elements: &[&str], prefix: &str) {
    for element in elements {
        for (at, piece) in element.split('<').enumerate() {
            if at > 0 {
                out.push(b'<');
                let (slash, piece) = match piece.strip_prefix('/') {
                    Some(piece) => ("/", piece),
                    None => ("", piece),
                };
                for part in [slash, prefix, piece] {
                    out.extend_from_slice(part.as_bytes());
                }
            } else {
                out.extend_from_slice(piece.as_bytes());
            }
        }
    }
}
