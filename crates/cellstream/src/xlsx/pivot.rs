//! Where the pivot tables of a Sheet are, whose Cells the Editor does not
//! change: a refresh writes them anew (spec §9.6).

use std::io::{Read, Seek};

use super::package::{MAIN_NS, PIVOT_TABLE_REL};
use super::rewrite::{first_cell, location};
use super::unread::each_relationship;
use super::{broken, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::moves::Move;
use crate::unread::each_element;
use crate::zip_source::ZipSource;
use crate::{CellRange, Error, ErrorKind, Result};

/// The estimated bytes of the new place of a pivot table in a map, without its
/// texts.
pub(super) const PIVOT_ESTIMATE: usize = 2 * size_of::<(Vec<u8>, String)>();

/// A pivot table: its body and the filters above it, the page area.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pivot {
    /// The `ref` of `<location>` ([ECMA-376-1] §18.10.1.49).
    pub(super) body: CellRange,
    /// The rows and columns of filters.
    filters: (u32, u32),
}

impl Pivot {
    /// A pivot table of `body`, with no filters.
    pub(crate) fn new(body: CellRange) -> Self {
        let filters = (0, 0);
        Self { body, filters }
    }

    /// Takes the rows and the columns of filters.
    pub(crate) fn set_filters(&mut self, rows: u32, columns: u32) {
        self.filters = (rows, columns);
    }

    /// Whether the Cell is of the table. The page area ends one row above the
    /// body and begins in its first column; each filter takes two Cells, and a
    /// column parts those side by side ([ECMA-376-1] Part 1, "Page field
    /// layout"; [MS-XLS] 2.2.5.4.10.1.3).
    pub(super) fn holds(&self, row: u32, column: u32) -> bool {
        let body = self.body;
        let (first_row, first_column) = (body.first_row(), u32::from(body.first_column()));
        if column < first_column {
            return false;
        }
        if row >= first_row {
            return row <= body.last_row() && column <= u32::from(body.last_column());
        }
        let (rows, columns) = self.filters;
        let across = column - first_column;
        row < first_row.saturating_sub(1)
            && row >= first_row.saturating_sub(rows.saturating_add(1))
            && across / 3 < columns
            && across % 3 != 2
    }

    /// Its first and last row, filters included.
    pub(crate) fn rows(&self) -> (u32, u32) {
        let first = self.body.first_row();
        let above = match self.filters {
            (0, _) | (_, 0) => 0,
            (rows, _) => rows.saturating_add(1),
        };
        (first.saturating_sub(above), self.body.last_row())
    }

    /// The Cells between which nothing is inserted or deleted, as in Excel
    /// (`generation-log-move-pivots.json`): those from the first filter to the
    /// end of the body, or of the filters if they are wider.
    fn whole(&self) -> CellRange {
        let body = self.body;
        let first = body.first_column();
        let filters = match self.filters {
            (0, _) | (_, 0) => first,
            // Two Cells for each, and one between them.
            (_, columns) => u16::try_from(columns.saturating_mul(3).saturating_sub(2))
                .map_or(u16::MAX, |across| first.saturating_add(across)),
        };
        let last = body.last_column().max(filters);
        CellRange::new(self.rows().0, first, body.last_row(), last).unwrap_or(body)
    }

    /// The table, of `sheet`, after `change`: it moves whole.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for one that is divided, deleted or pushed
    /// off the end of the grid.
    pub(super) fn follow(self, change: Move, sheet: &str) -> Result<Self> {
        let whole = self.whole();
        let at = first_cell(whole, sheet);
        if change.falls(change.lines(whole).1) {
            return Err(change.full().with_location(at));
        }
        let body = change.range(self.body, false);
        if let Some(body) = body.filter(|_| !change.divides(whole)) {
            return Ok(Self { body, ..self });
        }
        let why = format!(
            "rows and columns cannot be inserted or deleted inside the pivot table in {whole}, \
             filters included, and cellstream cannot delete it whole"
        );
        Err(Error::new(ErrorKind::EditRefused, why).with_location(at))
    }

    /// Refuses `what`, a new array Formula or merge of `sheet`, whose `range`
    /// holds a Cell of one of `pivots`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`].
    pub(crate) fn check_over(
        pivots: &[Self],
        sheet: &str,
        range: CellRange,
        what: &str,
    ) -> Result<()> {
        let rows = range.first_row()..=range.last_row();
        // The first row that it shares with the filters or with the body is
        // its own first or theirs.
        let touched = |pivot: &&Self| {
            [range.first_row(), pivot.rows().0, pivot.body.first_row()]
                .into_iter()
                .filter(|row| rows.contains(row))
                .any(|row| {
                    (range.first_column()..=range.last_column())
                        .any(|column| pivot.holds(row, column.into()))
                })
        };
        let Some(pivot) = pivots.iter().find(touched) else {
            return Ok(());
        };
        let why = format!(
            "{what} in {range} shares a Cell with the pivot table in {}, whose next refresh would \
             write over it",
            pivot.body
        );
        Err(Error::new(ErrorKind::EditRefused, why).with_location(first_cell(range, sheet)))
    }

    /// Refuses a changed Cell, at `row` and `column` of `sheet`, that is of
    /// one of `pivots`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`].
    pub(crate) fn check(pivots: &[Self], sheet: &str, row: u32, column: u32) -> Result<()> {
        let Some(pivot) = pivots.iter().find(|pivot| pivot.holds(row, column)) else {
            return Ok(());
        };
        let why = format!(
            "the Cell is of the pivot table in {}, whose next refresh would write over it",
            pivot.body
        );
        Err(Error::new(ErrorKind::EditRefused, why).with_location(location(sheet, row, column)))
    }
}

/// The pivot tables of the Sheet in the part `sheet`, counted in `charge`.
///
/// # Errors
///
/// `Corrupt` for one that cannot be found or placed, as a change could be in
/// it, `MemoryBudgetExceeded` if they do not fit, `Io` if reading fails.
pub(super) fn pivots<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    sheet: &str,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<Pivot>> {
    let found = pivot_parts(zip, sheet, charge, budget)?;
    Ok(found.into_iter().map(|(_, pivot)| pivot).collect())
}

/// [`pivots`], each with the name of its part.
pub(super) fn pivot_parts<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    sheet: &str,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<(String, Pivot)>> {
    let mut parts: Vec<String> = Vec::new();
    each_relationship(zip, sheet, budget, |kind, target, budget| {
        if kind == PIVOT_TABLE_REL {
            let target =
                target.ok_or_else(|| corrupt(sheet, "a pivot table is outside the package"))?;
            charge.add(budget, target.len())?;
            charge.push(&mut parts, target.to_owned(), budget)?;
        }
        Ok(())
    })?;
    let mut pivots = Vec::new();
    for part in parts {
        let (mut body, mut rows, mut columns, mut fields) = (None, None, 1, 0);
        let mut root = true;
        each_element(zip, &part, budget, |element, _| {
            if std::mem::take(&mut root) {
                return Ok(true);
            }
            let number = |name| {
                let text = element.attribute(None, name).ok().flatten()?;
                text.trim().parse::<u32>().ok()
            };
            if element.is(MAIN_NS, "location") {
                let range = element.attribute(None, "ref")?;
                body = range.and_then(|range| range.trim().parse::<CellRange>().ok());
                rows = number("rowPageCount");
                columns = number("colPageCount").unwrap_or(1);
            } else if element.is(MAIN_NS, "pageFields") {
                fields = number("count").unwrap_or(0);
            }
            Ok(false)
        })?;
        let body = body.ok_or_else(|| {
            broken("the pivot table has no location that can be read").at_part(&*part)
        })?;
        // Without `rowPageCount` the filters are one below the other.
        let filters = (rows.unwrap_or(fields), columns);
        charge.push(&mut pivots, (part, Pivot { body, filters }), budget)?;
    }
    Ok(pivots)
}
