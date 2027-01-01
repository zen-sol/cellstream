//! The rows and the columns that the Editor inserts and deletes in an xlsx
//! (spec §9.6): a first pass writes the Worksheet part with its Cells in their
//! new places, and all the other changes find them there.

use std::collections::HashSet;
use std::io::{self, BufRead, Write};

use super::cell_metadata::DynamicBlocks;
use super::edit_applied::{is_extended, range_of, sqref};
use super::edit_blocks::{Block, Blocks, Head};
use super::edit_names::cites_gone;
use super::edit_strings::{SharedCell, Strings};
use super::package::{MAIN_NS, RELATIONSHIPS_NS, width_text};
use super::rewrite::{
    Array, Arrays, Content, Shared, cell_column, location, merge_range, reference, row_number,
};
use super::sheet::{col_span, default_width, parse_reference};
use super::{broken, corrupt};
use crate::columns::DigitWidth;
use crate::grid::{MAX_COLUMN, MAX_ROW, PAST_THE_GRID};
use crate::memory::{Charge, MemoryBudget};
use crate::merges::holds;
use crate::moves::{Axis, Line, Move, Piece, full};
use crate::xml_reader::{Element, XmlEvent, XmlReader, xsd_boolean};
use crate::{CellRange, Error, ErrorKind, Location, Result};

/// The estimated bytes of the id of a link in a set, without its text.
pub(super) const LINK_ESTIMATE: usize = 2 * size_of::<String>();

/// The children of a worksheet ([ECMA-376-1] §18.3.1.99) without a place, or
/// whose places move here; those of the conditional formats, of the
/// validations and of the sparklines move with their Formulas, in
/// [`edit_applied`](super::edit_applied), and the shapes of the drawing in
/// [`edit_drawings`](super::edit_drawings).
const KNOWN: [&str; 22] = [
    "sheetPr",
    "dimension",
    "sheetViews",
    "sheetFormatPr",
    "cols",
    "sheetData",
    "sheetCalcPr",
    "sheetProtection",
    "mergeCells",
    "phoneticPr",
    "conditionalFormatting",
    "dataValidations",
    "hyperlinks",
    "printOptions",
    "pageMargins",
    "pageSetup",
    "headerFooter",
    "drawing",
    "legacyDrawingHF",
    "picture",
    "tableParts",
    "extLst",
];

/// The attributes of a row ([ECMA-376-1] §18.3.1.73) that a new one after it
/// does not take, as in Excel (`insert-cells-excel.xlsx`).
const NOT_COPIED_ROW: [&str; 7] = [
    "r",
    "spans",
    "hidden",
    "collapsed",
    "thickTop",
    "thickBot",
    "x14ac:dyDescent",
];
/// Those of a column ([ECMA-376-1] §18.3.1.13).
const NOT_COPIED_COLUMN: [&str; 5] = ["min", "max", "hidden", "collapsed", "bestFit"];

/// What the changes given before took away from Cells that then fell off the
/// end of the grid, in the places of the file.
struct Blank {
    cells: CellRange,
    /// The Style, not the Value.
    style: bool,
}

/// The estimated bytes of a [`Blank`] in its list, which grows by doubling.
pub(super) const BLANK_ESTIMATE: usize = 2 * size_of::<Blank>();

/// The insertions and the deletions of a Sheet, all together.
pub(super) struct Moved {
    rows: Axis,
    columns: Axis,
    // shortcut: a scan for each Cell that fell off; index them if Sheets with
    // thousands of Cells emptied at the end of the grid show up.
    blanks: Vec<Blank>,
    /// The Cells, in the places of the file, under an array Formula given to
    /// the Editor and then deleted: what they had is gone.
    // shortcut: a scan for each Cell; index them if Sheets with many show up.
    pub(super) covered: Vec<CellRange>,
    /// The Cells, in the places of the file, of the only row left to a table,
    /// which is emptied.
    pub(super) blanked: Vec<CellRange>,
    /// The ids of the relationships of the tables that went.
    pub(super) tables: HashSet<String>,
    /// The merges given to the Editor that lost their first Cell.
    pub(super) heads: Vec<Head>,
    /// The first change that the Sheet cannot take, for `save`.
    pub(super) refused: Option<Error>,
}

impl Moved {
    pub(super) fn new() -> Self {
        Self {
            rows: Axis::new(MAX_ROW),
            columns: Axis::new(MAX_COLUMN.into()),
            blanks: Vec::new(),
            covered: Vec::new(),
            blanked: Vec::new(),
            tables: HashSet::new(),
            heads: Vec::new(),
            refused: None,
        }
    }

    /// Whether every Cell is where it was, and none is emptied.
    pub(super) fn is_same(&self) -> bool {
        self.rows.is_same() && self.columns.is_same() && self.blanked.is_empty()
    }

    /// The Cells of `range`, in the places of the file, that `change` pushes
    /// off the end of the grid.
    pub(super) fn falling(&self, change: Move, range: CellRange) -> Vec<CellRange> {
        let (first, last) = change.lines(range);
        if !change.falls(last) {
            return Vec::new();
        }
        let end = match change.line {
            Line::Row => MAX_ROW,
            Line::Column => MAX_COLUMN.into(),
        };
        let lines = (first.max(end + 1 - change.count), last);
        match change.line {
            Line::Row => {
                let columns = (range.first_column().into(), range.last_column().into());
                self.old(lines, columns)
            }
            Line::Column => self.old((range.first_row(), range.last_row()), lines),
        }
    }

    /// The places in the file of the Cells now in the `rows` and `columns`,
    /// the first and the last.
    fn old(&self, rows: (u32, u32), columns: (u32, u32)) -> Vec<CellRange> {
        let mut old = Vec::new();
        for (top, bottom) in self.rows.old(rows.0, rows.1) {
            let columns = self.columns.old(columns.0, columns.1);
            old.extend(columns.filter_map(|(left, right)| {
                let (left, right) = (u16::try_from(left).ok()?, u16::try_from(right).ok()?);
                CellRange::new(top, left, bottom, right)
            }));
        }
        old
    }

    /// The places in the file of the Cells now in `range`.
    pub(super) fn old_range(&self, range: CellRange) -> Vec<CellRange> {
        let columns = (range.first_column().into(), range.last_column().into());
        self.old((range.first_row(), range.last_row()), columns)
    }

    /// Makes `change`, which pushes off the end of the grid `values`, emptied
    /// before, and `styles`, whose Style was taken away.
    pub(super) fn apply(&mut self, change: Move, values: Vec<CellRange>, styles: Vec<CellRange>) {
        let blank = |style| move |cells| Blank { cells, style };
        self.blanks.extend(values.into_iter().map(blank(false)));
        self.blanks.extend(styles.into_iter().map(blank(true)));
        match change.line {
            Line::Row => self.rows.apply(change),
            Line::Column => self.columns.apply(change),
        }
    }

    /// The place in the file of the Cell that is now at `row` and `column`; the
    /// same for a new one.
    pub(super) fn old_cell(&self, row: u32, column: u32) -> (u32, u32) {
        let old = |axis: &Axis, at| axis.old(at, at).next().map_or(at, |(old, _)| old);
        (old(&self.rows, row), old(&self.columns, column))
    }

    /// Whether the Value of the Cell at `row` and `column` of the file, or its
    /// `style`, was taken away before it fell off.
    fn is_blank(&self, row: u32, column: u32, style: bool) -> bool {
        let mut blanks = self.blanks.iter().filter(|blank| blank.style == style);
        u16::try_from(column)
            .is_ok_and(|column| blanks.any(|blank| holds(blank.cells, row, column)))
    }

    /// Whether the Cell at `row` and `column` of the file is among the
    /// `covered`.
    fn is_covered(&self, row: u32, column: u32) -> bool {
        let mut covered = self.covered.iter();
        u16::try_from(column).is_ok_and(|column| covered.any(|range| holds(*range, row, column)))
    }
}

/// The error of `what`, which another box of the block has still to move.
pub(super) fn not_yet(what: &str) -> Error {
    let why = format!(
        "rows and columns cannot be inserted or deleted yet in a Workbook with <{what}>, whose \
         places cellstream does not move"
    );
    Error::new(ErrorKind::EditRefused, why)
}

/// The number in the attribute `name` of `element`, 0 without one.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for one that cannot be read, without the place.
fn style_of(element: &Element<'_>, name: &str) -> Result<u32> {
    match element.attribute(None, name)? {
        Some(text) if !text.trim().is_empty() => text
            .trim()
            .parse()
            .map_err(|_| broken(&format!("the Style {text:?} cannot be read"))),
        _ => Ok(0),
    }
}

/// Whether the attribute `name` of `element` is true.
pub(super) fn flag(element: &Element<'_>, name: &str) -> Result<bool> {
    let text = element.attribute(None, name)?;
    Ok(text.and_then(|text| xsd_boolean(&text)) == Some(true))
}

/// The size in the attribute `name` of `element`, if it shows.
pub(super) fn size(element: &Element<'_>, name: &str) -> Result<Option<f64>> {
    let text = element.attribute(None, name)?;
    let size = text.and_then(|text| text.trim().parse::<f64>().ok());
    Ok(size.filter(|size| *size > 0.0))
}

/// The start tag of `element` with `set`, closed if it was.
fn tag(element: &Element<'_>, drop: &[&str], set: &[(&str, &str)]) -> Result<String> {
    let mut tag = element.start_tag(drop, set)?;
    if element.is_self_closing() {
        tag.insert(tag.len() - 1, '/');
    }
    Ok(tag)
}

/// The start tag of `element` without `drop` and its `>`, to add attributes.
fn open_tag(element: &Element<'_>, drop: &[&str], set: &[(&str, &str)]) -> Result<String> {
    let mut tag = element.start_tag(drop, set)?;
    tag.pop();
    Ok(tag)
}

/// The row being read.
struct Row {
    old: u32,
    /// Where it goes, if it is left.
    place: Option<u32>,
    /// The new rows that look like it.
    new: Vec<Piece>,
    /// It, and a new one like it, fell off the end of the grid.
    fell: (bool, bool),
    /// It has a Style of its own.
    styled: bool,
    /// The start tag of the new ones, without its end.
    look: String,
    /// It says nothing.
    bare: bool,
    /// The Cells of the new ones: the column in the file and the Style.
    cells: Vec<(u32, u32)>,
}

/// The Cell being read.
struct Cell {
    column: u32,
    /// The Style of the new ones that look like it, if they have to be there.
    look: Option<u32>,
    /// Its Value, if it fell off with it.
    lost: Option<Content>,
    /// The entry of the Shared Strings Table that it leaves.
    shared: Option<SharedCell>,
    /// Its `cm` is of a dynamic array.
    dynamic: bool,
}

/// The part being written.
struct Pass<'a, 'b, W> {
    out: &'a mut W,
    moved: &'a Moved,
    blocks: &'a mut Blocks<'b>,
    dynamic: &'a DynamicBlocks,
    name: &'a str,
    sheet: &'a str,
    /// The columns are where they were.
    same_columns: bool,
    /// The columns with a Style, in the places of the file.
    styled: Vec<(u32, u32)>,
    /// The start tag of the `<cols>`, `<mergeCells>` or `<hyperlinks>` being
    /// read, until it has a child: the schema wants one, and Excel refuses an
    /// empty `<cols>` or `<mergeCells>` (`generation-log-column-elements.json`,
    /// `generation-log-merge-values.json`).
    list: Option<String>,
    /// The ids of the relationships of the links that go, and of those that
    /// stay.
    links: [HashSet<String>; 2],
    prefix: String,
    row: Option<Row>,
    cell: Option<Cell>,
    /// The shared Formulas, whose master may go before the others.
    groups: Shared,
    /// The array Formulas and the data tables met whose first Cell went.
    gone: Arrays,
    /// The `<f>` being read is written already.
    replaced: bool,
    /// What is in the Cell being read goes.
    emptied: bool,
    charge: Charge,
}

/// The child of the worksheet being read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Views,
    Cols,
    Data,
    Merges,
    Links,
    Tables,
    Extensions,
    Other,
}

fn write_failed(error: io::Error) -> Error {
    Error::io("cannot write a temporary file", error)
}

/// Writes to `out` the Worksheet part `name`, read by `xml`, with its Cells
/// where `moved` says, and its merges, array Formulas and data tables where
/// `blocks` says; the `dynamic` ones spill over the Cells inserted. The Strings
/// of the Cells that go are marked in `strings`. A column that has to say the
/// default width says it in digits of `digit`. Gives the ids of the
/// relationships that no link has any more.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for a Cell pushed off the end of the grid and
/// for what cannot be moved, [`ErrorKind::Corrupt`] for a part that cannot be
/// read, [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`].
#[expect(
    clippy::too_many_lines,
    reason = "one pass on the part, with what each depth has"
)]
pub(super) fn sheet<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    out: &mut W,
    name: &str,
    (moved, blocks, dynamic): (&Moved, &mut Blocks<'_>, &DynamicBlocks),
    digit: DigitWidth,
    strings: &mut Strings,
    budget: &mut MemoryBudget,
) -> Result<HashSet<String>> {
    let mut pass = Pass {
        out,
        moved,
        name,
        sheet: blocks.sheet,
        blocks,
        dynamic,
        same_columns: moved.columns.is_same(),
        styled: Vec::new(),
        list: None,
        links: Default::default(),
        prefix: String::new(),
        row: None,
        cell: None,
        groups: Shared::default(),
        gone: Arrays::default(),
        replaced: false,
        emptied: false,
        charge: Charge::default(),
    };
    let mut depth = 0_usize;
    let mut section = Section::Other;
    let (mut last_row, mut last_column) = (None, None);
    let mut default = digit.default_pixels();
    // The element being read goes, or is written already.
    let mut skipped = false;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if skipped {
                    continue;
                }
                let mut new = None;
                match (depth, section) {
                    (2, _) => {
                        if !KNOWN.iter().any(|known| element.is(MAIN_NS, known)) {
                            return Err(pass.refused(&element));
                        }
                        section = if element.is(MAIN_NS, "sheetViews") {
                            Section::Views
                        } else if element.is(MAIN_NS, "cols") {
                            Section::Cols
                        } else if element.is(MAIN_NS, "sheetData") {
                            let prefix = element.name().strip_suffix("sheetData");
                            prefix.unwrap_or_default().clone_into(&mut pass.prefix);
                            Section::Data
                        } else if element.is(MAIN_NS, "mergeCells") {
                            Section::Merges
                        } else if element.is(MAIN_NS, "hyperlinks") {
                            Section::Links
                        } else if element.is(MAIN_NS, "tableParts") && !moved.tables.is_empty() {
                            Section::Tables
                        } else if element.is(MAIN_NS, "extLst") {
                            Section::Extensions
                        } else {
                            Section::Other
                        };
                        if element.is(MAIN_NS, "dimension") {
                            new = pass.hull(&element, "A1")?;
                        } else if element.is(MAIN_NS, "sheetFormatPr") {
                            default = default_width(&element, digit).unwrap_or(default);
                        } else if section == Section::Cols && !pass.same_columns
                            || matches!(section, Section::Merges | Section::Links | Section::Tables)
                        {
                            // The `count` of the merges and of the tables is
                            // optional.
                            pass.list = Some(element.start_tag(&["count"], &[])?);
                            continue;
                        }
                    }
                    (3, Section::Views) if !element.is(MAIN_NS, "sheetView") => {
                        return Err(pass.refused(&element));
                    }
                    (4, Section::Views) if element.is(MAIN_NS, "pivotSelection") => {
                        // As in Excel, a pivot table that moves is not selected.
                        skipped = true;
                        continue;
                    }
                    (4, Section::Views) if !element.is(MAIN_NS, "selection") => {
                        return Err(pass.refused(&element));
                    }
                    (4, Section::Extensions) if !is_extended(&element) => {
                        return Err(pass.refused(&element));
                    }
                    (3, Section::Cols) if element.is(MAIN_NS, "col") => {
                        skipped = pass.column(&element, (default, digit), budget)?;
                        if skipped {
                            continue;
                        }
                    }
                    (3, Section::Merges | Section::Links) => {
                        (skipped, new) = if section == Section::Links {
                            pass.link(&element, budget)?
                        } else {
                            pass.merge(&element, budget)?
                        };
                        if skipped {
                            continue;
                        }
                    }
                    (3, Section::Tables) => {
                        let id = element.attribute(Some(RELATIONSHIPS_NS), "id")?;
                        skipped = id.is_some_and(|id| moved.tables.contains(&*id));
                        if skipped {
                            continue;
                        }
                        if let Some(list) = pass.list.take() {
                            pass.write(list.as_bytes())?;
                        }
                    }
                    (3, Section::Data) if element.is(MAIN_NS, "row") => {
                        let row = row_number(&element, last_row, name)?;
                        (last_row, last_column) = (Some(row), None);
                        new = pass.start_row(&element, row)?;
                    }
                    (4, Section::Data) if pass.row.is_some() && element.is(MAIN_NS, "c") => {
                        let row = last_row.unwrap_or(0);
                        let column = cell_column(&element, row, last_column, name)?;
                        last_column = Some(column);
                        new = pass.start_cell(&element, column, budget)?;
                    }
                    (5.., Section::Data) => {
                        pass.content(&element, depth == 5)?;
                        if depth == 5 && element.is(MAIN_NS, "f") {
                            new = pass.formula(&element, budget)?;
                        }
                    }
                    _ => {}
                }
                match new {
                    Some(tag) if pass.writes() && (depth <= 4 || !pass.emptied) => {
                        pass.write(tag.as_bytes())?;
                    }
                    _ => pass.raw(xml.raw())?,
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if skipped {
                    skipped = closed != if section == Section::Views { 4 } else { 3 };
                    continue;
                }
                if closed == 2 && pass.list.take().is_some() {
                    continue;
                }
                pass.emptied &= closed != 4;
                pass.raw(xml.raw())?;
                match closed {
                    5 => {
                        pass.replaced = false;
                        if let Some((row, column)) = pass.place() {
                            let at = pass.at(row, column);
                            let ended = pass.groups.end((row, column), budget);
                            ended.map_err(|error| error.with_location(at))?;
                        }
                        if let Some(cell) = &mut pass.cell {
                            cell.lost.iter_mut().for_each(Content::end);
                            cell.shared
                                .iter_mut()
                                .for_each(|shared| shared.in_v = false);
                        }
                    }
                    4 => pass.end_cell(strings, budget)?,
                    3 => pass.end_row(budget)?,
                    _ => {}
                }
            }
            XmlEvent::Text(piece) => {
                pass.text(&piece, budget)?;
                drop(piece);
                pass.raw(xml.raw())?;
            }
            XmlEvent::Other => pass.raw(xml.raw())?,
            XmlEvent::Eof => {
                pass.raw(xml.raw())?;
                break;
            }
        }
    }
    pass.charge.clear(budget);
    pass.groups.release(budget);
    xml.release(budget);
    let [mut gone, kept] = pass.links;
    gone.retain(|id| !kept.contains(id));
    Ok(gone)
}

impl<W: Write> Pass<'_, '_, W> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.out.write_all(bytes).map_err(write_failed)
    }

    /// Writes `bytes` of the part, if they are of something that is left.
    fn raw(&mut self, bytes: &[u8]) -> Result<()> {
        if self.writes() && !self.replaced && !self.emptied {
            self.write(bytes)
        } else {
            Ok(())
        }
    }

    /// Whether what is being read is left.
    fn writes(&self) -> bool {
        let row = self.row.as_ref().is_none_or(|row| row.place.is_some());
        let cell = self.cell.as_ref();
        let column = |cell: &Cell| self.moved.columns.place(cell.column).is_some();
        self.list.is_none() && row && cell.is_none_or(column)
    }

    fn at(&self, row: u32, column: u32) -> Location {
        location(self.sheet, row, column)
    }

    /// The error of `element`, whose places do not move yet.
    fn refused(&self, element: &Element<'_>) -> Error {
        let at = Location::default().with_sheet(self.sheet);
        not_yet(element.name()).with_location(at.with_part(self.name))
    }

    /// The place in the file of the Cell being read.
    fn place(&self) -> Option<(u32, u32)> {
        Some((self.row.as_ref()?.old, self.cell.as_ref()?.column))
    }

    /// What takes the place of `element`, the `<f>` of the Cell being read: the
    /// Formula of its own if the master of its group is deleted, else, for a
    /// master, an array or a data table, its tag. The references move later.
    fn formula(
        &mut self,
        element: &Element<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<String>> {
        let Some((row, column)) = self.place() else {
            return Ok(None);
        };
        let block = match element.attribute(None, "t")?.as_deref() {
            Some("array") if self.cell.as_ref().is_some_and(|cell| cell.dynamic) => Block::Dynamic,
            Some("array") => Block::Classic,
            Some("dataTable") => Block::DataTable,
            _ => return self.shared(element, (row, column)),
        };
        // As the Reader: a `ref` that cannot be read is that of the Cell.
        let range = element.attribute(None, "ref")?;
        let Some(old) = range.as_deref().and_then(|range| range_of(range.trim())) else {
            return Ok(None);
        };
        let Some(new) = self.blocks.block((row, column), old, block)? else {
            let array = Array {
                range: old,
                replaced: true,
            };
            self.gone.insert(array, &mut self.charge, budget)?;
            return Ok(None);
        };
        let mut set = vec![("ref", sqref(&[new]))];
        if block == Block::DataTable {
            self.inputs(element, &mut set)?;
        }
        let set: Vec<_> = set.iter().map(|(name, text)| (*name, &**text)).collect();
        tag(element, &[], &set).map(Some)
    }

    /// Adds to `set` the new places of the input Cells of `element`, the `<f>`
    /// of a data table ([ECMA-376-1] §18.3.1.40), but for those that Excel
    /// deleted already.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a deleted one, if no change replaces the
    /// table, and for one that cannot be read.
    fn inputs(&self, element: &Element<'_>, set: &mut Vec<(&'static str, String)>) -> Result<()> {
        let number = self.blocks.number;
        let table = self
            .place()
            .and_then(|at| self.blocks.moves.cell(at, number));
        let Some((row, column)) = table else {
            return Ok(());
        };
        if (self.blocks.changed)(row, column).is_some() {
            return Ok(());
        }
        for (name, deleted) in [("r1", "del1"), ("r2", "del2")] {
            let Some(input) = element.attribute(None, name)? else {
                continue;
            };
            if flag(element, deleted)? {
                continue;
            }
            let Some(input) = parse_reference(input.trim()) else {
                return Err(not_yet(element.name()).with_location(self.at(row, column)));
            };
            let Some(new) = self.blocks.moves.cell(input, number) else {
                return Err(cites_gone().with_location(self.at(row, column)));
            };
            set.push((name, reference(new.0, new.1)));
        }
        Ok(())
    }

    /// [`formula`](Self::formula) for one that is of the Cell at `row` and
    /// `column` alone, or shared.
    fn shared(
        &mut self,
        element: &Element<'_>,
        (row, column): (u32, u32),
    ) -> Result<Option<String>> {
        let writes = self.writes();
        let own = self
            .groups
            .start(element, (row, column), !writes, self.sheet)?;
        if own.is_some() {
            self.replaced = true;
            return Ok(own);
        }
        if writes && element.attribute(None, "t")?.as_deref() == Some("shared") {
            return self.hull(element, &reference(row, column));
        }
        Ok(None)
    }

    /// The new tag of `element`, whose `ref` widens or shrinks with the Cells
    /// in it, or is `none` without any; one that cannot be read stays.
    fn hull(&self, element: &Element<'_>, none: &str) -> Result<Option<String>> {
        let Some(old) = element.attribute(None, "ref")? else {
            return Ok(None);
        };
        let (first, last) = old.split_once(':').unwrap_or((&old, &old));
        let (Some(first), Some(last)) = (parse_reference(first), parse_reference(last)) else {
            return Ok(None);
        };
        let rows = self.moved.rows.hull(first.0, last.0);
        let hull = rows.zip(self.moved.columns.hull(first.1, last.1));
        let new = hull.map_or_else(
            || none.to_owned(),
            |((top, bottom), (left, right))| {
                format!("{}:{}", reference(top, left), reference(bottom, right))
            },
        );
        tag(element, &[], &[("ref", &new)]).map(Some)
    }

    /// Whether `element`, a `<mergeCell>` ([ECMA-376-1] §18.3.1.54), is no more,
    /// and its new tag if it changes.
    fn merge(
        &mut self,
        element: &Element<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<(bool, Option<String>)> {
        if !element.is(MAIN_NS, "mergeCell") {
            return Err(self.refused(element));
        }
        let cell = || {
            Ok::<_, Error>(
                element
                    .attribute(None, "ref")?
                    .and_then(|r| range_of(r.trim())),
            )
        };
        let old = match merge_range(element, self.sheet)? {
            Some(range) => Some(range),
            None => cell()?,
        };
        let old = old.ok_or_else(|| self.refused(element))?;
        let new = self.blocks.merge(old, &mut self.charge, budget)?;
        self.child(element, old, new)
    }

    /// Whether `element`, a child of a list with the Cells `old`, now `new`,
    /// goes, and its new tag if it changes.
    fn child(
        &mut self,
        element: &Element<'_>,
        old: CellRange,
        new: Option<CellRange>,
    ) -> Result<(bool, Option<String>)> {
        let Some(new) = new else {
            return Ok((true, None));
        };
        if let Some(list) = self.list.take() {
            self.write(list.as_bytes())?;
        }
        if new == old {
            return Ok((false, None));
        }
        let tag = tag(element, &[], &[("ref", &sqref(&[new]))])?;
        Ok((false, Some(tag)))
    }

    /// Whether `element`, a `<hyperlink>` ([ECMA-376-1] §18.3.1.47), is deleted
    /// with its Cells, and its new tag if it changes. As in Excel, one with
    /// some new Cells after its last ones does not widen, one pushed off the
    /// end of the grid goes (`move-links-excel.xlsx`), and so does one in the
    /// emptied row of a table.
    fn link(
        &mut self,
        element: &Element<'_>,
        budget: &mut MemoryBudget,
    ) -> Result<(bool, Option<String>)> {
        let cells = element.attribute(None, "ref")?;
        let old = cells.as_deref().and_then(range_of);
        let Some(old) = old.filter(|_| element.is(MAIN_NS, "hyperlink")) else {
            return Err(self.refused(element));
        };
        let blanked = self.moved.blanked.iter().any(|blanked| {
            holds(*blanked, old.first_row(), old.first_column())
                && holds(*blanked, old.last_row(), old.last_column())
        });
        let new = self.blocks.moves.range(old, self.blocks.number);
        let new = new.filter(|_| !blanked);
        if let Some(id) = element.attribute(Some(RELATIONSHIPS_NS), "id")? {
            self.charge.add(budget, id.len() + LINK_ESTIMATE)?;
            let [gone, kept] = &mut self.links;
            let of = if new.is_some() { kept } else { gone };
            of.insert(id.into_owned());
        }
        self.child(element, old, new)
    }

    /// Writes what takes the place of `element`, a `<col>`, and says whether it
    /// does. A new column looks like that before it, but it is not hidden and
    /// does not close a group, as in Excel (`insert-cells-excel.xlsx`).
    fn column(
        &mut self,
        element: &Element<'_>,
        (default, digit): (u16, DigitWidth),
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let at = Location::default().with_sheet(self.sheet);
        let (min, max) = col_span(element, &at)?;
        let style = style_of(element, "style").map_err(|error| error.with_location(at))?;
        // One with `min` past `max` is ignored (spec §9.1), and stays.
        if min > max {
            return Ok(false);
        }
        let (first, last) = (min - 1, max - 1);
        if style != 0 {
            self.charge.push(&mut self.styled, (first, last), budget)?;
        }
        if self.same_columns {
            return Ok(false);
        }
        let columns = &self.moved.columns;
        // As in Excel: the Style of the last columns may go if others next to
        // them keep it.
        if style != 0 && columns.fell(first, last).0 && columns.of(first, last).all(|c| c.new) {
            return Err(full(Line::Column).with_location(self.at(0, first)));
        }
        let own = open_tag(element, &["min", "max"], &[])?;
        // Excel hides a column without a width (`column-elements`).
        let look = if size(element, "width")?.is_some() {
            Some(open_tag(element, &NOT_COPIED_COLUMN, &[])?)
        } else if style != 0 || size(element, "outlineLevel")?.is_some() {
            let drop = [&NOT_COPIED_COLUMN[..], &["customWidth"]].concat();
            let width = width_text(default, digit);
            Some(open_tag(element, &drop, &[("width", &width)])?)
        } else {
            None
        };
        let mut runs: Vec<(&str, u32, u32)> = Vec::new();
        for piece in columns.of(first, last) {
            let Some(tag) = (if piece.new {
                look.as_deref()
            } else {
                Some(&*own)
            }) else {
                continue;
            };
            let (min, max) = (piece.at + 1, piece.at + piece.count);
            match runs.last_mut() {
                Some((same, _, end)) if *same == tag && *end + 1 == min => *end = max,
                _ => runs.push((tag, min, max)),
            }
        }
        if !runs.is_empty()
            && let Some(cols) = self.list.take()
        {
            self.write(cols.as_bytes())?;
        }
        for (tag, min, max) in runs {
            self.write(format!("{tag} min=\"{min}\" max=\"{max}\"/>").as_bytes())?;
        }
        Ok(true)
    }

    /// Goes into `element`, the `<row>` numbered `old`, and gives its new tag
    /// if it changes. A new row has the height of that before it, if it was
    /// set by hand, and is not hidden, as in Excel
    /// (`insert-cells-excel.xlsx`).
    fn start_row(&mut self, element: &Element<'_>, old: u32) -> Result<Option<String>> {
        let at = || Location::default().with_sheet(self.sheet).with_row(old);
        if old > MAX_ROW {
            return Err(corrupt(self.name, PAST_THE_GRID).with_location(at()));
        }
        let rows = &self.moved.rows;
        let place = rows.place(old);
        let new: Vec<Piece> = rows.of(old, old).filter(|piece| piece.new).collect();
        let style = style_of(element, "s").map_err(|error| error.with_location(at()))?;
        let mut look = String::new();
        if !new.is_empty() {
            let set = flag(element, "customHeight")? && size(element, "ht")?.is_some();
            let height: &[_] = if set { &[] } else { &["ht", "customHeight"] };
            look = open_tag(element, &[&NOT_COPIED_ROW[..], height].concat(), &[])?;
        }
        self.row = Some(Row {
            old,
            place,
            new,
            fell: rows.fell(old, old),
            styled: style != 0 && flag(element, "customFormat")?,
            bare: look.len() == element.name().len() + 1,
            look,
            cells: Vec::new(),
        });
        let Some(place) = place else {
            return Ok(None);
        };
        if place == old && self.same_columns {
            return Ok(None);
        }
        let number = (place + 1).to_string();
        // Optional, and of the old columns.
        let drop: &[_] = if self.same_columns { &[] } else { &["spans"] };
        tag(element, drop, &[("r", &number)]).map(Some)
    }

    /// Goes into `element`, the `<c>` at `column` of the row, and gives its new
    /// tag if it changes.
    fn start_cell(
        &mut self,
        element: &Element<'_>,
        column: u32,
        budget: &mut MemoryBudget,
    ) -> Result<Option<String>> {
        let Some(row) = &mut self.row else {
            return Ok(None);
        };
        let at = location(self.sheet, row.old, column);
        if column > MAX_COLUMN.into() {
            return Err(corrupt(self.name, PAST_THE_GRID).with_location(at));
        }
        let style = style_of(element, "s").map_err(|error| error.with_location(at.clone()))?;
        let place = self.moved.columns.place(column);
        let fell = self.moved.columns.fell(column, column);
        // One in a deleted row or column goes with it.
        let whole = row.fell.0 && (place.is_some() || fell.0) || fell.0 && row.place.is_some();
        let copy = row.fell.1 && place.is_some() || fell.1 && row.place.is_some();
        let gone = self.gone.at(row.old, column).is_some();
        self.emptied = gone || self.moved.is_covered(row.old, column);
        let mut lost = None;
        if whole || copy {
            if style != 0 && !self.moved.is_blank(row.old, column, true) {
                let of_rows = row.fell.0 || row.fell.1 && place.is_some();
                let line = if of_rows { Line::Row } else { Line::Column };
                return Err(full(line).with_location(at));
            }
            if whole && !self.emptied && !self.moved.is_blank(row.old, column, false) {
                lost = Some(Content::of(element)?);
            }
        }
        let stays = row.place.zip(place);
        // The default Style of a Cell shows over that of its row or column.
        let mut styled = self.styled.iter();
        let shows = style != 0
            || row.styled
            || styled.any(|(first, last)| (*first..=*last).contains(&column));
        if shows && !row.new.is_empty() {
            self.charge.push(&mut row.cells, (column, style), budget)?;
        }
        let old = row.old;
        let cm = element.attribute(None, "cm")?;
        let cm = cm.and_then(|cm| cm.trim().parse().ok());
        self.cell = Some(Cell {
            column,
            look: shows.then_some(style),
            lost,
            shared: if stays.is_none() || self.emptied {
                SharedCell::of(element, true)?
            } else {
                None
            },
            dynamic: cm.is_some_and(|cm| self.dynamic.has(cm)),
        });
        match stays {
            Some(stays) if self.emptied => {
                let at = reference(stays.0, stays.1);
                tag(element, &["t", "cm", "vm"], &[("r", &at)]).map(Some)
            }
            Some(stays) if stays != (old, column) || element.attribute(None, "r")?.is_none() => {
                tag(element, &[], &[("r", &reference(stays.0, stays.1))]).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Goes into `element`, a `child` of the Cell or inside one.
    fn content(&mut self, element: &Element<'_>, child: bool) -> Result<()> {
        let Some(cell) = &mut self.cell else {
            return Ok(());
        };
        if let Some(shared) = &mut cell.shared
            && child
        {
            shared.in_v = element.is(MAIN_NS, "v");
        }
        if cell
            .lost
            .as_mut()
            .is_some_and(|lost| lost.start(element, child))
        {
            return Err(self.lost());
        }
        Ok(())
    }

    fn text(&mut self, piece: &str, budget: &mut MemoryBudget) -> Result<()> {
        let Some(cell) = &mut self.cell else {
            return Ok(());
        };
        self.groups.text(piece, budget)?;
        if let Some(shared) = &mut cell.shared {
            shared.text(piece, budget)?;
        }
        if cell.lost.as_ref().is_some_and(|lost| lost.text(piece)) {
            return Err(self.lost());
        }
        Ok(())
    }

    /// The error of the Cell being read, whose Value falls off the grid.
    fn lost(&self) -> Error {
        let row = self.row.as_ref();
        let fell = row.is_some_and(|row| row.fell.0);
        let line = if fell { Line::Row } else { Line::Column };
        let column = self.cell.as_ref().map_or(0, |cell| cell.column);
        full(line).with_location(self.at(row.map_or(0, |row| row.old), column))
    }

    /// Ends the Cell being read, and writes the new ones that look like it.
    fn end_cell(&mut self, strings: &mut Strings, budget: &mut MemoryBudget) -> Result<()> {
        let Some(cell) = self.cell.take() else {
            return Ok(());
        };
        let Some(row) = &self.row else {
            return Ok(());
        };
        if let Some(shared) = cell.shared {
            let at = self.at(row.old, cell.column);
            shared.end(strings, || at, budget)?;
        }
        match row.place.zip(cell.look) {
            Some((place, style)) => self.new_cells(place, (cell.column, style), false),
            None => Ok(()),
        }
    }

    /// Writes in the row now at `row` the empty Cells that look like that of
    /// `column` of the file, with the Style `style`: those of the new columns,
    /// and with `own` that of the column itself.
    fn new_cells(&mut self, row: u32, (column, style): (u32, u32), own: bool) -> Result<()> {
        let moved = self.moved;
        for piece in moved.columns.of(column, column) {
            if !piece.new && !own {
                continue;
            }
            for column in piece.at..piece.at + piece.count {
                let mut cell = format!("<{}c r=\"{}\"", self.prefix, reference(row, column));
                if style != 0 {
                    cell.extend([" s=\"", &style.to_string(), "\""]);
                }
                cell.push_str("/>");
                self.write(cell.as_bytes())?;
            }
        }
        Ok(())
    }

    /// Ends the row being read, and writes the new ones that look like it.
    fn end_row(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        let Some(mut row) = self.row.take() else {
            return Ok(());
        };
        let columns = &self.moved.columns;
        row.cells
            .retain(|(column, _)| columns.of(*column, *column).next().is_some());
        let empty = row.cells.is_empty();
        for piece in &row.new {
            if empty && row.bare {
                break;
            }
            for place in piece.at..piece.at + piece.count {
                let end = if empty { "/>" } else { ">" };
                let number = place + 1;
                self.write(format!("{} r=\"{number}\"{end}", row.look).as_bytes())?;
                for &cell in &row.cells {
                    self.new_cells(place, cell, true)?;
                }
                if !empty {
                    self.write(format!("</{}row>", self.prefix).as_bytes())?;
                }
            }
        }
        self.charge
            .give_back(budget, row.cells.capacity() * size_of::<(u32, u32)>());
        Ok(())
    }
}
