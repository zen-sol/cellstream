//! The `content.xml` of an edited ods, written anew in one pass: all that no
//! change touches comes out as it was (spec §9.6). Only the rows with a
//! changed Cell are held, one at a time, since a repeated one is divided
//! around it. New Styles come before the rows: a pass without output gathers
//! them first.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::BufRead;
use std::ops::Range;

use super::append::{Added, Placed, refused_by_pivot};
use super::edit_merges::{Cover, MergePlan, TableMerges};
use super::edit_names::rename_given;
use super::edit_styles::{self, Look, NewStyles, Origin};
use super::edit_widths::ColumnEdit;
use super::package::Out;
use super::sheet::{RowStart, TABLE_DEPTH, default_style, is_constant, place, repeated, row_start};
use super::styles::CellStyles;
use super::unread::ANONYMOUS;
use super::writer::{Ready, push_paragraphs, push_repeated, push_spans, push_value};
use super::{CALCEXT_NS, CONTENT, OF_NS, OFFICE_NS, TABLE_NS, TEXT_NS, corrupt};
use crate::formula::Renamed;
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::merges::{holds, intersects};
use crate::serial::DateKind;
use crate::sheet_name::Renames;
use crate::style::StyleRegistry;
use crate::value::KNOWN_CODES;
use crate::xlsx::edit_merges::{NEW_MERGE, hidden, over_array};
use crate::xlsx::edit_styles::{Patch, RowStyles, StyleEdit};
use crate::xlsx::rewrite::{
    Array, Arrays, NEW_ARRAY, check_merged, first_cell, in_new_array, overlap, reference,
};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::CHUNK;
use crate::{CellRange, Error, ErrorKind, Location, Result, RichText, StyleId};

/// The new content of a Cell.
pub(super) struct Change {
    pub(super) cell: Ready,
    /// For a date, what a Number Format that shows it makes of a serial.
    pub(super) date: Option<DateKind>,
    /// A date as its serial, for a given Number Format that does not show it.
    pub(super) serial: Option<Ready>,
    /// The Rich Text that `cell` has the text of.
    pub(super) rich: Option<RichText>,
    /// How many Sheets had been renamed when it was given: its Formula cites
    /// them by the names they had then.
    pub(super) renames: usize,
    /// The Style of a Cell of an added row, over those of the Sheet; that of
    /// one of `set_cell` is among the [`Edits::restyled`].
    pub(super) style: Option<StyleId>,
}

impl Change {
    /// One that gives `cell` alone.
    pub(super) fn of(cell: Ready) -> Self {
        Self {
            cell,
            date: None,
            serial: None,
            rich: None,
            renames: 0,
            style: None,
        }
    }

    /// Makes its Formula cite the Sheets by the names that `renames` gave them
    /// after it; it is of the one that is at `sheet` in the end.
    ///
    /// # Errors
    ///
    /// As [`rename_given`].
    pub(super) fn rename(&mut self, renames: &Renames, sheet: usize) -> Result<()> {
        if self.renames == renames.len() && renames.gone_names.is_empty() {
            return Ok(());
        }
        let of = Renamed {
            renames,
            known: self.renames,
            sheet: renames.sheets.get(sheet).map(|(number, _)| *number),
        };
        for ready in [Some(&mut self.cell), self.serial.as_mut()] {
            if let Some(formula) = ready.and_then(Ready::formula_mut)
                && let Some(new) = rename_given(formula, of)?
            {
                *formula = new;
            }
        }
        Ok(())
    }

    /// Whether it makes a Cell that is not there.
    pub(super) fn creates(&self) -> bool {
        self.style.is_some() || !self.cell.is_empty()
    }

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

/// The ranges of the new array Formulas of the Sheet `sheet`.
fn new_arrays(changes: &Changes, sheet: usize) -> impl Iterator<Item = CellRange> {
    let of_sheet = changes.range((sheet, 0, 0)..=(sheet, u32::MAX, u16::MAX));
    of_sheet.filter_map(|(&(_, row, column), change)| change.cell.array(row, column))
}

/// Whether `changes` write anew the Cell at `row` and `column` of the Sheet
/// `sheet`: itself, or with a new array over it.
pub(super) fn is_changed(changes: &Changes, sheet: usize, row: u64, column: u64) -> bool {
    let Some((row, column)) = u32::try_from(row).ok().zip(u16::try_from(column).ok()) else {
        return false;
    };
    changes.contains_key(&(sheet, row, column))
        || new_arrays(changes, sheet).any(|range| holds(range, row, column))
}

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
    /// The added rows and what they may meet.
    pub(super) placed: &'a mut Placed,
    /// The changed column widths of each Sheet, by its index.
    pub(super) widths: &'a BTreeMap<usize, ColumnEdit>,
    /// The changed merges of each Sheet, by its index.
    pub(super) merges: &'a BTreeMap<usize, MergePlan>,
    /// Sheets are added or renamed.
    pub(super) other_sheets: bool,
}

impl Edits<'_> {
    /// The new array Formula or merge of the Sheet `sheet` that shares a Cell
    /// with `range`, and how an error names it.
    fn new_over(&self, sheet: usize, range: CellRange) -> Option<(&'static str, CellRange)> {
        let merges = self.merges.get(&sheet);
        let merges = merges.map_or(&[][..], |plan| &plan.new).iter();
        let mut new = new_arrays(self.changes, sheet)
            .map(|new| (NEW_ARRAY, new))
            .chain(merges.map(|&new| (NEW_MERGE, new)));
        new.find(|(_, new)| intersects(*new, range))
    }

    /// Whether a Value or the Sheets change, so that the Cached Results go.
    fn recalculate(&self) -> bool {
        self.other_sheets || !self.changes.is_empty() || !self.placed.added.is_empty()
    }

    /// The next added row of the Sheet `index`.
    fn added(&self, index: usize) -> Option<u32> {
        self.placed.added.get(&index).and_then(Added::next)
    }

    /// The changes of the row `row` of the Sheet `sheet` at `index` if rows
    /// are added there.
    fn take(
        &mut self,
        row: u32,
        sheet: (usize, &str),
        budget: &mut MemoryBudget,
    ) -> Result<Option<Changes>> {
        let placed = &mut *self.placed;
        let Some(added) = placed.added.get_mut(&sheet.0) else {
            return Ok(None);
        };
        added.take(
            row,
            sheet,
            (self.changes, &placed.renames),
            &mut placed.tables,
            &placed.pivots,
            budget,
        )
    }
}

/// The attributes of a Cell that are of its Formula, the first
/// [`FORMULA_ATTRIBUTES`], and of its Value, which is the Cached Result of a
/// Formula (ODF 1.4 Part 3 §9.1.4, §19.389).
pub(super) const VALUE_ATTRIBUTES: [(&str, &str); 11] = [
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
const FORMULA_ATTRIBUTES: usize = 3;
/// Where `table:formula` is among them.
pub(super) const FORMULA: usize = 2;
/// Where the two types of the Value are.
const VALUE_TYPE: usize = 3;
const STRING_VALUE: usize = 9;
const CALC_VALUE_TYPE: usize = 10;

/// Whether the Cell with these [`VALUE_ATTRIBUTES`] holds a constant Error
/// Value: its formula is how ods writes a Value, which stays (spec §9.3). As
/// for the Reader, only an error has one.
fn constant_error<'a>(value: impl Fn(usize) -> Option<&'a str>) -> bool {
    let error = [VALUE_TYPE, CALC_VALUE_TYPE]
        .iter()
        .any(|&at| value(at) == Some("error"));
    // Without a string-value the code is in the paragraphs.
    let shown = value(STRING_VALUE).filter(|shown| !shown.is_empty());
    error
        && value(FORMULA).is_some_and(|formula| {
            let text = formula.strip_prefix("of:").unwrap_or(formula);
            KNOWN_CODES.iter().any(|(_, code)| {
                shown.is_none_or(|shown| shown == *code) && is_constant(text, code)
            })
        })
}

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
pub(super) fn declarations(element: &Element<'_>) -> String {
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
    /// All of its text, and where the end tag of a Cell is in it.
    all: Range<usize>,
    close: usize,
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
    /// Those of the merge that it starts, each after a space.
    spans: String,
    /// Its other attributes but its repetition and its Value.
    stripped: String,
    /// The same with its Value, if its Style may change alone.
    unstyled: String,
    declarations: String,
    /// It is a `table:covered-table-cell`.
    covered: bool,
    /// The attributes of its Formula.
    kept: String,
    /// It has a Formula.
    formula: bool,
    /// It has a Value.
    result: bool,
    style: Option<StyleId>,
    /// Its children that stay before the paragraphs, and after them.
    before: Vec<Range<usize>>,
    after: Vec<Range<usize>>,
}

impl Touched {
    /// Whether it has a Value or a Formula.
    fn filled(&self) -> bool {
        self.result || !self.kept.is_empty()
    }

    /// Its name and the attributes of its merge as `cover` makes them.
    fn covered_by(&self, cover: Option<Cover>) -> (String, String) {
        let Some(cover) = cover else {
            return (self.name.clone(), self.spans.clone());
        };
        let prefix = self.name.rfind(':').map_or(0, |colon| colon + 1);
        let prefix = self.name.get(..prefix).unwrap_or_default();
        (format!("{prefix}{}", cover_name(cover)), cover_spans(cover))
    }

    /// The bytes of its strings in the Memory Budget.
    fn bytes(&self) -> usize {
        let texts = [
            &self.name,
            &self.named,
            &self.spans,
            &self.stripped,
            &self.unstyled,
            &self.declarations,
            &self.kept,
        ];
        texts.into_iter().map(String::len).sum()
    }

    /// Whether `cover` makes it something else.
    fn becomes(&self, cover: Option<Cover>) -> bool {
        match cover {
            None => false,
            Some(Cover::First(_)) => true,
            Some(Cover::Hidden(_)) => !self.covered,
            Some(Cover::Free) => self.covered || !self.spans.is_empty(),
        }
    }
}

/// The local name of the element of a Cell that is as `cover` makes it.
fn cover_name(cover: Cover) -> &'static str {
    match cover {
        Cover::Hidden(_) => "covered-table-cell",
        Cover::First(_) | Cover::Free => "table-cell",
    }
}

/// The attributes of the merge that a Cell as `cover` makes it starts.
fn cover_spans(cover: Cover) -> String {
    let mut spans = String::new();
    if let Cover::First(range) = cover {
        push_spans(&mut spans, &range);
    }
    spans
}

/// Where a child of a changed Cell goes: the paragraphs are its old text.
#[derive(Clone, Copy)]
pub(super) enum Child {
    Text,
    Before,
    After,
}

impl Child {
    /// ODF 1.4 Part 3 §9.1.4: the source of a linked range, the annotation
    /// and the detective come before the text; the shapes among it.
    pub(super) fn of(element: &Element<'_>) -> Self {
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
struct Wanted<'c> {
    /// Those with a new content.
    columns: BTreeSet<u16>,
    /// The first and the last that a Style edit or a changed merge of the
    /// Sheet touches.
    styled: Option<(u64, u64)>,
    changes: &'c Changes,
    /// Rows are added among them, in columns not known yet.
    added: bool,
}

/// What a run of columns of a row takes.
struct Put<'c> {
    /// Its first column, and the one after the last.
    first: u64,
    end: u64,
    look: Look,
    /// What the changed merges make of its Cells.
    cover: Option<Cover>,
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
    /// whose Cells in `wanted` may change, in the table `table`, which takes
    /// its merge and its array.
    fn cell(
        &mut self,
        element: &Element<'_>,
        first: u64,
        wanted: &Wanted<'_>,
        styles: &CellStyles,
        table: &mut Table,
        budget: &mut MemoryBudget,
    ) -> Result<Piece> {
        let at = || place(&table.sheet, table.next_row, Some(first));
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
        let changed = wanted.added || next.is_some_and(|&column| u64::from(column) < end);
        let columns = wanted.styled;
        let restyles = wanted.added || columns.is_some_and(|(from, to)| first <= to && end > from);
        if !changed && !restyles && !table.recalculate {
            return Ok(piece);
        }
        let values = element.attributes(VALUE_ATTRIBUTES.map(|(ns, name)| (Some(ns), name)))?;
        let formula = values.get(FORMULA).is_some_and(Option::is_some);
        let constant = constant_error(|at| {
            let found = values.get(at).and_then(Option::as_ref);
            found.map(|found| &*found.value)
        });
        let origin = (u32::try_from(table.next_row).ok(), next_column(first));
        if let (Some(row), Some(column)) = origin {
            // A constant Error Value is no array, whatever its matrix spans.
            let array = formula && !constant;
            table.take_ranges(element, (row, column), array, wanted.changes, budget)?;
        }
        // Whether an array holds some of its Cells, or a new one empties them.
        let held = origin.0.is_some_and(|row| {
            let (held, other) = table
                .arrays
                .run(row, u32::try_from(first).unwrap_or(u32::MAX));
            held || other < end
        }) || table.emptied_in(self.opening.repeat, first..end);
        if !changed && !restyles && !formula && !held {
            return Ok(piece);
        }
        if repeat > 1 {
            piece.opening = self.opening(element, counter, repeat, budget)?;
        }
        let spans = element.attributes([
            (Some(TABLE_NS), "number-columns-spanned"),
            (Some(TABLE_NS), "number-rows-spanned"),
        ])?;
        let own = [&style, &found].into_iter().chain(&spans).flatten();
        let mut keys: Vec<&str> = own.map(|found| found.key.into_inner()).collect();
        let own = keys.len();
        keys.extend(values.iter().flatten().map(|found| found.key.into_inner()));
        // The attributes without those of `drop`.
        let without = |drop: &[&str]| -> Result<String> {
            let mut tag = element.start_tag(drop, &[])?;
            tag.pop();
            Ok(tag.split_off(1 + element.name().len()))
        };
        // As the part has it, in the quotes that the new one takes.
        let written = |key: &str, value: &str| {
            let value = value.replace('"', "&quot;");
            format!(" {key}=\"{value}\"")
        };
        let named = style
            .as_ref()
            .map(|style| written(style.key.into_inner(), &style.value));
        let kept = values.iter().take(FORMULA_ATTRIBUTES).flatten();
        let kept = kept
            .map(|found| written(found.key.into_inner(), &found.value))
            .collect();
        let result = values.iter().skip(FORMULA_ATTRIBUTES).any(Option::is_some);
        let touched = Touched {
            name: element.name().to_owned(),
            named: named.unwrap_or_default(),
            spans: spans
                .iter()
                .flatten()
                .map(|found| written(found.key.into_inner(), &found.value))
                .collect(),
            stripped: without(&keys)?,
            unstyled: if restyles {
                without(keys.get(..own).unwrap_or_default())?
            } else {
                String::new()
            },
            declarations: declarations(element),
            covered: element.is(TABLE_NS, "covered-table-cell"),
            kept,
            formula: formula && !constant,
            result,
            style: element
                .value(style.as_ref())?
                .map(|style| styles.id(&style)),
            before: Vec::new(),
            after: Vec::new(),
        };
        self.touched_charge.add(budget, touched.bytes())?;
        piece.touched = Some(touched);
        Ok(piece)
    }

    /// Reads the row up to its end, after its start tag.
    fn read<B: BufRead>(
        &mut self,
        xml: &mut XmlReader<B, true>,
        wanted: &Wanted<'_>,
        styles: &CellStyles,
        table: &mut Table,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.opening.whole = self.push(xml.raw(), budget)?;
        let mut depth = 0_usize;
        let mut column = 0_u64;
        // The child of a changed Cell being read, and where it starts.
        let mut child: Option<(Child, usize)> = None;
        loop {
            // A Cell that opens, a child that closes and whether a Cell does.
            let (mut opened, mut closed) = (None, None);
            let mut ended = false;
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    let cell = element.is(TABLE_NS, "table-cell")
                        || element.is(TABLE_NS, "covered-table-cell");
                    if depth == 1 && cell {
                        let cell = self.cell(&element, column, wanted, styles, table, budget);
                        opened = Some(cell.map_err(|error| {
                            // A new array is refused at its own Cell.
                            if error.location().sheet().is_some() {
                                return error;
                            }
                            error.with_location(place(&table.sheet, table.next_row, Some(column)))
                        })?);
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
                    ended = depth == 1;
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
            if ended {
                piece.close = at.start;
            }
            if let Some(((child, start), touched)) = closed.zip(piece.touched.as_mut()) {
                let list = match child {
                    Child::Text => {
                        touched.result = true;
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

    /// Writes `count` repetitions of the row from `table.next_row` on, with
    /// `puts` over the Cells it has, or after them.
    fn write(
        &self,
        count: u64,
        puts: &[Put<'_>],
        table: &mut Table,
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
                    self.keep(piece, column..put.first, table, out, budget)?;
                }
                if let Some(touched) = &piece.touched {
                    match put.content.ready() {
                        Some(cell) => {
                            let look = (&put.look, put.cover);
                            self.rebuilt(piece, Some(cell), look, 1, out, budget)?;
                        }
                        None if table.stale(touched, put.first).0 => {
                            let count = put.end - put.first;
                            let (times, count) = if put.apart { (count, 1) } else { (1, count) };
                            let look = (&put.look, put.cover);
                            for _ in 0..times {
                                self.rebuilt(piece, None, look, count, out, budget)?;
                            }
                        }
                        None => self.restyled(piece, touched, put, out, budget)?,
                    }
                }
                column = put.end;
            }
            if column < piece.end() || piece.opening.repeat == 0 {
                self.keep(piece, column..piece.end(), table, out, budget)?;
            }
            column = piece.end();
        }
        table.new_cells(column, puts, out, budget)?;
        if self.opening.empty && !filled {
            return Ok(());
        }
        out.write(self.bytes.get(self.end.clone()).unwrap_or_default(), budget)
    }

    /// Writes the Cells of `piece` in `columns` that no change touches,
    /// without their Cached Results if the Workbook computes again.
    fn keep(
        &self,
        piece: &Piece,
        columns: Range<u64>,
        table: &mut Table,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some(touched) = piece.touched.as_ref().filter(|_| table.recalculate) else {
            return self.copy(piece, columns.end - columns.start, out, budget);
        };
        let mut column = columns.start;
        while column < columns.end {
            let (stale, other) = table.stale(touched, column);
            let next = other.min(columns.end);
            if stale {
                let count = next - column;
                self.rebuilt(piece, None, (&Look::Kept, None), count, out, budget)?;
            } else {
                self.copy(piece, next - column, out, budget)?;
            }
            column = next;
        }
        Ok(())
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

    /// Writes what the Cell `piece`, which becomes a `name`, has after its
    /// start tag.
    fn inside(
        &self,
        piece: &Piece,
        name: &str,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        if piece.opening.empty {
            return Ok(());
        }
        let rest = piece.opening.whole.end..piece.close;
        out.write(self.bytes.get(rest).unwrap_or_default(), budget)?;
        out.write(format!("</{name}>").as_bytes(), budget)
    }

    /// Writes the Cells of `piece` that `put` gives another Style or takes in
    /// or out of a merge.
    fn restyled(
        &self,
        piece: &Piece,
        touched: &Touched,
        put: &Put<'_>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let (name, spans) = touched.covered_by(put.cover);
        let mut xml = format!("<{name}");
        xml.push_str(&style_attribute(&put.look, &touched.named));
        xml.push_str(&spans);
        xml.push_str(&touched.unstyled);
        xml.push_str(&touched.declarations);
        let count = put.end - put.first;
        if put.apart {
            xml.push_str(if piece.opening.empty { "/>" } else { ">" });
            for _ in 0..count {
                out.write(xml.as_bytes(), budget)?;
                self.inside(piece, &name, out, budget)?;
            }
            return Ok(());
        }
        self.counter(&mut xml, piece, count);
        xml.push_str(if piece.opening.empty { "/>" } else { ">" });
        out.write(xml.as_bytes(), budget)?;
        self.inside(piece, &name, out, budget)
    }

    /// Appends the repetition of `piece` for `count` Cells.
    fn counter(&self, xml: &mut String, piece: &Piece, count: u64) {
        if count > 1 {
            let counter = self.bytes.get(piece.opening.counter.clone());
            let counter = String::from_utf8_lossy(counter.unwrap_or_default());
            let _ = write!(xml, " {counter}=\"{count}\"");
        }
    }

    /// Writes `count` of the Cells of `piece`, one that may change, with the
    /// Style `look`, as `cover` makes them, and the content `cell`, or without
    /// one its Formula and no Cached Result.
    fn rebuilt(
        &self,
        piece: &Piece,
        cell: Option<&Ready>,
        (look, cover): (&Look, Option<Cover>),
        count: u64,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some(touched) = &piece.touched else {
            return Ok(());
        };
        let (name, spans) = touched.covered_by(cover);
        let mut xml = format!("<{name}");
        xml.push_str(&style_attribute(look, &touched.named));
        xml.push_str(&spans);
        xml.push_str(&touched.stripped);
        if cell.is_some_and(|cell| !cell.is_empty())
            || matches!(look, Look::Named(_))
            || matches!(cover, Some(Cover::First(_)))
        {
            xml.push_str(&touched.declarations);
        }
        match cell {
            Some(cell) => push_value(&mut xml, cell),
            None => xml.push_str(&touched.kept),
        }
        self.counter(&mut xml, piece, count);
        let children = touched.before.len() + touched.after.len();
        if children == 0 && cell.is_none_or(Ready::is_empty) {
            xml.push_str("/>");
            return out.write(xml.as_bytes(), budget);
        }
        xml.push('>');
        out.write(xml.as_bytes(), budget)?;
        for child in &touched.before {
            out.write(self.bytes.get(child.clone()).unwrap_or_default(), budget)?;
        }
        if let Some(cell) = cell {
            xml.clear();
            push_paragraphs(&mut xml, cell);
            out.write(xml.as_bytes(), budget)?;
        }
        for child in &touched.after {
            out.write(self.bytes.get(child.clone()).unwrap_or_default(), budget)?;
        }
        out.write(format!("</{name}>").as_bytes(), budget)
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
    /// A Value changes somewhere, so the Cached Results go.
    recalculate: bool,
    /// The array Formulas and the merges met.
    arrays: Arrays,
    merges: Arrays,
    ranges_charge: Charge,
    /// The new array Formulas of the Sheet, known from the start.
    // shortcut: a scan for each row and Cell that may change; index them if a
    // save with thousands of them shows up.
    new: Vec<CellRange>,
    /// The changes of the column widths, until the rows.
    widths: Option<ColumnEdit>,
    /// Those of the merges.
    merging: Option<TableMerges>,
}

/// The column `first`, if it is one of the grid.
pub(super) fn next_column(first: u64) -> Option<u16> {
    u16::try_from(first).ok().filter(|&c| c <= MAX_COLUMN)
}

/// The range that the Cell `element` at `row` and `column` starts by its
/// attributes of `spans`, the columns and the rows, `None` without them.
pub(super) fn span_range(
    element: &Element<'_>,
    (row, column): (u32, u16),
    (columns, rows): (&str, &str),
) -> Result<Option<CellRange>> {
    let [columns, rows] =
        element.attributes([(Some(TABLE_NS), columns), (Some(TABLE_NS), rows)])?;
    if columns.is_none() && rows.is_none() {
        return Ok(None);
    }
    // As the Reader, a span that cannot be read is of the Cell.
    let span = |found: Option<_>| -> Result<u32> {
        let value = element.value(found.as_ref())?;
        let value = value.and_then(|value| value.trim().parse::<u32>().ok());
        Ok(value.unwrap_or(1).max(1) - 1)
    };
    let columns = u32::from(column).saturating_add(span(columns)?);
    let last = u16::try_from(columns).map_or(MAX_COLUMN, |c| c.min(MAX_COLUMN));
    let rows = row.saturating_add(span(rows)?).min(MAX_ROW);
    Ok(CellRange::new(row, column, rows, last))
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
    fn new(element: &Element<'_>, index: usize, sheet: String, edits: &Edits<'_>) -> Self {
        let empty = element.is_self_closing();
        let recalculate = edits.recalculate();
        let widths = edits.widths.get(&index).cloned();
        let merging = edits.merges.get(&index).map(TableMerges::new);
        let edits = edits.restyled;
        Self {
            recalculate,
            arrays: Arrays::default(),
            merges: Arrays::default(),
            ranges_charge: Charge::default(),
            new: Vec::new(),
            widths,
            merging,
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

    /// Takes the new array Formulas of the Sheet, which share no Cell.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] and [`ErrorKind::MemoryBudgetExceeded`].
    fn take_new(&mut self, changes: &Changes, budget: &mut MemoryBudget) -> Result<()> {
        for range in new_arrays(changes, self.index) {
            if let Some(&other) = self.new.iter().find(|other| intersects(**other, range)) {
                let (row, column) = (range.first_row(), range.first_column());
                return Err(if holds(other, row, column) {
                    in_new_array(other, &self.sheet, row, column.into())
                } else {
                    overlap(range, other, &self.sheet)
                });
            }
            self.ranges_charge.push(&mut self.new, range, budget)?;
        }
        Ok(())
    }

    /// Whether a new array empties a Cell in `columns` of the `rows` rows from
    /// `next_row` on.
    fn emptied_in(&self, rows: u64, columns: Range<u64>) -> bool {
        let end = self.next_row.saturating_add(rows);
        self.new.iter().any(|range| {
            u64::from(range.first_row()) < end
                && u64::from(range.last_row()) >= self.next_row
                && u64::from(range.first_column()) < columns.end
                && u64::from(range.last_column()) >= columns.start
        })
    }

    /// Whether a new array empties the Cell at `row` and `column`, and the
    /// first column after it in which that changes.
    fn emptied(&self, row: u32, column: u16) -> (bool, u64) {
        let (mut emptied, mut other) = (false, u64::MAX);
        for range in &self.new {
            if !(range.first_row()..=range.last_row()).contains(&row) {
                continue;
            }
            if holds(*range, row, column) {
                emptied = (row, column) != (range.first_row(), range.first_column());
                other = other.min(u64::from(range.last_column()) + 1);
            } else if range.first_column() > column {
                other = other.min(u64::from(range.first_column()));
            }
        }
        (emptied, other)
    }

    /// Whether `element`, a child of the table, comes after its rows
    /// (ODF 1.4 Part 3 §9.1.2): only another row or a group of them does not.
    fn ends_at(&self, element: &Element<'_>) -> bool {
        let rows = ["table-row-group", "table-rows", "table-header-rows"];
        let row = rows.iter().any(|name| element.is(TABLE_NS, name))
            || element.is(TEXT_NS, "soft-page-break");
        self.has_rows && !row || element.is(TABLE_NS, "named-expressions")
    }

    /// Writes what goes before `element`, a child of the table: the columns
    /// come before the rows (ODF 1.4 Part 3 §9.1.2).
    fn before(
        &mut self,
        element: &Element<'_>,
        styles: Option<&mut NewStyles>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let rows = [
            "table-row",
            "table-row-group",
            "table-rows",
            "table-header-rows",
            "named-expressions",
        ];
        if rows.iter().any(|name| element.is(TABLE_NS, name)) {
            self.end_columns(styles, out, budget)?;
        }
        Ok(())
    }

    /// Takes the `table:table-column` `element`, and returns what takes the
    /// place of its start tag, `None` if it stays.
    fn column_element(
        &mut self,
        element: &Element<'_>,
        styles: Option<&mut NewStyles>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<String>> {
        let none = CellStyles::default();
        let read = styles.as_ref().map_or(&none, |styles| &styles.read);
        self.add_column(element, read, budget)?;
        match self.widths.as_mut().zip(styles) {
            Some((widths, styles)) => widths.element(element, styles, budget),
            None => Ok(None),
        }
    }

    /// Writes the columns that change past those of the table, once they are
    /// over: at its first row, or at its end.
    fn end_columns(
        &mut self,
        styles: Option<&mut NewStyles>,
        out: &mut Chunks<'_, '_>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some((mut widths, styles)) = self.widths.take().zip(styles) else {
            return Ok(());
        };
        let xml = widths.tail(&self.declarations, styles, budget)?;
        out.write(xml.as_bytes(), budget)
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

    /// The table of `element`, that of the Sheet `sheet` if a change goes to
    /// it. With a changed Value the others are wanted too, as their Formulas
    /// lose their results.
    fn of(
        element: &Element<'_>,
        sheet: Option<(usize, String)>,
        edits: &Edits<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Self>> {
        let other = || edits.recalculate().then(|| (usize::MAX, String::new()));
        let Some((index, sheet)) = sheet.or_else(other) else {
            return Ok(None);
        };
        let mut table = Self::new(element, index, sheet, edits);
        table.take_new(edits.changes, budget)?;
        Ok(Some(table))
    }

    /// The columns that may change in the rows before `end`, `None` if none
    /// does.
    fn wanted<'c>(&mut self, edits: &Edits<'c>, end: u64) -> Option<Wanted<'c>> {
        let changes = edits.changes;
        let styled = self.styled;
        let styled = styled.filter(|_| self.styles.touches(self.seen, end));
        let merging = self.merging.as_ref();
        let merged = merging.filter(|merging| merging.touches(self.seen, end));
        let merged = merged.map(|merging| merging.columns);
        let styled = styled.into_iter().chain(merged);
        let styled = styled.reduce(|(first, last), (from, to)| (first.min(from), last.max(to)));
        if !self.recalculate && styled.is_none() && self.next(changes, end).is_none() {
            return None;
        }
        let added = edits.added(self.index);
        let added = added.is_some_and(|row| u64::from(row) < end);
        let from = u32::try_from(self.seen).unwrap_or(u32::MAX);
        let columns = changes
            .range((self.index, from, 0)..)
            .map(|(key, _)| *key)
            .take_while(|key| key.0 == self.index && u64::from(key.1) < end)
            .map(|key| key.2)
            .collect();
        Some(Wanted {
            columns,
            styled,
            changes,
            added,
        })
    }

    /// Takes the default cell style of the `table:table-column` `element`.
    fn add_column(
        &mut self,
        element: &Element<'_>,
        styles: &CellStyles,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let at = || place(&self.sheet, self.next_row, None);
        let name = "number-columns-repeated";
        let repeat = element.attribute(Some(TABLE_NS), name)?;
        let repeat = repeated(repeat, name, at)?;
        let style = default_style(element, styles)?;
        let last = self.columns.last().map_or(0, |(end, _)| *end);
        let run = (last.saturating_add(repeat), style);
        self.columns_charge.push(&mut self.columns, run, budget)
    }

    /// The end of the run of columns with one default cell style that
    /// `column` is in, and that style.
    fn column(&self, column: u64) -> (u64, Option<StyleId>) {
        let run = self.columns.partition_point(|(end, _)| *end <= column);
        self.columns.get(run).copied().unwrap_or((u64::MAX, None))
    }

    /// Takes the merge and the array that the Cell `element` at `row` and
    /// `column` starts, if it does.
    // shortcut: those of a repeated row are of its first copy alone; no
    // program writes a merge or an array in one.
    fn take_ranges(
        &mut self,
        element: &Element<'_>,
        (row, column): (u32, u16),
        formula: bool,
        changes: &Changes,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let spans = ("number-columns-spanned", "number-rows-spanned");
        let stays = |range: &CellRange| self.merging.as_ref().is_none_or(|m| m.keeps(*range));
        if let Some(range) = span_range(element, (row, column), spans)?.filter(stays) {
            check_merged(&self.new, range, &self.sheet)?;
            let merge = Array {
                range,
                replaced: false,
            };
            self.merges.insert(merge, &mut self.ranges_charge, budget)?;
        }
        let spans = (
            "number-matrix-columns-spanned",
            "number-matrix-rows-spanned",
        );
        if formula && let Some(range) = span_range(element, (row, column), spans)? {
            let replaced = changes.contains_key(&(self.index, row, column));
            // A new array takes it whole or not at all, unless it is gone.
            let part = self.new.iter().find(|new| {
                let whole = holds(**new, row, column)
                    && range.last_row() <= new.last_row()
                    && range.last_column() <= new.last_column();
                !replaced && !whole && intersects(**new, range)
            });
            if let Some(&new) = part {
                return Err(overlap(new, range, &self.sheet));
            }
            let array = Array { range, replaced };
            self.arrays.insert(array, &mut self.ranges_charge, budget)?;
        }
        Ok(())
    }

    /// Whether the Cell `touched` at `column` of the row `next_row` has a
    /// Cached Result to take away, and the first column after it in which the
    /// arrays change.
    fn stale(&mut self, touched: &Touched, column: u64) -> (bool, u64) {
        let row = u32::try_from(self.next_row).unwrap_or(u32::MAX);
        let column = u32::try_from(column).unwrap_or(u32::MAX);
        let (held, other) = self.arrays.run(row, column);
        let stale = self.recalculate && touched.result && (touched.formula || held);
        // A Formula alone is the same in all its columns.
        let other = if touched.formula { u64::MAX } else { other };
        (stale, other)
    }

    /// Refuses `change`, of the Cell at `row` and `column`, the Cell `cell` if
    /// the table has it, that a merge covers, also one that `cover` makes, or
    /// that an array gives its Value.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`].
    fn check_change(
        &mut self,
        (row, column): (u32, u16),
        change: &Change,
        cover: Option<Cover>,
        cell: Option<&Touched>,
    ) -> Result<()> {
        // Only an added row comes here: the others are checked before.
        if let Some(Cover::First(range) | Cover::Hidden(range)) = cover
            && let Some(array) = change.cell.array(row, column)
        {
            return Err(over_array(range, array, &self.sheet));
        }
        if let Some(Cover::Hidden(range)) = cover
            && !change.cell.is_empty()
        {
            return Err(hidden(range, &self.sheet, (row, column.into())));
        }
        let new = self.new.iter().find(|range| {
            holds(**range, row, column)
                && (row, column) != (range.first_row(), range.first_column())
        });
        if let Some(&range) = new {
            return Err(in_new_array(range, &self.sheet, row, column.into()));
        }
        let visible = |range: CellRange| (range.first_row(), range.first_column()) == (row, column);
        let merge = self.merges.at(row, column.into()).map(|merge| merge.range);
        let covered = cover.is_none() && cell.is_some_and(|cell| cell.covered);
        let why = match merge.filter(|&range| !visible(range)) {
            Some(range) => {
                let first = reference(range.first_row(), range.first_column().into());
                format!("the Cell is covered by the merge of {range}: change {first}")
            }
            None if covered => "the Cell is covered by a merge".to_owned(),
            None => {
                let array = self.arrays.at(row, column.into());
                let Some(array) = array.filter(|array| !array.replaced && !visible(array.range))
                else {
                    return Ok(());
                };
                let range = array.range;
                let first = reference(range.first_row(), range.first_column().into());
                format!(
                    "the Cell is of the array Formula in {range}: change {first}, which \
                     replaces it whole"
                )
            }
        };
        let at = place(&self.sheet, row.into(), Some(column.into()));
        Err(Error::new(ErrorKind::EditRefused, why).with_location(at))
    }

    /// What `at`, a row that `row` stands for if the table has it, takes, and
    /// the end of the rows from it on, not past `end`, that take the same:
    /// what changes nothing is left out, as emptying what is empty.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a change that a Cell does not take.
    fn puts<'c>(
        &mut self,
        row: Option<&Row>,
        at: u32,
        end: u64,
        changes: &'c Changes,
        edits: &mut Edits<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<(Vec<Put<'c>>, u64)> {
        self.styles.advance(at, edits.registry, budget)?;
        let mut other = self.styles.other_row().map_or(end, u64::from);
        if let Some(merging) = &mut self.merging {
            merging.advance(at, &mut self.ranges_charge, budget)?;
            other = other.min(merging.other_row(at).unwrap_or(u64::MAX));
        }
        let (cells, mut end) = match self.next(changes, end) {
            Some(row) if row == at => (self.cells(changes, at), u64::from(at) + 1),
            found => (Vec::new(), found.map_or(end, u64::from).min(other).min(end)),
        };
        // The rows below a new array are not emptied.
        for range in &self.new {
            if (range.first_row()..=range.last_row()).contains(&at) {
                end = end.min(u64::from(range.last_row()) + 1);
            }
        }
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
            // The Style of an added Cell goes over those of the Sheet.
            let patch = match change.and_then(|(_, change)| change.style) {
                Some(style) => Some(Patch::with(patch, style, edits.registry, budget)?),
                None => patch,
            };
            let (emptied, other) = self.emptied(at, column);
            last = last.min(other);
            // A given Cell of a new array is refused.
            let emptied = emptied && change.is_none();
            let merging = self.merging.as_mut();
            let (cover, other) = merging.map_or((None, u64::MAX), |m| m.run(at, column));
            last = last.min(other);
            if change.is_some() || patch.is_some() || emptied || cover.is_some() {
                let cell = row.and_then(|row| row.touched(first));
                // Those that are emptied are written one by one.
                if emptied && cell.is_some_and(|(cell, _)| cell.filled()) {
                    last = first + 1;
                }
                last = last.min(cell.map_or(u64::MAX, |(_, end)| end));
                let cell = cell.map(|(cell, _)| cell);
                let row_style = row.and_then(|row| row.style);
                let (run, column_style) = self.column(first);
                last = last.min(run);
                // A run is wholly in an array or wholly out of one.
                last = last.min(self.arrays.run(at, column.into()).1);
                let origin = Origin {
                    own: cell.and_then(|cell| cell.style),
                    inherited: row_style.or(column_style),
                    patch,
                };
                let change = change.map(|(_, change)| change);
                let place = ((at, column), cover);
                let put = self.put(place, change, emptied, cell, origin, edits, budget)?;
                let creates = patch.is_some_and(|patch| patch.creates);
                puts.extend(put.map(|(look, content)| Put {
                    first,
                    end: last,
                    look,
                    cover,
                    content,
                    apart: creates && !cell.is_some_and(Touched::filled),
                }));
            }
            column = u16::try_from(last).unwrap_or(u16::MAX);
        }
        Ok((puts, end))
    }

    /// What the Cell `cell` at `row` and `column`, or a missing one, takes,
    /// `None` if nothing changes; `cover` is what the changed merges make of
    /// it, and `emptied` says if a new array empties it.
    #[expect(
        clippy::too_many_arguments,
        reason = "what there is of one Cell to write"
    )]
    fn put<'c>(
        &mut self,
        ((row, column), cover): ((u32, u16), Option<Cover>),
        change: Option<&'c Change>,
        emptied: bool,
        cell: Option<&Touched>,
        origin: Origin,
        edits: &mut Edits<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<(Look, Content<'c>)>> {
        if let Some(change) = change {
            self.check_change((row, column), change, cover, cell)?;
            // The merges of the file are checked as they are met, but not
            // against an added row, which comes after.
            if let Some(range) = change.cell.array(row, column)
                && let Some(merge) = self.merges.at(row, column.into())
            {
                check_merged(&[range], merge.range, &self.sheet)?;
            }
        }
        let filled = cell.is_some_and(Touched::filled);
        let mut content = match change {
            Some(change) if !change.cell.is_empty() || filled => Content::Given(&change.cell),
            None if emptied && filled => Content::Made(Ready::empty()),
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
        // A missing Cell is made only for a content, a Style or a new merge of
        // its own.
        let makes = origin.patch.is_some_and(|patch| patch.creates);
        let becomes = match cell {
            Some(cell) => cell.becomes(cover),
            None => matches!(cover, Some(Cover::First(_) | Cover::Hidden(_))),
        };
        if matches!(content, Content::Kept)
            && !becomes
            && (look == Look::Kept || cell.is_none() && !makes)
        {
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
            let own = edits.take(at, (self.index, &self.sheet), budget)?;
            // The rows before the next added one, or that one alone.
            let same = match &own {
                Some(_) => u64::from(at) + 1,
                None => edits.added(self.index).map_or(end, u64::from).min(end),
            };
            let changes = own.as_ref().unwrap_or(edits.changes);
            let (puts, mut last) = self.puts(Some(row), at, same, changes, edits, budget)?;
            // An array that the rows are in, whose results go: they are
            // written in blocks that are all in the same ones.
            let held = self.arrays.end_after(at).filter(|_| self.recalculate);
            last = last.min(held.unwrap_or(u64::MAX));
            self.seen = last;
            if puts.is_empty() && held.is_none() {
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
            let cover = put.cover.unwrap_or(Cover::Free);
            let name = cover_name(cover);
            xml.extend(["<table:", name, &self.declarations]);
            xml.push_str(&style_attribute(&put.look, ""));
            xml.push_str(&cover_spans(cover));
            let mut times = put.end - put.first;
            if let Some(cell) = put.content.ready().filter(|cell| !cell.is_empty()) {
                push_value(&mut xml, cell);
                xml.push('>');
                push_paragraphs(&mut xml, cell);
                xml.extend(["</table:", name, ">"]);
            } else {
                if !put.apart {
                    let count = u32::try_from(times).unwrap_or(1);
                    push_repeated(&mut xml, "columns", count);
                    times = 1;
                }
                xml.push_str("/>");
            }
            for _ in 0..times {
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
            let given = self.next(edits.changes, grid);
            let added = edits.added(self.index);
            let next = given.into_iter().chain(self.styles.next_row(from));
            let merged = self.merging.as_ref().and_then(|m| m.next_row(from));
            let Some(at) = next.chain(added).chain(merged).min() else {
                break;
            };
            let own = edits.take(at, (self.index, &self.sheet), budget)?;
            let same = match &own {
                Some(_) => u64::from(at) + 1,
                None => added.map_or(grid, u64::from),
            };
            let changes = own.as_ref().unwrap_or(edits.changes);
            let (puts, last) = self.puts(None, at, same, changes, edits, budget)?;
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

/// The Sheet and the range of the `table:target-range-address` of `element`,
/// `None` without one that can be read.
pub(super) fn target_range(element: &Element<'_>) -> Result<Option<(String, CellRange)>> {
    let target = element.attribute(Some(TABLE_NS), "target-range-address")?;
    let Some((from, to)) = target.as_deref().and_then(|target| target.split_once(':')) else {
        return Ok(None);
    };
    // `$'A sheet'.$A$3`; a name may have a dot, a reference has none.
    let split = |end: &str| {
        let (sheet, cell) = end.rsplit_once('.')?;
        Some((sheet.to_owned(), cell.replace('$', "")))
    };
    let Some(((sheet, from), (_, to))) = split(from).zip(split(to)) else {
        return Ok(None);
    };
    let sheet = sheet.strip_prefix('$').unwrap_or(&sheet);
    let sheet = sheet
        .strip_prefix('\'')
        .and_then(|sheet| sheet.strip_suffix('\''))
        .map_or_else(|| sheet.to_owned(), |quoted| quoted.replace("''", "'"));
    let range = format!("{from}:{to}").parse::<CellRange>();
    Ok(range.ok().map(|range| (sheet, range)))
}

/// Refuses the changes of the Cells of the pivot table `element`, whose next
/// refresh rewrites them (spec §9.6, ODF 1.4 Part 3 §9.6.3).
///
/// # Errors
///
/// [`ErrorKind::EditRefused`].
fn check_pivot(element: &Element<'_>, edits: &Edits<'_>) -> Result<()> {
    let Some((sheet, range)) = target_range(element)? else {
        return Ok(());
    };
    let own = edits.sheets.values().find(|(_, name)| *name == sheet);
    let Some(&(index, _)) = own else {
        return Ok(());
    };
    let rows = (index, range.first_row(), 0)..=(index, range.last_row(), u16::MAX);
    let columns = range.first_column()..=range.last_column();
    let changed = edits.changes.range(rows);
    let changed = changed
        .map(|(key, _)| *key)
        .find(|key| columns.contains(&key.2));
    if let Some((_, row, column)) = changed {
        return Err(refused_by_pivot(&sheet, range, row, column));
    }
    let Some((what, new)) = edits.new_over(index, range) else {
        return Ok(());
    };
    let why = format!(
        "{what} in {new} shares a Cell with the pivot table in {range}, whose next refresh would \
         write over it"
    );
    Err(Error::new(ErrorKind::EditRefused, why).with_location(first_cell(new, &sheet)))
}

/// Refuses a new array Formula or merge over the `table:database-range`
/// `element`, if it has a name: it is then a table, which cannot hold one
/// (spec §9.6).
///
/// # Errors
///
/// [`ErrorKind::EditRefused`].
fn check_database_range(element: &Element<'_>, edits: &Edits<'_>) -> Result<()> {
    let name = element.attribute(Some(TABLE_NS), "name")?;
    // ODF 1.4 Part 3 §9.4.15: without a name it is a filter.
    let Some(name) = name.filter(|name| !name.starts_with(ANONYMOUS)) else {
        return Ok(());
    };
    let Some((sheet, range)) = target_range(element)? else {
        return Ok(());
    };
    let own = edits.sheets.values().find(|(_, of)| *of == sheet);
    let new = own.and_then(|&(index, _)| edits.new_over(index, range));
    let Some((what, new)) = new else {
        return Ok(());
    };
    let why = format!("{what} in {new} shares a Cell with the table {name}, which cannot hold one");
    Err(Error::new(ErrorKind::EditRefused, why).with_location(first_cell(new, &sheet)))
}

/// The start tag of the `table:database-range` `element` with the address that
/// the added rows have grown it to, `None` if they did not.
fn grown_range(element: &Element<'_>, placed: &Placed) -> Result<Option<String>> {
    let [name, address] = element.attributes([
        (Some(TABLE_NS), "name"),
        (Some(TABLE_NS), "target-range-address"),
    ])?;
    let key = address.as_ref().map(|found| found.key.into_inner());
    let name = element.value(name.as_ref())?;
    let address = element.value(address.as_ref())?;
    let (Some(key), Some(name), Some(address)) = (key, name, address) else {
        return Ok(None);
    };
    let mut ranges = placed.tables.iter().zip(&placed.ranges);
    let area = ranges
        .find_map(|(table, (of, at))| table.grown_area().filter(|_| *of == name && *at == address));
    let Some((area, (from, to))) = area.zip(address.split_once(':')) else {
        return Ok(None);
    };
    let Some((sheet, _)) = to.rsplit_once('.') else {
        return Ok(None);
    };
    let last = reference(area.last_row(), area.last_column().into());
    let grown = format!("{from}:{sheet}.{last}");
    let mut tag = element.start_tag(&[], &[(key, &grown)])?;
    if element.is_self_closing() {
        tag.insert(tag.len() - 1, '/');
    }
    Ok(Some(tag))
}

/// Checks the changes against `element`, a child of the spreadsheet, if it is
/// a pivot table or a database range, and returns the start tag that takes the
/// place of that of one that the added rows have grown.
fn range_element(element: &Element<'_>, edits: &Edits<'_>) -> Result<Option<String>> {
    if element.is(TABLE_NS, "data-pilot-table") {
        check_pivot(element, edits)?;
    } else if element.is(TABLE_NS, "database-range") {
        check_database_range(element, edits)?;
        return grown_range(element, edits.placed);
    }
    Ok(None)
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
/// [`ErrorKind::EditRefused`] for a change that a Cell does not take,
/// [`ErrorKind::MemoryBudgetExceeded`] if a row does not fit, and those of
/// `out`.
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
    edits.placed.rewind()?;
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
                if depth == 2 {
                    if lists.start(&element, &mut out, budget)? {
                        continue;
                    }
                } else if depth == 3 {
                    in_spreadsheet = element.is(OFFICE_NS, "spreadsheet");
                } else if depth == TABLE_DEPTH && in_spreadsheet && element.is(TABLE_NS, "table") {
                    let sheet = sheets.remove(&position);
                    position += 1;
                    table = Table::of(&element, sheet, edits, budget)?;
                    if table.is_some() && element.is_self_closing() {
                        let tag = element.start_tag(&[], &[])?;
                        out.write(tag.as_bytes(), budget)?;
                        continue;
                    }
                } else if let Some(table) = table.as_mut().filter(|_| whole.is_none()) {
                    table.before(&element, edits.styles.as_deref_mut(), &mut out, budget)?;
                    let styles = edits.styles.as_ref().map_or(&none, |styles| &styles.read);
                    let at = || place(&table.sheet, table.next_row, None);
                    if element.is(TABLE_NS, "table-row") {
                        table.has_rows = true;
                        let start = row_start(&element, styles, at)?;
                        let end = table.next_row.saturating_add(start.repeat);
                        if let Some(wanted) = table.wanted(edits, end) {
                            row.open(&element, &start, budget)?;
                            row.read(&mut xml, &wanted, styles, table, budget)?;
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
                        let new = edits.styles.as_deref_mut();
                        if let Some(xml) = table.column_element(&element, new, budget)? {
                            out.write(xml.as_bytes(), budget)?;
                            continue;
                        }
                    } else if depth == TABLE_DEPTH + 1 && table.ends_at(&element) {
                        table.new_rows(edits, &mut out, budget)?;
                    }
                } else if in_spreadsheet && let Some(tag) = range_element(&element, edits)? {
                    out.write(tag.as_bytes(), budget)?;
                    continue;
                }
            }
            XmlEvent::End => {
                if whole == Some(depth) {
                    whole = None;
                }
                if depth == TABLE_DEPTH
                    && let Some(mut table) = table.take()
                {
                    table.end_columns(edits.styles.as_deref_mut(), &mut out, budget)?;
                    table.new_rows(edits, &mut out, budget)?;
                    table.columns_charge.clear(budget);
                    table.ranges_charge.clear(budget);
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
    edits.placed.release(budget);
    xml.release(budget);
    out.flush(budget)
}
