//! The Shared Strings Table of an edited xlsx (spec §9.6): the new Strings go
//! after those that the file has, and the text of a changed Cell that no other
//! Cell uses is emptied where it is, so that the other indices do not move.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use super::edit_styles::CellFormats;
use super::package::{CHUNK, MAIN_NS};
use super::sheet::parse_reference;
use super::sst::{SharedStrings, rich_si};
use super::styles::Styles;
use super::stylesheet::Stylesheet;
use super::{broken, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::temp::TempFile;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::{Font, Location, Result, RichText, Style};

/// The text that a changed Cell takes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Text {
    Plain(String),
    Rich(RichText),
}

impl Text {
    /// The bytes it takes in the Memory Budget.
    pub(crate) fn bytes(&self) -> usize {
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
    /// The new entries, without prefix, if any may be added: in a temporary
    /// file, as the added rows may have any number of them.
    added: Option<SharedStrings>,
    /// The entries that a Cell kept as it was uses.
    used: Bits,
    /// The entries that a changed Cell used.
    dropped: Bits,
}

impl Strings {
    /// For a save that adds new entries, kept in `file`, after the `existing`
    /// ones.
    pub(super) fn adding(existing: u32, file: TempFile) -> Self {
        Self {
            existing,
            added: Some(SharedStrings::new(file)),
            ..Self::default()
        }
    }

    /// The index of `text` in a Cell that had the cell format `own` and takes
    /// the Font `set`, added if the cache of the new entries (spec §10.2) does
    /// not have it.
    pub(super) fn index(
        &mut self,
        text: &Text,
        fonts: Option<&RichFonts>,
        (own, set): (usize, Option<&Font>),
        budget: &mut MemoryBudget,
    ) -> Result<u32> {
        let Some(added) = &mut self.added else {
            unreachable!("a save with a text adds entries");
        };
        let index = match (text, fonts) {
            (Text::Rich(rich), Some(fonts)) => {
                let si = rich_si(rich, &fonts.of(own, set), &fonts.normal)?;
                added.add_rich(&si, budget)?
            }
            (Text::Rich(rich), None) => added.add(rich.text(), budget)?,
            (Text::Plain(text), _) => added.add(text, budget)?,
        };
        Ok(self.existing.saturating_add(index))
    }

    /// Takes the entries that the Cells marked in `other` used.
    pub(super) fn drop_those_of(&mut self, other: Self) {
        for (page, bits) in other.dropped.0 {
            *self.dropped.0.entry(page).or_default() |= bits;
        }
    }

    /// The new entries, if there are any.
    fn new_entries(&self) -> Option<&SharedStrings> {
        self.added.as_ref().filter(|added| !added.is_empty())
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
        self.added.is_some() || self.any_emptied()
    }

    /// Whether the table has to be written anew.
    pub(super) fn changes_table(&self) -> bool {
        self.new_entries().is_some() || self.any_emptied()
    }

    /// Writes to the entry `name` of `zip` the table read by `xml`, with what
    /// the changed Cells did to it.
    pub(super) fn write<B: BufRead, W: Write>(
        &mut self,
        xml: XmlReader<B, true>,
        zip: &mut ZipArchive<W>,
        name: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if let Some(added) = &mut self.added {
            added.flush()?;
        }
        let added = self.new_entries();
        let total = added.map_or(0, SharedStrings::unique);
        let total = self.existing.saturating_add(total).to_string();
        let unique = [("uniqueCount", total.as_str())];
        let set: &[_] = if added.is_none() { &[] } else { &unique };
        let mut next = 0_u32;
        let root = Root {
            is: (MAIN_NS, "sst"),
            // Not known without reading every Sheet, and optional.
            drop: &["count"],
            set,
            add: added.map_or(Added::Elements(&[]), Added::Strings),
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
            Some(index) if strings.added.is_some() && index >= strings.existing => {
                Err(broken("the Cell points past the Shared Strings Table").with_location(at()))
            }
            Some(index) => strings.used.insert(index, budget),
            None => Ok(()),
        }
    }
}

/// Marks in `strings` the entries that the Sheet part read by `xml` uses, of a
/// Sheet `sheet` without changes, and in `formats` a cell format that it does
/// not have. Without `formats` the Sheet is a removed one, whose entries go if
/// no other one uses them.
pub(super) fn mark_used<B: BufRead>(
    mut xml: XmlReader<B>,
    sheet: &str,
    strings: &mut Strings,
    mut formats: Option<&mut CellFormats>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let goes = formats.is_none();
    let mut note = |element: &Element<'_>, name, at: &dyn Fn() -> Location| match &mut formats {
        Some(formats) => formats.note(element, name, at),
        None => Ok(()),
    };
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
                            note(&element, "s", &|| location(None))?;
                        } else if element.is(MAIN_NS, "col") {
                            note(&element, "style", &|| location(None))?;
                        }
                    }
                    4 if in_row && element.is(MAIN_NS, "c") => {
                        cell = SharedCell::of(&element, goes)?;
                        at = element
                            .attribute(None, "r")?
                            .and_then(|r| parse_reference(r.trim()));
                        note(&element, "s", &|| location(at))?;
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
pub(crate) struct Root<'a> {
    /// The namespace and the local name the root has to have.
    pub(crate) is: (&'a str, &'a str),
    /// The attributes of the root that go.
    pub(crate) drop: &'a [&'a str],
    /// The attributes of the root that take a value.
    pub(crate) set: &'a [(&'a str, &'a str)],
    /// The new children, without prefix: they take that of the root and go at
    /// its end, before an `extLst`.
    pub(crate) add: Added<'a>,
}

/// The new children of a root.
#[derive(Clone, Copy)]
pub(crate) enum Added<'a> {
    Elements(&'a [&'a str]),
    /// Elements written as they are, prefixes and namespaces included; what
    /// `replace` gives in such a part is not prefixed either.
    Verbatim(&'a str),
    /// The entries of a Shared Strings Table, flushed.
    Strings(&'a SharedStrings),
}

impl Added<'_> {
    /// Writes them with `prefix`, after what `out` holds.
    fn write<W: Write>(
        self,
        out: &mut Vec<u8>,
        zip: &mut ZipArchive<W>,
        prefix: &str,
    ) -> Result<()> {
        match self {
            Self::Elements(elements) => {
                push_prefixed(out, elements, prefix);
                Ok(())
            }
            Self::Verbatim(elements) => {
                out.extend_from_slice(elements.as_bytes());
                Ok(())
            }
            Self::Strings(strings) => {
                zip.write(out)?;
                out.clear();
                strings.copy_to(zip, prefix)
            }
        }
    }
}

/// Writes to the entry `name` of `zip` the part read by `xml` with the changes
/// of `root`; `replace` gives what takes the place of a child of the root,
/// `None` to keep it.
pub(crate) fn edit_root<B: BufRead, W: Write>(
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
                        root.add.write(&mut out, zip, &prefix)?;
                        added = true;
                    }
                    if let Some(new) = replace(&element)? {
                        let verbatim = matches!(root.add, Added::Verbatim(_));
                        let prefix = if verbatim { "" } else { &prefix };
                        push_prefixed(&mut out, &[&new], prefix);
                        skipping = true;
                    }
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if closed == 1 {
                    if !added {
                        root.add.write(&mut out, zip, &prefix)?;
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
