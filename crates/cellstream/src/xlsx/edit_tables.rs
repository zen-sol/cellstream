//! The tables of Excel of an xlsx ([ECMA-376-1] §18.5) once rows and columns
//! move (spec §9.6): what a change can do to them, and their parts after all of
//! them, with their filters, their orders and their own Formulas.

use std::collections::HashSet;
use std::io::{self, BufRead, Write};

use super::edit_applied::{follow_names, range_of, sqref, unmoved};
use super::edit_moves::not_yet;
use super::edit_names::{cites_gone, refused, rename_formula};
use super::package::MAIN_NS;
use super::rewrite::first_cell;
use super::tables::{Column, Table};
use super::unread::X14_NS;
use super::xstring::{decode_xstring, push_xstring};
use crate::formula::{Given, follow_column};
use crate::memory::{Charge, MemoryBudget};
use crate::moves::{Line, Move};
use crate::sheet_name::{Cited, caseless_key};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{CellRange, Error, Result};

/// A table, and where the changes made until now put it.
pub(super) struct MovingTable {
    /// As the file has it.
    pub(super) table: Table,
    /// `None` once it is deleted.
    pub(super) area: Option<CellRange>,
    totals_rows: u32,
    columns: Vec<Place>,
    /// The highest `id` that a column has had.
    last_id: u32,
}

/// A column of a table, now.
enum Place {
    /// That of the file, by its place there.
    Old(usize),
    New {
        id: u32,
        name: String,
    },
}

/// Estimated bytes of the name of a new column: `Column` and a number of five
/// digits.
pub(super) const NAME_ESTIMATE: usize = 11;
/// Estimated bytes of a column in its list, with the name of a new one.
pub(super) const COLUMN_ESTIMATE: usize = 2 * size_of::<Place>() + NAME_ESTIMATE;

/// What the tables of a Sheet make of an insertion or a deletion.
pub(super) struct Planned {
    /// `None` if there is nothing else to do.
    pub(super) change: Option<Move>,
    /// The only row of data that is left to a table, whose Cells are emptied.
    pub(super) blank: Option<CellRange>,
    /// The Cells in the headers of the new columns, by row and column, each
    /// with the name that it takes.
    pub(super) headers: Vec<((u32, u32), String)>,
}

impl From<Move> for Planned {
    fn from(change: Move) -> Self {
        Self {
            change: Some(change),
            blank: None,
            headers: Vec::new(),
        }
    }
}

impl From<Table> for MovingTable {
    fn from(table: Table) -> Self {
        Self {
            area: Some(table.area),
            totals_rows: table.totals_rows,
            columns: (0..table.columns.len()).map(Place::Old).collect(),
            last_id: table.columns.iter().map(|c| c.id).max().unwrap_or(0),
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
    if touched.len() > 1 {
        return error(
            "cannot take or lose rows or columns that another table has too, as in Excel: move \
             one of them first",
        );
    }
    if change.line == Line::Column {
        if table.table.queried {
            return error("is filled by a query, which cannot follow a column inserted or deleted");
        }
        let (first, last) = change.lines(area);
        if usize::try_from(last - first + 1).ok() != Some(table.columns.len()) {
            return error("does not have a column for each one of its Cells");
        }
        return Ok(planned);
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
            headers: Vec::new(),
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
    /// How many columns `change` inserts in it.
    pub(super) fn takes(&self, change: Move) -> usize {
        let inserts = change.line == Line::Column && change.inserts;
        let divided = self.area.is_some_and(|area| change.divides(area));
        let count = usize::try_from(change.count).unwrap_or(usize::MAX);
        if inserts && divided { count } else { 0 }
    }

    /// The columns of the file that are deleted.
    pub(super) fn gone_columns(&self) -> impl Iterator<Item = &Column> {
        let left = self.columns.iter().filter_map(|column| match column {
            Place::Old(at) => Some(*at),
            Place::New { .. } => None,
        });
        let mut left = left.peekable();
        let columns = self.table.columns.iter().enumerate();
        columns
            .filter(move |(at, _)| left.next_if_eq(at).is_none())
            .map(|(_, column)| column)
    }

    /// Whether no XML fills it any more, as the columns that one filled are
    /// deleted.
    fn is_unmapped(&self) -> bool {
        let columns = &self.table.columns;
        let is_mapped = |column: &Place| match column {
            Place::Old(at) => columns.get(*at).is_some_and(|column| column.mapped),
            Place::New { .. } => false,
        };
        self.table.mapped
            && columns.iter().any(|column| column.mapped)
            && !self.columns.iter().any(is_mapped)
    }

    /// Where the column at `old` of the file is now, which is not before
    /// `from`.
    fn now(&self, old: usize, from: usize) -> Option<usize> {
        let mut columns = self.columns.iter().enumerate().skip(from);
        // They stay in their order.
        let next = columns.find_map(|(now, column)| match column {
            Place::Old(at) if *at >= old => Some((now, *at)),
            _ => None,
        });
        next.filter(|(_, at)| *at == old).map(|(now, _)| now)
    }

    /// Estimated bytes of `tables`, besides the [`Table`]s.
    pub(super) fn estimate(tables: &[Table]) -> usize {
        let of_one = |table: &Table| size_of::<Self>() + table.columns.len() * COLUMN_ESTIMATE;
        tables.iter().map(of_one).sum()
    }

    /// Makes `change` in its columns, and gives the headers of the new ones as
    /// [`Planned`] has them: the first names `Column1`, `Column2`… that are
    /// free (spec §9.6).
    fn follow_columns(&mut self, change: Move, area: CellRange) -> Vec<((u32, u32), String)> {
        let first = u32::from(area.first_column());
        let place = |column: u32| {
            let at = usize::try_from(column.saturating_sub(first)).unwrap_or(usize::MAX);
            at.min(self.columns.len())
        };
        if !change.inserts {
            let gone = place(change.at)..place(change.at + change.count);
            self.columns.drain(gone);
            return Vec::new();
        }
        let at = place(change.at);
        let names = self.columns.iter().map(|column| match column {
            Place::Old(old) => self.table.columns.get(*old).map_or("", |c| &c.name),
            Place::New { name, .. } => name,
        });
        let used: HashSet<_> = names.map(caseless_key).collect();
        let names = (1_u32..).map(|number| format!("Column{number}"));
        let names = names.filter(|name| !used.contains(&caseless_key(name)));
        let names: Vec<_> = names.take(self.takes(change)).collect();
        let new = names.iter().map(|name| {
            self.last_id = self.last_id.saturating_add(1);
            Place::New {
                id: self.last_id,
                name: name.clone(),
            }
        });
        self.columns.splice(at..at, new);
        if self.table.header_rows == 0 {
            return Vec::new();
        }
        let cells = (change.at..).map(|column| (area.first_row(), column));
        cells.zip(names).collect()
    }

    /// Makes `change`, one of [`plan`], and gives the headers of its new
    /// columns.
    pub(super) fn follow(&mut self, change: Move) -> Vec<((u32, u32), String)> {
        let Some(area) = self.area else {
            return Vec::new();
        };
        let mut headers = Vec::new();
        if change.line == Line::Column {
            headers = self.follow_columns(change, area);
        }
        if !change.inserts && change.line == Line::Row {
            let past = area.last_row() + 1;
            let from = change.at.max(past.saturating_sub(self.totals_rows));
            let gone = (change.at + change.count).min(past).saturating_sub(from);
            self.totals_rows -= gone;
        }
        self.area = change.range(area, false);
        headers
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
    /// The prefix of the names of the columns, while they are read.
    prefix: Option<String>,
    /// How many of the columns that it has now are written or in `new`.
    written: usize,
    /// The new columns to write before what comes next.
    new: String,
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
#[expect(clippy::too_many_lines, reason = "one branch per kind of event")]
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
        prefix: None,
        written: 0,
        new: String::new(),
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
                changes |= pass.write_new(out).map_err(failed)?;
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
                if depth == 1 && pass.prefix.is_some() {
                    pass.new_columns(None);
                    changes |= pass.write_new(out).map_err(failed)?;
                    pass.prefix = None;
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
            let Some(now) = self.of.now(next.into(), self.written) else {
                return Ok(Step::Goes);
            };
            self.new_columns(Some(now));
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
        if depth == 2 && element.is(MAIN_NS, "tableColumns") {
            let name = element.name();
            let prefix = name.strip_suffix("tableColumns").unwrap_or_default();
            self.prefix = Some(prefix.to_owned());
            let count = self.of.columns.len();
            if count == self.of.table.columns.len() {
                return Ok(Step::Stays);
            }
            return tag(element, &[], &[("count", &count.to_string())]);
        }
        if depth == 3 && element.is(MAIN_NS, "filterColumn") {
            return self.filter(element);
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

    /// Puts in `new` the new columns before the one that is now at `end`, or
    /// all those left, and counts that one as written.
    fn new_columns(&mut self, end: Option<usize>) {
        let end = end.unwrap_or(self.of.columns.len());
        let prefix = self.prefix.as_deref().unwrap_or_default();
        for column in self.of.columns.get(self.written..end).unwrap_or_default() {
            if let Place::New { id, name } = column {
                let tag = format!("<{prefix}tableColumn id=\"{id}\" name=\"{name}\"");
                self.new.push_str(&tag);
                if self.of.table.mapped {
                    // As Excel, which refuses the file without it.
                    let unique = format!(" uniqueName=\"{id}\"");
                    self.new.push_str(&unique);
                }
                self.new.push_str("/>");
            }
        }
        self.written = end + 1;
    }

    /// Writes to `out` what is in `new`, if there is any.
    fn write_new(&mut self, out: &mut dyn Write) -> io::Result<bool> {
        let new = std::mem::take(&mut self.new);
        out.write_all(new.as_bytes())?;
        Ok(!new.is_empty())
    }

    /// [`start`](Self::start) for the filter of a column ([ECMA-376-1]
    /// §18.3.2.7), which goes with it.
    fn filter(&self, element: &Element<'_>) -> Result<Step> {
        let id = element.attribute(None, "colId")?;
        let old = id.and_then(|id| id.trim().parse::<usize>().ok());
        let old = old.filter(|old| *old < self.of.table.columns.len());
        let old = old.ok_or_else(|| not_yet(element.name()))?;
        match self.of.now(old, 0) {
            Some(now) if now == old => Ok(Step::Stays),
            Some(now) => tag(element, &[], &[("colId", &now.to_string())]),
            None => Ok(Step::Goes),
        }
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
        if self.of.is_unmapped() {
            drop.push("tableType");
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
