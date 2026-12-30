//! The rows of a Worksheet part when reading ([ECMA-376-1] §18.3.1.73
//! row, §18.3.1.4 c, §18.18.11 `ST_CellType`; spec §9.0, §9.1).

use std::collections::HashMap;
use std::io::{BufReader, Read, Seek};

use super::cell_metadata::CellMetadata;
use super::package::MAIN_NS;
use super::rich_string::RichString;
use super::shared_strings::SharedStrings;
use super::stylesheet::RunFonts;
use super::xstring::decode_xstring_counted;
use super::{broken, flag};
use crate::columns::{DigitWidth, FrozenPanes};
use crate::grid::{MAX_COLUMN, MAX_ROW, PAST_THE_GRID};
use crate::iso8601;
use crate::memory::{Charge, MemoryBudget};
use crate::options::FirstPageSetup;
use crate::reader::{WidthRange, sort_widths};
use crate::row::{FormulaSource, RowBuffer, Shift};
use crate::serial::{
    DateKind, DateSystem, SECONDS_PER_HOUR, SECONDS_PER_MINUTE, date_time, serial_value,
    text_date_value,
};
use crate::xml_reader::{Element, XmlEvent, XmlReader, xsd_boolean};
use crate::zip_source::{ZipEntry, ZipSource};
use crate::{
    ArrayKind, CellRange, ColumnWidths, Date, Duration, Error, ErrorKind, ErrorValue, Location,
    PageOrientation, Result, Style, StyleId, Value,
};

/// What the rows need from the Workbook.
pub(super) struct Context<'a> {
    pub(super) styles: &'a [Style],
    pub(super) date_kinds: &'a [Option<DateKind>],
    pub(super) system: DateSystem,
    /// The Workbook is an xlsx Strict.
    pub(super) strict: bool,
    pub(super) raw_dates: bool,
    pub(super) run_fonts: &'a RunFonts,
}

/// The tables loaded on demand, the Shared Strings Table and what the Cells
/// take from the Metadata part, and the archive they are read from.
pub(super) struct Strings<'a, R> {
    pub(super) table: &'a mut SharedStrings,
    pub(super) cell_metadata: &'a mut CellMetadata,
    pub(super) zip: &'a mut ZipSource<R>,
}

/// The reader of the rows of one Sheet.
#[expect(
    clippy::struct_excessive_bools,
    reason = "where the reader is in the part"
)]
pub(super) struct SheetReader<R> {
    xml: XmlReader<BufReader<ZipEntry<R>>>,
    part: String,
    sheet: String,
    depth: usize,
    /// Inside `<sheetData>`; after it, no more rows.
    in_data: bool,
    done: bool,
    /// The last row met, even without present Cells.
    last_row: Option<u32>,
    /// The last column met in the row, even of a Cell that is not present.
    last_column: Option<u32>,
    /// The text of the current `<v>` or `<is>`, accounted in the budget.
    text: RichString,
    /// The text of the current `<f>`, accounted in the budget.
    formula: String,
    formula_charge: Charge,
    /// The masters of the shared Formulas by `si`, accounted in the budget
    /// (spec §5.2).
    masters: HashMap<u32, Master>,
    masters_charge: Charge,
    /// The part has no more events.
    at_end: bool,
    /// The widths of `<cols>` as (first column, last column, pixels).
    widths: Vec<WidthRange>,
    /// The pixels that `<sheetFormatPr>` gives to the other columns.
    default_width: Option<u16>,
    /// The frozen rows and columns of the first `<sheetView>`.
    frozen_panes: FrozenPanes,
    /// The digits of the Normal font, which give the pixels.
    digit: DigitWidth,
    /// The merged ranges of `<mergeCells>`, complete after the rows.
    merges: Vec<CellRange>,
    /// The `<pageSetup>`, complete after the rows.
    page_setup: FirstPageSetup,
    /// What follows the rows is read.
    tail_read: bool,
    /// The capacity of `widths` and of `merges` in the budget.
    widths_charge: Charge,
    merges_charge: Charge,
}

/// The Cell being read.
#[expect(
    clippy::struct_excessive_bools,
    reason = "where the reader is inside the Cell"
)]
struct CellState {
    column: u32,
    style: u32,
    kind: Option<String>,
    /// Inside `<f>`, inside `<v>`, inside `<is>`.
    in_f: bool,
    in_v: bool,
    in_is: bool,
    has_f: bool,
    has_v: bool,
    has_is: bool,
    /// What the `<f>` belongs to.
    group: Group,
    /// The `vm` of the Cell, a block of `<valueMetadata>` (spec §9.1).
    value_metadata: Option<u32>,
    /// The `cm` of the Cell, a block of `<cellMetadata>` (spec §5.2).
    cell_metadata: Option<u32>,
    /// The `ref` of its `<f t="array">`.
    array: Option<CellRange>,
}

/// The group of a Formula ([ECMA-376-1] §18.3.1.40).
#[derive(Clone, Copy)]
enum Group {
    /// A Formula of its own.
    Own,
    /// A shared Formula: `t="shared"` with an `si`.
    Shared(u32),
    /// A Formula that cannot be translated: a shared Formula whose `si`
    /// cannot be read, or a data table.
    Lost,
}

/// The master of a shared Formula: its text and Cell.
struct Master {
    text: String,
    row: u32,
    column: u32,
}

impl<R: Read + Seek> SheetReader<R> {
    /// A reader of the Worksheet part `part`, the Sheet `sheet`, with widths
    /// in digits of `digit`.
    pub(super) fn new(entry: ZipEntry<R>, part: &str, sheet: &str, digit: DigitWidth) -> Self {
        Self {
            xml: XmlReader::new(BufReader::new(entry), part),
            part: part.to_owned(),
            sheet: sheet.to_owned(),
            depth: 0,
            in_data: false,
            done: false,
            last_row: None,
            last_column: None,
            text: RichString::default(),
            formula: String::new(),
            formula_charge: Charge::default(),
            masters: HashMap::new(),
            masters_charge: Charge::default(),
            at_end: false,
            widths: Vec::new(),
            default_width: None,
            frozen_panes: FrozenPanes::default(),
            digit,
            merges: Vec::new(),
            page_setup: FirstPageSetup::default(),
            tail_read: false,
            widths_charge: Charge::default(),
            merges_charge: Charge::default(),
        }
    }

    /// Reads the next row with present Cells into `row`; `false` at the end
    /// of the rows.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a broken part, a row or a Cell out of
    /// order or past the grid, or a value that cannot be read;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit;
    /// [`ErrorKind::Io`] if reading fails.
    #[expect(
        clippy::too_many_lines,
        reason = "one loop over the elements of sheetData reads best whole"
    )]
    pub(super) fn next_row(
        &mut self,
        context: &Context<'_>,
        strings: &mut Strings<'_, R>,
        row: &mut RowBuffer,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        if self.done {
            return Ok(false);
        }
        let mut cell: Option<CellState> = None;
        let mut in_row = false;
        loop {
            match self.xml.next(budget)? {
                XmlEvent::Start(element) => {
                    self.depth += 1;
                    match self.depth {
                        2 => self.in_data = element.is(MAIN_NS, "sheetData"),
                        3 if self.in_data && element.is(MAIN_NS, "row") => {
                            let index = match element.attribute(None, "r")? {
                                Some(r) => r
                                    .trim()
                                    .parse::<u32>()
                                    .ok()
                                    .and_then(|r| r.checked_sub(1))
                                    .ok_or_else(|| {
                                        // Spec §8.3 (#296): no row to name.
                                        broken(&format!("the row number {r:?} cannot be read"))
                                            .with_location(place(
                                                &self.sheet,
                                                &self.part,
                                                None,
                                                None,
                                            ))
                                    })?,
                                // Spec §9.1: without `r`, the next row.
                                None => self.last_row.map_or(0, |last| last.saturating_add(1)),
                            };
                            // Spec §9.0: rows only go forward.
                            if self.last_row.is_some_and(|last| index <= last) {
                                return Err(fault(
                                    &self.sheet,
                                    &self.part,
                                    index,
                                    None,
                                    "a row does not come after the previous one",
                                ));
                            }
                            self.last_row = Some(index);
                            self.last_column = None;
                            row.start(index);
                            in_row = true;
                        }
                        4 if in_row && element.is(MAIN_NS, "c") => {
                            let index = self.last_row.unwrap_or(0);
                            let [reference, style, kind] =
                                element.attributes([(None, "r"), (None, "s"), (None, "t")])?;
                            let column = match element.value(reference.as_ref())? {
                                Some(reference) => {
                                    // Spec §9.1 (user decision, #296): trimmed,
                                    // as the other numbers of a Cell.
                                    let reference = reference.trim();
                                    let (at_row, column) = parse_reference(reference).ok_or_else(|| {
                                        fault(
                                            &self.sheet,
                                            &self.part,
                                            index,
                                            None,
                                            &format!("the Cell reference {reference:?} cannot be read"),
                                        )
                                    })?;
                                    if at_row != index {
                                        return Err(fault(
                                            &self.sheet,
                                            &self.part,
                                            index,
                                            None,
                                            &format!("the Cell {reference} is not in its row"),
                                        ));
                                    }
                                    column
                                }
                                None => self.last_column.map_or(0, |last| last.saturating_add(1)),
                            };
                            // Spec §9.0: a Cell does not go back, nor repeat.
                            if self.last_column.is_some_and(|last| column <= last) {
                                return Err(fault(
                                    &self.sheet,
                                    &self.part,
                                    index,
                                    Some(column),
                                    "a Cell does not come after the previous one in its row",
                                ));
                            }
                            self.last_column = Some(column);
                            // Spec §9.1 (user decision): an empty `s` is the
                            // default Style.
                            let style = match element.value(style.as_ref())? {
                                Some(s) if s.trim().is_empty() => 0,
                                Some(s) => s.trim().parse().map_err(|_| {
                                    fault(
                                        &self.sheet,
                                        &self.part,
                                        index,
                                        Some(column),
                                        &format!("the Style index {s:?} cannot be read"),
                                    )
                                })?,
                                None => 0,
                            };
                            // Not searched in vain: it costs every Cell of a
                            // large Sheet.
                            let (value_metadata, cell_metadata) = if strings.cell_metadata.exists()
                            {
                                let block = |name: &str| -> Result<Option<u32>> {
                                    let text = element.attribute(None, name)?;
                                    Ok(text.and_then(|text| text.trim().parse().ok()))
                                };
                                (block("vm")?, block("cm")?)
                            } else {
                                (None, None)
                            };
                            cell = Some(CellState {
                                column,
                                style,
                                kind: element.value(kind.as_ref())?.map(String::from),
                                in_f: false,
                                in_v: false,
                                in_is: false,
                                has_f: false,
                                has_v: false,
                                has_is: false,
                                group: Group::Own,
                                value_metadata,
                                cell_metadata,
                                array: None,
                            });
                            self.text.clear();
                            self.formula.clear();
                        }
                        5 => {
                            if let Some(cell) = cell.as_mut() {
                                if element.is(MAIN_NS, "f") {
                                    cell.in_f = true;
                                    cell.has_f = true;
                                    // [ECMA-376-1] §18.3.1.40: shared only
                                    // with `t="shared"` and an `si`; a
                                    // data table is never translated
                                    // (spec §5.2). Any other `t`, array
                                    // included, is a Formula of its own.
                                    let [kind, si] =
                                        element.attributes([(None, "t"), (None, "si")])?;
                                    let kind = element.value(kind.as_ref())?;
                                    if kind.as_deref() == Some("array") {
                                        cell.array = element
                                            .attribute(None, "ref")?
                                            .and_then(|range| range.trim().parse().ok());
                                    }
                                    let si = element.value(si.as_ref())?;
                                    cell.group = match (kind.as_deref(), si) {
                                        (Some("dataTable"), _) => Group::Lost,
                                        (Some("shared"), Some(si)) => {
                                            si.trim().parse().map_or(Group::Lost, Group::Shared)
                                        }
                                        _ => Group::Own,
                                    };
                                } else if element.is(MAIN_NS, "v") {
                                    cell.in_v = true;
                                    cell.has_v = true;
                                } else if element.is(MAIN_NS, "is")
                                    && cell.kind.as_deref() == Some("inlineStr")
                                {
                                    // Spec §9.1 (user decision, #296): `<is>`
                                    // counts only in an `inlineStr`, and
                                    // wins over a `<v>`.
                                    if !cell.has_is {
                                        self.text.clear();
                                    }
                                    cell.in_is = true;
                                    cell.has_is = true;
                                }
                            }
                        }
                        6.. => {
                            if let Some(cell) = cell.as_ref().filter(|cell| cell.in_is) {
                                self.text
                                    .start(self.depth - 5, &element, budget)
                                    .map_err(|error| error.with_location(self.at(cell.column)))?;
                            }
                        }
                        _ => {}
                    }
                }
                XmlEvent::Text(piece) => {
                    let Some(state) = cell.as_ref() else {
                        continue;
                    };
                    let pushed = if state.in_f {
                        self.formula_charge
                            .push_str(&mut self.formula, &piece, budget)
                    } else if state.in_v && !state.has_is {
                        // A `<v>` after the `<is>` of an `inlineStr` does
                        // not count.
                        self.text.push(&piece, budget)
                    } else if state.in_is {
                        self.text.push_t(&piece, budget)
                    } else {
                        Ok(())
                    };
                    pushed.map_err(|error| error.with_location(self.at(state.column)))?;
                }
                XmlEvent::End => {
                    let closed = self.depth;
                    self.depth = self.depth.saturating_sub(1);
                    match closed {
                        2 if self.in_data => {
                            self.in_data = false;
                            self.done = true;
                            // Spec §5.4, §5.5 (#296): the rest of the part
                            // is read now, so widths after the rows are
                            // Corrupt from the last `next_row`.
                            self.merged_ranges(budget)?;
                            return Ok(false);
                        }
                        3 if in_row => {
                            in_row = false;
                            if !row.is_empty() {
                                return Ok(true);
                            }
                        }
                        4 => {
                            if let Some(state) = cell.take() {
                                if state.has_f {
                                    self.keep_master(&state, budget)?;
                                }
                                let at = Where {
                                    sheet: &self.sheet,
                                    part: &self.part,
                                    row: self.last_row.unwrap_or(0),
                                };
                                let formula = state.has_f.then(|| self.formula_of(&state));
                                let mut copy = Charge::default();
                                let finished = finish_cell(
                                    &state, &self.text, formula, &at, context, strings, row,
                                    &mut copy, budget,
                                );
                                copy.clear(budget);
                                finished?;
                            }
                        }
                        5 => {
                            if let Some(cell) = cell.as_mut() {
                                cell.in_f = false;
                                cell.in_v = false;
                                if cell.in_is {
                                    cell.in_is = false;
                                    self.text.finish(budget).map_err(|error| {
                                        error.with_location(self.at(cell.column))
                                    })?;
                                }
                            }
                        }
                        6.. => {
                            if let Some(cell) = cell.as_ref().filter(|cell| cell.in_is) {
                                self.text
                                    .end(closed - 5, context.run_fonts, budget)
                                    .map_err(|error| error.with_location(self.at(cell.column)))?;
                            }
                        }
                        _ => {}
                    }
                }
                XmlEvent::Eof => {
                    self.done = true;
                    self.at_end = true;
                    return Ok(false);
                }
                XmlEvent::Other => {}
            }
        }
    }

    /// The [`Location`] of the Cell at `column` of the current row.
    fn at(&self, column: u32) -> Location {
        place(&self.sheet, &self.part, self.last_row, Some(column))
    }

    /// Gives back what the reader accounted in `budget`.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.xml.release(budget);
        self.text.release(budget);
        self.formula_charge.clear(budget);
        self.formula = String::new();
        self.masters_charge.clear(budget);
        self.masters = HashMap::new();
        self.widths_charge.clear(budget);
        self.merges_charge.clear(budget);
    }

    /// Keeps the Formula of the Cell `state` as the master of its group if
    /// it is the first of the group with a text (spec §5.2, [ECMA-376-1]
    /// §18.3.1.40).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the master does not fit.
    fn keep_master(&mut self, state: &CellState, budget: &mut MemoryBudget) -> Result<()> {
        let Group::Shared(si) = state.group else {
            return Ok(());
        };
        let row = self.last_row.unwrap_or(0);
        if !self.masters.contains_key(&si) && !self.formula.trim().is_empty() {
            let master = Master {
                text: self.formula.clone(),
                row,
                column: state.column,
            };
            self.masters_charge
                .add(budget, master.text.capacity())
                .and_then(|()| {
                    self.masters_charge
                        .insert(&mut self.masters, si, master, budget)
                })
                .map_err(|error| {
                    error.with_location(place(
                        &self.sheet,
                        &self.part,
                        Some(row),
                        Some(state.column),
                    ))
                })?;
        }
        Ok(())
    }

    /// The text and the shift of the Formula of the Cell `state`, which has
    /// an `<f>` (spec §5.2): a shared Formula is its master's, and its own
    /// text is ignored. Without a master, the text is empty, which cannot
    /// be translated.
    fn formula_of(&self, state: &CellState) -> (&str, Shift) {
        let lost = ("", Shift::default());
        let si = match state.group {
            Group::Own => return (&self.formula, Shift::default()),
            Group::Lost => return lost,
            Group::Shared(si) => si,
        };
        let Some(master) = self.masters.get(&si) else {
            return lost;
        };
        let distance = |to: u32, from: u32| i32::try_from(i64::from(to) - i64::from(from)).ok();
        let row = self.last_row.unwrap_or(0);
        match (
            distance(row, master.row),
            distance(state.column, master.column),
        ) {
            (Some(rows), Some(columns)) => (&master.text, Shift { rows, columns }),
            _ => lost,
        }
    }

    /// Reads up to `<sheetData>`: the column widths of `<cols>`
    /// ([ECMA-376-1] §18.3.1.17, §18.3.1.13) and the default one of
    /// `<sheetFormatPr>` (§18.3.1.81), which come before the rows (spec
    /// §5.4), and the merged ranges of a `<mergeCells>` out of place
    /// (spec §9.1, user decision, #308).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a broken part, `<col>` or `<mergeCell>`,
    /// [`ErrorKind::MemoryBudgetExceeded`] if the widths or the ranges do
    /// not fit, [`ErrorKind::Io`] if reading fails.
    pub(super) fn read_head(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        let mut in_cols = false;
        let mut in_merges = false;
        let mut has_format = false;
        // The `<sheetView>` met so far, all windows of the same Sheet.
        let mut views = 0_u32;
        loop {
            match self.xml.next(budget)? {
                XmlEvent::Start(element) => {
                    self.depth += 1;
                    match self.depth {
                        // [ECMA-376-1] §18.3.1.99 worksheet; spec §9.1: a
                        // part with another root is broken, as for the
                        // other parts (user decision, #296).
                        1 if !element.is(MAIN_NS, "worksheet") => {
                            return Err(broken("the root is not worksheet").with_location(place(
                                &self.sheet,
                                &self.part,
                                None,
                                None,
                            )));
                        }
                        2 if element.is(MAIN_NS, "sheetData") => {
                            self.in_data = true;
                            return self.sort_widths();
                        }
                        2 => {
                            in_cols = element.is(MAIN_NS, "cols");
                            in_merges = element.is(MAIN_NS, "mergeCells");
                            // Spec §9.1: of two, the first counts.
                            if !has_format && element.is(MAIN_NS, "sheetFormatPr") {
                                has_format = true;
                                self.default_width = default_width(&element, self.digit);
                            }
                            // Out of place, as `<mergeCells>`.
                            if element.is(MAIN_NS, "pageSetup") {
                                self.page_setup.meet(page_orientation(&element));
                            }
                        }
                        3 if in_cols && element.is(MAIN_NS, "col") => {
                            let at = place(&self.sheet, &self.part, None, None);
                            if let Some(range) = col_range(&element, &at, self.digit)? {
                                self.widths_charge
                                    .push(&mut self.widths, range, budget)
                                    .map_err(|error| error.with_location(at))?;
                            }
                        }
                        3 if in_merges && element.is(MAIN_NS, "mergeCell") => {
                            let at = place(&self.sheet, &self.part, None, None);
                            push_merge(
                                &element,
                                at,
                                &mut self.merges_charge,
                                &mut self.merges,
                                budget,
                            )?;
                        }
                        // Spec §9.1: only `<sheetViews>` has them.
                        3 if element.is(MAIN_NS, "sheetView") => views += 1,
                        4 if views == 1 && element.is(MAIN_NS, "pane") => {
                            self.frozen_panes = frozen_panes(&element);
                        }
                        _ => {}
                    }
                }
                XmlEvent::End => {
                    if self.depth == 2 {
                        in_cols = false;
                        in_merges = false;
                    }
                    self.depth = self.depth.saturating_sub(1);
                }
                XmlEvent::Eof => {
                    self.done = true;
                    self.at_end = true;
                    return self.sort_widths();
                }
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    }

    /// Sorts the widths read (spec §9.1, user decision: `<col>` out of
    /// order are accepted).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if two ranges with a width overlap.
    fn sort_widths(&mut self) -> Result<()> {
        match sort_widths(&mut self.widths) {
            Some(range) => Err(broken(&format!(
                "the columns {} to {} overlap others",
                u32::from(range.first) + 1,
                u32::from(range.last) + 1
            ))
            .with_location(place(&self.sheet, &self.part, None, None))),
            None => Ok(()),
        }
    }

    /// The merged ranges read so far.
    pub(super) fn merges(&self) -> &[CellRange] {
        &self.merges
    }

    /// The frozen rows and columns, once all the rows are read.
    pub(super) fn frozen_panes(&self) -> Option<FrozenPanes> {
        self.done.then_some(self.frozen_panes)
    }

    /// The widths of `<cols>` and of `<sheetFormatPr>` (spec §5.4).
    pub(super) fn widths(&self) -> ColumnWidths {
        ColumnWidths::from_pixels(self.widths.clone(), self.default_width, self.digit)
    }

    /// The merged ranges of `<mergeCells>` ([ECMA-376-1] §18.3.1.55), after
    /// the rows (spec §5.5).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before the last row; [`ErrorKind::Corrupt`] for
    /// a broken part, a range that cannot be read or past the grid, or
    /// `<cols>` after the rows; [`ErrorKind::MemoryBudgetExceeded`] if the
    /// ranges do not fit; [`ErrorKind::Io`] if reading fails.
    pub(super) fn merged_ranges(&mut self, budget: &mut MemoryBudget) -> Result<&[CellRange]> {
        if !self.done {
            return Err(Error::before_last_row("merged_ranges"));
        }
        self.read_tail(budget)?;
        Ok(&self.merges)
    }

    /// The orientation of the first `<pageSetup>` ([ECMA-376-1] §18.3.1.63),
    /// after the rows (spec §9.1).
    ///
    /// # Errors
    ///
    /// Those of [`merged_ranges`](Self::merged_ranges).
    pub(super) fn page_orientation(
        &mut self,
        budget: &mut MemoryBudget,
    ) -> Result<Option<PageOrientation>> {
        if !self.done {
            return Err(Error::before_last_row("page_orientation"));
        }
        self.read_tail(budget)?;
        Ok(self.page_setup.orientation())
    }

    /// Reads what follows the rows, the first time.
    fn read_tail(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        if self.tail_read {
            return Ok(());
        }
        let mut in_merges = false;
        while !self.at_end {
            match self.xml.next(budget)? {
                XmlEvent::Start(element) => {
                    self.depth += 1;
                    match self.depth {
                        // Spec §5.4: the widths come before the rows.
                        2 if element.is(MAIN_NS, "cols") => {
                            return Err(broken("the column widths come after the rows")
                                .with_location(place(&self.sheet, &self.part, None, None)));
                        }
                        2 if element.is(MAIN_NS, "pageSetup") => {
                            self.page_setup.meet(page_orientation(&element));
                        }
                        2 => in_merges = element.is(MAIN_NS, "mergeCells"),
                        3 if in_merges && element.is(MAIN_NS, "mergeCell") => {
                            let at = place(&self.sheet, &self.part, None, None);
                            push_merge(
                                &element,
                                at,
                                &mut self.merges_charge,
                                &mut self.merges,
                                budget,
                            )?;
                        }
                        _ => {}
                    }
                }
                XmlEvent::End => {
                    if self.depth == 2 {
                        in_merges = false;
                    }
                    self.depth = self.depth.saturating_sub(1);
                }
                XmlEvent::Eof => self.at_end = true,
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
        self.tail_read = true;
        Ok(())
    }
}

/// The pixels of the default column width of `element`, a `<sheetFormatPr>`
/// ([ECMA-376-1] §18.3.1.81), if it gives one. Spec §9.1 (user decision,
/// #827 11.3d; `default-width-written.xlsx`): `defaultColWidth`, else
/// `baseColWidth` from 1 to 254 characters; an attribute that cannot be read
/// counts as not given, so that no file stops opening for it.
pub(super) fn default_width(element: &Element<'_>, digit: DigitWidth) -> Option<u16> {
    let attribute = |name| element.attribute(None, name).ok().flatten();
    attribute("defaultColWidth")
        .and_then(|width| digit.stored_width_pixels(width.parse().ok()?))
        .or_else(|| {
            let chars = attribute("baseColWidth")?.parse().ok()?;
            (1..=254)
                .contains(&chars)
                .then(|| digit.base_width_pixels(chars))
        })
}

/// The rows and the columns that `element`, a `<pane>` ([ECMA-376-1]
/// §18.3.1.66), freezes: none if it only splits the window. As Excel, a split
/// is cut to a whole number, and one that cannot be read is none (tried on
/// 2026-12-26; spec §9.1).
fn frozen_panes(element: &Element<'_>) -> FrozenPanes {
    let attribute = |name| element.attribute(None, name).ok().flatten();
    if !matches!(
        attribute("state").as_deref(),
        Some("frozen" | "frozenSplit")
    ) {
        return FrozenPanes::default();
    }
    let split = |name, last: u32| {
        let split = attribute(name).and_then(|split| split.parse::<f64>().ok());
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a number from 0 to the grid, cut on purpose"
        )]
        split
            .filter(|split| (0.0..f64::from(last) + 1.0).contains(split))
            .map_or(0, |split| split as u32)
    };
    let columns = split("xSplit", u32::from(MAX_COLUMN));
    FrozenPanes {
        rows: split("ySplit", MAX_ROW),
        columns: u16::try_from(columns).unwrap_or(0),
    }
}

/// The orientation that `element`, a `<pageSetup>` ([ECMA-376-1] §18.3.1.63),
/// gives: none if it cannot be read or, as in Excel, if `usePrinterDefaults`
/// is false (tried on 2026-12-26; spec §9.1).
fn page_orientation(element: &Element<'_>) -> Option<PageOrientation> {
    let attribute = |name| element.attribute(None, name).ok().flatten();
    let printer = attribute("usePrinterDefaults").and_then(|value| xsd_boolean(&value));
    if printer == Some(false) {
        return None;
    }
    PageOrientation::from_name(&attribute("orientation")?)
}

/// Adds the Cell `state` to `row` if it is present (spec §9.0), with the
/// copy of its decoded text counted in `copy` (spec §10).
#[expect(
    clippy::too_many_arguments,
    reason = "the Cell, its texts, where it is and what it is read into"
)]
fn finish_cell<R: Read + Seek>(
    state: &CellState,
    string: &RichString,
    formula: Option<(&str, Shift)>,
    place_of: &Where<'_>,
    context: &Context<'_>,
    strings: &mut Strings<'_, R>,
    row: &mut RowBuffer,
    copy: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let index = place_of.row;
    let text = string.text();
    let mut runs = "";
    let at = |why: &str| {
        fault(
            place_of.sheet,
            place_of.part,
            index,
            Some(state.column),
            why,
        )
    };
    let placed = |error: Error| {
        let place = place(
            place_of.sheet,
            place_of.part,
            Some(index),
            Some(state.column),
        );
        error.with_location(place)
    };
    // What the Number Format of the Cell makes of a serial.
    let date_kind = || {
        let style = usize::try_from(state.style).ok()?;
        *context.date_kinds.get(style)?
    };
    let decoded;
    // [ECMA-376-1] §18.18.11 ST_CellType; spec §9.1: any other `t` is
    // Corrupt, with or without a value.
    let kind = state.kind.as_deref().unwrap_or("n");
    let known = matches!(kind, "n" | "b" | "e" | "s" | "str" | "inlineStr" | "d");
    let value = match kind {
        _ if known && !state.has_v && !state.has_is => Value::Empty,
        // Spec §9.1 (user decision, #296): an empty `inlineStr` is Empty,
        // unlike the empty string of a `t="str"`.
        "inlineStr" if text.is_empty() => Value::Empty,
        // Decoded already, each `<t>` on its own.
        "inlineStr" if state.has_is => {
            runs = string.runs();
            Value::String(text)
        }
        // Spec §9.1 (user decision): an `inlineStr` with its text in `<v>`
        // instead of `<is>` reads too.
        "str" | "inlineStr" => {
            decoded = decode_xstring_counted(text, copy, budget).map_err(placed)?;
            Value::String(&decoded)
        }
        _ if known && text.trim().is_empty() => Value::Empty,
        "n" => {
            let number: f64 = text
                .trim()
                .parse()
                .ok()
                .filter(|number: &f64| number.is_finite())
                .ok_or_else(|| at(&format!("the number {text:?} cannot be read")))?;
            match date_kind().filter(|_| !context.raw_dates) {
                Some(kind) => serial_value(number, kind, context.system),
                None => Value::Number(number),
            }
        }
        "b" => Value::Bool(
            xsd_boolean(text)
                .ok_or_else(|| at(&format!("the boolean {:?} cannot be read", text.trim())))?,
        ),
        // Spec §9.1: a new Error Value is a Rich Value, `<v>` a fallback.
        "e" => Value::Error(error_value(state, text, place_of, strings, budget)?),
        "d" => iso_value(text.trim(), date_kind(), context)
            .ok_or_else(|| at(&format!("the date {text:?} is not ISO 8601")))?,
        // Spec §9.1, §10.2: an index of the Shared Strings Table, loaded at
        // the first Cell that uses it.
        "s" => {
            let index: u32 = text
                .trim()
                .parse()
                .map_err(|_| at(&format!("the shared string index {text:?} cannot be read")))?;
            let shared;
            (shared, runs) = strings
                .table
                .get(index, context.run_fonts, strings.zip, budget)
                .map_err(|error| {
                    if error.kind() == ErrorKind::Corrupt && error.location().part().is_none() {
                        at(&error.to_string())
                    } else {
                        error
                    }
                })?;
            Value::String(shared)
        }
        other => return Err(at(&format!("the Cell type {other:?} is unknown"))),
    };
    let style = usize::try_from(state.style)
        .ok()
        .filter(|&style| style < context.styles.len())
        .and_then(|style| u32::try_from(style).ok())
        .map_or(StyleId::DEFAULT, StyleId::from_index);
    let own = style.index().and_then(|style| context.styles.get(style));
    let styled = own.is_some_and(|style| *style != Style::default());
    // Spec §9.0: a Cell with a Formula is present.
    if matches!(value, Value::Empty) && !styled && formula.is_none() {
        return Ok(());
    }
    // Spec §9.0: a present Cell past the grid is broken.
    if index > MAX_ROW || state.column > u32::from(MAX_COLUMN) {
        return Err(at(PAST_THE_GRID));
    }
    let column = u16::try_from(state.column).map_err(|_| at(PAST_THE_GRID))?;
    let formula = formula.map(|(text, shift)| FormulaSource::Xlsx(text, shift));
    let font = own.map(|style| &style.font);
    row.push(column, value, style, formula, budget)
        .and_then(|()| row.push_runs(runs, font, &context.run_fonts.cell, budget))
        .and_then(|()| set_array(state, strings, row, budget))
        .map_err(placed)
}

/// Gives the last Cell of `row`, the Cell `state`, its array Formula, if its
/// `<f>` has one: dynamic if its `cm` says so (spec §5.2).
fn set_array<R: Read + Seek>(
    state: &CellState,
    strings: &mut Strings<'_, R>,
    row: &mut RowBuffer,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let Some(range) = state.array else {
        return Ok(());
    };
    let dynamic = match state.cell_metadata {
        Some(cm) => strings.cell_metadata.is_dynamic(cm, strings.zip, budget)?,
        None => false,
    };
    let kind = if dynamic {
        ArrayKind::Dynamic
    } else {
        ArrayKind::Classic
    };
    row.set_array(kind, range, budget)
}

/// The Error Value of the `t="e"` Cell `state` with `<v>` `text`: a new
/// Error Value is a Rich Value named by `vm`, and `<v>` is its fallback
/// (spec §9.1).
///
/// # Errors
///
/// [`ErrorKind::MemoryBudgetExceeded`] if the Rich Values do not fit,
/// [`ErrorKind::Io`] if reading fails.
fn error_value<R: Read + Seek>(
    state: &CellState,
    text: &str,
    place_of: &Where<'_>,
    strings: &mut Strings<'_, R>,
    budget: &mut MemoryBudget,
) -> Result<ErrorValue> {
    let rich = match state.value_metadata {
        Some(vm) => strings
            .cell_metadata
            .get(vm, strings.zip, budget)
            .map_err(|error| {
                error.with_location(place(
                    place_of.sheet,
                    place_of.part,
                    Some(place_of.row),
                    Some(state.column),
                ))
            })?,
        None => None,
    };
    Ok(rich.unwrap_or_else(|| ErrorValue::from_code(text.trim())))
}

/// Where a Cell is: its Sheet, part and row.
struct Where<'a> {
    sheet: &'a str,
    part: &'a str,
    row: u32,
}

/// The first and the last column of the `<col>` element `element`
/// ([ECMA-376-1] §18.3.1.13), from 1; the first may be past the last.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] at `at` for a `min` or `max` missing, not a
/// number or 0.
pub(super) fn col_span(element: &Element<'_>, at: &Location) -> Result<(u32, u32)> {
    let fail = |why: &str| broken(why).with_location(at.clone());
    let number = |name: &str| -> Result<Option<u32>> {
        element.attribute(None, name)?.map_or(Ok(None), |text| {
            text.trim()
                .parse()
                .map(Some)
                .map_err(|_| fail(&format!("{name} of a column is {text:?}, not a number")))
        })
    };
    let (Some(min), Some(max)) = (number("min")?, number("max")?) else {
        return Err(fail("a column has no min or max"));
    };
    if min == 0 {
        return Err(fail("a column starts at 0"));
    }
    Ok((min, max))
}

/// The width range of the `<col>` element `element` ([ECMA-376-1]
/// §18.3.1.13); none for one that is ignored: `min` past `max` (spec §9.1,
/// user decision), no width, or past the grid.
///
/// # Errors
///
/// Those of [`col_span`], and [`ErrorKind::Corrupt`] at `at` for a `hidden`
/// that is not a boolean or a width that cannot be read.
fn col_range(
    element: &Element<'_>,
    at: &Location,
    digit: DigitWidth,
) -> Result<Option<WidthRange>> {
    let fail = |why: &str| broken(why).with_location(at.clone());
    let (min, max) = col_span(element, at)?;
    if min > max {
        return Ok(None);
    }
    let hidden = flag(element, "hidden", fail)?.unwrap_or(false);
    let width = match element.attribute(None, "width")? {
        None => None,
        Some(text) => Some(
            text.trim()
                .parse::<f64>()
                .ok()
                .and_then(|width| digit.stored_width_pixels(width))
                .ok_or_else(|| fail(&format!("the width {text:?} cannot be read")))?,
        ),
    };
    // Spec §5.4: hidden is 0; without width, null.
    let pixels = if hidden { Some(0) } else { width };
    // Spec §9.1: a range past the grid stops at it.
    let first = u16::try_from(min - 1)
        .ok()
        .filter(|&first| first <= MAX_COLUMN);
    let last = u16::try_from(max.min(u32::from(MAX_COLUMN) + 1) - 1).ok();
    Ok(match (pixels, first, last) {
        (Some(pixels), Some(first), Some(last)) => Some(WidthRange {
            first,
            last,
            pixels,
        }),
        _ => None,
    })
}

/// The [`Location`] of a row or a Cell of the Sheet `sheet` in `part`.
fn place(sheet: &str, part: &str, row: Option<u32>, column: Option<u32>) -> Location {
    let mut location = Location::default().with_sheet(sheet).with_part(part);
    if let Some(row) = row {
        location = location.with_row(row);
    }
    if let Some(column) = column.and_then(|column| u16::try_from(column).ok()) {
        location = location.with_column(column);
    }
    location
}

/// An [`ErrorKind::Corrupt`] error at a row or a Cell.
fn fault(sheet: &str, part: &str, row: u32, column: Option<u32>, why: &str) -> Error {
    broken(why).with_location(place(sheet, part, Some(row), column))
}

/// Adds to `merges` the merged range of the `<mergeCell>` element `element`
/// ([ECMA-376-1] §18.3.1.54); one Cell merges nothing.
///
/// # Errors
///
/// At `at`: [`ErrorKind::Corrupt`] for a range that cannot be read or past
/// the grid, [`ErrorKind::MemoryBudgetExceeded`] if it does not fit.
fn push_merge(
    element: &Element<'_>,
    at: Location,
    charge: &mut Charge,
    merges: &mut Vec<CellRange>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let reference = element.attribute(None, "ref")?.unwrap_or_default();
    match parse_range(&reference) {
        Some(Merge::Range(range)) => charge
            .push(merges, range, budget)
            .map_err(|error| error.with_location(at)),
        Some(Merge::OneCell) => Ok(()),
        None => {
            Err(broken(&format!("the merged range {reference:?} cannot be read")).with_location(at))
        }
    }
}

/// What a `<mergeCell>` merges.
pub(super) enum Merge {
    Range(CellRange),
    /// One Cell, which merges nothing.
    OneCell,
}

/// The merge of an A1 range such as `B2:C3`, normalized when given
/// backwards; `None` for a reference that cannot be read or past the grid
/// (spec §9.1).
pub(super) fn parse_range(reference: &str) -> Option<Merge> {
    let (first, last) = reference.split_once(':').unwrap_or((reference, reference));
    let (first, last) = (first.trim(), last.trim());
    let letters = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphabetic());
    let numeric = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    // Spec §5.5 (user decision): whole columns (`A:A`) or whole rows
    // (`1:2`) cover them over the grid.
    let ((row_a, column_a), (row_b, column_b)) = if letters(first) && letters(last) {
        let column = |part: &str| parse_reference(&format!("{part}1")).map(|(_, c)| c);
        ((0, column(first)?), (MAX_ROW, column(last)?))
    } else if numeric(first) && numeric(last) {
        let row = |part: &str| parse_reference(&format!("A{part}")).map(|(r, _)| r);
        ((row(first)?, 0), (row(last)?, u32::from(MAX_COLUMN)))
    } else {
        (parse_reference(first)?, parse_reference(last)?)
    };
    let (first_row, last_row) = (row_a.min(row_b), row_a.max(row_b));
    let (first_column, last_column) = (column_a.min(column_b), column_a.max(column_b));
    if last_row > MAX_ROW || last_column > u32::from(MAX_COLUMN) {
        return None;
    }
    if first_row == last_row && first_column == last_column {
        return Some(Merge::OneCell);
    }
    CellRange::new(
        first_row,
        u16::try_from(first_column).ok()?,
        last_row,
        u16::try_from(last_column).ok()?,
    )
    .map(Merge::Range)
}

/// The 0-based row and column of an A1 reference such as `B5`; a row or a
/// column too large for the grid saturates, so the grid check refuses it.
pub(super) fn parse_reference(reference: &str) -> Option<(u32, u32)> {
    let (row, column) = crate::range::parse_cell(reference)?;
    Some((u32::try_from(row).unwrap_or(u32::MAX), column))
}

/// The Value of an ISO 8601 date of a `t="d"` Cell (spec §5.1): a date, a
/// date with time, or a time alone or a duration as a Duration; none with a
/// time zone, for a negative duration or anything else. In an xlsx Strict
/// `kind`, of the Number Format, gives the type.
fn iso_value(text: &str, kind: Option<DateKind>, context: &Context<'_>) -> Option<Value<'static>> {
    let (date, micros) = iso_parts(text)?;
    if context.strict {
        // Excel writes up to 17 digits of the second: rounded, as the serial
        // of the same date, not truncated.
        let digits = text.split_once('.').map_or("", |(_, digits)| digits);
        let up = matches!(digits.as_bytes().get(6), Some(b'5'..=b'9'));
        let micros = micros.unwrap_or(0).checked_add(i64::from(up))?;
        return Some(text_date_value(date, micros, kind, context.system));
    }
    match (date, micros) {
        (Some(date), Some(micros)) => date_time(date, micros).map(Value::DateTime),
        (Some(date), None) => Some(Value::Date(date)),
        (None, micros) => micros.map(|micros| Value::Duration(Duration::from_micros(micros))),
    }
}

/// The date of a `t="d"` Cell, and the microseconds of its time or of its
/// duration.
fn iso_parts(text: &str) -> Option<(Option<Date>, Option<i64>)> {
    if text.starts_with('P') {
        return Some((None, Some(iso8601::duration(text)?.as_micros())));
    }
    let (date, time) = match text.split_once('T') {
        // Spec §5.1 (user decision): a date and time in UTC drops its `Z`;
        // any other zone stays unread.
        Some((date, time)) => (Some(date), Some(time.strip_suffix('Z').unwrap_or(time))),
        None if text.contains(':') => (None, Some(text)),
        None => (Some(text), None),
    };
    let date = match date {
        Some(date) => Some(iso8601::date(date, false)?),
        None => None,
    };
    let time = match time {
        Some(time) => {
            let (hour, minute, second, micros) = iso8601::time(time)?;
            let seconds = i64::from(hour) * i64::from(SECONDS_PER_HOUR)
                + i64::from(minute) * i64::from(SECONDS_PER_MINUTE)
                + i64::from(second);
            Some(seconds * 1_000_000 + i64::from(micros))
        }
        None => None,
    };
    Some((date, time))
}
