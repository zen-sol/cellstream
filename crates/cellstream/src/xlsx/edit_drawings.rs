//! The shapes over the Cells of an xlsx, charts and pictures too, once rows and
//! columns move (spec §9.6): where the anchors of a Drawing part ([ECMA-376-1]
//! §20.5.2) go, by what they say (`generation-log-move-drawings.json`).

use std::collections::HashSet;
use std::io::{self, BufRead, Write};

use super::edit_moves::{flag, size};
use super::edit_names::refused;
use super::package::{MAIN_NS, RELATIONSHIPS_NS, SPREADSHEET_DRAWING_NS};
use super::rewrite::row_number;
use super::sheet::{col_span, default_width};
use crate::columns::DigitWidth;
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::moves::{Line, Move};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{Error, Location, Result};

/// The English Metric Units of a pixel at 96 DPI ([ECMA-376-1] §20.1.10.16),
/// the unit of the sizes on the screen.
const EMU_PER_PIXEL: i64 = 9525;
/// The height of a row when the Sheet does not say it, in points.
const DEFAULT_HEIGHT: f64 = 15.0;

/// The estimated bytes of the id of a relationship in a set, without its text.
const ID_ESTIMATE: usize = 2 * size_of::<String>();

/// A side of a shape, across the rows or the columns: a line, and how far from
/// where it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Edge {
    line: u32,
    offset: i64,
}

impl Edge {
    fn start_of(line: u32) -> Self {
        Self { line, offset: 0 }
    }
}

/// The first and the last side.
type Sides = [Edge; 2];

/// What a shape does with the Cells under it ([ECMA-376-1] §20.5.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Follows {
    /// It moves and takes their size.
    Cells,
    /// It moves with the first one, and keeps its size.
    First,
    /// It stays where it is.
    Nothing,
}

/// Where `sides` go with the Cells; `None` for a shape all in deleted ones. As
/// in Excel, one that ends where a line starts does not take what is inserted
/// there, and one without a size on the edge of the deleted lines stays.
fn with_cells(change: Move, [from, to]: Sides) -> Option<Sides> {
    let start = Edge::start_of(change.at);
    if change.inserts {
        let pushed = |edge: Edge| Edge {
            line: edge.line.saturating_add(change.count),
            ..edge
        };
        let stays = to < start || to == start && from < start;
        return Some([
            if from < start { from } else { pushed(from) },
            if stays { to } else { pushed(to) },
        ]);
    }
    let end = Edge::start_of(change.at + change.count);
    let on_edge = from == to && (from == start || from == end);
    if start <= from && to <= end && !on_edge {
        return None;
    }
    let pulled = |edge: Edge| {
        if edge < start {
            edge
        } else if edge < end {
            start
        } else {
            Edge {
                line: edge.line - change.count,
                ..edge
            }
        }
    };
    Some([pulled(from), pulled(to)])
}

/// The sides of a shape across the rows, or across the columns.
#[derive(Debug, Clone, Copy)]
struct Span {
    old: Sides,
    now: Sides,
    /// Where it is now depends on the sizes of the lines.
    is_sized: bool,
}

impl Span {
    fn new(old: Sides) -> Self {
        Self {
            old,
            now: old,
            is_sized: false,
        }
    }

    /// Makes `change`, and says whether the shape is left.
    ///
    /// # Errors
    ///
    /// The end of the grid, without the place.
    fn follow(&mut self, change: Move, follows: Follows) -> Result<bool> {
        let Some(new) = with_cells(change, self.now) else {
            if follows == Follows::Cells {
                return Ok(false);
            }
            if follows == Follows::First {
                self.now = [Edge::start_of(change.at); 2];
            }
            self.is_sized = true;
            return Ok(true);
        };
        let [from, to] = self.now;
        let moved = [(from, new[0]), (to, new[1])];
        let by = moved.map(|(old, new)| i64::from(new.line) - i64::from(old.line));
        // With only what is before it, or nothing.
        let is_whole = by[0] == by[1] && moved.iter().all(|(old, new)| old.offset == new.offset);
        match follows {
            Follows::Cells => self.now = new,
            Follows::First => {
                self.now = new;
                self.is_sized |= !is_whole;
            }
            Follows::Nothing => self.is_sized |= new != self.now,
        }
        // Where one of a size of its own ends is known later.
        let known = if self.is_sized { 1 } else { 2 };
        let mut ends = self.now.iter().zip(&self.old).take(known);
        if ends.any(|(now, old)| now != old && now.line >= change.size()) {
            return Err(off_the_sheet(change.line));
        }
        Ok(true)
    }

    /// Finds where it is by the sizes of the lines before and after.
    fn resize(&mut self, follows: Follows, (old, new): (&Sizes, &Sizes)) {
        if !self.is_sized {
            return;
        }
        let [from, to] = self.old.map(|edge| old.place(edge));
        if follows == Follows::Nothing {
            self.now = [from, to].map(|place| new.edge(place));
        } else {
            let start = new.place(self.now[0]);
            self.now[1] = new.edge(start + (to - from).max(0));
        }
    }
}

fn off_the_sheet(line: Line) -> Error {
    let name = match line {
        Line::Row => "rows",
        Line::Column => "columns",
    };
    refused(&format!(
        "the {name} inserted push a shape, a picture or a chart off the end of the Sheet"
    ))
}

/// The sizes of the rows, or of the columns, of a Sheet, in EMU.
#[derive(Debug, Default)]
pub(super) struct Sizes {
    default: i64,
    /// Those of their own: the first line, the last one and the size.
    // shortcut: a scan for each shape that needs them; index them if Sheets
    // with many shapes and heights show up.
    own: Vec<(u32, u32, i64)>,
}

impl Sizes {
    fn push(
        &mut self,
        (first, last, size): (u32, u32, i64),
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        match self.own.last_mut() {
            Some(run) if first <= run.1 => {}
            Some(run) if first == run.1 + 1 && size == run.2 => run.1 = last,
            _ => charge.push(&mut self.own, (first, last, size), budget)?,
        }
        Ok(())
    }

    /// How far `edge` is from the first line; no further than its line.
    fn place(&self, edge: Edge) -> i64 {
        let (mut place, mut next, mut size) = (0, 0, self.default);
        for &(first, last, own) in &self.own {
            if first > edge.line {
                break;
            }
            place += i64::from(first - next) * self.default;
            if edge.line <= last {
                (next, size) = (first, own);
                break;
            }
            place += i64::from(last - first + 1) * own;
            next = last + 1;
        }
        place + i64::from(edge.line - next) * size + edge.offset.clamp(0, size)
    }

    /// The side at `place` from the first line.
    fn edge(&self, mut place: i64) -> Edge {
        let mut next = 0;
        let ends = |line: u32, place: i64, size: i64| Edge {
            line: line.saturating_add(u32::try_from(place / size).unwrap_or(u32::MAX)),
            offset: place % size,
        };
        for &(first, last, own) in &self.own {
            let before = i64::from(first - next) * self.default;
            if place < before {
                return ends(next, place, self.default);
            }
            place -= before;
            let all = i64::from(last - first + 1) * own;
            if place < all {
                return ends(first, place, own);
            }
            if place == 0 {
                return Edge::start_of(first);
            }
            place -= all;
            next = last + 1;
        }
        if self.default == 0 {
            return Edge::start_of(next);
        }
        ends(next, place, self.default)
    }
}

/// The sizes of the rows and of the columns in the Worksheet part `name`, read
/// by `xml`, in digits of `digit`; `charge` holds them. As when Excel opens it,
/// a row without a height has the default one.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a part that cannot be
/// read, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind) and
/// [`ErrorKind::Io`](crate::ErrorKind::Io).
pub(super) fn sizes<B: BufRead>(
    mut xml: XmlReader<B>,
    name: &str,
    digit: DigitWidth,
    [rows_charge, columns_charge]: &mut [Charge; 2],
    budget: &mut MemoryBudget,
) -> Result<[Sizes; 2]> {
    let mut rows = Sizes {
        default: height(DEFAULT_HEIGHT),
        own: Vec::new(),
    };
    let mut columns = Sizes {
        default: width(digit.default_pixels()),
        own: Vec::new(),
    };
    let (mut depth, mut last) = (0_usize, None);
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 2 && element.is(MAIN_NS, "sheetFormatPr") {
                    if let Some(own) = size(&element, "defaultRowHeight")? {
                        rows.default = height(own);
                    }
                    if flag(&element, "zeroHeight")? {
                        rows.default = 0;
                    }
                    columns.default = default_width(&element, digit).map_or(columns.default, width);
                } else if depth == 3 && element.is(MAIN_NS, "col") {
                    let at = Location::default().with_part(name);
                    let (min, max) = col_span(&element, &at)?;
                    let text = element.attribute(None, "width")?;
                    let own = text.and_then(|text| text.trim().parse().ok());
                    let own = own.and_then(|own| digit.stored_width_pixels(own));
                    let own = if flag(&element, "hidden")? {
                        0
                    } else {
                        own.map_or(columns.default, width)
                    };
                    let max = max.min(u32::from(MAX_COLUMN) + 1);
                    if min <= max {
                        columns.push((min - 1, max - 1, own), columns_charge, budget)?;
                    }
                } else if depth == 3 && element.is(MAIN_NS, "row") {
                    let row = row_number(&element, last, name)?;
                    last = Some(row);
                    let own = if flag(&element, "hidden")? {
                        Some(0)
                    } else {
                        size(&element, "ht")?.map(height)
                    };
                    if let Some(own) = own.filter(|own| *own != rows.default) {
                        rows.push(
                            (row.min(MAX_ROW), row.min(MAX_ROW), own),
                            rows_charge,
                            budget,
                        )?;
                    }
                }
            }
            XmlEvent::End => depth = depth.saturating_sub(1),
            XmlEvent::Eof => break,
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
    xml.release(budget);
    Ok([rows, columns])
}

fn width(pixels: u16) -> i64 {
    i64::from(pixels) * EMU_PER_PIXEL
}

/// The EMU of `points`, which show as whole pixels.
fn height(points: f64) -> i64 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "at most the pixels of the highest row, and the cast saturates"
    )]
    let pixels = (points * 4.0 / 3.0).round().min(f64::from(u16::MAX)) as i64;
    pixels * EMU_PER_PIXEL
}

/// The place of a shape.
#[derive(Debug)]
struct Anchor {
    follows: Follows,
    /// Across the rows and across the columns.
    spans: [Span; 2],
    is_gone: bool,
}

/// The shapes of a Drawing part, in its order.
#[derive(Debug, Default)]
pub(super) struct Shapes {
    anchors: Vec<Anchor>,
    /// The ids of the relationships of the shapes that go, and of all the rest.
    ids: [HashSet<String>; 2],
    charges: [Charge; 2],
}

/// The names of what is in a corner, by axis: the line and the offset.
const FIELDS: [[&str; 2]; 2] = [["row", "rowOff"], ["col", "colOff"]];

/// The anchor being read.
struct Open {
    /// The depth of its element.
    depth: usize,
    follows: Follows,
    /// By corner, by axis: the line and the offset.
    corners: [[[Option<i64>; 2]; 2]; 2],
    /// The corner that it is in.
    corner: Option<usize>,
    /// The field that it is in, by axis, and its text.
    field: Option<([usize; 2], String)>,
    has_end: bool,
    /// Where it goes is known.
    anchor: Option<Anchor>,
}

impl Open {
    /// The anchor that `element` opens at `depth`, if it follows Cells: one of
    /// `absoluteAnchor` does not.
    fn new(element: &Element<'_>, depth: usize) -> Result<Option<Self>> {
        let has_end = element.is(SPREADSHEET_DRAWING_NS, "twoCellAnchor");
        if !has_end && !element.is(SPREADSHEET_DRAWING_NS, "oneCellAnchor") {
            return Ok(None);
        }
        let follows = match element.attribute(None, "editAs")?.as_deref() {
            _ if !has_end => Follows::First,
            None | Some("twoCell") => Follows::Cells,
            Some("oneCell") => Follows::First,
            Some("absolute") => Follows::Nothing,
            Some(_) => return Err(unreadable()),
        };
        Ok(Some(Self {
            depth,
            follows,
            corners: Default::default(),
            corner: None,
            field: None,
            has_end,
            anchor: None,
        }))
    }

    /// Goes into `element`, at `depth`, and says whether it is of a corner.
    fn start(&mut self, element: &Element<'_>, depth: usize) -> bool {
        if depth == self.depth + 1 {
            let corners = ["from", "to"];
            let is = |name: &&str| element.is(SPREADSHEET_DRAWING_NS, name);
            self.corner = corners.iter().position(is);
        } else if depth == self.depth + 2 && self.corner.is_some() {
            for (axis, fields) in FIELDS.iter().enumerate() {
                let is = |name: &&str| element.is(SPREADSHEET_DRAWING_NS, name);
                if let Some(field) = fields.iter().position(is) {
                    self.field = Some(([axis, field], String::new()));
                }
            }
        }
        self.corner.is_some()
    }

    /// Goes out of the element at `depth`.
    fn end(&mut self, depth: usize) {
        if depth == self.depth + 2 {
            if let (Some(([axis, field], text)), Some(corner)) = (self.field.take(), self.corner) {
                self.corners[corner][axis][field] = text.trim().parse().ok();
            }
        } else if depth == self.depth + 1 {
            self.corner = None;
        }
    }

    /// Where the shape goes with `changes`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`](crate::ErrorKind), without the place, for a
    /// corner that cannot be read and for a shape pushed off the Sheet.
    fn place(&mut self, changes: impl Iterator<Item = Move>) -> Result<&Anchor> {
        let edge = |corner: usize, axis: usize| {
            let [line, offset] = self.corners[corner][axis];
            let line = line.and_then(|line| u32::try_from(line).ok());
            let (line, offset) = line.zip(offset).ok_or_else(unreadable)?;
            Ok::<_, Error>(Edge { line, offset })
        };
        let last = usize::from(self.has_end);
        let span = |axis| Ok::<_, Error>(Span::new([edge(0, axis)?, edge(last, axis)?]));
        let mut anchor = Anchor {
            follows: self.follows,
            spans: [span(0)?, span(1)?],
            is_gone: false,
        };
        for change in changes {
            let [rows, columns] = &mut anchor.spans;
            let span = match change.line {
                Line::Row => rows,
                Line::Column => columns,
            };
            if !span.follow(change, self.follows)? {
                anchor.is_gone = true;
                break;
            }
            // It has only a first corner.
            span.is_sized &= self.has_end;
        }
        Ok(self.anchor.insert(anchor))
    }
}

/// The error of a corner that cannot be read, without the place.
fn unreadable() -> Error {
    refused(
        "the Cells under a shape, a picture or a chart cannot be read, so it cannot follow them",
    )
}

impl Shapes {
    /// The shapes of the Drawing part read by `xml`, once `changes` are made
    /// one after the other in its Sheet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`](crate::ErrorKind), without the place, for a
    /// shape whose Cells cannot be read and one pushed off the Sheet;
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a part that cannot
    /// be read, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind) and
    /// [`ErrorKind::Io`](crate::ErrorKind::Io).
    pub(super) fn read<B: BufRead, I: Iterator<Item = Move>>(
        mut xml: XmlReader<B>,
        changes: impl Fn() -> I,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut shapes = Self::default();
        let mut depth = 0_usize;
        let mut open = None::<Open>;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    let mut is_gone = false;
                    if let Some(open) = &mut open {
                        if open.start(&element, depth) {
                            continue;
                        }
                        is_gone = match &open.anchor {
                            Some(anchor) => anchor.is_gone,
                            None => open.place(changes())?.is_gone,
                        };
                    } else {
                        open = Open::new(&element, depth)?;
                    }
                    for (name, value) in element.raw_attributes()? {
                        let prefix = name.split_once(':');
                        if prefix.is_none() || !element.prefix_is(&name, RELATIONSHIPS_NS) {
                            continue;
                        }
                        shapes.charges[1].add(budget, value.len() + ID_ESTIMATE)?;
                        shapes.ids[usize::from(!is_gone)].insert(value);
                    }
                }
                XmlEvent::Text(piece) => {
                    if let Some((_, text)) = open.as_mut().and_then(|open| open.field.as_mut()) {
                        text.push_str(&piece);
                    }
                }
                XmlEvent::End => {
                    if let Some(closed) = &mut open {
                        closed.end(depth);
                        if closed.depth == depth {
                            if closed.anchor.is_none() {
                                closed.place(changes())?;
                            }
                            if let Some(anchor) = open.take().and_then(|open| open.anchor) {
                                shapes.charges[0].push(&mut shapes.anchors, anchor, budget)?;
                            }
                        }
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => break,
                XmlEvent::Other => {}
            }
        }
        xml.release(budget);
        Ok(shapes)
    }

    /// The ids of the relationships that only the shapes that go have.
    pub(super) fn gone_ids(&self) -> HashSet<String> {
        let [gone, kept] = &self.ids;
        gone.difference(kept).cloned().collect()
    }

    /// Whether where one is depends on the sizes of the rows or the columns.
    pub(super) fn are_sized(&self) -> bool {
        let mut left = self.anchors.iter().filter(|anchor| !anchor.is_gone);
        left.any(|anchor| anchor.spans.iter().any(|span| span.is_sized))
    }

    /// Finds where they are by the sizes `old` and `new` of the rows and the
    /// columns.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`](crate::ErrorKind), without the place, for one
    /// that would end off the Sheet.
    pub(super) fn resize(&mut self, old: &[Sizes; 2], new: &[Sizes; 2]) -> Result<()> {
        let axes = [(Line::Row, MAX_ROW), (Line::Column, u32::from(MAX_COLUMN))];
        for anchor in self.anchors.iter_mut().filter(|anchor| !anchor.is_gone) {
            let sizes = old.iter().zip(new).zip(axes);
            for (span, (sizes, (line, last))) in anchor.spans.iter_mut().zip(sizes) {
                span.resize(anchor.follows, sizes);
                if span.is_sized && span.now[1].line > last {
                    return Err(off_the_sheet(line));
                }
            }
        }
        Ok(())
    }

    /// Whether the part changes.
    pub(super) fn change(&self) -> bool {
        let mut anchors = self.anchors.iter();
        anchors.any(|anchor| anchor.is_gone || anchor.spans.iter().any(|s| s.now != s.old))
    }

    /// Writes to `out` the part, read by `xml`, with the shapes where they are
    /// now.
    ///
    /// # Errors
    ///
    /// Those of [`read`](Self::read).
    pub(super) fn write<B: BufRead>(
        &self,
        mut xml: XmlReader<B, true>,
        out: &mut dyn Write,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let failed = |error: io::Error| Error::io("cannot write a temporary file", error);
        let mut anchors = self.anchors.iter();
        let mut depth = 0_usize;
        let mut open = None::<(Open, &Anchor)>;
        loop {
            let event = xml.next(budget)?;
            let is_end = matches!(event, XmlEvent::End);
            let mut new = None;
            match event {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if let Some((open, anchor)) = &mut open {
                        open.start(&element, depth);
                        // Each has only its number.
                        if depth == open.depth + 2
                            && let (Some(([axis, field], _)), Some(corner)) =
                                (&open.field, open.corner)
                        {
                            let edge = anchor.spans[*axis].now[corner];
                            let number = [i64::from(edge.line), edge.offset][*field];
                            new = Some(number.to_string());
                        }
                    } else if let Some(found) = Open::new(&element, depth)? {
                        open = anchors.next().map(|anchor| (found, anchor));
                    }
                }
                XmlEvent::Eof => {
                    out.write_all(xml.raw()).map_err(failed)?;
                    break;
                }
                XmlEvent::Text(_) | XmlEvent::End | XmlEvent::Other => {}
            }
            let in_field = open.as_ref().is_some_and(|(open, _)| open.field.is_some());
            let is_gone = open.as_ref().is_some_and(|(_, anchor)| anchor.is_gone);
            if !is_gone && (!in_field || new.is_some() || is_end) {
                out.write_all(xml.raw()).map_err(failed)?;
                out.write_all(new.unwrap_or_default().as_bytes())
                    .map_err(failed)?;
            }
            if is_end {
                if let Some((closed, _)) = &mut open {
                    closed.end(depth);
                    if closed.depth == depth {
                        open = None;
                    }
                }
                depth = depth.saturating_sub(1);
            }
        }
        xml.release(budget);
        Ok(())
    }

    /// Gives back what it holds.
    pub(super) fn release(mut self, budget: &mut MemoryBudget) {
        for charge in &mut self.charges {
            charge.clear(budget);
        }
    }
}
