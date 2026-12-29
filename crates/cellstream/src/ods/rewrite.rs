//! The `content.xml` of an edited ods, written anew in one pass: all that no
//! change touches comes out as it was (spec §9.6). Only the rows with a
//! changed Cell are held, one at a time, since a repeated one is divided
//! around it.

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::ops::Range;

use super::package::Out;
use super::sheet::{RowStart, TABLE_DEPTH, default_style, place, repeated, row_start};
use super::styles::CellStyles;
use super::writer::{Ready, push_paragraphs, push_repeated, push_value};
use super::{CALCEXT_NS, CONTENT, OF_NS, OFFICE_NS, TABLE_NS, TEXT_NS, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::date_kind;
use crate::serial::DateKind;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::CHUNK;
use crate::{Error, ErrorKind, Location, Result, StyleId};

/// The new content of a Cell.
pub(super) struct Change {
    pub(super) cell: Ready,
    /// For a date, what a Number Format that shows it makes of a serial.
    pub(super) date: Option<DateKind>,
}

/// The changed Cells by Sheet, row and column.
pub(super) type Changes = BTreeMap<(usize, u32, u16), Change>;

/// Estimated bytes of one changed Cell, in the map and in the lists of its
/// row.
pub(super) const CHANGE_ESTIMATE: usize = 2 * size_of::<((usize, u32, u16), Change)>();

/// The attributes of a Cell that are of its Value and of its Formula, those
/// of an array first (ODF 1.4 Part 3 §9.1.4, §19.389).
const VALUE_ATTRIBUTES: [(&str, &str); 11] = [
    (TABLE_NS, "number-matrix-columns-spanned"),
    (TABLE_NS, "number-matrix-rows-spanned"),
    (TABLE_NS, "formula"),
    (OFFICE_NS, "value-type"),
    (OFFICE_NS, "value"),
    (OFFICE_NS, "currency"),
    (OFFICE_NS, "date-value"),
    (OFFICE_NS, "time-value"),
    (OFFICE_NS, "boolean-value"),
    (OFFICE_NS, "string-value"),
    (CALCEXT_NS, "value-type"),
];

/// The prefixes that the new elements and attributes use.
const PREFIXES: [(&str, &str); 4] = [
    ("office", OFFICE_NS),
    ("table", TABLE_NS),
    ("text", TEXT_NS),
    ("of", OF_NS),
];

/// The declarations of the [`PREFIXES`] that `element` and what is around it
/// do not make.
// shortcut: a part that gives one of them another namespace gets it twice or
// changed on that Cell; choose other names if a program ever writes that.
fn declarations(element: &Element<'_>) -> String {
    let mut xml = String::new();
    for (prefix, namespace) in PREFIXES {
        if !element.prefix_is(&format!("{prefix}:x"), namespace) {
            xml.extend([" xmlns:", prefix, "=\"", namespace, "\""]);
        }
    }
    xml
}

/// The output, gathered into chunks.
struct Chunks<'a, 'b> {
    bytes: Vec<u8>,
    out: &'a mut Out<'b>,
}

impl Chunks<'_, '_> {
    fn write(&mut self, bytes: &[u8], budget: &mut MemoryBudget) -> Result<()> {
        if self.bytes.len() + bytes.len() > CHUNK {
            self.flush(budget)?;
        }
        // One over a chunk is not copied again.
        if bytes.len() > CHUNK {
            return (self.out)(bytes, budget);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn flush(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        (self.out)(&self.bytes, budget)?;
        self.bytes.clear();
        Ok(())
    }
}

/// The start tag of a row or of a Cell that may be repeated, as places in
/// the bytes of its [`Row`].
#[derive(Clone, Default)]
struct Opening {
    /// The tag as the part has it.
    whole: Range<usize>,
    /// Without its end and its repetition; empty if it is never divided.
    open: Range<usize>,
    /// The name of the attribute of the repetition.
    counter: Range<usize>,
    /// How many it stands for; 0 for what is not a Cell.
    repeat: u64,
    /// It is written `<…/>`.
    empty: bool,
}

/// What a row has between its tags: a Cell, or what stands between two.
#[derive(Default)]
struct Piece {
    /// Its first column.
    first: u64,
    opening: Opening,
    /// All of its text.
    all: Range<usize>,
    /// For a Cell of a changed column.
    touched: Option<Touched>,
}

impl Piece {
    /// The column after the last one.
    fn end(&self) -> u64 {
        self.first.saturating_add(self.opening.repeat)
    }
}

/// What a Cell that may change is made of.
struct Touched {
    /// Its name, prefix included.
    name: String,
    /// Its start tag without its end, its repetition and its Value.
    stripped: String,
    declarations: String,
    /// It is a `table:covered-table-cell`.
    covered: bool,
    /// It is the first Cell of an array Formula.
    array: bool,
    /// It has a Value or a Formula.
    filled: bool,
    style: Option<StyleId>,
    /// Its children that stay before the paragraphs, and after them.
    before: Vec<Range<usize>>,
    after: Vec<Range<usize>>,
}

/// Where a child of a changed Cell goes: the paragraphs are its old text.
#[derive(Clone, Copy)]
enum Child {
    Text,
    Before,
    After,
}

impl Child {
    /// ODF 1.4 Part 3 §9.1.4: the source of a linked range, the annotation
    /// and the detective come before the text; the shapes among it.
    fn of(element: &Element<'_>) -> Self {
        let before = [
            (TABLE_NS, "cell-range-source"),
            (OFFICE_NS, "annotation"),
            (TABLE_NS, "detective"),
        ];
        if before.iter().any(|(ns, name)| element.is(ns, name)) {
            return Self::Before;
        }
        let name = element.name();
        let local = name.rsplit(':').next().unwrap_or(name);
        if element.is(TEXT_NS, local) {
            Self::Text
        } else {
            Self::After
        }
    }
}

/// A row with a changed Cell, read whole.
#[derive(Default)]
struct Row {
    bytes: Vec<u8>,
    bytes_charge: Charge,
    opening: Opening,
    /// Its default cell style.
    style: Option<StyleId>,
    pieces: Vec<Piece>,
    pieces_charge: Charge,
    /// The strings and the lists of the [`Touched`].
    touched_charge: Charge,
    /// Its end tag, or that it would have.
    end: Range<usize>,
}

impl Row {
    fn push(&mut self, bytes: &[u8], budget: &mut MemoryBudget) -> Result<Range<usize>> {
        let start = self.bytes.len();
        self.bytes_charge
            .reserve(&mut self.bytes, bytes.len(), budget)?;
        self.bytes.extend_from_slice(bytes);
        Ok(start..self.bytes.len())
    }

    /// The [`Opening`] of `element`, `repeat` times by its attribute
    /// `counter`, whose `whole` the caller gives.
    fn opening(
        &mut self,
        element: &Element<'_>,
        counter: &str,
        repeat: u64,
        budget: &mut MemoryBudget,
    ) -> Result<Opening> {
        let [found] = element.attributes([(Some(TABLE_NS), counter)])?;
        let key = found.map_or("", |attribute| attribute.key.into_inner());
        let mut open = element.start_tag(&[key], &[])?;
        open.pop();
        Ok(Opening {
            whole: 0..0,
            open: self.push(open.as_bytes(), budget)?,
            counter: self.push(key.as_bytes(), budget)?,
            repeat,
            empty: element.is_self_closing(),
        })
    }

    /// Takes the `table:table-row` `element`, which `start` is of, in place of
    /// the one before.
    fn open(
        &mut self,
        element: &Element<'_>,
        start: &RowStart,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.bytes.clear();
        self.pieces.clear();
        self.touched_charge.clear(budget);
        self.style = start.style;
        self.opening = self.opening(element, "number-rows-repeated", start.repeat, budget)?;
        let end = format!("</{}>", element.name());
        self.end = self.push(end.as_bytes(), budget)?;
        Ok(())
    }

    /// The Cell of `element`, which starts at the column `first`, of a row
    /// whose Cells in `columns` change.
    fn cell(
        &mut self,
        element: &Element<'_>,
        first: u64,
        columns: &BTreeSet<u16>,
        styles: &CellStyles,
        at: impl Fn() -> Location,
        budget: &mut MemoryBudget,
    ) -> Result<Piece> {
        let counter = "number-columns-repeated";
        let [found, style] =
            element.attributes([(Some(TABLE_NS), counter), (Some(TABLE_NS), "style-name")])?;
        let repeat = repeated(element.value(found.as_ref())?, counter, at)?;
        let mut piece = Piece {
            first,
            ..Piece::default()
        };
        piece.opening.repeat = repeat;
        let end = piece.end();
        let next = u16::try_from(first).ok();
        let next = next.and_then(|first| columns.range(first..).next());
        if next.is_none_or(|&column| u64::from(column) >= end) {
            return Ok(piece);
        }
        if repeat > 1 {
            piece.opening = self.opening(element, counter, repeat, budget)?;
        }
        let values = element.attributes(VALUE_ATTRIBUTES.map(|(ns, name)| (Some(ns), name)))?;
        let keys = values.iter().chain([&found]).flatten();
        let keys: Vec<&str> = keys.map(|found| found.key.into_inner()).collect();
        let mut stripped = element.start_tag(&keys, &[])?;
        stripped.pop();
        let touched = Touched {
            name: element.name().to_owned(),
            stripped,
            declarations: declarations(element),
            covered: element.is(TABLE_NS, "covered-table-cell"),
            array: values.iter().take(2).any(Option::is_some),
            filled: values.iter().any(Option::is_some),
            style: element
                .value(style.as_ref())?
                .map(|style| styles.id(&style)),
            before: Vec::new(),
            after: Vec::new(),
        };
        let bytes = touched.name.len() + touched.stripped.len() + touched.declarations.len();
        self.touched_charge.add(budget, bytes)?;
        piece.touched = Some(touched);
        Ok(piece)
    }

    /// Reads the row up to its end, after its start tag.
    fn read<B: BufRead>(
        &mut self,
        xml: &mut XmlReader<B, true>,
        columns: &BTreeSet<u16>,
        styles: &CellStyles,
        (sheet, row): (&str, u64),
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.opening.whole = self.push(xml.raw(), budget)?;
        let mut depth = 0_usize;
        let mut column = 0_u64;
        // The child of a changed Cell being read, and where it starts.
        let mut child: Option<(Child, usize)> = None;
        loop {
            // A Cell that opens, and a child that closes.
            let (mut opened, mut closed) = (None, None);
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    let cell = element.is(TABLE_NS, "table-cell")
                        || element.is(TABLE_NS, "covered-table-cell");
                    if depth == 1 && cell {
                        let at = || place(sheet, row, Some(column));
                        opened = Some(
                            self.cell(&element, column, columns, styles, at, budget)
                                .map_err(|error| error.with_location(at()))?,
                        );
                    } else if depth == 1 {
                        self.between(column, budget)?;
                    } else if depth == 2 {
                        child = Some((Child::of(&element), self.bytes.len()));
                    }
                }
                XmlEvent::End if depth == 0 => {
                    // That of an empty row has no text.
                    if !xml.raw().is_empty() {
                        self.end = self.push(xml.raw(), budget)?;
                    }
                    return Ok(());
                }
                XmlEvent::End => {
                    if depth == 2 {
                        closed = child.take();
                    }
                    depth -= 1;
                }
                XmlEvent::Text(_) | XmlEvent::Other if depth == 0 => {
                    self.between(column, budget)?;
                }
                XmlEvent::Text(_) | XmlEvent::Other => {}
                // The XML reader refuses a part that ends in a row.
                XmlEvent::Eof => return Ok(()),
            }
            let at = self.push(xml.raw(), budget)?;
            if let Some(mut piece) = opened {
                column = piece.end();
                piece.opening.whole = at.clone();
                piece.opening.empty = xml.raw().ends_with(b"/>");
                piece.all = at.clone();
                self.pieces_charge.push(&mut self.pieces, piece, budget)?;
            }
            let Some(piece) = self.pieces.last_mut() else {
                continue;
            };
            piece.all.end = at.end;
            if let Some(((child, start), touched)) = closed.zip(piece.touched.as_mut()) {
                let list = match child {
                    Child::Text => {
                        touched.filled = true;
                        continue;
                    }
                    Child::Before => &mut touched.before,
                    Child::After => &mut touched.after,
                };
                self.touched_charge
                    .add(budget, 2 * size_of::<Range<usize>>())?;
                list.push(start..at.end);
            }
        }
    }

    /// Makes the last piece one that is not a Cell, before `column`.
    fn between(&mut self, column: u64, budget: &mut MemoryBudget) -> Result<()> {
        if let Some(last) = self.pieces.last()
            && last.opening.repeat == 0
        {
            return Ok(());
        }
        let start = self.bytes.len();
        let piece = Piece {
            first: column,
            all: start..start,
            ..Piece::default()
        };
        self.pieces_charge.push(&mut self.pieces, piece, budget)
    }

    /// The Cell at `column`, if the row has it.
    fn touched(&self, column: u16) -> Option<&Touched> {
        let column = u64::from(column);
        let at = self.pieces.partition_point(|piece| piece.end() <= column);
        self.pieces.get(at)?.touched.as_ref()
    }

    /// Writes `opening` for `count` repetitions, open even if it was empty
    /// with `filled`.
    fn start(
        &self,
        opening: &Opening,
        count: u64,
        filled: bool,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let bytes = |range: &Range<usize>| self.bytes.get(range.clone()).unwrap_or_default();
        let filled = filled && opening.empty;
        if count == opening.repeat && !filled {
            return out.write(bytes(&opening.whole), budget);
        }
        out.write(bytes(&opening.open), budget)?;
        if count > 1 {
            out.write(b" ", budget)?;
            out.write(bytes(&opening.counter), budget)?;
            out.write(format!("=\"{count}\"").as_bytes(), budget)?;
        }
        let end: &[u8] = if opening.empty && !filled {
            b"/>"
        } else {
            b">"
        };
        out.write(end, budget)
    }

    /// Writes `count` repetitions of the row, with `cells` in place of those
    /// it has, or after them.
    fn write(
        &self,
        count: u64,
        cells: Vec<(u16, Change)>,
        table: &Table,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let filled = !cells.is_empty();
        self.start(&self.opening, count, filled, out, budget)?;
        let mut cells = cells.into_iter().peekable();
        let mut column = 0;
        for piece in &self.pieces {
            column = piece.first;
            while let Some((at, change)) = cells.next_if(|(at, _)| u64::from(*at) < piece.end()) {
                let at = u64::from(at);
                if at > column {
                    self.copy(piece, at - column, out, budget)?;
                }
                if let Some(touched) = &piece.touched {
                    self.changed(touched, &change, out, budget)?;
                }
                column = at + 1;
            }
            if column < piece.end() || piece.opening.repeat == 0 {
                self.copy(piece, piece.end() - column, out, budget)?;
            }
            column = piece.end();
        }
        table.new_cells(column, cells, out, budget)?;
        if self.opening.empty && !filled {
            return Ok(());
        }
        out.write(self.bytes.get(self.end.clone()).unwrap_or_default(), budget)
    }

    /// Writes `count` repetitions of `piece`.
    fn copy(
        &self,
        piece: &Piece,
        count: u64,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.start(&piece.opening, count, false, out, budget)?;
        let rest = piece.opening.whole.end.max(piece.all.start)..piece.all.end;
        out.write(self.bytes.get(rest).unwrap_or_default(), budget)
    }

    /// Writes the Cell `touched` with the content of `change`.
    fn changed(
        &self,
        touched: &Touched,
        change: &Change,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut xml = touched.stripped.clone();
        if !change.cell.is_empty() {
            xml.push_str(&touched.declarations);
            push_value(&mut xml, &change.cell);
        }
        let kept = touched.before.len() + touched.after.len();
        if kept == 0 && change.cell.is_empty() {
            xml.push_str("/>");
            return out.write(xml.as_bytes(), budget);
        }
        xml.push('>');
        out.write(xml.as_bytes(), budget)?;
        for child in &touched.before {
            out.write(self.bytes.get(child.clone()).unwrap_or_default(), budget)?;
        }
        xml.clear();
        push_paragraphs(&mut xml, &change.cell);
        out.write(xml.as_bytes(), budget)?;
        for child in &touched.after {
            out.write(self.bytes.get(child.clone()).unwrap_or_default(), budget)?;
        }
        out.write(format!("</{}>", touched.name).as_bytes(), budget)
    }

    fn release(&mut self, budget: &mut MemoryBudget) {
        self.bytes_charge.clear(budget);
        self.pieces_charge.clear(budget);
        self.touched_charge.clear(budget);
    }
}

/// The table of a changed Sheet while it is written.
struct Table {
    index: usize,
    sheet: String,
    declarations: String,
    /// The end tag that an empty table needs.
    end: Option<String>,
    next_row: u64,
    /// A row has been met.
    has_rows: bool,
    /// The default cell styles of the columns: the end of each run.
    columns: Vec<(u64, Option<StyleId>)>,
    columns_charge: Charge,
}

impl Table {
    /// Whether `element`, a child of the table, comes after its rows
    /// (ODF 1.4 Part 3 §9.1.2): only another row or a group of them does not.
    fn ends_at(&self, element: &Element<'_>) -> bool {
        let rows = ["table-row-group", "table-rows", "table-header-rows"];
        let row = rows.iter().any(|name| element.is(TABLE_NS, name))
            || element.is(TEXT_NS, "soft-page-break");
        self.has_rows && !row || element.is(TABLE_NS, "named-expressions")
    }

    /// The next changed row, if it is before `end`.
    fn next(&self, changes: &Changes, end: u64) -> Option<u32> {
        let (&(sheet, row, _), _) = changes.range((self.index, 0, 0)..).next()?;
        (sheet == self.index && u64::from(row) < end).then_some(row)
    }

    /// Takes the changes of the row `row` out of `changes`.
    fn take(&self, changes: &mut Changes, row: u32) -> Vec<(u16, Change)> {
        let cells = (self.index, row, 0)..=(self.index, row, u16::MAX);
        changes
            .extract_if(cells, |_, _| true)
            .map(|((.., column), change)| (column, change))
            .collect()
    }

    /// The error of a change that waits for its box of phase 12.
    fn not_yet(&self, row: u32, column: u16, what: &str) -> Error {
        let why = format!("changing {what} is not supported yet");
        let at = place(&self.sheet, row.into(), Some(column.into()));
        Error::new(ErrorKind::UnsupportedFormat, why).with_location(at)
    }

    /// Whether `change` does something to the Cell `cell` at `row` and
    /// `column`, in a row of the default style `row_style`: emptying what is
    /// empty does not.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for a change that the Cell does not
    /// take yet.
    fn changes(
        &self,
        (row, column): (u32, u16),
        change: &Change,
        cell: Option<&Touched>,
        row_style: Option<StyleId>,
        styles: &CellStyles,
    ) -> Result<bool> {
        if cell.is_some_and(|cell| cell.covered) {
            return Err(self.not_yet(row, column, "a Cell that a merge covers"));
        }
        if cell.is_some_and(|cell| cell.array) {
            return Err(self.not_yet(row, column, "an array Formula"));
        }
        if let Some(kind) = change.date {
            let run = self
                .columns
                .partition_point(|(end, _)| *end <= u64::from(column));
            let style = cell.and_then(|cell| cell.style).or(row_style);
            let style = style.or(self.columns.get(run).and_then(|(_, style)| *style));
            let format = styles.style(style.unwrap_or(StyleId::DEFAULT));
            let format = format.and_then(|style| style.number_format.as_deref());
            let shown = format.and_then(date_kind);
            // Spec §9.6 (user decision, D8).
            let duration = |kind| kind == DateKind::Duration;
            if shown.is_none_or(|shown| duration(shown) != duration(kind)) {
                let what = "a Cell to a date that its Number Format does not show";
                return Err(self.not_yet(row, column, what));
            }
        }
        Ok(!change.cell.is_empty() || cell.is_some_and(|cell| cell.filled))
    }

    /// Writes the rows that `row` stands for, divided around the changed
    /// ones, which it takes out of `changes`.
    fn divide(
        &mut self,
        row: &Row,
        changes: &mut Changes,
        styles: &CellStyles,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let end = self.next_row.saturating_add(row.opening.repeat);
        while let Some(at) = self.next(changes, end) {
            let cells = self.take(changes, at);
            let mut kept = Vec::with_capacity(cells.len());
            for (column, change) in cells {
                let cell = row.touched(column);
                if self.changes((at, column), &change, cell, row.style, styles)? {
                    kept.push((column, change));
                }
            }
            if kept.is_empty() {
                continue;
            }
            let at = u64::from(at);
            if at > self.next_row {
                row.write(at - self.next_row, Vec::new(), self, out, budget)?;
            }
            row.write(1, kept, self, out, budget)?;
            self.next_row = at + 1;
        }
        if self.next_row < end {
            row.write(end - self.next_row, Vec::new(), self, out, budget)?;
        }
        self.next_row = end;
        Ok(())
    }

    /// Writes `cells` in a row whose Cells end before `column`.
    fn new_cells(
        &self,
        mut column: u64,
        cells: impl Iterator<Item = (u16, Change)>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        for (at, change) in cells {
            let gap = u32::try_from(u64::from(at) - column).unwrap_or(0);
            let mut xml = String::new();
            if gap > 0 {
                xml.extend(["<table:table-cell", &self.declarations]);
                push_repeated(&mut xml, "columns", gap);
                xml.push_str("/>");
            }
            // Spec §9.6: without a style it takes that of its row or of its
            // column by itself (ODF 1.4 Part 3 §19.619).
            xml.extend(["<table:table-cell", &self.declarations]);
            push_value(&mut xml, &change.cell);
            xml.push('>');
            push_paragraphs(&mut xml, &change.cell);
            xml.push_str("</table:table-cell>");
            out.write(xml.as_bytes(), budget)?;
            column = u64::from(at) + 1;
        }
        Ok(())
    }

    /// Writes the changed rows after those of the table.
    fn new_rows(
        &mut self,
        changes: &mut Changes,
        styles: &CellStyles,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        while let Some(at) = self.next(changes, u64::MAX) {
            let mut cells = self.take(changes, at);
            for (column, change) in &cells {
                self.changes((at, *column), change, None, None, styles)?;
            }
            cells.retain(|(_, change)| !change.cell.is_empty());
            if cells.is_empty() {
                continue;
            }
            let row = u64::from(at);
            let gap = u32::try_from(row.saturating_sub(self.next_row)).unwrap_or(0);
            let mut xml = String::new();
            if gap > 0 {
                xml.extend(["<table:table-row", &self.declarations]);
                push_repeated(&mut xml, "rows", gap);
                xml.push_str("><table:table-cell/></table:table-row>");
            }
            xml.extend(["<table:table-row", &self.declarations, ">"]);
            out.write(xml.as_bytes(), budget)?;
            self.new_cells(0, cells.into_iter(), out, budget)?;
            out.write(b"</table:table-row>", budget)?;
            self.next_row = row + 1;
        }
        Ok(())
    }
}

/// Writes to `out` the `content.xml` read by `xml`, with the Cells of
/// `changes`, which it takes out, in the `sheets`: the index and the name of
/// each by the position of its table. `styles` counts only for the dates.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read,
/// [`ErrorKind::UnsupportedFormat`] for a change that a Cell does not take
/// yet, [`ErrorKind::MemoryBudgetExceeded`] if a changed row does not fit,
/// and those of `out`.
pub(super) fn content<B: BufRead>(
    mut xml: XmlReader<B, true>,
    out: &mut Out<'_>,
    mut sheets: BTreeMap<usize, (usize, String)>,
    changes: &mut Changes,
    styles: &CellStyles,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let bytes = Vec::with_capacity(CHUNK);
    let mut out = Chunks { bytes, out };
    let mut row = Row::default();
    let mut depth = 0_usize;
    let mut position = 0_usize;
    let mut in_spreadsheet = false;
    let mut table: Option<Table> = None;
    // The element being copied whole, by its depth: a row without changes, or
    // the shapes, whose texts may have tables.
    let mut whole: Option<usize> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 3 {
                    in_spreadsheet = element.is(OFFICE_NS, "spreadsheet");
                } else if depth == TABLE_DEPTH && in_spreadsheet && element.is(TABLE_NS, "table") {
                    let sheet = sheets.remove(&position);
                    position += 1;
                    if let Some((index, sheet)) = sheet {
                        let empty = element.is_self_closing();
                        table = Some(Table {
                            index,
                            sheet,
                            declarations: declarations(&element),
                            end: empty.then(|| format!("</{}>", element.name())),
                            next_row: 0,
                            has_rows: false,
                            columns: Vec::new(),
                            columns_charge: Charge::default(),
                        });
                        if empty {
                            let tag = element.start_tag(&[], &[])?;
                            out.write(tag.as_bytes(), budget)?;
                            continue;
                        }
                    }
                } else if let Some(table) = table.as_mut().filter(|_| whole.is_none()) {
                    let at = || place(&table.sheet, table.next_row, None);
                    if element.is(TABLE_NS, "table-row") {
                        table.has_rows = true;
                        let start = row_start(&element, styles, at)?;
                        let end = table.next_row.saturating_add(start.repeat);
                        if table.next(changes, end).is_some() {
                            row.open(&element, &start, budget)?;
                            let columns = changes
                                .range((table.index, 0, 0)..)
                                .map(|(key, _)| *key)
                                .take_while(|key| key.0 == table.index && u64::from(key.1) < end)
                                .map(|key| key.2)
                                .collect();
                            let at = (table.sheet.as_str(), table.next_row);
                            row.read(&mut xml, &columns, styles, at, budget)?;
                            table.divide(&row, changes, styles, &mut out, budget)?;
                            // Its end is read too.
                            depth -= 1;
                            continue;
                        }
                        table.next_row = end;
                        whole = Some(depth);
                    } else if element.is(TABLE_NS, "shapes") {
                        whole = Some(depth);
                    } else if element.is(TABLE_NS, "table-column") {
                        let name = "number-columns-repeated";
                        let repeat = element.attribute(Some(TABLE_NS), name)?;
                        let repeat = repeated(repeat, name, at)?;
                        let style = default_style(&element, styles)?;
                        let last = table.columns.last().map_or(0, |(end, _)| *end);
                        let run = (last.saturating_add(repeat), style);
                        table.columns_charge.push(&mut table.columns, run, budget)?;
                    } else if depth == TABLE_DEPTH + 1 && table.ends_at(&element) {
                        table.new_rows(changes, styles, &mut out, budget)?;
                    }
                }
            }
            XmlEvent::End => {
                if whole == Some(depth) {
                    whole = None;
                }
                if depth == TABLE_DEPTH
                    && let Some(mut table) = table.take()
                {
                    table.new_rows(changes, styles, &mut out, budget)?;
                    table.columns_charge.clear(budget);
                    out.write(table.end.unwrap_or_default().as_bytes(), budget)?;
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => {
                out.write(xml.raw(), budget)?;
                break;
            }
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
        out.write(xml.raw(), budget)?;
    }
    if !sheets.is_empty() {
        let why = "the table of the Sheet is missing";
        return Err(corrupt(Location::in_part(CONTENT), why));
    }
    row.release(budget);
    xml.release(budget);
    out.flush(budget)
}
