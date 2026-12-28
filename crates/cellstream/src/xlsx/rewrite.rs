//! The parts of an edited xlsx that are written anew, in one pass each: all
//! that no change touches comes out as it was (spec §9.6).

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use super::edit_strings::{RichFonts, SharedCell, Strings, Text};
use super::edit_styles::{self, CellFormats, Patch, RowStyles, StyleEdit};
use super::package::{CHUNK, MAIN_NS};
use super::sheet::parse_reference;
use super::{broken, corrupt};
use crate::error::column_name;
use crate::memory::{Charge, MemoryBudget};
use crate::number_text::number_text;
use crate::style::StyleRegistry;
use crate::xml_reader::{XmlEvent, XmlReader, xsd_boolean};
use crate::zip_archive::ZipArchive;
use crate::{Error, ErrorKind, Location, Result};

/// The new content of a Cell.
#[derive(Debug, Clone)]
pub(super) struct Change {
    pub(super) value: Written,
    /// For a date, the built-in Number Format it takes in a Cell whose own
    /// does not show it (spec §9.6).
    pub(super) date_format: Option<u16>,
}

/// The Value of a changed Cell, as its `<v>` holds it.
#[derive(Debug, Clone)]
pub(super) enum Written {
    /// No Value and no `<v>`: the Cell keeps only its Style.
    Empty,
    Number(f64),
    Bool(bool),
    Error(&'static str),
    /// A String or a Rich Text of the Shared Strings Table.
    Text(Text),
}

impl Change {
    /// The `t` of the Cell and the content of its `<v>`, if it has them, for a
    /// Cell that had the cell format `own` and takes `patch`.
    fn parts(
        &self,
        own: usize,
        patch: Option<Patch>,
        writing: &mut Writing,
        budget: &mut MemoryBudget,
    ) -> Result<(Option<&'static str>, Option<String>)> {
        Ok(match &self.value {
            Written::Empty => (None, None),
            Written::Number(number) => (None, Some(number_text(*number))),
            Written::Bool(value) => (Some("b"), Some(u8::from(*value).to_string())),
            Written::Error(code) => (Some("e"), Some((*code).to_owned())),
            Written::Text(text) => {
                let (own, set) = match patch {
                    Some(patch) => patch.over(own, writing.registry.as_ref()),
                    None => (own, None),
                };
                let font = (own, set.map(|style| &style.font));
                let fonts = writing.fonts.as_ref();
                let index = writing.strings.index(text, fonts, font, budget)?;
                (Some("s"), Some(index.to_string()))
            }
        })
    }

    /// Whether what the Cell takes depends on its cell format.
    fn needs_style(&self) -> bool {
        self.date_format.is_some() || matches!(self.value, Written::Text(Text::Rich(_)))
    }

    /// Whether it makes a Cell that is not there.
    fn creates(&self) -> bool {
        !matches!(self.value, Written::Empty)
    }
}

/// What the rewriting of the Sheets gathers for the parts written after them,
/// and what it takes from the file.
#[derive(Default)]
pub(super) struct Writing {
    pub(super) formats: CellFormats,
    pub(super) strings: Strings,
    pub(super) fonts: Option<RichFonts>,
    /// The Styles given to the Editor, if there are any.
    pub(super) registry: Option<StyleRegistry>,
    /// The ranges that take a Style or lose it, in the order given.
    pub(super) styles: Vec<StyleEdit>,
}

impl Writing {
    /// The cell format of a Cell that had `own`, after `patch` and with the
    /// date of `change`.
    fn format(
        &mut self,
        own: usize,
        patch: Option<Patch>,
        change: Option<&Change>,
        budget: &mut MemoryBudget,
    ) -> Result<usize> {
        let date = change.and_then(|change| change.date_format);
        self.formats
            .index(own, patch, date, self.registry.as_ref(), budget)
    }
}

/// The changed Cells by Sheet, row and column.
pub(super) type Changes = BTreeMap<(usize, u32, u32), Change>;

/// The changes of one Sheet while its part is written: each is taken out at
/// its Cell, or makes a new one if the part has passed its place.
struct SheetChanges<'a> {
    index: usize,
    changes: &'a mut Changes,
    writing: &'a mut Writing,
    /// The Styles that the Cells take.
    styles: RowStyles,
    /// The first and last row and column of the Cells that the changes may
    /// make.
    bounds: Option<[u32; 4]>,
    /// The first row that the part has not passed, and the first column in
    /// the current one.
    next: (u32, u32),
    /// The prefix of `sheetData`, which the new elements take.
    prefix: String,
    /// The column Styles of `<cols>`: the last column and the cell format by
    /// the first, 0-based.
    columns: BTreeMap<u32, (u32, usize)>,
    /// The cell format of the current row, if it has one.
    row_style: Option<usize>,
}

impl<'a> SheetChanges<'a> {
    fn new(index: usize, changes: &'a mut Changes, writing: &'a mut Writing) -> Self {
        let values = changes
            .range((index, 0, 0)..(index + 1, 0, 0))
            .filter(|(_, change)| change.creates())
            .map(|(&(_, row, column), _)| [row, column, row, column]);
        Self {
            index,
            bounds: values
                .chain(edit_styles::bounds(&writing.styles, index))
                .reduce(union),
            styles: RowStyles::new(&writing.styles, index),
            changes,
            writing,
            next: (0, 0),
            prefix: String::new(),
            columns: BTreeMap::new(),
            row_style: None,
        }
    }

    /// The Cells of row `row`, the current one, that are made if the part does
    /// not have them: the first and last column of each run.
    fn made(&self, row: u32) -> impl Iterator<Item = (u32, u32)> {
        self.changes
            .range((self.index, row, 0)..=(self.index, row, u32::MAX))
            .filter(|(_, change)| change.creates())
            .map(|(key, _)| (key.2, key.2))
            .chain(self.styles.made(0))
    }

    /// Writes the new Cells of row `row`, the current one, before the column
    /// `end`; an Empty one without a Style is not made.
    fn cells<W: Write>(
        &mut self,
        out: &mut Part<'_, W>,
        sheet: &str,
        row: u32,
        end: u32,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        loop {
            let from = self.next.1;
            let changed = self.changes.range((self.index, row, from)..);
            let changed = changed.map(|(key, _)| *key).next();
            let changed = changed.filter(|key| (key.0, key.1) == (self.index, row));
            let styled = self.styles.made(from).next();
            let column = changed.map(|key| key.2).into_iter();
            let column = column.chain(styled.map(|(first, _)| first)).min();
            let Some(column) = column.filter(|column| *column < end) else {
                return Ok(());
            };
            self.next.1 = column + 1;
            let change = self.changes.remove(&(self.index, row, column));
            let patch = self.styles.at(column);
            if !change.as_ref().is_some_and(Change::creates) && !patch.is_some_and(|p| p.creates) {
                continue;
            }
            // Spec §9.6 (user decision, D9).
            let own = self.row_style.unwrap_or_else(|| {
                self.columns
                    .range(..=column)
                    .next_back()
                    .filter(|(_, (last, _))| column <= *last)
                    .map_or(0, |(_, &(_, style))| style)
            });
            let at = |error: Error| error.with_location(location(sheet, row, column));
            let style = self.writing.format(own, patch, change.as_ref(), budget);
            let style = style.map_err(at)?;
            let (kind, value) = match &change {
                Some(change) => change.parts(own, patch, self.writing, budget).map_err(at)?,
                None => (None, None),
            };
            let p = &self.prefix;
            let mut cell = format!("<{p}c r=\"{}\"", reference(row, column));
            if style != 0 {
                cell.extend([" s=\"", &style.to_string(), "\""]);
            }
            if let Some(kind) = kind {
                cell.extend([" t=\"", kind, "\""]);
            }
            match value {
                Some(value) => cell.extend(["><", p, "v>", &value, "</", p, "v></", p, "c>"]),
                None => cell.push_str("/>"),
            }
            out.write(cell.as_bytes())?;
        }
    }

    /// Writes the new rows before `end`.
    fn rows<W: Write>(
        &mut self,
        out: &mut Part<'_, W>,
        sheet: &str,
        end: u32,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.row_style = None;
        loop {
            let from = self.next.0;
            let changed = self.changes.range((self.index, from, 0)..);
            let changed = changed.map(|(key, _)| *key).next();
            let changed = changed.filter(|key| key.0 == self.index);
            let row = changed.map(|key| key.1).into_iter();
            let row = row.chain(self.styles.next_row(from)).min();
            let Some(row) = row.filter(|row| *row < end) else {
                return Ok(());
            };
            self.start_row(row, budget)?;
            let made = self.made(row).next().is_some();
            if made {
                let tag = format!("<{}row r=\"{}\">", self.prefix, u64::from(row) + 1);
                out.write(tag.as_bytes())?;
            }
            self.cells(out, sheet, row, u32::MAX, budget)?;
            if made {
                out.write(format!("</{}row>", self.prefix).as_bytes())?;
            }
        }
    }

    /// Goes to the row `row`.
    fn start_row(&mut self, row: u32, budget: &mut MemoryBudget) -> Result<()> {
        self.next = (row.saturating_add(1), 0);
        self.styles.advance(row, &mut self.writing.registry, budget)
    }
}

/// The smallest range that holds both, as first row and column, last row and
/// column.
pub(super) fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// The `ref` of `<dimension>` that also holds `new`, if `old` does not; one
/// that cannot be read is left as it is.
fn wider(old: &str, new: [u32; 4]) -> Option<String> {
    let (first, last) = old.split_once(':').unwrap_or((old, old));
    let (first, last) = (parse_reference(first)?, parse_reference(last)?);
    let old = [first.0, first.1, last.0, last.1];
    let both = union(old, new);
    let [top, left, bottom, right] = both;
    (both != old).then(|| format!("{}:{}", reference(top, left), reference(bottom, right)))
}

/// Whether one of the `spans` of a row ([ECMA-376-1] §18.3.1.73) holds the
/// columns from `first` to `last`.
fn spanned(spans: &str, (first, last): (u32, u32)) -> bool {
    spans.split_whitespace().any(|span| {
        span.split_once(':').is_some_and(|(from, to)| {
            from.parse().is_ok_and(|from: u32| from <= first + 1)
                && to.parse().is_ok_and(|to: u32| last < to)
        })
    })
}

/// The output of a part, gathered into chunks.
pub(super) struct Part<'z, W: Write> {
    zip: &'z mut ZipArchive<W>,
    buffer: Vec<u8>,
}

impl<'z, W: Write> Part<'z, W> {
    /// Opens the entry `name`.
    pub(super) fn start(zip: &'z mut ZipArchive<W>, name: &str) -> Result<Self> {
        zip.start_entry(name)?;
        Ok(Self {
            zip,
            buffer: Vec::with_capacity(CHUNK),
        })
    }

    pub(super) fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if self.buffer.len() + bytes.len() > CHUNK {
            self.zip.write(&self.buffer)?;
            self.buffer.clear();
        }
        // An event over a chunk, which the reader already counts, is not
        // copied again.
        if bytes.len() > CHUNK {
            return self.zip.write(bytes);
        }
        self.buffer.extend_from_slice(bytes);
        Ok(())
    }

    pub(super) fn finish(self) -> Result<()> {
        self.zip.write(&self.buffer)
    }
}

/// Writes to the entry `name` of `zip` the Worksheet part read by `xml`, of
/// the Sheet `sheet` at `index`, with its Cells among `changes`, which it
/// takes out, making the rows and Cells that the part does not have.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read or has no
/// `sheetData` for a new Cell, [`ErrorKind::UnsupportedFormat`] for a change
/// that cannot be made yet, [`ErrorKind::LimitExceeded`],
/// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`] as writing.
#[expect(
    clippy::too_many_lines,
    reason = "one loop over the elements of the part reads best whole"
)]
pub(super) fn sheet<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    (index, sheet): (usize, &str),
    changes: &mut Changes,
    writing: &mut Writing,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut out = Part::start(zip, name)?;
    let mut new = SheetChanges::new(index, changes, writing);
    let mut charge = Charge::default();
    let mut depth = 0_usize;
    let mut has_data = false;
    let (mut in_cols, mut in_data, mut in_row) = (false, false, false);
    let (mut last_row, mut last_column) = (None::<u32>, None::<u32>);
    // The end tags of an empty `sheetData` and `row` that take new elements.
    let (mut data_end, mut row_end) = (None::<String>, None::<String>);
    // The end tag of the changed Cell being read, and whether its element
    // being read is the old Value.
    let mut cell: Option<String> = None;
    let mut dropped = false;
    // The Cell being read, if its Value is in the Shared Strings Table.
    let mut shared: Option<SharedCell> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                let mut new_tag = None;
                let empty = element.is_self_closing();
                if depth == 2 {
                    in_cols = element.is(MAIN_NS, "cols");
                    in_data = element.is(MAIN_NS, "sheetData");
                    if element.is(MAIN_NS, "dimension") {
                        let old = element.attribute(None, "ref")?;
                        let wider = new.bounds.zip(old).and_then(|(b, old)| wider(&old, b));
                        if let Some(wider) = wider {
                            let mut tag = element.start_tag(&[], &[("ref", &wider)])?;
                            if empty {
                                tag.insert(tag.len() - 1, '/');
                            }
                            new_tag = Some(tag);
                        }
                    } else if in_data {
                        has_data = true;
                        let prefix = element.name().strip_suffix("sheetData");
                        prefix.unwrap_or_default().clone_into(&mut new.prefix);
                        if empty && new.bounds.is_some() {
                            data_end = Some(format!("</{}>", element.name()));
                            new_tag = Some(element.start_tag(&[], &[])?);
                        }
                    }
                } else if depth == 3 && in_cols && element.is(MAIN_NS, "col") {
                    let at = || Location::default().with_sheet(sheet);
                    new.writing.formats.note(&element, "style", at)?;
                    // As the Reader, which does not read `style`: one that
                    // cannot be read counts as not given.
                    let number = |name| {
                        let text = element.attribute(None, name).ok().flatten()?;
                        text.trim().parse::<u32>().ok()
                    };
                    let (min, max) = (number("min"), number("max"));
                    let style = number("style").and_then(|style| usize::try_from(style).ok());
                    if let (Some(min @ 1..), Some(max), Some(style)) = (min, max, style) {
                        charge.add(budget, size_of::<(u32, u32, usize)>() * 2)?;
                        new.columns.entry(min - 1).or_insert((max - 1, style));
                    }
                } else if depth == 3 && in_data && element.is(MAIN_NS, "row") {
                    // As the Reader counts rows and Cells (spec §9.0, §9.1).
                    let row = match element.attribute(None, "r")? {
                        Some(r) => r
                            .trim()
                            .parse::<u32>()
                            .ok()
                            .and_then(|r| r.checked_sub(1))
                            .ok_or_else(|| {
                                corrupt(name, &format!("the row number {r:?} cannot be read"))
                            })?,
                        None => last_row.map_or(0, |last| last.saturating_add(1)),
                    };
                    if last_row.is_some_and(|last| row <= last) {
                        return Err(corrupt(name, "a row does not come after the previous one"));
                    }
                    (last_row, last_column, in_row) = (Some(row), None, true);
                    new.rows(&mut out, sheet, row, budget)?;
                    new.start_row(row, budget)?;
                    let at = || Location::default().with_sheet(sheet).with_row(row);
                    new.writing.formats.note(&element, "s", at)?;
                    let attribute = |name| element.attribute(None, name).ok().flatten();
                    let custom = attribute("customFormat").and_then(|c| xsd_boolean(&c));
                    new.row_style = (custom == Some(true))
                        .then(|| attribute("s").map_or(Some(0), |s| s.trim().parse().ok()))
                        .flatten();
                    let outside = attribute("spans")
                        .is_some_and(|spans| new.made(row).any(|run| !spanned(&spans, run)));
                    let expands = empty && new.made(row).next().is_some();
                    if expands {
                        row_end = Some(format!("</{}>", element.name()));
                    }
                    // A column outside `spans` is a new Cell, so an empty row
                    // with one is written open.
                    if outside || expands {
                        let drop: &[&str] = if outside { &["spans"] } else { &[] };
                        new_tag = Some(element.start_tag(drop, &[])?);
                    }
                } else if depth == 4 && in_row && element.is(MAIN_NS, "c") {
                    let row = last_row.unwrap_or(0);
                    let column = match element.attribute(None, "r")? {
                        Some(reference) => {
                            let at = parse_reference(reference.trim()).filter(|at| at.0 == row);
                            at.ok_or_else(|| {
                                let why = format!("the Cell {reference:?} is not of its row");
                                corrupt(name, &why)
                            })?
                            .1
                        }
                        None => last_column.map_or(0, |last| last.saturating_add(1)),
                    };
                    if last_column.is_some_and(|last| column <= last) {
                        let why = "a Cell does not come after the previous one in its row";
                        return Err(corrupt(name, why));
                    }
                    last_column = Some(column);
                    new.cells(&mut out, sheet, row, column, budget)?;
                    new.next.1 = column.saturating_add(1);
                    let edit = new.changes.remove(&(index, row, column));
                    let patch = new.styles.at(column);
                    shared = SharedCell::of(&element, edit.is_some())?;
                    let at = |error: Error| error.with_location(location(sheet, row, column));
                    let needs = patch.is_some() || edit.as_ref().is_some_and(Change::needs_style);
                    let own: usize = match element.attribute(None, "s")? {
                        Some(s) if needs && !s.trim().is_empty() => s
                            .trim()
                            .parse()
                            .map_err(|_| at(broken(&format!("the Style {s:?} cannot be read"))))?,
                        _ => 0,
                    };
                    let style = if needs {
                        new.writing
                            .format(own, patch, edit.as_ref(), budget)
                            .map_err(at)?
                    } else {
                        own
                    };
                    if style == own {
                        let at = || location(sheet, row, column);
                        new.writing.formats.note(&element, "s", at)?;
                    }
                    let given = style.to_string();
                    // The default Style is that of a Cell without one.
                    let (dropped, given): (&[_], _) = match (style == own, style) {
                        (true, _) => (&[], None),
                        (_, 0) => (&["s"], None),
                        _ => (&[], Some(("s", given.as_str()))),
                    };
                    if let Some(edit) = edit {
                        let (kind, value) =
                            edit.parts(own, patch, new.writing, budget).map_err(at)?;
                        let set: Vec<_> = given.into_iter().chain(kind.map(|t| ("t", t))).collect();
                        // `cm` and `vm` are of the Value that goes.
                        let dropped = [&["t", "cm", "vm"], dropped].concat();
                        let mut tag = element.start_tag(&dropped, &set)?;
                        // The prefix of the Cell is that of its `<v>`.
                        let prefix = element.name().strip_suffix('c').unwrap_or_default();
                        if let Some(value) = value {
                            tag.extend(["<", prefix, "v>", &value, "</", prefix, "v>"]);
                        }
                        cell = Some(format!("</{}>", element.name()));
                        new_tag = Some(tag);
                    } else if style != own {
                        let mut tag = element.start_tag(dropped, given.as_slice())?;
                        if empty {
                            tag.insert(tag.len() - 1, '/');
                        }
                        new_tag = Some(tag);
                    }
                } else if depth == 4 && in_row {
                    // What follows the Cells of a row, such as `extLst`.
                    new.cells(&mut out, sheet, last_row.unwrap_or(0), u32::MAX, budget)?;
                } else if depth == 5 {
                    if let Some(shared) = &mut shared {
                        shared.in_v = element.is(MAIN_NS, "v");
                    }
                    if cell.is_some() && element.is(MAIN_NS, "f") {
                        let row = last_row.unwrap_or(0);
                        return Err(Error::new(
                            ErrorKind::UnsupportedFormat,
                            "changing a Cell with a Formula is not supported yet",
                        )
                        .with_location(location(
                            sheet,
                            row,
                            last_column.unwrap_or(0),
                        )));
                    }
                    dropped =
                        cell.is_some() && (element.is(MAIN_NS, "v") || element.is(MAIN_NS, "is"));
                }
                match new_tag {
                    Some(tag) => out.write(tag.as_bytes())?,
                    None if !dropped => out.write(xml.raw())?,
                    None => {}
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if closed == 5
                    && let Some(shared) = &mut shared
                {
                    shared.in_v = false;
                }
                if closed == 4
                    && let Some(shared) = shared.take()
                {
                    let at = || location(sheet, last_row.unwrap_or(0), last_column.unwrap_or(0));
                    shared.end(&mut new.writing.strings, at, budget)?;
                }
                match closed {
                    2 => {
                        in_cols = false;
                        if std::mem::take(&mut in_data) {
                            new.rows(&mut out, sheet, u32::MAX, budget)?;
                            if let Some(end) = data_end.take() {
                                out.write(end.as_bytes())?;
                            }
                        }
                    }
                    3 => {
                        if std::mem::take(&mut in_row) {
                            new.cells(&mut out, sheet, last_row.unwrap_or(0), u32::MAX, budget)?;
                            if let Some(end) = row_end.take() {
                                out.write(end.as_bytes())?;
                            }
                        }
                    }
                    4 => {
                        if let Some(end) = cell.take() {
                            // The `End` of an empty element has no text.
                            out.write(end.as_bytes())?;
                            continue;
                        }
                    }
                    _ => {}
                }
                if !dropped {
                    out.write(xml.raw())?;
                }
                dropped &= closed > 5;
            }
            XmlEvent::Eof => {
                out.write(xml.raw())?;
                break;
            }
            // The text between the children of a changed Cell goes: it is
            // only space.
            XmlEvent::Text(piece) => {
                if let Some(shared) = &mut shared {
                    shared.text(&piece, budget)?;
                }
                drop(piece);
                if !(dropped || depth == 4 && cell.is_some()) {
                    out.write(xml.raw())?;
                }
            }
            XmlEvent::Other => {
                if !(dropped || depth == 4 && cell.is_some()) {
                    out.write(xml.raw())?;
                }
            }
        }
    }
    if new.bounds.is_some() && !has_data {
        return Err(corrupt(name, "the part has no sheetData"));
    }
    charge.clear(budget);
    xml.release(budget);
    out.finish()
}

/// The Cell of an error.
fn location(sheet: &str, row: u32, column: u32) -> Location {
    let location = Location::default().with_sheet(sheet).with_row(row);
    match u16::try_from(column) {
        Ok(column) => location.with_column(column),
        Err(_) => location,
    }
}

/// The reference of a Cell, such as `B3`.
pub(super) fn reference(row: u32, column: u32) -> String {
    let column = u16::try_from(column).map_or_else(|_| String::new(), column_name);
    format!("{column}{}", u64::from(row) + 1)
}
