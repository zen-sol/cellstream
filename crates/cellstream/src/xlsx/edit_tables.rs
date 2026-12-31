//! The tables of Excel of an xlsx ([ECMA-376-1] §18.5) once rows and columns
//! move (spec §9.6): what a change can do to them, and their parts after all of
//! them, with their filters, their orders and their own Formulas.

use std::io::{self, BufRead, Write};

use super::edit_applied::{follow_names, range_of, sqref, unmoved};
use super::edit_moves::not_yet;
use super::edit_names::{cites_gone, refused, rename_formula};
use super::package::MAIN_NS;
use super::rewrite::first_cell;
use super::tables::Table;
use super::unread::X14_NS;
use super::xstring::{decode_xstring, push_xstring};
use crate::formula::{Given, follow_column};
use crate::memory::{Charge, MemoryBudget};
use crate::moves::{Line, Move};
use crate::sheet_name::Cited;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{CellRange, Error, Result};

/// A table, and where the changes made until now put it.
pub(super) struct MovingTable {
    /// As the file has it.
    pub(super) table: Table,
    /// `None` once it is deleted.
    pub(super) area: Option<CellRange>,
    totals_rows: u32,
}

/// What the tables of a Sheet make of an insertion or a deletion.
pub(super) struct Planned {
    /// `None` if there is nothing else to do.
    pub(super) change: Option<Move>,
    /// The only row of data that is left to a table, whose Cells are emptied.
    pub(super) blank: Option<CellRange>,
}

impl From<Move> for Planned {
    fn from(change: Move) -> Self {
        Self {
            change: Some(change),
            blank: None,
        }
    }
}

impl From<Table> for MovingTable {
    fn from(table: Table) -> Self {
        Self {
            area: Some(table.area),
            totals_rows: table.totals_rows,
            table,
        }
    }
}

/// Makes of `change`, in the Sheet `sheet` with `tables`, what they need: a
/// table keeps its first row of data, empty, when all of them are deleted, so
/// that the change starts one row below, as in Excel
/// (`generation-log-move-tables.json`).
///
/// # Errors
///
/// [`ErrorKind::EditRefused`](crate::ErrorKind), at the first Cell of the
/// table, for what Excel refuses, and for a table pushed off the end of the
/// grid.
pub(super) fn plan(tables: &[MovingTable], change: Move, sheet: &str) -> Result<Planned> {
    let areas = tables.iter().filter_map(|table| Some((table, table.area?)));
    let touched: Vec<_> = areas.filter(|(_, area)| change.touches(*area)).collect();
    let planned = Planned::from(change);
    if let Some((_, area)) = touched.iter().find(|(_, area)| change.cuts(*area)) {
        return Err(change.full().with_location(first_cell(*area, sheet)));
    }
    let divided = touched.iter().find(|(_, area)| change.divides(*area));
    let Some(&(table, area)) = divided else {
        return Ok(planned);
    };
    let name = &table.table.name;
    let error = |why: &str| {
        let why = format!("the table {name} {why}");
        Err(refused(&why).with_location(first_cell(area, sheet)))
    };
    if change.line == Line::Column {
        return error("cannot take or lose a column yet");
    }
    if touched.len() > 1 {
        return error(
            "cannot take or lose rows together with another table beside it, as in Excel: move one \
             of them first",
        );
    }
    if change.inserts {
        return Ok(planned);
    }
    let first = area.first_row() + table.table.header_rows;
    let last = area.last_row().saturating_sub(table.totals_rows);
    let takes_all = change.at + change.count > last;
    if change.at >= first {
        if change.at > first || !takes_all {
            return Ok(planned);
        }
        let blank = CellRange::new(first, area.first_column(), first, area.last_column());
        return Ok(Planned {
            change: change.without_first(),
            blank,
        });
    }
    if table.table.header_rows > 0 {
        return error("cannot lose its header without all the other rows");
    }
    if takes_all {
        return error("cannot lose all its rows but the totals");
    }
    Ok(planned)
}

impl MovingTable {
    /// Makes `change`, one of [`plan`].
    pub(super) fn follow(&mut self, change: Move) {
        let Some(area) = self.area else {
            return;
        };
        if !change.inserts && change.line == Line::Row {
            let past = area.last_row() + 1;
            let from = change.at.max(past.saturating_sub(self.totals_rows));
            let gone = (change.at + change.count).min(past).saturating_sub(from);
            self.totals_rows -= gone;
        }
        self.area = change.range(area, false);
    }

    /// The Cells of its filter in `area`: all but the totals.
    fn filtered(&self, area: CellRange) -> CellRange {
        let last = area.last_row().saturating_sub(self.totals_rows);
        let (first, left, right) = (area.first_row(), area.first_column(), area.last_column());
        CellRange::new(first, left, last, right).unwrap_or(area)
    }

    /// The Cells with the data of each column, in the places of the file.
    fn data(&self) -> CellRange {
        let table = &self.table;
        let first = table.area.first_row() + table.header_rows;
        let last = table.area.last_row().saturating_sub(table.totals_rows);
        let (left, right) = (table.area.first_column(), table.area.last_column());
        CellRange::new(first, left, last, right).unwrap_or(table.area)
    }
}

/// A Formula of a column, being read.
struct Open {
    /// That of the calculated column, not of the totals row.
    calculated: bool,
    text: String,
    raw: Vec<u8>,
}

/// The part being read.
struct Pass<'a> {
    of: &'a MovingTable,
    area: CellRange,
    /// When its Formulas were given, and the number of its Sheet.
    given: &'a Given<'a>,
    /// Its Sheet has other places.
    moved: bool,
    /// It has no totals row any more.
    untotalled: bool,
    /// The column being read, from the first one.
    column: Option<u16>,
    /// The start tag of the order being read, which goes if all its conditions
    /// do.
    order: Option<Vec<u8>>,
}

/// What becomes of the start of an element.
enum Step {
    Stays,
    New(String),
    /// Known later, by its children; with its new tag, if it changes.
    Waits(Option<String>),
    /// With all that is in it.
    Goes,
}

/// Writes to `out` the part of `of`, read by `xml`, after the changes that
/// `given` does not know, and says whether something changes.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`](crate::ErrorKind), without the place, for what
/// cannot follow, and those of reading and writing.
pub(super) fn write<B: BufRead>(
    mut xml: XmlReader<B, true>,
    of: &MovingTable,
    given: &Given<'_>,
    out: &mut dyn Write,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let Some(area) = of.area else {
        return Ok(false);
    };
    let moves = &given.renames.moves;
    let mut pass = Pass {
        of,
        area,
        given,
        moved: given.sheet.is_some_and(|sheet| moves.any(0, sheet)),
        untotalled: of.totals_rows < of.table.totals_rows && of.totals_rows == 0,
        column: None,
        order: None,
    };
    let failed = |error: io::Error| Error::io("cannot write a temporary file", error);
    let mut charge = Charge::default();
    let mut depth = 0_usize;
    // The depth of the element that goes, being read.
    let mut gone = None;
    let mut open = None::<Open>;
    let mut changes = false;
    loop {
        let mut new = None;
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if gone.is_some() {
                    continue;
                }
                let is_formula = |name| depth == 4 && element.is(MAIN_NS, name);
                let calculated = is_formula("calculatedColumnFormula");
                let formula = calculated || is_formula("totalsRowFormula");
                match pass.start(&element, depth)? {
                    Step::Stays => {}
                    Step::New(tag) => new = Some(tag),
                    Step::Waits(tag) => {
                        changes |= tag.is_some();
                        let raw = || xml.raw().to_vec();
                        pass.order = Some(tag.map_or_else(raw, String::into_bytes));
                        continue;
                    }
                    Step::Goes => {
                        (gone, changes) = (Some(depth), true);
                        continue;
                    }
                }
                if let Some(order) = pass.order.take() {
                    out.write_all(&order).map_err(failed)?;
                }
                if formula {
                    out.write_all(xml.raw()).map_err(failed)?;
                    open = Some(Open {
                        calculated,
                        text: String::new(),
                        raw: Vec::new(),
                    });
                    continue;
                }
            }
            XmlEvent::Text(piece) => {
                if let Some(open) = &mut open {
                    charge.push_str(&mut open.text, &piece, budget)?;
                }
            }
            XmlEvent::End => {
                depth = depth.saturating_sub(1);
                if gone.is_some() {
                    gone.take_if(|gone| *gone == depth + 1);
                    continue;
                }
                // Without any condition left.
                if pass.order.take().is_some() {
                    changes = true;
                    continue;
                }
                if let Some(open) = open.take() {
                    let text = pass.formula(&open)?;
                    changes |= text.is_some();
                    let text = text.as_deref().map_or(&*open.raw, str::as_bytes);
                    out.write_all(text).map_err(failed)?;
                    charge.clear(budget);
                }
            }
            XmlEvent::Eof => break,
            XmlEvent::Other => {}
        }
        if gone.is_some() || pass.order.is_some() {
            continue;
        }
        if let Some(open) = &mut open {
            charge.add(budget, xml.raw().len())?;
            open.raw.extend_from_slice(xml.raw());
            continue;
        }
        changes |= new.is_some();
        let bytes = new.as_deref().map_or(xml.raw(), str::as_bytes);
        out.write_all(bytes).map_err(failed)?;
    }
    out.write_all(xml.raw()).map_err(failed)?;
    charge.clear(budget);
    xml.release(budget);
    Ok(changes)
}

/// The start tag of `element` without `drop` and with `set`, closed if it was.
fn tag(element: &Element<'_>, drop: &[&str], set: &[(&str, &str)]) -> Result<Step> {
    let mut tag = element.start_tag(drop, set)?;
    if element.is_self_closing() {
        tag.insert(tag.len() - 1, '/');
    }
    Ok(Step::New(tag))
}

/// `element`, with the Cells of its `ref` where `follow` says.
fn placed(element: &Element<'_>, follow: impl Fn(CellRange) -> Option<CellRange>) -> Result<Step> {
    let Some(old) = element.attribute(None, "ref")? else {
        return Ok(Step::Stays);
    };
    let old = range_of(old.trim()).ok_or_else(|| not_yet(element.name()))?;
    match follow(old) {
        Some(new) if new == old => Ok(Step::Stays),
        Some(new) => tag(element, &[], &[("ref", &sqref(&[new]))]),
        None => Ok(Step::Goes),
    }
}

/// Whether `element` has one of the attributes `names`.
fn has(element: &Element<'_>, names: &[&str]) -> Result<bool> {
    for name in names {
        if element.attribute(None, name)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Pass<'_> {
    fn start(&mut self, element: &Element<'_>, depth: usize) -> Result<Step> {
        if depth == 3 && element.is(MAIN_NS, "tableColumn") {
            let next = self.column.map_or(0, |column| column.saturating_add(1));
            self.column = Some(next);
            let of_totals = ["totalsRowFunction", "totalsRowLabel"];
            if self.untotalled && has(element, &of_totals)? {
                return tag(element, &of_totals, &[]);
            }
        }
        if self.untotalled && depth == 4 && element.is(MAIN_NS, "totalsRowFormula") {
            return Ok(Step::Goes);
        }
        if !self.moved {
            return Ok(Step::Stays);
        }
        if depth == 1 {
            return self.root(element);
        }
        if depth == 2 && element.is(MAIN_NS, "autoFilter") {
            return placed(element, |_| Some(self.of.filtered(self.area)));
        }
        let moves = &self.given.renames.moves;
        let sheet = self.given.sheet.unwrap_or(usize::MAX);
        let follow = |range| moves.range(range, sheet);
        let is_order = element.is(MAIN_NS, "sortState");
        let is_condition = |ns| element.is(ns, "sortCondition");
        if is_order || is_condition(MAIN_NS) || is_condition(X14_NS) {
            let waits = is_order && !element.is_self_closing();
            return Ok(match placed(element, follow)? {
                Step::New(tag) if waits => Step::Waits(Some(tag)),
                Step::Stays if waits => Step::Waits(None),
                step => step,
            });
        }
        let attributes = element.raw_attributes()?;
        if attributes.iter().any(|(n, _)| n == "ref" || n == "sqref") {
            return Err(not_yet(element.name()));
        }
        Ok(Step::Stays)
    }

    /// [`start`](Self::start) for the table itself.
    fn root(&self, element: &Element<'_>) -> Result<Step> {
        let old = self.of.table.area;
        let rows = |range: CellRange| range.last_row() - range.first_row();
        let mut drop = Vec::new();
        // It says that the only row is still to fill.
        if rows(old) != rows(self.area) && has(element, &["insertRow"])? {
            drop.push("insertRow");
        }
        if self.untotalled {
            drop.push("totalsRowCount");
        }
        if drop.is_empty() && old == self.area {
            return Ok(Step::Stays);
        }
        tag(element, &drop, &[("ref", &sqref(&[self.area]))])
    }

    /// The text of the Formula `open` now, as the XML has it, if it changes.
    fn formula(&self, open: &Open) -> Result<Option<String>> {
        let text = decode_xstring(&open.text);
        let new = if open.calculated {
            let data = self.of.data();
            let column = data.first_column() + self.column.unwrap_or(0);
            let cells = CellRange::new(data.first_row(), column, data.last_row(), column);
            let first = self.area.first_row() + self.of.table.header_rows;
            let cells = cells.ok_or_else(|| not_yet("calculatedColumnFormula"))?;
            let mut new = follow_column(&text, cells, first, self.given).map_err(unmoved)?;
            follow_names(&mut new, self.given)?;
            new
        } else {
            match rename_formula(&text, self.given)? {
                Cited::Same => return Ok(None),
                Cited::New(new) => new,
                Cited::Gone => return Err(cites_gone()),
            }
        };
        if new == *text {
            return Ok(None);
        }
        let mut escaped = String::new();
        push_xstring(&mut escaped, &new);
        Ok(Some(escaped))
    }
}
