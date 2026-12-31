//! The rows and the columns that an Editor inserts and deletes (spec §9.6):
//! where the others go, the same for every File Format.

use crate::formula::ast::Area;
use crate::grid::Grid;
use crate::{CellRange, Error, ErrorKind, Result};

/// Estimated bytes of one [`Move`] in an [`Axis`] and in the [`Moves`], whose
/// lists grow by doubling.
pub(crate) const MOVE_ESTIMATE: usize = 8 * size_of::<Piece>() + 2 * size_of::<(usize, Move)>();

/// What is inserted or deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    Row,
    Column,
}

/// An insertion or a deletion of rows or columns.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Move {
    pub(crate) line: Line,
    pub(crate) inserts: bool,
    pub(crate) at: u32,
    /// Never 0.
    pub(crate) count: u32,
    /// The last row or column of the grid.
    last: u32,
}

impl Move {
    /// The insertion of `count` lines before `at`, or the deletion of those
    /// from `at` on, in a Sheet of `grid`; none for a `count` of 0.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a line past the grid, also the last of
    /// a deletion.
    pub(crate) fn new(
        line: Line,
        inserts: bool,
        (at, count): (u32, u32),
        grid: Grid,
    ) -> Result<Option<Self>> {
        let (last, name) = match line {
            Line::Row => (grid.last_row, "row"),
            Line::Column => (u32::from(grid.last_column), "column"),
        };
        let left = (u64::from(last) + 1).saturating_sub(u64::from(at));
        if left == 0 || !inserts && u64::from(count) > left {
            let why = format!("a {name} beyond {}", grid.name);
            return Err(Error::new(ErrorKind::LimitExceeded, why));
        }
        let count = u32::try_from(left).map_or(count, |left| count.min(left));
        Ok((count > 0).then_some(Self {
            line,
            inserts,
            at,
            count,
            last,
        }))
    }

    /// Where the line `place` goes, `None` if it is deleted or falls off the
    /// end of the grid.
    pub(crate) fn place(self, place: u32) -> Option<u32> {
        if place < self.at {
            Some(place)
        } else if self.inserts {
            Some(place + self.count).filter(|place| *place <= self.last)
        } else {
            (place - self.at >= self.count).then(|| place - self.count)
        }
    }

    /// Where the line that is now at `place` was, `None` if it is inserted.
    fn back(self, place: u32) -> Option<u32> {
        if place < self.at {
            Some(place)
        } else if self.inserts {
            (place - self.at >= self.count).then(|| place - self.count)
        } else {
            Some(place + self.count)
        }
    }

    /// The Cell at `row` and `column`, with its line where `to` says.
    fn with_line(
        self,
        (row, column): (u32, u32),
        to: impl Fn(Self, u32) -> Option<u32>,
    ) -> Option<(u32, u32)> {
        Some(match self.line {
            Line::Row => (to(self, row)?, column),
            Line::Column => (row, to(self, column)?),
        })
    }

    /// Where the Cell at `cell` goes, `None` as [`place`](Self::place).
    pub(crate) fn cell(self, cell: (u32, u32)) -> Option<(u32, u32)> {
        self.with_line(cell, Self::place)
    }

    /// Whether it inserts lines inside `range`, or deletes a part of it.
    pub(crate) fn divides(self, range: CellRange) -> bool {
        let (first, last) = self.lines(range);
        if self.inserts {
            return first < self.at && self.at <= last;
        }
        let end = self.at + self.count;
        self.at <= last && first < end && (first < self.at || end <= last)
    }

    /// Whether it inserts lines before one of `range`, or deletes one of them.
    pub(crate) fn touches(self, range: CellRange) -> bool {
        let (first, last) = self.lines(range);
        let from = if self.inserts {
            first
        } else {
            first.saturating_sub(self.count - 1)
        };
        (from..=last).contains(&self.at)
    }

    /// The same deletion without its first line; `None` if it has no other.
    pub(crate) fn without_first(self) -> Option<Self> {
        (self.count > 1).then_some(Self {
            at: self.at + 1,
            count: self.count - 1,
            ..self
        })
    }

    /// How many lines the grid has.
    pub(crate) fn size(self) -> u32 {
        self.last + 1
    }

    /// Whether the line `place` falls off the end of the grid.
    pub(crate) fn falls(self, place: u32) -> bool {
        self.inserts && self.place(place).is_none()
    }

    /// Where the lines from `first` to `last` go: more if some are inserted
    /// between them, or also after the last one if they `spread`, fewer if some
    /// are deleted. As in Excel, a whole row or column stays whole.
    fn span(self, (first, last): (u32, u32), spread: bool) -> Option<(u32, u32)> {
        if (first, last) == (0, self.last) {
            return Some((first, last));
        }
        if self.inserts {
            let first = self.place(first)?;
            let last = if spread && last + 1 == self.at {
                last + self.count
            } else {
                self.place(last).unwrap_or(self.last)
            };
            return Some((first, last));
        }
        let end = self.at + self.count;
        let first = if first < self.at {
            first
        } else {
            first.max(end) - self.count
        };
        let last = if last < self.at {
            last
        } else if last < end {
            self.at.checked_sub(1)?
        } else {
            last - self.count
        };
        (first <= last).then_some((first, last))
    }

    /// The lines of `range`, first and last.
    pub(crate) fn lines(self, range: CellRange) -> (u32, u32) {
        match self.line {
            Line::Row => (range.first_row(), range.last_row()),
            Line::Column => (range.first_column().into(), range.last_column().into()),
        }
    }

    /// Where `range` goes, `None` if nothing of it is left.
    pub(crate) fn range(self, range: CellRange, spread: bool) -> Option<CellRange> {
        let (first, last) = self.span(self.lines(range), spread)?;
        match self.line {
            Line::Row => CellRange::new(first, range.first_column(), last, range.last_column()),
            Line::Column => CellRange::new(
                range.first_row(),
                u16::try_from(first).ok()?,
                range.last_row(),
                u16::try_from(last).ok()?,
            ),
        }
    }

    /// Where the `ends` of a reference go, each with whether it is absolute;
    /// `None` if nothing is left. As in Excel, what is relative in a defined
    /// name (`in_name`) starts from the Cell that uses it, and stays.
    fn ends(self, ends: [(u32, bool); 2], in_name: bool) -> Option<(u32, u32)> {
        let [(first, fixed), (last, last_fixed)] = ends;
        if in_name && !(fixed && last_fixed) {
            let one = |at, fixed| if fixed { self.place(at) } else { Some(at) };
            return Some((one(first, fixed)?, one(last, last_fixed)?));
        }
        let (low, high) = self.span((first.min(last), first.max(last)), false)?;
        Some(if first <= last {
            (low, high)
        } else {
            (high, low)
        })
    }

    /// Where the Cells of `area`, a reference to its Sheet, go; `None` if
    /// nothing of it is left.
    pub(crate) fn area(self, mut area: Area, in_name: bool) -> Option<Area> {
        match self.line {
            Line::Row => {
                let (first, last) = match &mut area {
                    Area::Cell(at) => {
                        let end = (at.row.index, at.row.absolute);
                        at.row.index = self.ends([end; 2], in_name)?.0;
                        return Some(area);
                    }
                    Area::Cells(first, last) => (&mut first.row, &mut last.row),
                    Area::Rows(first, last) => (first, last),
                    Area::Columns(..) | Area::Error => return Some(area),
                };
                let ends = [(first.index, first.absolute), (last.index, last.absolute)];
                (first.index, last.index) = self.ends(ends, in_name)?;
            }
            Line::Column => {
                let (first, last) = match &mut area {
                    Area::Cell(at) => {
                        let end = (at.column.index.into(), at.column.absolute);
                        let new = self.ends([end; 2], in_name)?.0;
                        at.column.index = u16::try_from(new).ok()?;
                        return Some(area);
                    }
                    Area::Cells(first, last) => (&mut first.column, &mut last.column),
                    Area::Columns(first, last) => (first, last),
                    Area::Rows(..) | Area::Error => return Some(area),
                };
                let ends = [
                    (first.index.into(), first.absolute),
                    (last.index.into(), last.absolute),
                ];
                let (low, high) = self.ends(ends, in_name)?;
                first.index = u16::try_from(low).ok()?;
                last.index = u16::try_from(high).ok()?;
            }
        }
        Some(area)
    }

    /// Whether some Cells of `range` fall off the end of the grid: not those
    /// of a whole row or column, which stays whole.
    pub(crate) fn cuts(self, range: CellRange) -> bool {
        let (first, last) = self.lines(range);
        (first, last) != (0, self.last) && self.falls(last)
    }

    /// The error of a Cell that falls off the end of the grid, without the
    /// place.
    pub(crate) fn full(self) -> Error {
        full(self.line)
    }
}

/// [`Move::full`] for a `line`.
pub(crate) fn full(line: Line) -> Error {
    let name = match line {
        Line::Row => "rows",
        Line::Column => "columns",
    };
    let why = format!(
        "the {name} inserted push it off the end of the Sheet, and it has a Value, a Formula or a \
         Style: delete some {name} at the end first"
    );
    Error::new(ErrorKind::EditRefused, why)
}

/// All the insertions and the deletions of an Editor, in order, each with the
/// number of its Sheet: a Formula given between them knows the first ones.
#[derive(Debug, Default)]
pub(crate) struct Moves(Vec<(usize, Move)>);

impl Moves {
    pub(crate) fn push(&mut self, sheet: usize, change: Move) {
        self.0.push((sheet, change));
    }

    /// How many there are.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Those after the first `known`, each with the number of its Sheet.
    pub(crate) fn since(&self, known: usize) -> impl Iterator<Item = (usize, Move)> {
        self.0.get(known..).unwrap_or_default().iter().copied()
    }

    /// Those of the Sheet numbered `sheet` after the first `known` of all.
    fn after(&self, known: usize, sheet: usize) -> impl Iterator<Item = Move> {
        let after = self.since(known);
        after.filter_map(move |(of, change)| (of == sheet).then_some(change))
    }

    /// Those of the Sheet numbered `sheet`, each with how many of all come
    /// before it.
    pub(crate) fn of(&self, sheet: usize) -> impl DoubleEndedIterator<Item = (usize, Move)> {
        let all = self.0.iter().enumerate();
        all.filter_map(move |(index, &(of, change))| (of == sheet).then_some((index, change)))
    }

    /// Where the Cell that was at `cell` of the Sheet numbered `sheet` after
    /// the first `known` of all is in the file; `None` for an inserted one.
    pub(crate) fn old_cell(
        &self,
        cell: (u32, u32),
        (known, sheet): (usize, usize),
    ) -> Option<(u32, u32)> {
        let before = self
            .of(sheet)
            .rev()
            .skip_while(|(index, _)| *index >= known);
        before
            .map(|(_, change)| change)
            .try_fold(cell, |cell, change| change.with_line(cell, Move::back))
    }

    /// Where the Cell at `cell` of the file, in the Sheet numbered `sheet`, is
    /// now, if it is still there.
    pub(crate) fn cell(&self, cell: (u32, u32), sheet: usize) -> Option<(u32, u32)> {
        self.after(0, sheet)
            .try_fold(cell, |cell, change| change.cell(cell))
    }

    /// Whether Cells of the Sheet numbered `sheet` moved after the first
    /// `known`.
    pub(crate) fn any(&self, known: usize, sheet: usize) -> bool {
        self.after(known, sheet).next().is_some()
    }

    /// Where `range`, some Cells of the file in the Sheet numbered `sheet`, is
    /// now; `None` if nothing of it is left. One inserted after its last ones
    /// is not of it.
    pub(crate) fn range(&self, range: CellRange, sheet: usize) -> Option<CellRange> {
        self.after(0, sheet)
            .try_fold(range, |range, change| change.range(range, false))
    }

    /// Where `area`, a reference to the Sheet numbered `sheet` that knows the
    /// first `known`, is now, in a defined name or not; `None` if nothing of it
    /// is left.
    // shortcut: every move for each reference; join them if thousands of calls
    // in a Workbook with many Formulas show up.
    pub(crate) fn area(
        &self,
        area: Area,
        (known, sheet): (usize, usize),
        in_name: bool,
    ) -> Option<Area> {
        self.after(known, sheet)
            .try_fold(area, |area, change| change.area(area, in_name))
    }
}

/// Some rows or columns, one after the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Piece {
    /// Where the first one is now.
    pub(crate) at: u32,
    pub(crate) count: u32,
    /// Where the first one was; for new ones the one that they all look like,
    /// the line before them, if there is any.
    old: Option<u32>,
    /// They are inserted.
    pub(crate) new: bool,
}

impl Piece {
    fn end(self) -> u32 {
        self.at + self.count
    }

    /// The old place that the last one comes from.
    fn last_old(self) -> Option<u32> {
        self.old.map(|old| {
            if self.new {
                old
            } else {
                old + (self.count - 1)
            }
        })
    }

    /// The first `count`, and the others.
    fn split(self, count: u32) -> (Self, Self) {
        let left = Self { count, ..self };
        let right = Self {
            at: self.at + count,
            count: self.count - count,
            old: self.old.map(|old| if self.new { old } else { old + count }),
            new: self.new,
        };
        (left, right)
    }
}

/// Where the rows, or the columns, of a Sheet are after the insertions and the
/// deletions made one after the other.
#[derive(Debug, Clone)]
pub(crate) struct Axis {
    last: u32,
    /// Those that are left and the new ones, in order: the old places never go
    /// down. After the last one all is empty.
    pieces: Vec<Piece>,
    /// Those that fell off the end of the grid.
    fallen: Vec<Piece>,
}

impl Axis {
    /// All where they were, up to the line `last`.
    pub(crate) fn new(last: u32) -> Self {
        let all = Piece {
            at: 0,
            count: last + 1,
            old: Some(0),
            new: false,
        };
        Self {
            last,
            pieces: vec![all],
            fallen: Vec::new(),
        }
    }

    /// Makes `change`, of this axis.
    pub(crate) fn apply(&mut self, change: Move) {
        let from = self.cut(change.at);
        if change.inserts {
            // Past the last one there are only empty lines.
            if self.pieces.last().map_or(0, |last| last.end()) < change.at {
                return;
            }
            let before = from.checked_sub(1).and_then(|at| self.pieces.get_mut(at));
            match before {
                Some(before) if before.new => before.count += change.count,
                before => {
                    let new = Piece {
                        at: 0,
                        count: change.count,
                        old: before.and_then(|before| before.last_old()),
                        new: true,
                    };
                    self.pieces.insert(from, new);
                }
            }
        } else {
            let to = self.cut(change.at + change.count);
            self.pieces.drain(from..to);
        }
        let mut at = 0;
        for piece in &mut self.pieces {
            piece.at = at;
            at += piece.count;
        }
        while let Some(piece) = self.pieces.pop_if(|piece| piece.end() > self.last + 1) {
            let (kept, fallen) = piece.split((self.last + 1).saturating_sub(piece.at));
            if kept.count > 0 {
                self.pieces.push(kept);
            }
            match self.fallen.last_mut() {
                Some(next) if !next.new && !fallen.new && fallen.last_old() < next.old => {
                    // What was between them, if anything, was deleted.
                    let gap = next.old.zip(fallen.last_old()).map(|(n, f)| n - f - 1);
                    if gap == Some(0) {
                        next.old = fallen.old;
                        next.count += fallen.count;
                    } else {
                        self.fallen.push(fallen);
                    }
                }
                _ => self.fallen.push(fallen),
            }
        }
    }

    /// Makes a piece start at `at`, if there is any there or after, and gives
    /// its index.
    fn cut(&mut self, at: u32) -> usize {
        let index = self.pieces.partition_point(|piece| piece.end() <= at);
        let Some(piece) = self.pieces.get_mut(index).filter(|piece| piece.at < at) else {
            return index;
        };
        let (left, right) = piece.split(at - piece.at);
        *piece = left;
        self.pieces.insert(index + 1, right);
        index + 1
    }

    /// Whether every line is where it was, and none is new.
    pub(crate) fn is_same(&self) -> bool {
        self.pieces == Self::new(self.last).pieces && self.fallen.is_empty()
    }

    /// Where the lines from `first` to `last` are now, in order, and the new
    /// ones that look like one of them.
    pub(crate) fn of(&self, first: u32, last: u32) -> impl Iterator<Item = Piece> {
        let from = self
            .pieces
            .partition_point(|piece| piece.last_old() < Some(first));
        let pieces = self.pieces.get(from..).unwrap_or_default().iter();
        pieces
            .take_while(move |piece| piece.old <= Some(last))
            .map(move |&piece| {
                let Some(old) = piece.old.filter(|_| !piece.new) else {
                    return piece;
                };
                let (_, piece) = piece.split(first.saturating_sub(old));
                let old = old.max(first);
                piece.split(piece.count.min(last - old + 1)).0
            })
    }

    /// Where the line `old` is now, if it is still there.
    pub(crate) fn place(&self, old: u32) -> Option<u32> {
        let mut pieces = self.of(old, old);
        pieces.find(|piece| !piece.new).map(|piece| piece.at)
    }

    /// The first and last place of what [`of`](Self::of) gives.
    pub(crate) fn hull(&self, first: u32, last: u32) -> Option<(u32, u32)> {
        self.of(first, last)
            .map(|piece| (piece.at, piece.end() - 1))
            .reduce(|(first, _), (_, last)| (first, last))
    }

    /// Whether one of the lines from `first` to `last` of before, and a new one
    /// that looks like one of them, fell off the end of the grid.
    pub(crate) fn fell(&self, first: u32, last: u32) -> (bool, bool) {
        let fell = |new| {
            let mut fallen = self.fallen.iter();
            fallen.any(|piece| {
                piece.new == new
                    && piece.old.is_some_and(|old| old <= last)
                    && piece.last_old() >= Some(first)
            })
        };
        (fell(false), fell(true))
    }

    /// The old places of the lines that are now from `first` to `last`, as
    /// first and last of each run.
    pub(crate) fn old(&self, first: u32, last: u32) -> impl Iterator<Item = (u32, u32)> {
        let from = self.pieces.partition_point(|piece| piece.end() <= first);
        let pieces = self.pieces.get(from..).unwrap_or_default().iter();
        pieces
            .take_while(move |piece| piece.at <= last)
            .filter(|piece| !piece.new)
            .filter_map(move |piece| {
                let old = piece.old?;
                let end = last.min(piece.end() - 1);
                Some((old + first.saturating_sub(piece.at), old + (end - piece.at)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Grid = Grid {
        last_row: 9,
        last_column: 9,
        name: "the grid",
    };

    fn make(axis: &mut Axis, inserts: bool, at: u32, count: u32) {
        let change = Move::new(Line::Row, inserts, (at, count), GRID).unwrap();
        axis.apply(change.unwrap());
    }

    /// Whether a line is new, and where it was or the line it looks like.
    type Look = (bool, Option<u32>);

    fn lines(axis: &Axis) -> Vec<Look> {
        let mut lines = Vec::new();
        for piece in &axis.pieces {
            assert_eq!(index(piece.at), lines.len());
            for n in 0..piece.count {
                let n = if piece.new { 0 } else { n };
                lines.push((piece.new, piece.old.map(|old| old + n)));
            }
        }
        lines
    }

    fn index(place: u32) -> usize {
        usize::try_from(place).unwrap()
    }

    // Against the same operations on a list of the lines, one by one.
    #[test]
    fn an_axis_is_the_list_of_its_lines() {
        let mut state = 7_u32;
        let mut next = |below: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) % below
        };
        for _ in 0..2_000 {
            let mut axis = Axis::new(9);
            let mut list: Vec<Look> = (0..10).map(|n| (false, Some(n))).collect();
            let mut fallen = Vec::new();
            for _ in 0..=next(6) {
                let (inserts, at) = (next(2) == 0, next(10));
                let count = next(10 - at) + 1;
                make(&mut axis, inserts, at, count);
                let (from, count) = (index(at), index(count));
                // Those past the end are empty.
                if inserts && from <= list.len() {
                    let like = from.checked_sub(1).and_then(|before| list[before].1);
                    list.splice(from..from, vec![(true, like); count]);
                    fallen.extend(list.split_off(list.len().min(10)));
                } else if !inserts {
                    let end = (from + count).min(list.len());
                    list.drain(from.min(end)..end);
                }
            }
            assert_eq!(lines(&axis), list);
            for first in 0..10 {
                let is = |new| move |line: &Look| *line == (new, Some(first));
                let place = list.iter().position(is(false));
                assert_eq!(axis.place(first).map(index), place);
                let fell = [false, true].map(|new| fallen.iter().any(is(new)));
                assert_eq!(<[bool; 2]>::from(axis.fell(first, first)), fell);
                for last in first..10 {
                    let of = |line: &Look| line.1.is_some_and(|old| (first..=last).contains(&old));
                    let hull = list.iter().position(of).zip(list.iter().rposition(of));
                    let found = axis.hull(first, last);
                    assert_eq!(found.map(|(a, b)| (index(a), index(b))), hull);
                    let count: u32 = axis.of(first, last).map(|piece| piece.count).sum();
                    assert_eq!(index(count), list.iter().filter(|line| of(line)).count());
                    let here = list.iter().skip(index(first)).take(index(last - first) + 1);
                    let here: Vec<u32> = here.filter(|line| !line.0).filter_map(|l| l.1).collect();
                    let old = axis.old(first, last).flat_map(|(first, last)| first..=last);
                    assert_eq!(old.collect::<Vec<_>>(), here);
                }
            }
        }
    }

    // The lines 3 to 5 of a grid of ten.
    #[test]
    fn a_change_inside_a_range_divides_it() {
        let range = CellRange::new(3, 0, 5, 0).unwrap();
        for (inserts, at, count, divides, touches) in [
            (true, 2, 2, false, false),
            (true, 3, 1, false, true),
            (true, 4, 1, true, true),
            (true, 5, 1, true, true),
            (true, 6, 1, false, false),
            (false, 0, 3, false, false),
            (false, 0, 4, true, true),
            (false, 4, 1, true, true),
            (false, 5, 3, true, true),
            (false, 6, 1, false, false),
            (false, 3, 3, false, true),
            (false, 2, 5, false, true),
        ] {
            let change = Move::new(Line::Row, inserts, (at, count), GRID).unwrap();
            let change = change.unwrap();
            let found = (change.divides(range), change.touches(range));
            assert_eq!(found, (divides, touches), "{inserts} {at} {count}");
        }
    }

    #[test]
    fn a_cell_goes_and_comes_back() {
        let mut moves = Moves::default();
        for (sheet, line, inserts, at) in [
            (0, Line::Row, true, 2),
            (1, Line::Row, false, 0),
            (0, Line::Column, false, 1),
        ] {
            let change = Move::new(line, inserts, (at, 1), GRID).unwrap();
            moves.push(sheet, change.unwrap());
        }
        for (old, new) in [((1, 0), (1, 0)), ((2, 2), (3, 1)), ((8, 9), (9, 8))] {
            assert_eq!(moves.cell(old, 0), Some(new));
            assert_eq!(moves.old_cell(new, (3, 0)), Some(old));
        }
        // Deleted, fallen off the grid, inserted.
        assert_eq!(moves.cell((4, 1), 0), None);
        assert_eq!(moves.cell((9, 0), 0), None);
        assert_eq!(moves.old_cell((2, 0), (3, 0)), None);
        // Before the last change.
        assert_eq!(moves.old_cell((3, 1), (2, 0)), Some((2, 1)));
        assert_eq!(moves.old_cell((3, 1), (0, 0)), Some((3, 1)));
    }

    #[test]
    fn a_range_widens_and_shrinks() {
        let row = |first, last| CellRange::new(first, 0, last, 0).unwrap();
        for (inserts, at, count, spread, from, to) in [
            (true, 3, 2, false, (3, 5), Some((5, 7))),
            (true, 4, 2, false, (3, 5), Some((3, 7))),
            (true, 6, 2, false, (3, 5), Some((3, 5))),
            (true, 6, 2, true, (3, 5), Some((3, 7))),
            (true, 0, 2, true, (0, 9), Some((0, 9))),
            (true, 4, 2, false, (3, 9), Some((3, 9))),
            (true, 0, 2, false, (8, 9), None),
            (false, 3, 2, false, (3, 5), Some((3, 3))),
            (false, 5, 3, false, (3, 5), Some((3, 4))),
            (false, 1, 2, false, (3, 5), Some((1, 3))),
            (false, 2, 4, false, (3, 5), None),
            (false, 0, 4, false, (3, 5), Some((0, 1))),
            (false, 0, 6, false, (3, 5), None),
        ] {
            let change = Move::new(Line::Row, inserts, (at, count), GRID).unwrap();
            let range = change.unwrap().range(row(from.0, from.1), spread);
            let to = to.map(|(first, last)| row(first, last));
            assert_eq!(range, to, "{inserts} {at} {count} {from:?}");
        }
    }
}
