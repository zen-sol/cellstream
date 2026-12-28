//! The parts of an edited xlsx that are written anew, in one pass each: all
//! that no change touches comes out as it was (spec §9.6).

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use super::package::{CHUNK, MAIN_NS};
use super::sheet::parse_reference;
use super::styles::MAX_CELL_XFS;
use super::{broken, corrupt};
use crate::error::column_name;
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::DURATION_FORMAT;
use crate::number_text::number_text;
use crate::serial::DateKind;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::{Error, ErrorKind, Location, Result};

/// The new content of a Cell.
#[derive(Debug, Clone, Copy)]
pub(super) struct Change {
    pub(super) value: Written,
    /// For a date, the built-in Number Format it takes in a Cell whose own
    /// does not show it (spec §9.6).
    pub(super) date_format: Option<u16>,
}

/// The Value of a changed Cell, as its `<v>` holds it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Written {
    Number(f64),
    Bool(bool),
    Error(&'static str),
}

/// The changed Cells by Sheet, row and column.
pub(super) type Changes = BTreeMap<(usize, u32, u32), Change>;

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
/// takes out.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read,
/// [`ErrorKind::UnsupportedFormat`] for a change that cannot be made yet,
/// [`ErrorKind::LimitExceeded`] and [`ErrorKind::Io`] as writing.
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
    dates: &mut DateFormats,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut out = Part::start(zip, name)?;
    let mut depth = 0_usize;
    let (mut in_data, mut in_row) = (false, false);
    let (mut last_row, mut last_column) = (None::<u32>, None::<u32>);
    // The end tag of the changed Cell being read, and whether its element
    // being read is the old Value.
    let mut cell: Option<String> = None;
    let mut dropped = false;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                let mut new_tag = None;
                if depth == 2 {
                    in_data = element.is(MAIN_NS, "sheetData");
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
                    if let Some(change) = changes.remove(&(index, row, column)) {
                        let at = || location(sheet, row, column);
                        let style = match change.date_format {
                            Some(format) => {
                                let own = match element.attribute(None, "s")? {
                                    Some(s) if !s.trim().is_empty() => {
                                        s.trim().parse().map_err(|_| {
                                            let why = format!("the Style {s:?} cannot be read");
                                            broken(&why).with_location(at())
                                        })?
                                    }
                                    _ => 0,
                                };
                                dates
                                    .index(own, format)
                                    .map_err(|error| error.with_location(at()))?
                                    .map(|xf| xf.to_string())
                            }
                            None => None,
                        };
                        let kind = match change.value {
                            Written::Number(_) => None,
                            Written::Bool(_) => Some("b"),
                            Written::Error(_) => Some("e"),
                        };
                        let set: Vec<(&str, &str)> = [("s", style.as_deref()), ("t", kind)]
                            .into_iter()
                            .filter_map(|(key, value)| Some((key, value?)))
                            .collect();
                        // `cm` and `vm` are of the Value that goes.
                        let mut tag = element.start_tag(&["t", "cm", "vm"], &set)?;
                        // The prefix of the Cell is that of its `<v>`.
                        let prefix = element.name().strip_suffix('c').unwrap_or_default();
                        let value = match change.value {
                            Written::Number(number) => number_text(number),
                            Written::Bool(value) => u8::from(value).to_string(),
                            Written::Error(code) => code.to_owned(),
                        };
                        tag.extend(["<", prefix, "v>", &value, "</", prefix, "v>"]);
                        cell = Some(format!("</{}>", element.name()));
                        new_tag = Some(tag);
                    }
                } else if depth == 5 && cell.is_some() {
                    if element.is(MAIN_NS, "f") {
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
                    dropped = element.is(MAIN_NS, "v") || element.is(MAIN_NS, "is");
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
                match closed {
                    2 => in_data = false,
                    3 => in_row = false,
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
            XmlEvent::Text(_) | XmlEvent::Other => {
                if !(dropped || depth == 4 && cell.is_some()) {
                    out.write(xml.raw())?;
                }
            }
        }
    }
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
