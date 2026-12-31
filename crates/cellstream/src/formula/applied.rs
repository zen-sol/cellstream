//! The Formulas that many Cells share, written for the first one, once rows and
//! columns move (spec §9.6): those of a conditional format and of a validation.
//! Where the references of two Cells do not move alike, each part of the Cells
//! has Formulas of its own, as in Excel.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::ast::Area;
use super::rename::{Given, Stuck, replace_areas};
use crate::CellRange;
use crate::moves::{Line, Move};
use crate::sheet_name::Cited;

/// The parts that the Cells of one Formula can divide into: more come only
/// from ranges that grow with each Cell, cut by a deletion.
const MAX_PARTS: usize = 1_000;

/// The Cells that some Formulas are for, and their texts without `=` for the
/// first row and the first column of all of them ([`first_cell`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Applied {
    pub(crate) ranges: Vec<CellRange>,
    pub(crate) texts: Vec<String>,
}

/// Why some Formulas cannot follow.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unmoved {
    /// A Cell that is left would cite only deleted Cells.
    Gone,
    Stuck(Stuck),
    /// Past [`MAX_PARTS`].
    TooMany,
}

impl From<Stuck> for Unmoved {
    fn from(why: Stuck) -> Self {
        Self::Stuck(why)
    }
}

/// Some of the Cells, whose references move alike.
struct Part {
    /// Each with the place in the list of the range that it comes from.
    ranges: Vec<(usize, CellRange)>,
    /// The row and the column that the texts are for.
    base: (u32, u32),
    texts: Vec<String>,
}

/// Where the insertions and the deletions after `applied` was `given` put it,
/// in more parts if its references do not all move alike; none if its Cells
/// are all deleted.
pub(crate) fn follow_applied(
    applied: &Applied,
    given: &Given<'_>,
) -> Result<Vec<Applied>, Unmoved> {
    follow_parts(applied, given, false)
}

/// The Formula of a calculated column of a table, `text` for the first of its
/// `cells`, after the insertions and the deletions that `given` does not know:
/// as most of the Cells have it, for the one in the row `first`. Those that
/// would cite only deleted Cells do not count, unless all do.
pub(crate) fn follow_column(
    text: &str,
    cells: CellRange,
    first: u32,
    given: &Given<'_>,
) -> Result<String, Unmoved> {
    let mut applied = Applied {
        ranges: vec![cells],
        texts: vec![text.to_owned()],
    };
    let rows = |part: &Applied| {
        let rows = part.ranges.iter();
        rows.map(|range| range.last_row() - range.first_row() + 1)
            .sum::<u32>()
    };
    let mut parts = follow_parts(&applied, given, true)?;
    if parts.is_empty() {
        // Only rows inserted right below the header may be left: they are as
        // the header would be, if it had the Formula.
        let (top, left) = first_cell([cells].into_iter());
        let above = (top.checked_sub(1).ok_or(Unmoved::Gone)?, left);
        let (right, last) = (cells.last_column(), cells.last_row());
        let header = CellRange::new(above.0, cells.first_column(), last, right);
        applied.ranges = header.into_iter().collect();
        applied.texts = rebased(&applied.texts, (top, left), above, false)?;
        parts = follow_parts(&applied, given, true)?;
    }
    let most = parts.into_iter().max_by_key(rows).ok_or(Unmoved::Gone)?;
    let from = first_cell(most.ranges.iter().copied());
    let mut texts = rebased(&most.texts, from, (first, from.1), false)?;
    texts.pop().ok_or(Unmoved::Gone)
}

/// [`follow_applied`], without the Cells that would cite only deleted ones if
/// it `drops` them.
fn follow_parts(
    applied: &Applied,
    given: &Given<'_>,
    drops: bool,
) -> Result<Vec<Applied>, Unmoved> {
    let mut parts = vec![Part {
        ranges: applied.ranges.iter().copied().enumerate().collect(),
        base: first_cell(applied.ranges.iter().copied()),
        texts: applied.texts.clone(),
    }];
    for (sheet, change) in given.renames.moves.since(given.moves) {
        let mut new = Vec::new();
        for part in parts {
            part.follow((change, sheet), given, drops, &mut new)?;
        }
        parts = joined(new)?;
        if parts.len() > MAX_PARTS {
            return Err(Unmoved::TooMany);
        }
    }
    let parts = parts.into_iter().map(|part| {
        let first = first_cell(part.ranges.iter().map(|(_, range)| *range));
        Ok(Applied {
            texts: rebased(&part.texts, part.base, first, false)?,
            ranges: part.ranges.into_iter().map(|(_, range)| range).collect(),
        })
    });
    parts.collect()
}

/// The first row and the first column of `ranges`, even if none of them has the
/// Cell there: the Formulas start from it, as Excel reads them (`applied` of
/// `generation-log-move-applied.json`).
fn first_cell(ranges: impl Iterator<Item = CellRange>) -> (u32, u32) {
    let cells = ranges.map(|range| (range.first_row(), range.first_column().into()));
    let first = cells.reduce(|a: (u32, u32), b| (a.0.min(b.0), a.1.min(b.1)));
    first.unwrap_or_default()
}

/// `texts` of the Cell `from` as the Cell `to` has them: a relative reference
/// that leaves the grid comes back in from the other end, as in Excel. With
/// `anew`, two that say the same are the same text.
fn rebased(
    texts: &[String],
    from: (u32, u32),
    to: (u32, u32),
    anew: bool,
) -> Result<Vec<String>, Stuck> {
    let shift = |index: u32, from: u32, to: u32, size: u32| {
        let index = i64::from(index) + i64::from(to) - i64::from(from);
        u32::try_from(index.rem_euclid(size.into())).unwrap_or(0)
    };
    let one = |text: &String| {
        if from == to && !anew {
            return Ok(text.clone());
        }
        let new = replace_areas(text, anew, |mut area, _| {
            for row in area.rows().filter(|row| !row.absolute) {
                row.index = shift(row.index, from.0, to.0, crate::grid::MAX_ROW + 1);
            }
            for column in area.columns().filter(|column| !column.absolute) {
                let size = u32::from(crate::grid::MAX_COLUMN) + 1;
                let index = shift(column.index.into(), from.1, to.1, size);
                column.index = u16::try_from(index).unwrap_or(0);
            }
            Ok(Some(area))
        })?;
        Ok(match new {
            Cited::New(new) => new,
            Cited::Same | Cited::Gone => text.clone(),
        })
    };
    texts.iter().map(one).collect()
}

/// The rows, or the columns, that `area` says, each with whether it is
/// absolute.
fn ends(mut area: Area, line: Line) -> Vec<(u32, bool)> {
    match line {
        Line::Row => area.rows().map(|row| (row.index, row.absolute)).collect(),
        Line::Column => area
            .columns()
            .map(|column| (column.index.into(), column.absolute))
            .collect(),
    }
}

/// `range` with only its lines from `first` to `last`.
fn with_lines(range: CellRange, line: Line, (first, last): (u32, u32)) -> Option<CellRange> {
    match line {
        Line::Row => CellRange::new(first, range.first_column(), last, range.last_column()),
        Line::Column => CellRange::new(
            range.first_row(),
            u16::try_from(first).ok()?,
            range.last_row(),
            u16::try_from(last).ok()?,
        ),
    }
}

impl Part {
    /// Adds to `new` what `change`, of the Sheet numbered `sheet`, makes of it,
    /// as [`follow_parts`].
    fn follow(
        self,
        (change, sheet): (Move, usize),
        given: &Given<'_>,
        drops: bool,
        new: &mut Vec<Self>,
    ) -> Result<(), Unmoved> {
        let own = given.sheet == Some(sheet);
        let base = match change.line {
            Line::Row => self.base.0,
            Line::Column => self.base.1,
        };
        let Some(cuts) = self.cuts(change, sheet, given, base)? else {
            new.push(self);
            return Ok(());
        };
        // The pieces of the ranges by the cut before them: all the Cells of one
        // move alike.
        let mut segments = BTreeMap::<Option<u32>, Vec<(usize, CellRange)>>::new();
        for &(origin, range) in &self.ranges {
            let (first, last) = change.lines(range);
            let mut from = first;
            while from <= last {
                let next = cuts.range(from + 1..).next().copied();
                let to = next.map_or(last, |next| last.min(next - 1));
                let cut = cuts.range(..=from).next_back().copied();
                let piece = with_lines(range, change.line, (from, to));
                let pieces = segments.entry(cut).or_default();
                pieces.extend(piece.map(|piece| (origin, piece)));
                from = to + 1;
            }
        }
        'segments: for pieces in segments.into_values() {
            let lines = pieces.iter().map(|(_, piece)| change.lines(*piece).0);
            let place = |line| {
                if own { change.place(line) } else { Some(line) }
            };
            // The first Cell that is left says how the others move.
            let Some((old, now)) = lines.filter_map(|line| Some((line, place(line)?))).min() else {
                continue;
            };
            let at = |line| match change.line {
                Line::Row => (line, self.base.1),
                Line::Column => (self.base.0, line),
            };
            let mut texts = rebased(&self.texts, self.base, at(old), false)?;
            for text in &mut texts {
                let moved = replace_areas(text, false, |area, owner| {
                    move_area(area, &given.sheets(owner), sheet, change)
                })?;
                match moved {
                    Cited::New(new) => *text = new,
                    Cited::Same => {}
                    Cited::Gone if drops => continue 'segments,
                    Cited::Gone => return Err(Unmoved::Gone),
                }
            }
            let moved = |(origin, piece)| {
                if !own {
                    return Some((origin, piece));
                }
                let range = change.range(piece, true)?;
                let end = change.size() - 1;
                let of = self.ranges.iter().filter(|(of, _)| *of == origin);
                let mut whole = of.map(|(_, range)| change.lines(*range) == (0, end));
                if !whole.any(|whole| whole) {
                    return Some((origin, range));
                }
                // As in Excel, a whole one stays whole: its new first lines are
                // as those after them, and the last ones as those before.
                let ((old, old_last), (mut first, mut last)) =
                    (change.lines(piece), change.lines(range));
                if old == 0 {
                    first = 0;
                }
                let next = if change.inserts { 0 } else { change.count };
                if old_last == end || old_last + 1 == change.at && change.at + next > end {
                    last = end;
                }
                Some((origin, with_lines(range, change.line, (first, last))?))
            };
            new.push(Self {
                ranges: pieces.into_iter().filter_map(moved).collect(),
                base: at(now),
                texts,
            });
            if new.len() > MAX_PARTS {
                return Err(Unmoved::TooMany);
            }
        }
        Ok(())
    }

    /// The lines where what `change` does to the Cells, or to what they cite,
    /// may not be what it does to those before; `None` if it does nothing.
    /// `base` is the line that the texts are for.
    fn cuts(
        &self,
        change: Move,
        sheet: usize,
        given: &Given<'_>,
        base: u32,
    ) -> Result<Option<BTreeSet<u32>>, Unmoved> {
        let own = given.sheet == Some(sheet);
        let (size, end) = (change.size(), change.at + change.count);
        // What does not go to a place of its own.
        let lost = if change.inserts {
            (size - change.count, size)
        } else {
            (change.at, end)
        };
        let mut cuts = BTreeSet::new();
        if own {
            cuts.extend([change.at, lost.0, lost.1]);
        }
        let mut cites = false;
        // The relative ends, and whether each is of a range.
        let mut relative = BTreeSet::new();
        for text in &self.texts {
            replace_areas(text, false, |area, owner| {
                if given.sheets(owner).contains(&sheet) {
                    let ends = ends(area, change.line);
                    cites |= !ends.is_empty();
                    let is_range = ends.len() > 1;
                    let moving = ends.iter().filter(|(_, absolute)| !absolute);
                    relative.extend(moving.map(|(index, _)| (*index, is_range)));
                }
                Ok(Some(area))
            })?;
        }
        if !own && !cites {
            return Ok(None);
        }
        for (index, is_range) in relative {
            // The line whose Cell cites `cited`.
            let citing = |cited: u32| {
                let line = i64::from(cited) - i64::from(index) + i64::from(base);
                u32::try_from(line.rem_euclid(size.into())).unwrap_or(0)
            };
            cuts.extend([0, change.at, lost.0, lost.1 % size].map(citing));
            if !is_range {
                continue;
            }
            // A whole row or column, which stays whole.
            cuts.extend([1, size - 1].map(citing));
            // The end of a range that is lost stops at the same place for all.
            let first = citing(lost.0);
            let past = first + (lost.1 - lost.0);
            for (first, past) in [(first, past.min(size)), (0, past.saturating_sub(size))] {
                for (_, range) in &self.ranges {
                    let lines = change.lines(*range);
                    let mut line = first.max(lines.0);
                    while line < past.min(lines.1 + 1) {
                        if own && !change.inserts && (change.at..end).contains(&line) {
                            line = end;
                            continue;
                        }
                        cuts.insert(line);
                        line += 1;
                        if cuts.len() > MAX_PARTS {
                            return Err(Unmoved::TooMany);
                        }
                    }
                }
            }
        }
        Ok(Some(cuts))
    }
}

/// Where `area`, of `sheets`, goes with `change` of the Sheet numbered `sheet`.
fn move_area(
    area: Area,
    sheets: &[usize],
    sheet: usize,
    change: Move,
) -> Result<Option<Area>, Stuck> {
    if !sheets.contains(&sheet) {
        return Ok(Some(area));
    }
    let new = change.area(area, false);
    if sheets.len() > 1 && new != Some(area) {
        return Err(Stuck::Apart);
    }
    Ok(new)
}

/// `parts` with those that say the same together.
fn joined(parts: Vec<Part>) -> Result<Vec<Part>, Stuck> {
    if parts.len() < 2 {
        return Ok(parts);
    }
    let mut places = HashMap::<Vec<String>, usize>::new();
    let mut joined = Vec::<Part>::new();
    for part in parts {
        let key = rebased(&part.texts, part.base, (0, 0), true)?;
        let place = *places.entry(key).or_insert(joined.len());
        match joined.get_mut(place) {
            Some(same) => same.ranges.extend(part.ranges),
            None => joined.push(part),
        }
    }
    for part in &mut joined {
        part.ranges
            .sort_by_key(|(origin, range)| (*origin, range.first_row(), range.first_column()));
        let mut united: Vec<(usize, CellRange)> = Vec::with_capacity(part.ranges.len());
        for &(origin, range) in &part.ranges {
            match united.last_mut() {
                Some((same, last)) if *same == origin && union(*last, range).is_some() => {
                    *last = union(*last, range).unwrap_or(*last);
                }
                _ => united.push((origin, range)),
            }
        }
        part.ranges = united;
    }
    Ok(joined)
}

/// The rectangle of `a` and of `b` after it, if they are one.
fn union(a: CellRange, b: CellRange) -> Option<CellRange> {
    let columns = (a.first_column(), a.last_column()) == (b.first_column(), b.last_column());
    let rows = (a.first_row(), a.last_row()) == (b.first_row(), b.last_row());
    let below = columns && a.last_row() + 1 == b.first_row();
    let beside = rows && a.last_column() + 1 == b.first_column();
    (below || beside).then(|| {
        CellRange::new(
            a.first_row(),
            a.first_column(),
            b.last_row(),
            b.last_column(),
        )
    })?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formula::Holder;
    use crate::grid::GRID;
    use crate::sheet_name::Renames;

    /// The Sheets `own`, that of the Formulas, and `data`, with `changes`:
    /// `r+3` inserts a row before the row 3 of `own`, `c-5:6` deletes the
    /// columns E and F, `d` is a row of `data`.
    fn moved(changes: &str) -> Renames {
        let mut renames = Renames::default();
        renames.sheets = vec![(0, "own".into()), (1, "data".into())];
        for change in changes.split(' ') {
            let (what, lines) = change.split_at(2);
            let (first, last) = lines.split_once(':').unwrap_or((lines, lines));
            let [first, last] = [first, last].map(|line| line.parse::<u32>().unwrap());
            let line = if what.starts_with('c') {
                Line::Column
            } else {
                Line::Row
            };
            let lines = (first - 1, last - first + 1);
            let change = Move::new(line, what.ends_with('+'), lines, GRID).unwrap();
            let sheet = usize::from(what.starts_with('d'));
            renames.moves.push(sheet, change.unwrap());
        }
        renames
    }

    fn follow(ranges: &str, text: &str, changes: &str) -> String {
        let applied = Applied {
            ranges: ranges.split(' ').map(|r| r.parse().unwrap()).collect(),
            texts: vec![text.into()],
        };
        let given = Given {
            renames: &moved(changes),
            names: 0,
            moves: 0,
            sheet: Some(0),
            holder: Holder::Formula,
        };
        let parts = match follow_applied(&applied, &given) {
            Ok(parts) => parts,
            Err(why) => return format!("{why:?}"),
        };
        let parts = parts.iter().map(|part| {
            let ranges: Vec<_> = part.ranges.iter().map(ToString::to_string).collect();
            format!("{} {}", ranges.join(" "), part.texts.join(" "))
        });
        parts.collect::<Vec<_>>().join(" | ")
    }

    // What Excel makes of a conditional format and of a validation, from
    // `applied` of `generation-log-move-applied.json`.
    #[test]
    fn the_cells_and_their_formulas_follow_as_in_excel() {
        for (ranges, text, changes, expected) in [
            ("E3:E6", "$A3>4", "r+3", "E4:E7 $A4>4"),
            ("E3:E6", "$A3>4", "r+4", "E3:E7 $A3>4"),
            ("E3:E6", "$A3>4", "r+7", "E3:E7 $A3>4"),
            ("E3:E6", "$A3>4", "r-3:3", "E3:E5 $A3>4"),
            ("E3:E6", "$A3>4", "r-3:4", "E3:E4 $A3>4"),
            ("E3:E6", "$A3>4", "r-6:6", "E3:E5 $A3>4"),
            ("E3:E6", "$A3>4", "r-3:6", ""),
            ("E3:E6", "$A3>4", "r+7 r-3:6", "E3:E3 $A3>4"),
            ("E3:E6", "E2>0", "r+3", "E4:E4 E2>0 | E5:E7 E4>0"),
            ("E3:E6", "E2>0", "r+4", "E3:E4 E6:E7 E2>0 | E5:E5 E3>0"),
            ("E3:E6", "E2>0", "r+4 r-4:4", "E3:E6 E2>0"),
            ("E3:E6", "A5>0", "r+4", "E3:E4 A6>0 | E5:E7 A7>0"),
            ("E3:E6", "A5>0", "r+5", "E3:E5 A6>0 | E6:E7 A8>0"),
            ("E3:E6", "A5>0", "r-4:4", "E3:E3 A4>0 | E4:E5 A6>0"),
            ("E3:E6", "$A$5>0", "r+5", "E3:E7 $A$6>0"),
            (
                "E3:E6",
                "SUM($A$3:$A$6)>0",
                "r-5:5",
                "E3:E5 SUM($A$3:$A$5)>0",
            ),
            (
                "E3:E6",
                "SUM(A3:A4)>0",
                "r+4",
                "E3:E4 SUM(A3:A5)>0 | E5:E7 SUM(A5:A6)>0",
            ),
            (
                "E3:E6",
                "SUM(A3:A4)>0",
                "r-4:4",
                "E3:E3 SUM(A3:A3)>0 | E4:E5 SUM(A4:A5)>0",
            ),
            ("E3:E6", "SUM(A3:A4)>0", "r-3:4", "E3:E4 SUM(A3:A4)>0"),
            (
                "E3:E6",
                "$A3<>$A2",
                "r+5",
                "E3:E5 E7:E7 $A3<>$A2 | E6:E6 $A6<>$A4",
            ),
            ("E3:E6 G1:G2", "A1>0", "r+3", "E4:E7 G1:G3 A1>0"),
            ("E3:E6 G1:G2", "A1>0", "r-1:1", "E2:E5 G1:G1 A1>0"),
            ("E3:E6 G1:G2", "A1>0", "r-1:2", "E1:E4 A1>0"),
            ("E3:E6 G1:G2", "A1>0", "c-5:5", "F1:F2 C1>0"),
            ("E3:E4 E7:E8", "A3>0", "r+5", "E3:E5 E8:E9 A3>0"),
            ("E3:F6", "E$1>0", "c+5", "F3:G6 F$1>0"),
            ("E3:F6", "E$1>0", "c+6", "E3:G6 E$1>0"),
            ("E3:F6", "E$1>0", "c+7", "E3:G6 E$1>0"),
            ("E3:F6", "E$1>0", "c-5:5", "E3:E6 E$1>0"),
            ("E1:E1048576", "A1>0", "r+5", "E1:E1048576 A1>0"),
            ("E1:E1048576", "A1>0", "r-1:1", "E1:E1048576 A1>0"),
            (
                "E2:E1048576",
                "E1>0",
                "r+5",
                "E2:E5 E7:E1048576 E1>0 | E6:E6 E4>0",
            ),
            (
                "E1048570:E1048576",
                "A1048570>0",
                "r+1",
                "E1048571:E1048576 A1048571>0",
            ),
            ("E1048576", "$A$1>0", "r+3", ""),
            ("E3:E6", "data!A3>0", "r+3", "E4:E7 data!A3>0"),
            ("E3:E6", "data!A3>0", "r-3:3", "E3:E5 data!A4>0"),
            (
                "E3:E6",
                "COUNT(data!$A$3:$A$6)>0",
                "d+4",
                "E3:E6 COUNT(data!$A$3:$A$7)>0",
            ),
            (
                "E3:E6",
                "data!$A$3+E2>0",
                "r+3",
                "E4:E4 data!$A$3+E2>0 | E5:E7 data!$A$3+E4>0",
            ),
        ] {
            let found = follow(ranges, text, changes);
            assert_eq!(found, expected, "{ranges} {text} {changes}");
        }
    }

    // Spec §9.6 (F3): a Cell that is left and would cite only deleted Cells,
    // where Excel writes `#REF!`.
    #[test]
    fn a_cell_that_would_cite_nothing_is_gone() {
        for (ranges, text, changes) in [
            ("E3:E6", "E2>0", "r-3:3"),
            ("E3:E6", "E2>0", "r-2:2"),
            ("E3:E6", "A5>0", "r-5:5"),
            ("E3:E6", "$A$5>0", "r-5:5"),
            ("E3:E6", "data!A3>0", "d-3:3"),
            ("E1:E10", "A1048576>0", "r+5"),
        ] {
            let found = follow(ranges, text, changes);
            assert_eq!(found, "Gone", "{ranges} {text} {changes}");
        }
    }

    // Spec §9.6 (F7): the Formula of a calculated column in G5:G9, whose first
    // row is then `first`, 1-based; the first ones as in
    // `move-tables-excel.xlsx`.
    #[test]
    fn a_column_has_the_formula_of_most_of_its_cells() {
        for (text, changes, first, expected) in [
            ("N(G4)+D5", "r+5", 5, "N(G4)+D5"),
            ("N(G4)+D5", "r+7", 5, "N(G4)+D5"),
            ("N(G4)+D5", "r+2", 6, "N(G5)+D6"),
            ("D5*$A$1", "r+1 c+2", 6, "E6*$A$2"),
            // The Cell below the deleted one would cite nothing.
            ("N(G4)+D5", "r-7:7", 5, "N(G4)+D5"),
            // All the first ones deleted, and new ones above them.
            ("N(G4)+D5", "r+5:6 r-7:11", 5, "N(G4)+D5"),
            ("D5*$A$1", "r+1 r+6:7 r-8:12", 6, "D6*$A$2"),
            ("data!D5", "d+1", 5, "data!D6"),
            ("$A$1+D5", "r-1:1", 4, "Gone"),
        ] {
            let given = Given {
                renames: &moved(changes),
                names: 0,
                moves: 0,
                sheet: Some(0),
                holder: Holder::Formula,
            };
            let cells = "G5:G9".parse().unwrap();
            let found = follow_column(text, cells, first - 1, &given);
            let found = found.unwrap_or_else(|why| format!("{why:?}"));
            assert_eq!(found, expected, "{text} {changes}");
        }
    }

    // Spec §9.6: where Excel changes what some Cells cite, each goes on citing
    // the same Cells.
    #[test]
    fn each_cell_cites_what_it_did() {
        for (ranges, text, changes, expected) in [
            (
                "E3:E6",
                "data!A3>0",
                "d+4",
                "E3:E3 data!A3>0 | E4:E6 data!A5>0",
            ),
            ("E1:E1048576", "A1>0", "r+1", "E1:E1048576 A1>0"),
            (
                "E1:E1048576",
                "A1>0",
                "r-1048570:1048576",
                "E1:E1048576 A1>0",
            ),
            ("E3:E6", "A5>0", "r+7", "E3:E4 A5>0 | E5:E7 A8>0"),
            ("C3:F6", "B$3>0", "c+5", "C3:E6 G3:G6 B$3>0 | F3:F6 D$3>0"),
            (
                "E1:E3",
                "SUM($A$1:A4)>0",
                "r-4:6",
                "E1:E1 SUM($A$1:A3)>0 | E2:E2 SUM($A$1:A3)>0 | E3:E3 SUM($A$1:A3)>0",
            ),
        ] {
            let found = follow(ranges, text, changes);
            assert_eq!(found, expected, "{ranges} {text} {changes}");
        }
        assert_eq!(
            follow("E1:E5000", "SUM(data!$A$1:A1)>0", "d-2:4000"),
            "TooMany"
        );
        assert_eq!(follow("E3", "SUM(own:data!A3)>0", "r+1"), "Stuck(Apart)");
    }

    // Against the same changes on each Cell alone.
    #[test]
    fn the_parts_are_the_cells_one_by_one() {
        let mut state = 11_u32;
        let mut next = |below: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) % below
        };
        for _ in 0..3_000 {
            let changes: Vec<_> = (0..=next(3))
                .map(|_| {
                    let (what, at) = (["r+", "r-", "d+", "d-"], next(12) + 1);
                    let what = what[usize::try_from(next(4)).unwrap()];
                    format!("{what}{at}:{}", at + next(3))
                })
                .collect();
            let renames = moved(&changes.join(" "));
            let given = Given {
                renames: &renames,
                names: 0,
                moves: 0,
                sheet: Some(0),
                holder: Holder::Formula,
            };
            let (first, last) = (next(6), next(6) + 6);
            let texts = [
                "A4+1",
                "SUM(A5:A7)",
                "SUM($A$6:A5)",
                "data!A6",
                "data!A4:$A$8",
            ];
            let text = texts[usize::try_from(next(5)).unwrap()];
            let at = |first, last| CellRange::new(first, 4, last, 4).unwrap();
            // The text is for the row 5.
            let of = |row: u32| rebased(&[text.into()], (4, 4), (row, 4), true).unwrap();
            let whole = Applied {
                ranges: vec![at(first, last)],
                texts: of(first),
            };
            let mut alone = Vec::new();
            let mut any_gone = false;
            for row in first..=last {
                let one = Applied {
                    ranges: vec![at(row, row)],
                    texts: of(row),
                };
                match follow_applied(&one, &given) {
                    // The rows after the first are new.
                    Ok(parts) => alone.extend(parts),
                    Err(why) => {
                        assert_eq!(why, Unmoved::Gone);
                        any_gone = true;
                    }
                }
            }
            let Ok(parts) = follow_applied(&whole, &given) else {
                assert!(any_gone, "{changes:?} {text}");
                continue;
            };
            assert!(!any_gone, "{changes:?} {text}");
            let find = |row: u32| {
                let mut found = Vec::new();
                for part in &parts {
                    let ranges = &part.ranges;
                    if ranges
                        .iter()
                        .any(|r| (r.first_row()..=r.last_row()).contains(&row))
                    {
                        let base = first_cell(ranges.iter().copied());
                        found.push(rebased(&part.texts, base, (row, 4), true).unwrap());
                    }
                }
                found
            };
            for one in &alone {
                let row = first_cell(one.ranges.iter().copied()).0;
                let texts = rebased(&one.texts, (row, 4), (row, 4), true).unwrap();
                assert_eq!(find(row), [texts], "{changes:?} {text} {row}");
            }
        }
    }
}
