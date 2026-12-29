//! The `content.xml` of an edited ods, written anew in one pass: all that no
//! change touches comes out as it was (spec §9.6). Only the rows with a
//! changed Cell are held, one at a time, since a repeated one is divided
//! around it. New Styles come before the rows: a pass without output gathers
//! them first.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::BufRead;
use std::ops::Range;

use super::edit_styles::{self, Look, NewStyles, Origin};
use super::package::Out;
use super::sheet::{RowStart, TABLE_DEPTH, default_style, place, repeated, row_start};
use super::styles::CellStyles;
use super::writer::{Ready, push_paragraphs, push_repeated, push_value};
use super::{CALCEXT_NS, CONTENT, OF_NS, OFFICE_NS, TABLE_NS, TEXT_NS, corrupt};
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::serial::DateKind;
use crate::style::StyleRegistry;
use crate::xlsx::edit_styles::{RowStyles, StyleEdit};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::CHUNK;
use crate::{Error, ErrorKind, Location, Result, RichText, StyleId};

/// The new content of a Cell.
pub(super) struct Change {
    pub(super) cell: Ready,
    /// For a date, what a Number Format that shows it makes of a serial.
    pub(super) date: Option<DateKind>,
    /// A date as its serial, for a given Number Format that does not show it.
    pub(super) serial: Option<Ready>,
    /// The Rich Text that `cell` has the text of.
    pub(super) rich: Option<RichText>,
}

impl Change {
    /// The bytes of its texts in the Memory Budget.
    pub(super) fn bytes(&self) -> usize {
        let runs = self.rich.iter().flat_map(RichText::runs);
        let rich: usize = runs
            .map(|run| {
                let name = run.font.as_ref().and_then(|font| font.name.as_ref());
                size_of_val(run) + 2 * run.text.len() + name.map_or(0, String::len)
            })
            .sum();
        rich + self.cell.bytes() + self.serial.as_ref().map_or(0, Ready::bytes)
    }

    /// Whether it may need a Style that the file does not have.
    pub(super) fn needs_styles(&self) -> bool {
        self.date.is_some() || self.rich.is_some()
    }
}

/// The changed Cells by Sheet, row and column.
pub(super) type Changes = BTreeMap<(usize, u32, u16), Change>;

/// Estimated bytes of one changed Cell, in the map and in the lists of its
/// row.
pub(super) const CHANGE_ESTIMATE: usize = 2 * size_of::<((usize, u32, u16), Change)>();

/// What a save changes in the Cells.
pub(super) struct Edits<'a> {
    pub(super) changes: &'a Changes,
    pub(super) restyled: &'a [StyleEdit],
    /// The Styles that they cite.
    pub(super) registry: &'a mut Option<StyleRegistry>,
    /// The index and the name of each changed Sheet by the place of its table.
    pub(super) sheets: BTreeMap<usize, (usize, String)>,
    /// The styles of the file and the new ones, if a change needs them.
    pub(super) styles: Option<&'a mut NewStyles>,
}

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
    /// The attribute of its style, after a space, if it has one.
    named: String,
    /// Its other attributes but its repetition and its Value.
    stripped: String,
    /// The same with its Value, if its Style may change alone.
    unstyled: String,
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

/// The columns whose Cells may change in the rows being read.
struct Wanted {
    /// Those with a new content.
    columns: BTreeSet<u16>,
    /// The first and the last that a Style edit of the Sheet touches.
    styled: Option<(u64, u64)>,
}

/// What a run of columns of a row takes.
struct Put<'c> {
    /// Its first column, and the one after the last.
    first: u64,
    end: u64,
    look: Look,
    content: Content<'c>,
    /// Its Cells are empty and take a Style: they are written one by one,
    /// since repeated ones at the end of a row are not read (spec §9.0).
    apart: bool,
}

/// The content that a Cell takes.
enum Content<'c> {
    /// The one it has.
    Kept,
    Given(&'c Ready),
    /// A Rich Text, whose runs follow the Style of the Cell.
    Made(Ready),
}

impl Content<'_> {
    /// The new one, if there is one.
    fn ready(&self) -> Option<&Ready> {
        match self {
            Self::Kept => None,
            Self::Given(ready) => Some(ready),
            Self::Made(ready) => Some(ready),
        }
    }
}

/// The attribute of `look` for a Cell that has the attribute `own`.
fn style_attribute(look: &Look, own: &str) -> String {
    match look {
        Look::Kept => own.to_owned(),
        Look::Bare => String::new(),
        Look::Named(name) => format!(" table:style-name=\"{name}\""),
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
    /// whose Cells in `wanted` may change.
    fn cell(
        &mut self,
        element: &Element<'_>,
        first: u64,
        wanted: &Wanted,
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
        let next = next.and_then(|first| wanted.columns.range(first..).next());
        let changed = next.is_some_and(|&column| u64::from(column) < end);
        let columns = wanted.styled;
        let restyles = columns.is_some_and(|(from, to)| first <= to && end > from);
        if !changed && !restyles {
            return Ok(piece);
        }
        if repeat > 1 {
            piece.opening = self.opening(element, counter, repeat, budget)?;
        }
        let values = element.attributes(VALUE_ATTRIBUTES.map(|(ns, name)| (Some(ns), name)))?;
        let keys = [&style, &found].into_iter().chain(&values).flatten();
        let keys: Vec<&str> = keys.map(|found| found.key.into_inner()).collect();
        // The attributes without those of `drop`.
        let without = |drop: &[&str]| -> Result<String> {
            let mut tag = element.start_tag(drop, &[])?;
            tag.pop();
            Ok(tag.split_off(1 + element.name().len()))
        };
        let own = usize::from(style.is_some()) + usize::from(found.is_some());
        let named = style.as_ref().map(|style| {
            let value = style.value.replace('"', "&quot;");
            format!(" {}=\"{value}\"", style.key.into_inner())
        });
        let touched = Touched {
            name: element.name().to_owned(),
            named: named.unwrap_or_default(),
            stripped: without(&keys)?,
            unstyled: if restyles {
                without(keys.get(..own).unwrap_or_default())?
            } else {
                String::new()
            },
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
        let texts = [
            &touched.name,
            &touched.named,
            &touched.stripped,
            &touched.unstyled,
            &touched.declarations,
        ];
        let bytes = texts.into_iter().map(String::len).sum();
        self.touched_charge.add(budget, bytes)?;
        piece.touched = Some(touched);
        Ok(piece)
    }

    /// Reads the row up to its end, after its start tag.
    fn read<B: BufRead>(
        &mut self,
        xml: &mut XmlReader<B, true>,
        wanted: &Wanted,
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
                            self.cell(&element, column, wanted, styles, at, budget)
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

    /// The Cell at `column`, if the row has it, and the column after the last
    /// one it stands for.
    fn touched(&self, column: u64) -> Option<(&Touched, u64)> {
        let at = self.pieces.partition_point(|piece| piece.end() <= column);
        let piece = self.pieces.get(at)?;
        Some((piece.touched.as_ref()?, piece.end()))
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

    /// Writes `count` repetitions of the row, with `puts` over the Cells it
    /// has, or after them.
    fn write(
        &self,
        count: u64,
        puts: &[Put<'_>],
        table: &Table,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let filled = !puts.is_empty();
        self.start(&self.opening, count, filled, out, budget)?;
        let mut puts = puts.iter().peekable();
        let mut column = 0;
        for piece in &self.pieces {
            column = piece.first;
            while let Some(put) = puts.next_if(|put| put.first < piece.end()) {
                if put.first > column {
                    self.copy(piece, put.first - column, out, budget)?;
                }
                if let Some(touched) = &piece.touched {
                    match put.content.ready() {
                        Some(cell) => self.changed(touched, cell, &put.look, out, budget)?,
                        None => self.restyled(piece, touched, put, out, budget)?,
                    }
                }
                column = put.end;
            }
            if column < piece.end() || piece.opening.repeat == 0 {
                self.copy(piece, piece.end() - column, out, budget)?;
            }
            column = piece.end();
        }
        table.new_cells(column, puts, out, budget)?;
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
        self.inside(piece, out, budget)
    }

    /// Writes what `piece` has after its start tag.
    fn inside(
        &self,
        piece: &Piece,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let rest = piece.opening.whole.end.max(piece.all.start)..piece.all.end;
        out.write(self.bytes.get(rest).unwrap_or_default(), budget)
    }

    /// Writes the Cells of `piece` that `put` gives another Style.
    fn restyled(
        &self,
        piece: &Piece,
        touched: &Touched,
        put: &Put<'_>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut xml = format!("<{}", touched.name);
        xml.push_str(&style_attribute(&put.look, &touched.named));
        xml.push_str(&touched.unstyled);
        xml.push_str(&touched.declarations);
        let count = put.end - put.first;
        if put.apart {
            xml.push_str(if piece.opening.empty { "/>" } else { ">" });
            for _ in 0..count {
                out.write(xml.as_bytes(), budget)?;
                self.inside(piece, out, budget)?;
            }
            return Ok(());
        }
        if count > 1 {
            let counter = self.bytes.get(piece.opening.counter.clone());
            let counter = String::from_utf8_lossy(counter.unwrap_or_default());
            let _ = write!(xml, " {counter}=\"{count}\"");
        }
        xml.push_str(if piece.opening.empty { "/>" } else { ">" });
        out.write(xml.as_bytes(), budget)?;
        self.inside(piece, out, budget)
    }

    /// Writes the Cell `touched` with the content `cell` and the Style `look`.
    fn changed(
        &self,
        touched: &Touched,
        cell: &Ready,
        look: &Look,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut xml = format!("<{}", touched.name);
        xml.push_str(&style_attribute(look, &touched.named));
        xml.push_str(&touched.stripped);
        if !cell.is_empty() || matches!(look, Look::Named(_)) {
            xml.push_str(&touched.declarations);
        }
        push_value(&mut xml, cell);
        let kept = touched.before.len() + touched.after.len();
        if kept == 0 && cell.is_empty() {
            xml.push_str("/>");
            return out.write(xml.as_bytes(), budget);
        }
        xml.push('>');
        out.write(xml.as_bytes(), budget)?;
        for child in &touched.before {
            out.write(self.bytes.get(child.clone()).unwrap_or_default(), budget)?;
        }
        xml.clear();
        push_paragraphs(&mut xml, cell);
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
    /// The first row not written yet.
    next_row: u64,
    /// The first row whose changes are not looked at yet.
    seen: u64,
    /// A row has been met.
    has_rows: bool,
    /// The default cell styles of the columns: the end of each run.
    columns: Vec<(u64, Option<StyleId>)>,
    columns_charge: Charge,
    styles: RowStyles,
    /// The first and the last column that they touch.
    styled: Option<(u64, u64)>,
}

/// The first and the last column that the Style edits of the Sheet `sheet`
/// touch.
fn styled_columns(edits: &[StyleEdit], sheet: usize) -> Option<(u64, u64)> {
    let own = edits.iter().filter(|edit| edit.sheet == sheet);
    own.map(|edit| {
        let range = edit.range;
        let (first, last) = (range.first_column(), range.last_column());
        (u64::from(first), u64::from(last))
    })
    .reduce(|(first, last), (from, to)| (first.min(from), last.max(to)))
}

/// The changed Cells of a row, by column.
type RowChanges<'c> = Vec<(u16, &'c Change)>;

impl Table {
    /// The table `element` of the Sheet `sheet`, whose index is `index`.
    fn new(element: &Element<'_>, index: usize, sheet: String, edits: &[StyleEdit]) -> Self {
        let empty = element.is_self_closing();
        Self {
            index,
            sheet,
            declarations: declarations(element),
            end: empty.then(|| format!("</{}>", element.name())),
            next_row: 0,
            seen: 0,
            has_rows: false,
            columns: Vec::new(),
            columns_charge: Charge::default(),
            styles: RowStyles::new(edits, index),
            styled: styled_columns(edits, index),
        }
    }

    /// Whether `element`, a child of the table, comes after its rows
    /// (ODF 1.4 Part 3 §9.1.2): only another row or a group of them does not.
    fn ends_at(&self, element: &Element<'_>) -> bool {
        let rows = ["table-row-group", "table-rows", "table-header-rows"];
        let row = rows.iter().any(|name| element.is(TABLE_NS, name))
            || element.is(TEXT_NS, "soft-page-break");
        self.has_rows && !row || element.is(TABLE_NS, "named-expressions")
    }

    /// The next row not looked at with a new content, if it is before `end`.
    fn next(&self, changes: &Changes, end: u64) -> Option<u32> {
        let from = u32::try_from(self.seen).ok()?;
        let (&(sheet, row, _), _) = changes.range((self.index, from, 0)..).next()?;
        (sheet == self.index && u64::from(row) < end).then_some(row)
    }

    /// The changes of the row `row`.
    fn cells<'c>(&self, changes: &'c Changes, row: u32) -> RowChanges<'c> {
        let cells = (self.index, row, 0)..=(self.index, row, u16::MAX);
        let cells = changes.range(cells);
        cells
            .map(|((.., column), change)| (*column, change))
            .collect()
    }

    /// The columns that may change in the rows before `end`, `None` if none
    /// does.
    fn wanted(&mut self, changes: &Changes, end: u64) -> Option<Wanted> {
        let styled = self.styled;
        let styled = styled.filter(|_| self.styles.touches(self.seen, end));
        if styled.is_none() && self.next(changes, end).is_none() {
            return None;
        }
        let from = u32::try_from(self.seen).unwrap_or(u32::MAX);
        let columns = changes
            .range((self.index, from, 0)..)
            .map(|(key, _)| *key)
            .take_while(|key| key.0 == self.index && u64::from(key.1) < end)
            .map(|key| key.2)
            .collect();
        Some(Wanted { columns, styled })
    }

    /// The end of the run of columns with one default cell style that
    /// `column` is in, and that style.
    fn column(&self, column: u64) -> (u64, Option<StyleId>) {
        let run = self.columns.partition_point(|(end, _)| *end <= column);
        self.columns.get(run).copied().unwrap_or((u64::MAX, None))
    }

    /// The error of a change that waits for its box of phase 12.
    fn not_yet(&self, row: u32, column: u16, what: &str) -> Error {
        let why = format!("changing {what} is not supported yet");
        let at = place(&self.sheet, row.into(), Some(column.into()));
        Error::new(ErrorKind::UnsupportedFormat, why).with_location(at)
    }

    /// What `at`, a row that `row` stands for if the table has it, takes, and
    /// the end of the rows from it on, not past `end`, that take the same:
    /// what changes nothing is left out, as emptying what is empty.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for a change that a Cell does not take
    /// yet.
    fn puts<'c>(
        &mut self,
        row: Option<&Row>,
        at: u32,
        end: u64,
        edits: &mut Edits<'c>,
        budget: &mut MemoryBudget,
    ) -> Result<(Vec<Put<'c>>, u64)> {
        self.styles.advance(at, edits.registry, budget)?;
        let other = self.styles.other_row().map_or(end, u64::from);
        let (cells, end) = match self.next(edits.changes, end) {
            Some(changed) if changed == at => (self.cells(edits.changes, at), u64::from(at) + 1),
            changed => (
                Vec::new(),
                changed.map_or(end, u64::from).min(other).min(end),
            ),
        };
        let mut cells = cells.into_iter().peekable();
        let mut puts = Vec::new();
        let mut column = 0;
        while column <= MAX_COLUMN {
            // The columns from this one on in which nothing differs.
            let (patch, other) = self.styles.run(u32::from(column));
            let mut last = other.map_or(u64::from(MAX_COLUMN) + 1, u64::from);
            let change = cells.next_if(|(changed, _)| *changed == column);
            if change.is_some() {
                last = u64::from(column) + 1;
            } else if let Some((changed, _)) = cells.peek() {
                last = last.min(u64::from(*changed));
            }
            let first = u64::from(column);
            if change.is_some() || patch.is_some() {
                let cell = row.and_then(|row| row.touched(first));
                last = last.min(cell.map_or(u64::MAX, |(_, end)| end));
                let cell = cell.map(|(cell, _)| cell);
                let row_style = row.and_then(|row| row.style);
                let (run, column_style) = self.column(first);
                last = last.min(run);
                let origin = Origin {
                    own: cell.and_then(|cell| cell.style),
                    inherited: row_style.or(column_style),
                    patch,
                };
                let change = change.map(|(_, change)| change);
                let put = self.put((at, column), change, cell, origin, edits, budget)?;
                let creates = patch.is_some_and(|patch| patch.creates);
                puts.extend(put.map(|(look, content)| Put {
                    first,
                    end: last,
                    look,
                    content,
                    apart: creates && !cell.is_some_and(|cell| cell.filled),
                }));
            }
            column = u16::try_from(last).unwrap_or(u16::MAX);
        }
        Ok((puts, end))
    }

    /// What the Cell `cell` at `row` and `column`, or a missing one, takes,
    /// `None` if nothing changes.
    fn put<'c>(
        &self,
        (row, column): (u32, u16),
        change: Option<&'c Change>,
        cell: Option<&Touched>,
        origin: Origin,
        edits: &mut Edits<'c>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<(Look, Content<'c>)>> {
        if change.is_some() && cell.is_some_and(|cell| cell.covered) {
            return Err(self.not_yet(row, column, "a Cell that a merge covers"));
        }
        if change.is_some() && cell.is_some_and(|cell| cell.array) {
            return Err(self.not_yet(row, column, "an array Formula"));
        }
        let mut content = match change {
            Some(change) if !change.cell.is_empty() || cell.is_some_and(|cell| cell.filled) => {
                Content::Given(&change.cell)
            }
            _ => Content::Kept,
        };
        let mut look = Look::Kept;
        if let Some(styles) = &mut edits.styles {
            let registry = edits.registry.as_ref();
            let at = || place(&self.sheet, row.into(), Some(column.into()));
            let located = |error: Error| error.with_location(at());
            let date = change.and_then(|change| change.date);
            let (found, as_serial) = styles
                .look(origin, date, registry, budget)
                .map_err(located)?;
            look = found;
            if let Some(serial) = change.and_then(|change| change.serial.as_ref())
                && as_serial
            {
                content = Content::Given(serial);
            } else if let Some(rich) = change.and_then(|change| change.rich.as_ref()) {
                let text = styles.paragraphs(rich, origin, registry, budget);
                content = Content::Made(Ready::of_paragraphs(text.map_err(located)?));
            }
        }
        // A missing Cell is made only for a content or a Style of its own.
        let makes = origin.patch.is_some_and(|patch| patch.creates);
        if matches!(content, Content::Kept) && (look == Look::Kept || cell.is_none() && !makes) {
            return Ok(None);
        }
        Ok(Some((look, content)))
    }

    /// Writes the rows that `row` stands for, divided around the changed
    /// ones.
    fn divide(
        &mut self,
        row: &Row,
        edits: &mut Edits<'_>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let end = self.next_row.saturating_add(row.opening.repeat);
        while self.seen < end {
            let Some(at) = u32::try_from(self.seen).ok().filter(|&at| at <= MAX_ROW) else {
                break;
            };
            let (puts, last) = self.puts(Some(row), at, end, edits, budget)?;
            self.seen = last;
            if puts.is_empty() {
                continue;
            }
            let at = u64::from(at);
            if at > self.next_row {
                row.write(at - self.next_row, &[], self, out, budget)?;
            }
            row.write(last - at, &puts, self, out, budget)?;
            self.next_row = last;
        }
        if self.next_row < end {
            row.write(end - self.next_row, &[], self, out, budget)?;
        }
        (self.next_row, self.seen) = (end, end);
        Ok(())
    }

    /// Writes `puts` in a row whose Cells end before `column`.
    fn new_cells<'p, 'c: 'p>(
        &self,
        mut column: u64,
        puts: impl Iterator<Item = &'p Put<'c>>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        for put in puts {
            let mut xml = String::new();
            if put.first > column {
                let gap = u32::try_from(put.first - column).unwrap_or(0);
                xml.extend(["<table:table-cell", &self.declarations]);
                push_repeated(&mut xml, "columns", gap);
                xml.push_str("/>");
                out.write(xml.as_bytes(), budget)?;
                xml.clear();
            }
            // Spec §9.6: without a style it takes that of its row or of its
            // column by itself (ODF 1.4 Part 3 §19.619).
            xml.extend(["<table:table-cell", &self.declarations]);
            xml.push_str(&style_attribute(&put.look, ""));
            match put.content.ready().filter(|cell| !cell.is_empty()) {
                Some(cell) => {
                    push_value(&mut xml, cell);
                    xml.push('>');
                    push_paragraphs(&mut xml, cell);
                    xml.push_str("</table:table-cell>");
                }
                None => xml.push_str("/>"),
            }
            // Only empty ones that are written `apart` are more than one.
            for _ in put.first..put.end {
                out.write(xml.as_bytes(), budget)?;
            }
            column = put.end;
        }
        Ok(())
    }

    /// Writes the changed rows after those of the table.
    fn new_rows(
        &mut self,
        edits: &mut Edits<'_>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let grid = u64::from(MAX_ROW) + 1;
        while let Some(from) = u32::try_from(self.seen).ok().filter(|&row| row <= MAX_ROW) {
            let changed = self.next(edits.changes, grid);
            let next = changed.into_iter().chain(self.styles.next_row(from)).min();
            let Some(at) = next else { break };
            let (puts, last) = self.puts(None, at, grid, edits, budget)?;
            self.seen = last;
            if puts.is_empty() {
                continue;
            }
            let row = u64::from(at);
            let count = |rows: u64| u32::try_from(rows).unwrap_or(0);
            let mut xml = String::new();
            if row > self.next_row {
                xml.extend(["<table:table-row", &self.declarations]);
                push_repeated(&mut xml, "rows", count(row - self.next_row));
                xml.push_str("><table:table-cell/></table:table-row>");
            }
            xml.extend(["<table:table-row", &self.declarations]);
            push_repeated(&mut xml, "rows", count(last - row));
            xml.push('>');
            out.write(xml.as_bytes(), budget)?;
            self.new_cells(0, puts.iter(), out, budget)?;
            out.write(b"</table:table-row>", budget)?;
            self.next_row = last;
        }
        Ok(())
    }
}

/// The lists of styles before the rows, in their order (ODF 1.4 Part 3
/// §3.1.3.2).
const LISTS: [&str; 2] = ["font-face-decls", "automatic-styles"];

/// The new elements of the [`LISTS`], each written at the end of its list, or
/// in a list of its own if the part has none.
#[derive(Default)]
struct Lists {
    new: [String; LISTS.len()],
    /// Those of the list being copied, and the end tag that an empty one
    /// needs.
    adding: Option<(String, String)>,
}

impl Lists {
    /// Writes what goes before `element`, a child of the root, and its start
    /// tag if it takes elements; it returns whether it did.
    fn start(
        &mut self,
        element: &Element<'_>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let at = LISTS.iter().position(|name| element.is(OFFICE_NS, name));
        let before = if element.is(OFFICE_NS, "body") {
            LISTS.len()
        } else {
            at.unwrap_or(0)
        };
        let lists = LISTS.iter().zip(&mut self.new).take(before);
        for (name, new) in lists.filter(|(_, new)| !new.is_empty()) {
            let new = std::mem::take(new);
            let scope = edit_styles::declarations(None, &new);
            let list = format!("<office:{name}{scope}>{new}</office:{name}>");
            out.write(list.as_bytes(), budget)?;
        }
        let list = at.and_then(|at| self.new.get_mut(at));
        let Some(new) = list.filter(|new| !new.is_empty()) else {
            return Ok(false);
        };
        let new = std::mem::take(new);
        let mut tag = element.start_tag(&[], &[])?;
        tag.pop();
        tag.push_str(&edit_styles::declarations(Some(element), &new));
        tag.push('>');
        out.write(tag.as_bytes(), budget)?;
        let end = element.is_self_closing();
        let end = end.then(|| format!("</{}>", element.name()));
        self.adding = Some((new, end.unwrap_or_default()));
        Ok(true)
    }

    /// Writes what goes before the end of a child of the root.
    fn end(&mut self, out: &mut Chunks<'_, '_>, budget: &mut MemoryBudget) -> Result<()> {
        if let Some((new, end)) = self.adding.take() {
            out.write(new.as_bytes(), budget)?;
            out.write(end.as_bytes(), budget)?;
        }
        Ok(())
    }
}

/// Writes to `out` the `content.xml` read by `xml` with the `edits` made. The
/// new styles are those of the passes before: with a change that needs any,
/// one with an `out` that drops all comes first.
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
    edits: &mut Edits<'_>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let bytes = Vec::with_capacity(CHUNK);
    let mut out = Chunks { bytes, out };
    let mut lists = Lists::default();
    if let Some(styles) = &edits.styles {
        lists.new = styles.lists();
    }
    let mut sheets = edits.sheets.clone();
    let none = CellStyles::default();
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
                let styles = edits.styles.as_ref().map_or(&none, |styles| &styles.read);
                if depth == 2 {
                    if lists.start(&element, &mut out, budget)? {
                        continue;
                    }
                } else if depth == 3 {
                    in_spreadsheet = element.is(OFFICE_NS, "spreadsheet");
                } else if depth == TABLE_DEPTH && in_spreadsheet && element.is(TABLE_NS, "table") {
                    let sheet = sheets.remove(&position);
                    position += 1;
                    if let Some((index, sheet)) = sheet {
                        let empty = element.is_self_closing();
                        table = Some(Table::new(&element, index, sheet, edits.restyled));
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
                        if let Some(wanted) = table.wanted(edits.changes, end) {
                            row.open(&element, &start, budget)?;
                            let at = (table.sheet.as_str(), table.next_row);
                            row.read(&mut xml, &wanted, styles, at, budget)?;
                            table.divide(&row, edits, &mut out, budget)?;
                            // Its end is read too.
                            depth -= 1;
                            continue;
                        }
                        (table.next_row, table.seen) = (end, end);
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
                        table.new_rows(edits, &mut out, budget)?;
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
                    table.new_rows(edits, &mut out, budget)?;
                    table.columns_charge.clear(budget);
                    out.write(table.end.unwrap_or_default().as_bytes(), budget)?;
                } else if depth == 2 {
                    lists.end(&mut out, budget)?;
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
