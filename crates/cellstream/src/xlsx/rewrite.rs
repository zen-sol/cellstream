//! The parts of an edited xlsx that are written anew, in one pass each: all
//! that no change touches comes out as it was (spec §9.6).

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use super::edit_strings::{RichFonts, SharedCell, Strings, Text};
use super::package::{CHUNK, MAIN_NS};
use super::sheet::parse_reference;
use super::styles::MAX_CELL_XFS;
use super::{broken, corrupt};
use crate::error::column_name;
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::DURATION_FORMAT;
use crate::number_text::number_text;
use crate::serial::DateKind;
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
    /// Cell of cell format `style`.
    fn parts(
        &self,
        style: usize,
        writing: &mut Writing,
        budget: &mut MemoryBudget,
    ) -> Result<(Option<&'static str>, Option<String>)> {
        Ok(match &self.value {
            Written::Empty => (None, None),
            Written::Number(number) => (None, Some(number_text(*number))),
            Written::Bool(value) => (Some("b"), Some(u8::from(*value).to_string())),
            Written::Error(code) => (Some("e"), Some((*code).to_owned())),
            Written::Text(text) => {
                let index = writing
                    .strings
                    .index(text, writing.fonts.as_ref(), style, budget)?;
                (Some("s"), Some(index.to_string()))
            }
        })
    }

    /// Whether what the Cell takes depends on its cell format.
    fn needs_style(&self) -> bool {
        self.date_format.is_some() || matches!(self.value, Written::Text(Text::Rich(_)))
    }
}

/// What the rewriting of the Sheets gathers for the parts written after them,
/// and what it takes from the file.
#[derive(Default)]
pub(super) struct Writing {
    pub(super) dates: DateFormats,
    pub(super) strings: Strings,
    pub(super) fonts: Option<RichFonts>,
}

/// The changed Cells by Sheet, row and column.
pub(super) type Changes = BTreeMap<(usize, u32, u32), Change>;

/// The changes of one Sheet while its part is written: each is taken out at
/// its Cell, or makes a new one if the part has passed its place.
struct SheetChanges<'a> {
    index: usize,
    changes: &'a mut Changes,
    writing: &'a mut Writing,
    /// The prefix of `sheetData`, which the new elements take.
    prefix: String,
    /// The column Styles of `<cols>`: the last column and the cell format by
    /// the first, 0-based.
    columns: BTreeMap<u32, (u32, usize)>,
    /// The cell format of the current row, if it has one.
    row_style: Option<usize>,
}

impl SheetChanges<'_> {
    /// The changes of row `row` that make a Cell if the part has none.
    fn filled(&self, row: u32) -> impl Iterator<Item = u32> {
        self.changes
            .range((self.index, row, 0)..=(self.index, row, u32::MAX))
            .filter(|(_, change)| !matches!(change.value, Written::Empty))
            .map(|(key, _)| key.2)
    }

    /// The first and last row and column of the changes that put a Value.
    fn bounds(&self) -> Option<[u32; 4]> {
        self.changes
            .range((self.index, 0, 0)..(self.index + 1, 0, 0))
            .filter(|(_, change)| !matches!(change.value, Written::Empty))
            .map(|(&(_, row, column), _)| [row, column, row, column])
            .reduce(union)
    }

    /// Writes the new Cells of row `row` before `column`; an Empty one is not
    /// made.
    fn cells<W: Write>(
        &mut self,
        out: &mut Part<'_, W>,
        sheet: &str,
        row: u32,
        column: u32,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let range = (self.index, row, 0)..(self.index, row, column);
        while let Some(&key) = self.changes.range(range.clone()).next().map(|(key, _)| key) {
            let Some(change) = self.changes.remove(&key) else {
                continue;
            };
            if matches!(change.value, Written::Empty) {
                continue;
            }
            let column = key.2;
            // Spec §9.6 (user decision, D9).
            let mut style = self.row_style.unwrap_or_else(|| {
                self.columns
                    .range(..=column)
                    .next_back()
                    .filter(|(_, (last, _))| column <= *last)
                    .map_or(0, |(_, &(_, style))| style)
            });
            if let Some(format) = change.date_format {
                let index = self.writing.dates.index(style, format);
                let index = index.map_err(|e| e.with_location(location(sheet, row, column)))?;
                style = index.unwrap_or(style);
            }
            let (kind, value) = change
                .parts(style, self.writing, budget)
                .map_err(|e| e.with_location(location(sheet, row, column)))?;
            let Some(value) = value else { continue };
            let p = &self.prefix;
            let mut cell = format!("<{p}c r=\"{}\"", reference(row, column));
            if style != 0 {
                cell.extend([" s=\"", &style.to_string(), "\""]);
            }
            if let Some(kind) = kind {
                cell.extend([" t=\"", kind, "\""]);
            }
            cell.extend(["><", p, "v>", &value, "</", p, "v></", p, "c>"]);
            out.write(cell.as_bytes())?;
        }
        Ok(())
    }

    /// Writes the new rows before `row`.
    fn rows<W: Write>(
        &mut self,
        out: &mut Part<'_, W>,
        sheet: &str,
        row: u32,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let range = (self.index, 0, 0)..(self.index, row, 0);
        self.row_style = None;
        while let Some(next) = self.changes.range(range.clone()).next().map(|(k, _)| k.1) {
            let filled = self.filled(next).next().is_some();
            if filled {
                let row = format!("<{}row r=\"{}\">", self.prefix, u64::from(next) + 1);
                out.write(row.as_bytes())?;
            }
            self.cells(out, sheet, next, u32::MAX, budget)?;
            if filled {
                out.write(format!("</{}row>", self.prefix).as_bytes())?;
            }
        }
        Ok(())
    }
}

/// The smallest range that holds both, as first row and column, last row and
/// column.
fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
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

/// Whether the `spans` of a row ([ECMA-376-1] §18.3.1.73) hold `column`.
fn spanned(spans: &str, column: u32) -> bool {
    spans.split_whitespace().any(|span| {
        span.split_once(':').is_some_and(|(first, last)| {
            let column = column + 1;
            first.parse().is_ok_and(|first: u32| first <= column)
                && last.parse().is_ok_and(|last: u32| column <= last)
        })
    })
}

/// The cell formats that the dates add after those of `styles.xml`.
#[derive(Default)]
pub(super) struct DateFormats {
    /// What the Number Format of each `cellXfs` entry of the file makes of a
    /// serial.
    pub(super) kinds: Vec<Option<DateKind>>,
    /// The index of the new entry by the one it copies and the Number Format
    /// it takes.
    added: BTreeMap<(usize, u16), usize>,
}

impl DateFormats {
    /// The cell format of a Cell of cell format `own` that takes a date of
    /// built-in Number Format `format`: `None` if `own` shows it, a Date or a
    /// `DateTime` under any format with a date, a Duration under a time or an
    /// elapsed time (spec §9.6).
    fn index(&mut self, own: usize, format: u16) -> Result<Option<usize>> {
        // Spec §8.4: an index past the list is the default.
        let own = if own < self.kinds.len() { own } else { 0 };
        let kind = self.kinds.get(own).copied().flatten();
        let shown = match kind {
            Some(DateKind::Duration) => format == DURATION_FORMAT,
            Some(DateKind::Date | DateKind::DateTime) => format != DURATION_FORMAT,
            None => false,
        };
        if shown {
            return Ok(None);
        }
        let next = self.kinds.len() + self.added.len();
        let index = *self.added.entry((own, format)).or_insert(next);
        if index >= MAX_CELL_XFS {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "a date needs a cell format beyond the 65,430 of xlsx",
            ));
        }
        Ok(Some(index))
    }

    /// Whether any entry has to be added.
    pub(super) fn any(&self) -> bool {
        !self.added.is_empty()
    }
}

/// The output of a part, gathered into chunks.
struct Part<'z, W: Write> {
    zip: &'z mut ZipArchive<W>,
    buffer: Vec<u8>,
}

impl<'z, W: Write> Part<'z, W> {
    /// Opens the entry `name`.
    fn start(zip: &'z mut ZipArchive<W>, name: &str) -> Result<Self> {
        zip.start_entry(name)?;
        Ok(Self {
            zip,
            buffer: Vec::with_capacity(CHUNK),
        })
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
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

    fn finish(self) -> Result<()> {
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
    let mut new = SheetChanges {
        index,
        changes,
        writing,
        prefix: String::new(),
        columns: BTreeMap::new(),
        row_style: None,
    };
    let mut charge = Charge::default();
    let mut depth = 0_usize;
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
                        let wider = new.bounds().zip(old).and_then(|(b, old)| wider(&old, b));
                        if let Some(wider) = wider {
                            let mut tag = element.start_tag(&[], &[("ref", &wider)])?;
                            if empty {
                                tag.insert(tag.len() - 1, '/');
                            }
                            new_tag = Some(tag);
                        }
                    } else if in_data {
                        let prefix = element.name().strip_suffix("sheetData");
                        prefix.unwrap_or_default().clone_into(&mut new.prefix);
                        if empty && new.bounds().is_some() {
                            data_end = Some(format!("</{}>", element.name()));
                            new_tag = Some(element.start_tag(&[], &[])?);
                        }
                    }
                } else if depth == 3 && in_cols && element.is(MAIN_NS, "col") {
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
                    let attribute = |name| element.attribute(None, name).ok().flatten();
                    let custom = attribute("customFormat").and_then(|c| xsd_boolean(&c));
                    new.row_style = (custom == Some(true))
                        .then(|| attribute("s").map_or(Some(0), |s| s.trim().parse().ok()))
                        .flatten();
                    let outside = attribute("spans")
                        .is_some_and(|spans| new.filled(row).any(|c| !spanned(&spans, c)));
                    let expands = empty && new.filled(row).next().is_some();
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
                    let edit = new.changes.remove(&(index, row, column));
                    shared = SharedCell::of(&element, edit.is_some())?;
                    if let Some(edit) = edit {
                        let at = || location(sheet, row, column);
                        let own: usize = match element.attribute(None, "s")? {
                            Some(s) if edit.needs_style() && !s.trim().is_empty() => {
                                s.trim().parse().map_err(|_| {
                                    let why = format!("the Style {s:?} cannot be read");
                                    broken(&why).with_location(at())
                                })?
                            }
                            _ => 0,
                        };
                        let style = match edit.date_format {
                            Some(format) => new
                                .writing
                                .dates
                                .index(own, format)
                                .map_err(|error| error.with_location(at()))?,
                            None => None,
                        };
                        let (kind, value) = edit
                            .parts(style.unwrap_or(own), new.writing, budget)
                            .map_err(|error| error.with_location(at()))?;
                        let style = style.map(|xf| xf.to_string());
                        let set: Vec<(&str, &str)> = [("s", style.as_deref()), ("t", kind)]
                            .into_iter()
                            .filter_map(|(key, value)| Some((key, value?)))
                            .collect();
                        // `cm` and `vm` are of the Value that goes.
                        let mut tag = element.start_tag(&["t", "cm", "vm"], &set)?;
                        // The prefix of the Cell is that of its `<v>`.
                        let prefix = element.name().strip_suffix('c').unwrap_or_default();
                        if let Some(value) = value {
                            tag.extend(["<", prefix, "v>", &value, "</", prefix, "v>"]);
                        }
                        cell = Some(format!("</{}>", element.name()));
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
    if new.bounds().is_some() {
        return Err(corrupt(name, "the part has no sheetData"));
    }
    charge.clear(budget);
    xml.release(budget);
    out.finish()
}

/// Writes to the entry `name` of `zip` the Styles part read by `xml`, with
/// the cell formats of `dates` at the end of `cellXfs`, each a copy of the
/// one it comes from with another Number Format.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read and
/// [`ErrorKind::Io`] and [`ErrorKind::MemoryBudgetExceeded`] as writing.
pub(super) fn styles<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    dates: &DateFormats,
    budget: &mut MemoryBudget,
) -> Result<()> {
    // The entries to add in the order of their indices.
    let mut added: Vec<(usize, usize, u16)> = dates
        .added
        .iter()
        .map(|(&(own, format), &index)| (index, own, format))
        .collect();
    added.sort_unstable();
    let mut copies = vec![String::new(); added.len()];
    let mut charge = Charge::default();
    let mut out = Part::start(zip, name)?;
    let mut depth = 0_usize;
    let mut in_xfs = false;
    // The index of the current `xf` of `cellXfs`, and the end tag of one
    // being copied.
    let mut xf = 0_usize;
    let mut copying: Option<String> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                let mut new_tag = None;
                if depth == 2 {
                    in_xfs = element.is(MAIN_NS, "cellXfs");
                    if in_xfs {
                        let count = (dates.kinds.len() + added.len()).to_string();
                        new_tag = Some(element.start_tag(&[], &[("count", &count)])?);
                    }
                } else if depth == 3 && in_xfs && element.is(MAIN_NS, "xf") {
                    for (copy, &(_, own, format)) in copies.iter_mut().zip(&added) {
                        if own == xf {
                            let format = format.to_string();
                            *copy = element.start_tag(
                                &[],
                                &[("numFmtId", &format), ("applyNumberFormat", "1")],
                            )?;
                            charge.add(budget, copy.len())?;
                            copying = Some(format!("</{}>", element.name()));
                        }
                    }
                }
                match new_tag {
                    Some(tag) => out.write(tag.as_bytes())?,
                    None => out.write(xml.raw())?,
                }
                if depth > 3 && copying.is_some() {
                    copy_raw(&mut copies, &added, xf, xml.raw(), &mut charge, budget)?;
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if closed == 2 && in_xfs {
                    in_xfs = false;
                    for copy in &copies {
                        out.write(copy.as_bytes())?;
                    }
                }
                out.write(xml.raw())?;
                if closed > 3 && copying.is_some() {
                    copy_raw(&mut copies, &added, xf, xml.raw(), &mut charge, budget)?;
                }
                if closed == 3 && in_xfs {
                    if let Some(end) = copying.take() {
                        copy_raw(&mut copies, &added, xf, end.as_bytes(), &mut charge, budget)?;
                    }
                    xf += 1;
                }
            }
            XmlEvent::Eof => {
                out.write(xml.raw())?;
                break;
            }
            XmlEvent::Text(_) | XmlEvent::Other => {
                out.write(xml.raw())?;
                if copying.is_some() {
                    copy_raw(&mut copies, &added, xf, xml.raw(), &mut charge, budget)?;
                }
            }
        }
    }
    charge.clear(budget);
    xml.release(budget);
    out.finish()
}

/// Appends `raw` to the copies of the `xf` entry `own`.
fn copy_raw(
    copies: &mut [String],
    added: &[(usize, usize, u16)],
    own: usize,
    raw: &[u8],
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    // The original text of an event is UTF-8.
    let raw = String::from_utf8_lossy(raw);
    for (copy, _) in copies.iter_mut().zip(added).filter(|(_, a)| a.1 == own) {
        charge.push_str(copy, &raw, budget)?;
    }
    Ok(())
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
