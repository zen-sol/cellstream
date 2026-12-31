//! The rows that the Editor adds at the end of a Sheet (spec §9.6): they wait
//! in a temporary file, as the row they start at depends on the whole Sheet
//! and on the other changes.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use super::edit_merges::MergeEdit;
use super::edit_strings::Text;
use super::error_code;
use super::package::MAIN_NS;
use super::pivot::Pivot;
use super::rewrite::{
    Arrays, CHANGE_ESTIMATE, Change, Changes, Content, Needs, Written, cell_column, check_covered,
    check_merged, location, merge_range, row_number, union,
};
use super::tables::Table;
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::moves::{Axis, Line, MOVE_ESTIMATE, Move, full};
use crate::process::Owned;
use crate::sheet_name::Renames;
use crate::temp::TempFile;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::{
    ArrayKind, CellRange, Error, ErrorKind, ErrorValue, Font, Result, RichText, Script, StyleId,
    TextRun, Underline,
};

const ARRAY_KINDS: [ArrayKind; 2] = [ArrayKind::Dynamic, ArrayKind::Classic];
const BOOLS: [bool; 2] = [false, true];
const UNDERLINES: [Underline; 5] = [
    Underline::None,
    Underline::Single,
    Underline::Double,
    Underline::SingleAccounting,
    Underline::DoubleAccounting,
];
const SCRIPTS: [Script; 3] = [Script::Baseline, Script::Superscript, Script::Subscript];

/// The bytes of the buffer of the temporary file of the added rows.
pub(crate) const BUFFER: usize = 8 * 1024;

/// The rows added to a Sheet, before the save.
pub(super) struct NewRows {
    file: BufWriter<Owned<TempFile>>,
    /// The rows, also those without Cells.
    count: u32,
    /// The first and last row, counted from the first of these, and column
    /// of the Cells that they make.
    bounds: Option<[u32; 4]>,
    pub(super) needs: Needs,
    /// Where the columns of the rows before each count are: those given after
    /// it have other ones.
    columns: Vec<(u32, Axis)>,
}

impl NewRows {
    /// The bytes in the Memory Budget: the buffer of the file.
    pub(super) const ESTIMATE: usize = BUFFER + size_of::<Self>();

    pub(super) fn new(file: TempFile) -> Self {
        Self {
            file: BufWriter::new(Owned::new(file)),
            count: 0,
            bounds: None,
            needs: Needs::default(),
            columns: Vec::new(),
        }
    }

    /// The bytes that one more [`move_columns`](Self::move_columns) takes.
    pub(super) fn move_estimate(&self) -> usize {
        (self.columns.len() + 1) * MOVE_ESTIMATE
    }

    /// Inserts or deletes columns, as `change` says, in the rows added so far.
    pub(super) fn move_columns(&mut self, change: Move) {
        if self.columns.last().map(|(end, _)| *end) != Some(self.count) {
            let columns = Axis::new(MAX_COLUMN.into());
            self.columns.push((self.count, columns));
        }
        for (_, columns) in &mut self.columns {
            columns.apply(change);
        }
        self.bounds = self.bounds.and_then(|[top, left, bottom, right]| {
            let columns = |column| u16::try_from(column).ok();
            let range = CellRange::new(top, columns(left)?, bottom, columns(right)?)?;
            let range = change.range(range, true)?;
            Some([
                top,
                range.first_column().into(),
                bottom,
                range.last_column().into(),
            ])
        });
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
        for (column, change) in cells {
            self.needs.add(change);
            if change.creates() {
                let (row, column) = (self.count, u32::from(*column));
                let cell = [row, column, row, column];
                self.bounds = Some(self.bounds.map_or(cell, |bounds| union(bounds, cell)));
            }
        }
        self.count += 1;
        Ok(())
    }

    /// The rows in their place: from `first` on, where the `merges` and the
    /// `pivots` of the Sheet may hold their Cells.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] if they do not fit in the grid,
    /// [`ErrorKind::Io`] if the temporary file fails.
    pub(super) fn placed(
        self,
        first: u32,
        mut merges: Vec<CellRange>,
        pivots: Vec<Pivot>,
    ) -> Result<PlacedRows> {
        let end = first.saturating_add(self.count);
        if end > MAX_ROW + 1 {
            return Err(no_room());
        }
        let mut file = self
            .file
            .into_inner()
            .map_err(|error| read_failed(error.into_error()))?
            .into_inner();
        file.seek(SeekFrom::Start(0)).map_err(read_failed)?;
        merges.retain(|range| range.last_row() >= first);
        merges.sort_unstable_by_key(|range| range.first_row());
        Ok(PlacedRows {
            file: BufReader::new(file),
            next: first,
            end,
            columns: self
                .columns
                .into_iter()
                .map(|(end, columns)| (first + end, columns))
                .collect(),
            bounds: self
                .bounds
                .map(|[top, left, bottom, right]| [first + top, left, first + bottom, right]),
            merges: merges.into(),
            pivots,
            charge: Charge::default(),
        })
    }
}

/// The rows added to a Sheet while its part is written.
pub(super) struct PlacedRows {
    file: BufReader<TempFile>,
    /// The row that is read next, and the one after the last.
    next: u32,
    end: u32,
    /// Where the columns of the rows before each row are.
    columns: VecDeque<(u32, Axis)>,
    /// The first and last row and column of the Cells that they make.
    pub(super) bounds: Option<[u32; 4]>,
    /// The merges that end at these rows or below, by their first row.
    merges: VecDeque<CellRange>,
    pivots: Vec<Pivot>,
    /// The Cells of the last row read.
    charge: Charge,
}

impl PlacedRows {
    /// The next row, if there are any left.
    pub(super) fn next(&self) -> Option<u32> {
        (self.next < self.end).then_some(self.next)
    }

    /// Moves the Cells of `row`, if it is the next one, to the `changes` of
    /// the Sheet `sheet` at `index`, over those that empty them, with the
    /// Sheets under the names of `renames`, and the Cells where they moved.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Cell that a merge covers or of a
    /// pivot table, or that a table of `tables` cannot take, and for a Formula
    /// that a new name makes too long or that cites deleted Cells,
    /// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`].
    pub(super) fn take(
        &mut self,
        row: u32,
        (index, sheet): (usize, &str),
        changes: &mut Changes,
        (tables, renames): (&mut [Table], &Renames),
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.charge.clear(budget);
        if self.next() != Some(row) {
            return Ok(());
        }
        self.next += 1;
        while self.columns.front().is_some_and(|(end, _)| *end <= row) {
            self.columns.pop_front();
        }
        let (mut cells, mut arrays) = (Vec::new(), Vec::new());
        // The new Cells that look like the last one read.
        let mut like = Vec::new().into_iter();
        let mut left = read_u32(&mut self.file).map_err(read_failed)?;
        loop {
            let next = like.next();
            let (column, mut change) = if let Some(next) = next {
                next
            } else if left > 0 {
                left -= 1;
                let (column, change) = read_cell(&mut self.file, row).map_err(read_failed)?;
                match self.columns.front() {
                    Some((_, columns)) => {
                        let at = u32::from(column);
                        let count: u32 = columns.of(at, at).map(|piece| piece.count).sum();
                        let bytes = usize::try_from(count).unwrap_or(usize::MAX);
                        let bytes = bytes.saturating_mul(size_of::<(u16, Change)>());
                        self.charge.add(budget, bytes)?;
                        like = placed(columns, column, change)
                            .map_err(|error| error.with_location(location(sheet, row, at)))?
                            .into_iter();
                        continue;
                    }
                    None => (column, change),
                }
            } else {
                break;
            };
            let column = u32::from(column);
            change
                .rename(renames, index)
                .map_err(|error| error.with_location(location(sheet, row, column)))?;
            self.charge.add(budget, CHANGE_ESTIMATE + change.bytes())?;
            // An array is checked against the table that it grows too.
            if change.creates() {
                Table::grow(tables, (index, sheet), (row, column))?;
            }
            Table::check(tables, (index, sheet), (row, column), &change)?;
            arrays.extend(change.array.map(|(_, range)| range));
            changes.insert((index, row, column), change);
            cells.push((row, column));
        }
        while self.merges.front().is_some_and(|m| m.last_row() < row) {
            self.merges.pop_front();
        }
        for merge in self.merges.iter().take_while(|m| m.first_row() <= row) {
            check_covered(&cells, *merge, sheet)?;
            check_merged(&arrays, *merge, sheet)?;
        }
        for &(row, column) in &cells {
            Pivot::check(&self.pivots, sheet, row, column)?;
        }
        Ok(())
    }

    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
    }
}

/// The Cell `change` of an added row, given for `column`, where `columns` says
/// it is now, if it is left, and the empty ones of the new columns that look
/// like it.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`], without the place, for one that fell off the
/// end of the grid.
fn placed(columns: &Axis, column: u16, change: Change) -> Result<Vec<(u16, Change)>> {
    let column = u32::from(column);
    let (own, copy) = columns.fell(column, column);
    let look = change.look();
    if own && change.creates() || copy && look.is_some() {
        return Err(full(Line::Column));
    }
    let mut cells = Vec::new();
    let mut own = Some(change);
    for piece in columns.of(column, column) {
        let places = piece.at..piece.at + piece.count;
        let places = places.filter_map(|place| u16::try_from(place).ok());
        if piece.new {
            cells.extend(places.filter_map(|at| Some((at, look.clone()?))));
        } else {
            // An array Formula is alone in its Cell.
            cells.extend(places.zip(own.take()).map(|(at, mut change)| {
                change.array = change.array.and_then(|(kind, range)| {
                    let row = range.first_row();
                    Some((kind, CellRange::new(row, at, row, at)?))
                });
                (at, change)
            }));
        }
    }
    Ok(cells)
}

/// Where the rows added to a Sheet start, and the merges of the part that may
/// cover their Cells.
pub(super) struct End {
    pub(super) first: u32,
    pub(super) merges: Vec<CellRange>,
}

/// Reads with `xml` the Worksheet part `name` of the Sheet `sheet` at `index`
/// to find the row after the last one with a Value or a Formula, as if its
/// `changes` were made, and those of `edit` to its merges. A merge, an array
/// Formula, a data table or one of the `pivots` that starts no lower than that
/// row takes its rows too (spec §9.6).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read,
/// [`ErrorKind::EditRefused`] for a new merge over one of the part, and
/// [`ErrorKind::MemoryBudgetExceeded`]; the merges stay in `charge`.
pub(super) fn end<B: BufRead>(
    mut xml: XmlReader<B>,
    name: &str,
    (index, sheet): (usize, &str),
    changes: &Changes,
    (edit, pivots): (Option<&MergeEdit>, &[Pivot]),
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<End> {
    let of_sheet = changes.range((index, 0, 0)..(index + 1, 0, 0));
    let mut last = of_sheet
        .filter(|(_, change)| change.creates())
        .map(|(key, change)| change.array.map_or(key.1, |(_, range)| range.last_row()))
        .max();
    let mut merges = Vec::new();
    let mut merges_charge = Charge::default();
    let mut arrays = Arrays::default();
    let mut arrays_charge = Charge::default();
    let mut depth = 0_usize;
    let (mut in_data, mut in_merges, mut in_row) = (false, false, false);
    let (mut last_row, mut last_column) = (None, None);
    // The Cell being read, and whether it is one that the changes leave as it
    // is.
    let (mut content, mut stays) = (Content::default(), false);
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    2 => {
                        in_data = element.is(MAIN_NS, "sheetData");
                        in_merges = element.is(MAIN_NS, "mergeCells");
                    }
                    3 if in_data => {
                        in_row = element.is(MAIN_NS, "row");
                        if in_row {
                            last_row = Some(row_number(&element, last_row, name)?);
                            last_column = None;
                        }
                    }
                    3 if in_merges && element.is(MAIN_NS, "mergeCell") => {
                        if let Some(range) = merge_range(&element, sheet)?
                            && edit.map_or(Ok(true), |edit| edit.keeps(range, sheet))?
                            && Some(range.last_row()) > last
                        {
                            merges_charge.push(&mut merges, range, budget)?;
                        }
                    }
                    4 if in_data && in_row => {
                        stays = false;
                        if element.is(MAIN_NS, "c") {
                            let row = last_row.unwrap_or(0);
                            let column = cell_column(&element, row, last_column, name)?;
                            last_column = Some(column);
                            let array = arrays.at(row, column);
                            stays = !changes.contains_key(&(index, row, column))
                                && !array.is_some_and(|array| array.replaced);
                            content = Content::of(&element)?;
                        }
                    }
                    5 if in_data && in_row => {
                        if content.start(&element, true) && stays {
                            last = last.max(last_row);
                        }
                        if element.is(MAIN_NS, "f") {
                            let array = arrays.start(
                                &element,
                                last_column.is_some() && !stays,
                                &mut arrays_charge,
                                budget,
                            )?;
                            if stays {
                                last = last.max(array.map(|array| array.range.last_row()));
                            }
                        }
                    }
                    _ if in_data => {
                        content.start(&element, false);
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(piece) => {
                if stays && content.text(&piece) {
                    last = last.max(last_row);
                }
            }
            XmlEvent::End => {
                content.end();
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => break,
            XmlEvent::Other => {}
        }
    }
    xml.release(budget);
    arrays_charge.clear(budget);
    charge.absorb(&mut merges_charge);
    let new = edit.map_or(&[][..], MergeEdit::new_ranges);
    let ranges = merges.iter().chain(new);
    let ranges = ranges.map(|r| (r.first_row(), r.last_row()));
    let last = last_taken(last, ranges.chain(pivots.iter().map(Pivot::rows)));
    Ok(End {
        first: last.map_or(0, |last| last.saturating_add(1)),
        merges,
    })
}

/// The last row that `last`, the last one with a Value or a Formula, takes
/// with the merges and the pivot tables, each from its first to its last row
/// in `ranges`, that start no lower: each may bring in the next one.
pub(crate) fn last_taken(
    mut last: Option<u32>,
    ranges: impl Iterator<Item = (u32, u32)>,
) -> Option<u32> {
    let mut ranges: Vec<_> = ranges.collect();
    ranges.sort_unstable();
    for (from, to) in ranges {
        if Some(from) > last {
            break;
        }
        last = last.max(Some(to));
    }
    last
}

fn read_failed(source: io::Error) -> Error {
    Error::io(
        "cannot read the added rows from their temporary file",
        source,
    )
}

/// The error of the rows that do not fit in the grid.
fn no_room() -> Error {
    let why = "the added rows go beyond the 1,048,576 rows of xlsx";
    Error::new(ErrorKind::LimitExceeded, why)
}

fn write_row(out: &mut impl Write, cells: &[(u16, Change)]) -> io::Result<()> {
    let count = u32::try_from(cells.len()).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())?;
    for (column, change) in cells {
        write_cell(out, *column, change)?;
    }
    Ok(())
}

/// Writes a Cell for [`read_cell`].
fn write_cell(out: &mut impl Write, column: u16, change: &Change) -> io::Result<()> {
    out.write_all(&column.to_le_bytes())?;
    let style = change.style.and_then(StyleId::index).map(|style| style + 1);
    write_len(out, style.unwrap_or(0))?;
    write_option(out, change.formula.as_deref())?;
    write_len(out, change.renames)?;
    write_len(out, change.moves)?;
    let format = change.date_format.map_or(0, |format| u32::from(format) + 1);
    let kind = change.array.map(|(kind, _)| kind);
    out.write_all(&[u8::from(change.parameters), choice(&ARRAY_KINDS, kind)])?;
    out.write_all(&format.to_le_bytes())?;
    match &change.value {
        Written::Empty => out.write_all(&[0]),
        Written::Number(number) => {
            out.write_all(&[1])?;
            out.write_all(&number.to_le_bytes())
        }
        Written::Bool(value) => out.write_all(&[2, u8::from(*value)]),
        Written::Error(code) => {
            out.write_all(&[3])?;
            write_text(out, code)
        }
        Written::Str(text) => {
            out.write_all(&[4])?;
            write_text(out, text)
        }
        Written::Text(Text::Plain(text)) => {
            out.write_all(&[5])?;
            write_text(out, text)
        }
        Written::Text(Text::Rich(rich)) => {
            out.write_all(&[6])?;
            write_rich(out, rich)
        }
    }
}

/// Writes a Rich Text for [`read_rich`].
pub(crate) fn write_rich(out: &mut impl Write, rich: &RichText) -> io::Result<()> {
    write_len(out, rich.runs().len())?;
    for run in rich.runs() {
        write_text(out, &run.text)?;
        out.write_all(&[u8::from(run.font.is_some())])?;
        if let Some(font) = &run.font {
            write_font(out, font)?;
        }
    }
    Ok(())
}

pub(crate) fn read_rich(from: &mut impl Read) -> io::Result<RichText> {
    let mut runs = Vec::new();
    for _ in 0..read_u32(from)? {
        let mut run = TextRun::new(read_text(from)?);
        if read(from)? == [1] {
            run.font = Some(read_font(from)?);
        }
        runs.push(run);
    }
    Ok(RichText::new(runs))
}

/// The Cell that [`write_cell`] wrote, whose row is `row`: an array Formula is
/// alone in it.
fn read_cell(from: &mut impl Read, row: u32) -> io::Result<(u16, Change)> {
    let column = u16::from_le_bytes(read(from)?);
    let style = read_u32(from)?.checked_sub(1).map(StyleId::from_index);
    let formula = read_option(from)?;
    let renames = usize::try_from(read_u32(from)?).map_err(io::Error::other)?;
    let moves = usize::try_from(read_u32(from)?).map_err(io::Error::other)?;
    let [parameters, kind] = read(from)?;
    let array = chosen(&ARRAY_KINDS, kind).zip(CellRange::new(row, column, row, column));
    let date_format = match read_u32(from)?.checked_sub(1) {
        Some(format) => Some(u16::try_from(format).map_err(io::Error::other)?),
        None => None,
    };
    let [kind] = read(from)?;
    let value = match kind {
        0 => Written::Empty,
        1 => Written::Number(f64::from_le_bytes(read(from)?)),
        2 => Written::Bool(read(from)? == [1]),
        3 => {
            let value = ErrorValue::from_code(&read_text(from)?);
            Written::Error(error_code(&value).map_err(io::Error::other)?)
        }
        4 => Written::Str(read_text(from)?),
        5 => Written::Text(Text::Plain(read_text(from)?)),
        _ => Written::Text(Text::Rich(read_rich(from)?)),
    };
    let change = Change {
        style,
        formula,
        renames,
        moves,
        since: moves,
        parameters: parameters == 1,
        array,
        value,
        date_format,
    };
    Ok((column, change))
}

/// Writes a Font with what it does not say, which is that of the Cell.
fn write_font(out: &mut impl Write, font: &Font) -> io::Result<()> {
    let size = font.size.map(|size| size.to_string());
    let color = font.color.map(|color| color.to_string());
    for text in [&font.name, &size, &color] {
        write_option(out, text.as_deref())?;
    }
    out.write_all(&[
        choice(&BOOLS, font.bold),
        choice(&BOOLS, font.italic),
        choice(&BOOLS, font.strikethrough),
        choice(&UNDERLINES, font.underline),
        choice(&SCRIPTS, font.script),
    ])
}

fn read_font(from: &mut impl Read) -> io::Result<Font> {
    let name = read_option(from)?;
    let size = read_option(from)?;
    let color = read_option(from)?;
    let [bold, italic, strikethrough, underline, script] = read(from)?;
    Ok(Font {
        name,
        size: size.and_then(|size| size.parse().ok()),
        color: color.and_then(|color| color.parse().ok()),
        bold: chosen(&BOOLS, bold),
        italic: chosen(&BOOLS, italic),
        strikethrough: chosen(&BOOLS, strikethrough),
        underline: chosen(&UNDERLINES, underline),
        script: chosen(&SCRIPTS, script),
    })
}

/// The place of `value` among `all`, from 1, or 0 without one.
fn choice<T: PartialEq>(all: &[T], value: Option<T>) -> u8 {
    let at = value.and_then(|value| all.iter().position(|one| *one == value));
    at.and_then(|at| u8::try_from(at + 1).ok()).unwrap_or(0)
}

fn chosen<T: Copy>(all: &[T], choice: u8) -> Option<T> {
    all.get(usize::from(choice).checked_sub(1)?).copied()
}

pub(crate) fn write_len(out: &mut impl Write, len: usize) -> io::Result<()> {
    let len = u32::try_from(len).map_err(io::Error::other)?;
    out.write_all(&len.to_le_bytes())
}

fn write_text(out: &mut impl Write, text: &str) -> io::Result<()> {
    write_len(out, text.len())?;
    out.write_all(text.as_bytes())
}

pub(crate) fn write_option(out: &mut impl Write, text: Option<&str>) -> io::Result<()> {
    out.write_all(&[u8::from(text.is_some())])?;
    text.map_or(Ok(()), |text| write_text(out, text))
}

pub(crate) fn read<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn read_u32(from: &mut impl Read) -> io::Result<u32> {
    read(from).map(u32::from_le_bytes)
}

fn read_text(from: &mut impl Read) -> io::Result<String> {
    let len = usize::try_from(read_u32(from)?).map_err(io::Error::other)?;
    let mut bytes = vec![0; len];
    from.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(io::Error::other)
}

pub(crate) fn read_option(from: &mut impl Read) -> io::Result<Option<String>> {
    match read(from)? {
        [0] => Ok(None),
        _ => read_text(from).map(Some),
    }
}
