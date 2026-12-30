//! The rows that the Editor adds at the end of a Sheet of an ods (spec §9.6):
//! they wait in a temporary file, and a pass over `content.xml` finds the row
//! they start at, which depends on the whole Sheet and on the other changes.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use super::edit_merges::MergePlan;
use super::rewrite::{
    CHANGE_ESTIMATE, Change, Changes, Child, FORMULA, VALUE_ATTRIBUTES, next_column, span_range,
    target_range,
};
use super::sheet::{TABLE_DEPTH, place, repeated, row_start};
use super::styles::CellStyles;
use super::unread::ANONYMOUS;
use super::writer::Ready;
use super::{CALCEXT_NS, OFFICE_NS, TABLE_NS};
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::process::Owned;
use crate::serial::DateKind;
use crate::sheet_name::Renames;
use crate::temp::TempFile;
use crate::xlsx::append::{BUFFER, last_taken, read, read_rich, read_u32, write_len, write_rich};
use crate::xlsx::rewrite::{Array, Arrays, NEW_ARRAY};
use crate::xlsx::tables::Table;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{CellRange, Error, ErrorKind, Location, Result, StyleId};

const DATE_KINDS: [DateKind; 3] = [DateKind::Date, DateKind::DateTime, DateKind::Duration];

/// The rows added to a Sheet, before the save.
pub(super) struct NewRows {
    file: BufWriter<Owned<TempFile>>,
    /// The rows, also those without Cells.
    count: u32,
    /// A Cell may need a Style that the file does not have.
    pub(super) styled: bool,
}

impl NewRows {
    /// The bytes in the Memory Budget: the buffer of the file.
    pub(super) const ESTIMATE: usize = BUFFER + size_of::<NewRows>();

    pub(super) fn new(file: TempFile) -> Self {
        Self {
            file: BufWriter::new(Owned::new(file)),
            count: 0,
            styled: false,
        }
    }

    /// Adds a row of `cells`, by column.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for more rows than the grid has, and
    /// [`ErrorKind::Io`] if the temporary file fails: the rows are then lost.
    pub(super) fn add(&mut self, cells: &[(u16, Change)]) -> Result<()> {
        if self.count > MAX_ROW {
            return Err(no_room());
        }
        write_row(&mut self.file, cells).map_err(|source| {
            Error::io("cannot write the added rows to a temporary file", source)
        })?;
        self.styled |= cells
            .iter()
            .any(|(_, change)| change.needs_styles() || change.style.is_some());
        self.count += 1;
        Ok(())
    }

    /// The rows in their place, from `first` on.
    fn placed(self, first: u32) -> Result<Added> {
        let end = first.saturating_add(self.count);
        if end > MAX_ROW + 1 {
            return Err(no_room());
        }
        let file = self.file.into_inner();
        let file = file.map_err(|error| read_failed(error.into_error()))?;
        let mut added = Added {
            file: BufReader::new(file.into_inner()),
            first,
            next: first,
            end,
            charge: Charge::default(),
        };
        added.rewind()?;
        Ok(added)
    }
}

/// The rows added to a Sheet while its table is written.
pub(super) struct Added {
    file: BufReader<TempFile>,
    first: u32,
    /// The row that is read next, and the one after the last.
    next: u32,
    end: u32,
    /// The Cells of the last row read.
    charge: Charge,
}

impl Added {
    /// Starts again from the first row, for another pass.
    fn rewind(&mut self) -> Result<()> {
        self.next = self.first;
        self.file.seek(SeekFrom::Start(0)).map_err(read_failed)?;
        Ok(())
    }

    /// The next row, if there are any left.
    pub(super) fn next(&self) -> Option<u32> {
        (self.next < self.end).then_some(self.next)
    }

    /// The changes of `row` if it is the next one: its added Cells, over
    /// those of `changes` that empty the row of the Sheet `sheet` at `index`;
    /// their Formulas cite the Sheets under the names of `renames`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Cell of a pivot table of `pivots`, or
    /// that a database range of `tables` cannot grow to, those of
    /// [`Change::rename`],
    /// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`].
    pub(super) fn take(
        &mut self,
        row: u32,
        (index, sheet): (usize, &str),
        (changes, renames): (&Changes, &Renames),
        tables: &mut [Table],
        pivots: &[(usize, CellRange)],
        budget: &mut MemoryBudget,
    ) -> Result<Option<Changes>> {
        if self.next() != Some(row) {
            return Ok(None);
        }
        self.charge.clear(budget);
        self.next += 1;
        // A content that is not empty would have put the rows below it.
        let emptied = changes.range((index, row, 0)..=(index, row, u16::MAX));
        let mut own: Changes = emptied
            .map(|(&key, _)| (key, Change::of(Ready::empty())))
            .collect();
        self.charge.add(budget, CHANGE_ESTIMATE * own.len())?;
        for _ in 0..read_u32(&mut self.file).map_err(read_failed)? {
            let (column, mut change) = read_cell(&mut self.file).map_err(read_failed)?;
            change.rename(renames, index).map_err(|error| {
                error.with_location(place(sheet, row.into(), Some(column.into())))
            })?;
            self.charge.add(budget, CHANGE_ESTIMATE + change.bytes())?;
            if change.creates() {
                Table::grow(tables, (index, sheet), (row, column.into()))?;
            }
            // Its array is the Cell alone, which no table holds, also grown.
            if let Some(range) = change.cell.array(row, column) {
                Table::check_over(tables, (index, sheet), range, NEW_ARRAY)?;
            }
            let pivot = pivots
                .iter()
                .find(|(of, range)| *of == index && holds(*range, row, column));
            if let Some(&(_, range)) = pivot {
                return Err(refused_by_pivot(sheet, range, row, column));
            }
            own.insert((index, row, column), change);
        }
        Ok(Some(own))
    }

    fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
    }
}

fn holds(range: CellRange, row: u32, column: u16) -> bool {
    (range.first_row()..=range.last_row()).contains(&row)
        && (range.first_column()..=range.last_column()).contains(&column)
}

/// The refusal of a change of the Cell at `row` and `column` of `sheet`, which
/// is of the pivot table in `range`.
pub(super) fn refused_by_pivot(sheet: &str, range: CellRange, row: u32, column: u16) -> Error {
    let why = format!("the Cell is of the pivot table in {range}, which its next refresh rewrites");
    let at = place(sheet, row.into(), Some(column.into()));
    Error::new(ErrorKind::EditRefused, why).with_location(at)
}

/// What the save of added rows needs besides their Cells.
#[derive(Default)]
pub(super) struct Placed {
    /// The rows of each Sheet, by its index.
    pub(super) added: BTreeMap<usize, Added>,
    /// The database ranges with a name, which the rows may grow.
    pub(super) tables: Vec<Table>,
    /// The name and the address that each has in the part.
    pub(super) ranges: Vec<(String, String)>,
    /// The pivot tables, by the index of their Sheet.
    pub(super) pivots: Vec<(usize, CellRange)>,
    /// The renamed Sheets.
    pub(super) renames: Renames,
}

/// A table of a Sheet with added rows while it is looked at.
#[derive(Default)]
struct Scanned {
    index: usize,
    /// The next row, and the column of the next Cell.
    row: u64,
    column: u64,
    /// How many rows the current one stands for.
    repeat: u64,
    /// The last row with a Value or a Formula.
    last: Option<u32>,
    merges: Vec<CellRange>,
    arrays: Arrays,
}

impl Scanned {
    /// Takes the Cell `element` of `count` columns from `self.column` on, and
    /// says whether it has a Formula or a Value among its attributes.
    fn cell(
        &mut self,
        element: &Element<'_>,
        changes: &Changes,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let values = element.attributes(VALUE_ATTRIBUTES.map(|(ns, name)| (Some(ns), name)))?;
        let filled = values.iter().skip(FORMULA).any(Option::is_some);
        let formula = values.get(FORMULA).is_some_and(Option::is_some);
        let origin = (u32::try_from(self.row).ok(), next_column(self.column));
        let (Some(row), Some(column)) = origin else {
            return Ok(filled);
        };
        let spans = ("number-columns-spanned", "number-rows-spanned");
        if let Some(range) = span_range(element, (row, column), spans)?
            && Some(range.last_row()) > self.last
        {
            charge.push(&mut self.merges, range, budget)?;
        }
        let spans = (
            "number-matrix-columns-spanned",
            "number-matrix-rows-spanned",
        );
        if formula && let Some(range) = span_range(element, (row, column), spans)? {
            let replaced = changes.contains_key(&(self.index, row, column));
            self.arrays
                .insert(Array { range, replaced }, charge, budget)?;
            if !replaced {
                self.last = self.last.max(Some(range.last_row()));
            }
        }
        Ok(filled)
    }

    /// Takes a Cell of `count` columns from `self.column` on with a Value or a
    /// Formula, which the changes may take away.
    fn filled(&mut self, count: u64, changes: &Changes) {
        let end = self.column.saturating_add(count);
        let end = end.min(u64::from(MAX_COLUMN) + 1);
        let bottom = self.row.saturating_add(self.repeat - 1);
        let bottom = bottom.min(u64::from(MAX_ROW));
        let Some((top, bottom)) = u32::try_from(self.row).ok().zip(u32::try_from(bottom).ok())
        else {
            return;
        };
        // From the bottom: a row that does not stay has a change or is in a
        // replaced array, so there are few of them.
        for row in (top..=bottom).rev() {
            if Some(row) <= self.last {
                return;
            }
            if self.stays(row, self.column, end, changes) {
                self.last = Some(row);
                return;
            }
        }
    }

    /// Whether a Cell of the row `row` in the columns from `column` to before
    /// `end` keeps what it has.
    fn stays(&mut self, row: u32, mut column: u64, end: u64, changes: &Changes) -> bool {
        while column < end {
            let at = u32::try_from(column).unwrap_or(u32::MAX);
            let (held, other) = self.arrays.run(row, at);
            let next = other.min(end).max(column + 1);
            let replaced = held && self.arrays.at(row, at).is_some_and(|array| array.replaced);
            let columns = next_column(column).zip(next_column(next - 1));
            if let Some((from, to)) = columns
                && !replaced
            {
                let taken = changes.range((self.index, row, from)..=(self.index, row, to));
                if (taken.count() as u64) < next - column {
                    return true;
                }
            }
            column = next;
        }
        false
    }
}

/// Reads with `xml` the `content.xml` to place the `rows` added to the Sheets,
/// by their index: each after the last row of its table with a Value or a
/// Formula, as if the `changes` and those to the `merges` were made. A merge, an
/// array Formula or a pivot table that starts no lower takes its rows too (spec
/// §9.6). `sheets`
/// has the index and the name of the changed Sheets by the place of their
/// tables.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read,
/// [`ErrorKind::LimitExceeded`] for rows that do not fit in the grid,
/// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`]; what stays is in
/// `charge`.
pub(super) fn place_rows<B: BufRead>(
    mut xml: XmlReader<B>,
    rows: BTreeMap<usize, NewRows>,
    sheets: &BTreeMap<usize, (usize, String)>,
    (changes, merges): (&Changes, &BTreeMap<usize, MergePlan>),
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Placed> {
    let none = CellStyles::default();
    let mut placed = Placed::default();
    // What is known of each table, and what the arrays take.
    let mut found: BTreeMap<usize, Scanned> = BTreeMap::new();
    let mut scanned_charge = Charge::default();
    let mut table: Option<Scanned> = None;
    let mut wanted: BTreeSet<usize> = rows.keys().copied().collect();
    let (mut depth, mut position) = (0_usize, 0_usize);
    let mut in_spreadsheet = false;
    let mut shapes: Option<usize> = None;
    let mut row_depth: Option<usize> = None;
    // The depth of the Cell being read, its columns and whether it is filled.
    let mut cell: Option<(usize, u64, bool)> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 3 {
                    in_spreadsheet = element.is(OFFICE_NS, "spreadsheet");
                } else if depth == TABLE_DEPTH && in_spreadsheet && element.is(TABLE_NS, "table") {
                    let sheet = sheets.get(&position);
                    position += 1;
                    table = sheet
                        .filter(|(index, _)| wanted.remove(index))
                        .map(|&(index, _)| Scanned {
                            index,
                            ..Scanned::default()
                        });
                } else if let Some(table) = table.as_mut().filter(|_| shapes.is_none()) {
                    let at = || Location::default();
                    if let Some((of, _, filled)) = &mut cell {
                        // A text of the Cell itself, not of its annotation.
                        *filled |= depth == *of + 1 && matches!(Child::of(&element), Child::Text);
                    } else if element.is(TABLE_NS, "table-row") {
                        table.repeat = row_start(&element, &none, at)?.repeat;
                        table.column = 0;
                        row_depth = Some(depth);
                    } else if element.is(TABLE_NS, "table-cell")
                        || element.is(TABLE_NS, "covered-table-cell")
                    {
                        let name = "number-columns-repeated";
                        let repeat = element.attribute(Some(TABLE_NS), name)?;
                        let repeat = repeated(repeat, name, at)?;
                        let filled = table.cell(&element, changes, &mut scanned_charge, budget)?;
                        cell = Some((depth, repeat, filled));
                    } else if element.is(TABLE_NS, "shapes") {
                        shapes = Some(depth);
                    }
                } else if in_spreadsheet {
                    placed.note(&element, sheets, charge, budget)?;
                }
            }
            XmlEvent::End => {
                if shapes == Some(depth) {
                    shapes = None;
                }
                if let Some(table) = table.as_mut() {
                    if let Some((of, repeat, filled)) = cell
                        && of == depth
                    {
                        if filled {
                            table.filled(repeat, changes);
                        }
                        table.column = table.column.saturating_add(repeat);
                        cell = None;
                    }
                    if row_depth == Some(depth) {
                        table.row = table.row.saturating_add(table.repeat);
                        row_depth = None;
                    }
                }
                if depth == TABLE_DEPTH
                    && let Some(table) = table.take()
                {
                    found.insert(table.index, table);
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => break,
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
    xml.release(budget);
    for (index, new) in rows {
        let name = sheets.values().find(|(of, _)| *of == index);
        let name = name.map_or("", |(_, name)| name);
        placed
            .put(
                index,
                new,
                found.remove(&index),
                changes,
                merges.get(&index),
            )
            .map_err(|error| error.with_location(Location::default().with_sheet(name)))?;
    }
    scanned_charge.clear(budget);
    Ok(placed)
}

impl Placed {
    /// Takes the pivot table or the database range with a name of `element`,
    /// if it is of one of the `sheets`.
    fn note(
        &mut self,
        element: &Element<'_>,
        sheets: &BTreeMap<usize, (usize, String)>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let index_of = |name: &str| sheets.values().find(|(_, sheet)| sheet == name);
        if element.is(TABLE_NS, "data-pilot-table") {
            if let Some((sheet, range)) = target_range(element)?
                && let Some(&(index, _)) = index_of(&sheet)
            {
                charge.push(&mut self.pivots, (index, range), budget)?;
            }
        } else if element.is(TABLE_NS, "database-range") {
            let [name, address] = element.attributes([
                (Some(TABLE_NS), "name"),
                (Some(TABLE_NS), "target-range-address"),
            ])?;
            let name = element.value(name.as_ref())?;
            let address = element.value(address.as_ref())?;
            let totals = element.attribute(Some(CALCEXT_NS), "contains-footer")?;
            // ODF 1.4 Part 3 §9.4.15: without a name it is a filter.
            if let Some(name) = name.filter(|name| !name.starts_with(ANONYMOUS))
                && let Some((sheet, area)) = target_range(element)?
                && let Some(&(index, _)) = index_of(&sheet)
            {
                let address = address.as_deref().unwrap_or_default().to_owned();
                charge.add(budget, 2 * name.len() + address.len())?;
                let totals = totals.as_deref() == Some("true");
                let range = Table::database_range(index, name.to_string(), area, totals);
                charge.push(&mut self.tables, range, budget)?;
                charge.push(&mut self.ranges, (name.to_string(), address), budget)?;
            }
        }
        Ok(())
    }

    /// Places the `rows` of the Sheet `index`, whose table is `table` and whose
    /// merges, if they change, are those of `plan`.
    fn put(
        &mut self,
        index: usize,
        rows: NewRows,
        table: Option<Scanned>,
        changes: &Changes,
        plan: Option<&MergePlan>,
    ) -> Result<()> {
        let (last, mut others) = match table {
            Some(table) => {
                let of_sheet = changes.range((index, 0, 0)..(index + 1, 0, 0));
                let given = of_sheet.filter(|(_, change)| !change.cell.is_empty());
                // A new array takes its rows to the end.
                let lowest = given
                    .map(|(&(_, row, column), change)| {
                        let array = change.cell.array(row, column);
                        array.map_or(row, CellRange::last_row)
                    })
                    .max();
                (table.last.max(lowest), table.merges)
            }
            None => (None, Vec::new()),
        };
        if let Some(plan) = plan {
            others.clone_from(&plan.all);
        }
        let pivots = self.pivots.iter().filter(|(of, _)| *of == index);
        others.extend(pivots.map(|&(_, range)| range));
        let taken = others
            .iter()
            .map(|range| (range.first_row(), range.last_row()));
        let last = last_taken(last, taken);
        let first = last.map_or(0, |last| last.saturating_add(1));
        Table::start_growth(&mut self.tables, index, first, &others);
        self.added.insert(index, rows.placed(first)?);
        Ok(())
    }

    /// Starts the rows again from the first, for another pass.
    pub(super) fn rewind(&mut self) -> Result<()> {
        self.added.values_mut().try_for_each(Added::rewind)
    }

    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        for added in self.added.values_mut() {
            added.release(budget);
        }
    }
}

fn read_failed(source: io::Error) -> Error {
    Error::io(
        "cannot read the added rows from their temporary file",
        source,
    )
}

/// The error of the rows that do not fit in the grid.
fn no_room() -> Error {
    let why = "the added rows go beyond the 1,048,576 rows of ods";
    Error::new(ErrorKind::LimitExceeded, why)
}

fn write_row(out: &mut impl Write, cells: &[(u16, Change)]) -> io::Result<()> {
    write_len(out, cells.len())?;
    for (column, change) in cells {
        out.write_all(&column.to_le_bytes())?;
        let style = change.style.and_then(StyleId::index).map(|style| style + 1);
        write_len(out, style.unwrap_or(0))?;
        write_len(out, change.renames)?;
        let date = DATE_KINDS
            .iter()
            .position(|kind| Some(*kind) == change.date);
        let date = date.and_then(|at| u8::try_from(at + 1).ok());
        let flags = [
            u8::from(change.serial.is_some()),
            u8::from(change.rich.is_some()),
        ];
        out.write_all(&[date.unwrap_or(0), flags[0], flags[1]])?;
        change.cell.write(out)?;
        if let Some(serial) = &change.serial {
            serial.write(out)?;
        }
        if let Some(rich) = &change.rich {
            write_rich(out, rich)?;
        }
    }
    Ok(())
}

/// A Cell that [`write_row`] wrote.
fn read_cell(from: &mut impl Read) -> io::Result<(u16, Change)> {
    let column = u16::from_le_bytes(read(from)?);
    let style = read_u32(from)?.checked_sub(1).map(StyleId::from_index);
    let renames = usize::try_from(read_u32(from)?).map_err(io::Error::other)?;
    let [date, serial, rich] = read(from)?;
    let date = usize::from(date).checked_sub(1);
    let change = Change {
        style,
        renames,
        date: date.and_then(|at| DATE_KINDS.get(at).copied()),
        cell: Ready::read(from)?,
        serial: (serial == 1).then(|| Ready::read(from)).transpose()?,
        rich: (rich == 1).then(|| read_rich(from)).transpose()?,
    };
    Ok((column, change))
}
