//! Where the pivot tables of a Sheet are, whose Cells the Editor does not
//! change: a refresh writes them anew (spec §9.6).

use std::io::{Read, Seek};

use super::package::{MAIN_NS, PIVOT_TABLE_REL};
use super::unread::each_relationship;
use super::{broken, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::unread::each_element;
use crate::zip_source::ZipSource;
use crate::{CellRange, Result};

/// A pivot table: its body and the filters above it, the page area.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pivot {
    /// The `ref` of `<location>` ([ECMA-376-1] §18.10.1.49).
    pub(super) body: CellRange,
    /// The rows and columns of filters.
    filters: (u32, u32),
}

impl Pivot {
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
    for part in &parts {
        let (mut body, mut rows, mut columns, mut fields) = (None, None, 1, 0);
        let mut root = true;
        each_element(zip, part, budget, |element, _| {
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
            broken("the pivot table has no location that can be read").at_part(part)
        })?;
        // Without `rowPageCount` the filters are one below the other.
        let filters = (rows.unwrap_or(fields), columns);
        charge.push(&mut pivots, Pivot { body, filters }, budget)?;
    }
    Ok(pivots)
}
