//! The parts of an edited xlsx that are written anew, in one pass each: all
//! that no change touches comes out as it was (spec §9.6).

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Write};

use super::append::PlacedRows;
use super::edit_merges::{MergeEdit, hidden};
use super::edit_names::{cites_gone, rename_formula};
use super::edit_strings::{RichFonts, SharedCell, Strings, Text};
use super::edit_styles::{self, CellFormats, Patch, RowStyles, StyleEdit};
use super::edit_widths::WidthEdit;
use super::package::{CHUNK, MAIN_NS};
use super::sheet::{Merge, parse_range, parse_reference};
use super::tables::Table;
use super::xstring::push_xstring;
use super::{broken, corrupt, formula_text};
use crate::error::column_name;
use crate::formula::{Given, Holder, moved_xlsx};
use crate::memory::{Charge, MemoryBudget};
use crate::merges::intersects;
use crate::number_text::number_text;
use crate::row::Shift;
use crate::sheet_name::{Cited, Renames};
use crate::style::StyleRegistry;
use crate::xml_reader::{Element, XmlEvent, XmlReader, xsd_boolean};
use crate::zip_archive::ZipArchive;
use crate::{ArrayKind, CellRange, Error, ErrorKind, Location, Result, StyleId};

/// The new content of a Cell.
#[derive(Debug, Clone)]
pub(super) struct Change {
    /// The Style of a Cell of an added row, over the one that it has. Those of
    /// the other Cells are among the [`StyleEdit`]s, in their order.
    pub(super) style: Option<StyleId>,
    /// The text of `<f>`, whose Cached Result is `value`.
    pub(super) formula: Option<String>,
    /// How many Sheets had been renamed when it was given: it cites them by
    /// the names they had then.
    pub(super) renames: usize,
    /// How many times rows or columns had been inserted or deleted when it was
    /// given: its Formula cites the places of then.
    pub(super) moves: usize,
    /// The same of the first change of the Cell: from then on what the file
    /// has there is gone.
    pub(super) since: usize,
    /// The Formula has a `LET` or a `LAMBDA`.
    pub(super) parameters: bool,
    /// The kind and the range of an array Formula.
    pub(super) array: Option<(ArrayKind, CellRange)>,
    pub(super) value: Written,
    /// For a date, the built-in Number Format it takes in a Cell whose own
    /// does not show it (spec §9.6).
    pub(super) date_format: Option<u16>,
}

/// The Value of a changed Cell, as its `<v>` holds it.
#[derive(Debug, Clone)]
pub(super) enum Written {
    /// No Value and no `<v>`: the Cell keeps only its Style.
    Empty,
    Number(f64),
    Bool(bool),
    Error(&'static str),
    /// A String or a Rich Text of the Shared Strings Table.
    Text(Text),
    /// The String that a Formula gives.
    Str(String),
}

impl Change {
    /// That of a Cell emptied with the array it is of.
    pub(super) fn empty() -> Self {
        Self {
            style: None,
            formula: None,
            renames: 0,
            moves: 0,
            since: 0,
            parameters: false,
            array: None,
            value: Written::Empty,
            date_format: None,
        }
    }

    /// That of an empty Cell which looks like this one, if this gives it
    /// something to look like.
    pub(super) fn look(&self) -> Option<Self> {
        let look = Self {
            style: self.style,
            date_format: self.date_format,
            ..Self::empty()
        };
        look.creates().then_some(look)
    }

    /// The bytes of its texts in the Memory Budget.
    pub(super) fn bytes(&self) -> usize {
        let value = match &self.value {
            Written::Text(text) => text.bytes(),
            Written::Str(text) => text.len(),
            _ => 0,
        };
        value + self.formula.as_ref().map_or(0, String::len)
    }

    /// Makes its Formula, in the Sheet at the index `sheet`, cite the Sheets by
    /// the names that `renames` gave them after it, and the Cells where they
    /// moved.
    ///
    /// # Errors
    ///
    /// As [`rename_formula`], and [`ErrorKind::EditRefused`](crate::ErrorKind)
    /// for one that cites a Sheet removed or Cells deleted after it, or a name
    /// that goes.
    pub(super) fn rename(&mut self, renames: &Renames, sheet: usize) -> Result<()> {
        let Some(formula) = &self.formula else {
            return Ok(());
        };
        let given = Given {
            renames,
            names: self.renames,
            moves: self.moves,
            sheet: renames.sheets.get(sheet).map(|(number, _)| *number),
            holder: Holder::Formula,
        };
        if self.renames == renames.len() && renames.gone_names.is_empty() && !given.is_moved() {
            return Ok(());
        }
        match rename_formula(formula, &given)? {
            Cited::Same => {}
            Cited::New(new) => self.formula = Some(new),
            Cited::Gone => return Err(cites_gone()),
        }
        Ok(())
    }

    /// The `t` of the Cell and its `<f>` and `<v>`, in the namespace of
    /// `prefix`, for a Cell that had the cell format `own` and takes `patch`.
    fn parts(
        &self,
        prefix: &str,
        own: usize,
        patch: Option<Patch>,
        writing: &mut Writing,
        budget: &mut MemoryBudget,
    ) -> Result<(Option<&'static str>, String)> {
        let (kind, value) = match &self.value {
            Written::Empty => (None, None),
            Written::Number(number) => (None, Some(number_text(*number))),
            Written::Bool(value) => (Some("b"), Some(u8::from(*value).to_string())),
            Written::Error(code) => (Some("e"), Some((*code).to_owned())),
            Written::Text(text) => {
                let (own, set) = match patch {
                    Some(patch) => patch.over(own, 0, writing.registry.as_ref()),
                    None => (own, None),
                };
                let font = (own, set.map(|style| &style.font));
                let fonts = writing.fonts.as_ref();
                let index = writing.strings.index(text, fonts, font, budget)?;
                (Some("s"), Some(index.to_string()))
            }
            Written::Str(text) => {
                let mut escaped = String::new();
                push_xstring(&mut escaped, text);
                (Some("str"), Some(escaped))
            }
        };
        let mut inner = String::new();
        if let Some(formula) = &self.formula {
            inner.extend(["<", prefix, "f"]);
            if let Some((_, range)) = self.array {
                let (last_row, last_column) = (range.last_row(), range.last_column());
                inner.push_str(" t=\"array\" ref=\"");
                inner.push_str(&reference(range.first_row(), range.first_column().into()));
                // As Excel, a range of one Cell is that Cell.
                if (last_row, last_column) != (range.first_row(), range.first_column()) {
                    inner.push(':');
                    inner.push_str(&reference(last_row, last_column.into()));
                }
                inner.push('"');
            }
            inner.push('>');
            push_xstring(&mut inner, formula);
            inner.extend(["</", prefix, "f>"]);
        }
        if let Some(value) = value {
            inner.extend(["<", prefix, "v>", &value, "</", prefix, "v>"]);
        }
        Ok((kind, inner))
    }

    /// Whether it is a dynamic array Formula, whose Cell takes a `cm`.
    fn is_dynamic(&self) -> bool {
        matches!(self.array, Some((ArrayKind::Dynamic, _)))
    }

    /// Whether what the Cell takes depends on its cell format.
    fn needs_style(&self) -> bool {
        self.date_format.is_some() || matches!(self.value, Written::Text(Text::Rich(_)))
    }

    /// Whether it makes a Cell that is not there.
    pub(super) fn creates(&self) -> bool {
        self.style.is_some() || self.date_format.is_some() || self.has_value()
    }

    /// Whether it has a Value or a Formula.
    pub(super) fn has_value(&self) -> bool {
        self.formula.is_some() || !matches!(self.value, Written::Empty)
    }
}

/// What some changes take from the other parts of the package.
#[derive(Debug, Clone, Copy, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent answer for each part"
)]
pub(super) struct Needs {
    /// One has a Formula.
    pub(super) formulas: bool,
    /// A Formula has a `LET` or a `LAMBDA`.
    pub(super) parameters: bool,
    /// A Formula is a dynamic array.
    pub(super) dynamic: bool,
    /// A date or a Style may add a cell format.
    pub(super) formats: bool,
    /// One has a text of the Shared Strings Table.
    pub(super) texts: bool,
    /// One is a Rich Text.
    pub(super) rich: bool,
}

impl Needs {
    pub(super) fn add(&mut self, change: &Change) {
        self.join(Self {
            formulas: change.formula.is_some(),
            parameters: change.parameters,
            dynamic: change.is_dynamic(),
            formats: change.date_format.is_some() || change.style.is_some(),
            texts: matches!(change.value, Written::Text(_)),
            rich: matches!(change.value, Written::Text(Text::Rich(_))),
        });
    }

    pub(super) fn join(&mut self, other: Self) {
        self.formulas |= other.formulas;
        self.parameters |= other.parameters;
        self.dynamic |= other.dynamic;
        self.formats |= other.formats;
        self.texts |= other.texts;
        self.rich |= other.rich;
    }
}

/// The shared Formulas of a Sheet ([ECMA-376-1] §18.3.1.40) as its part is
/// read, by `si`.
#[derive(Default)]
pub(super) struct Shared {
    /// The master of each group met, `None` if it stays.
    masters: HashMap<u32, Option<Master>>,
    /// The `si` of the `<f>` being read, whose group has no master yet, and
    /// whether its Cell is changed.
    reading: Option<(u32, bool)>,
    text: String,
    charge: Charge,
    text_charge: Charge,
}

/// A master that goes with its Cell: its text, decoded, and Cell.
struct Master {
    text: String,
    row: u32,
    column: u32,
}

/// The text of the shared Formula whose master, at the Cell `from`, has `text`,
/// in its Cell `to`; `None` if it cannot be written.
pub(super) fn shifted(text: &str, from: (u32, u32), to: (u32, u32)) -> Option<String> {
    let distance = |to: u32, from: u32| i32::try_from(i64::from(to) - i64::from(from)).ok();
    let (rows, columns) = distance(to.0, from.0).zip(distance(to.1, from.1))?;
    moved_xlsx(text, Shift { rows, columns })
}

/// The error of a shared Formula that cannot be [`shifted`], without the
/// place.
pub(super) fn cannot_shift() -> Error {
    let why = "the Cell has a shared Formula whose master is changed, and it cannot be written as \
               one of its own";
    Error::new(ErrorKind::EditRefused, why)
}

impl Shared {
    /// Takes the `<f>` `element` of the Cell at `row` and `column`, `changed`
    /// or not, and returns what takes its place: the Formula of its own, if
    /// its master goes.
    pub(super) fn start(
        &mut self,
        element: &Element<'_>,
        (row, column): (u32, u32),
        changed: bool,
        sheet: &str,
    ) -> Result<Option<String>> {
        let attribute = |name| element.attribute(None, name);
        let kind = attribute("t")?;
        let si = attribute("si")?.and_then(|si| si.trim().parse::<u32>().ok());
        let Some(si) = si.filter(|_| kind.as_deref() == Some("shared")) else {
            return Ok(None);
        };
        let master = match self.masters.get(&si) {
            None => {
                self.reading = Some((si, changed));
                self.text.clear();
                return Ok(None);
            }
            Some(master) => match master {
                Some(master) if !changed => master,
                _ => return Ok(None),
            },
        };
        let moved = shifted(&master.text, (master.row, master.column), (row, column))
            .ok_or_else(|| cannot_shift().with_location(location(sheet, row, column)))?;
        let mut own = element.start_tag(&["t", "si", "ref"], &[])?;
        push_xstring(&mut own, &moved);
        own.extend(["</", element.name(), ">"]);
        Ok(Some(own))
    }

    /// A piece of the text of the `<f>`.
    pub(super) fn text(&mut self, piece: &str, budget: &mut MemoryBudget) -> Result<()> {
        match self.reading {
            Some(_) => self.text_charge.push_str(&mut self.text, piece, budget),
            None => Ok(()),
        }
    }

    /// The end of the `<f>`: one with a text is the master of its group.
    pub(super) fn end(
        &mut self,
        (row, column): (u32, u32),
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let Some((si, changed)) = self.reading.take() else {
            return Ok(());
        };
        // As the Reader: a text of only spaces does not count.
        if self.text.trim().is_empty() {
            return Ok(());
        }
        let master = if changed {
            let text = formula_text(&self.text);
            self.charge.add(budget, text.len())?;
            Some(Master { text, row, column })
        } else {
            None
        };
        self.charge.insert(&mut self.masters, si, master, budget)
    }

    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
        self.text_charge.clear(budget);
    }
}

/// An array Formula or a data table of the part being read, whose first Cell
/// is changed (`replaced`) or not.
#[derive(Clone, Copy)]
pub(crate) struct Array {
    pub(crate) range: CellRange,
    pub(crate) replaced: bool,
}

/// Those met that may hold the Cells still to come, by first column: they do
/// not overlap ([ECMA-376-1] §18.3.1.40).
#[derive(Default)]
pub(crate) struct Arrays(BTreeMap<u32, Array>);

impl Arrays {
    /// Adds `array`, whose bytes are counted in `charge`.
    pub(crate) fn insert(
        &mut self,
        array: Array,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        charge.add(budget, size_of::<(u32, Array)>() * 2)?;
        self.0.insert(u32::from(array.range.first_column()), array);
        Ok(())
    }

    /// The first row after `row` in which one of them no longer is.
    pub(crate) fn end_after(&self, row: u32) -> Option<u64> {
        let ends = self.0.values().map(|array| array.range.last_row());
        let ends = ends.filter(|&last| last >= row);
        ends.map(|last| u64::from(last) + 1).min()
    }

    /// Whether one holds the Cell at `row` and `column`, and the first column
    /// after it in which that changes.
    pub(crate) fn run(&mut self, row: u32, column: u32) -> (bool, u64) {
        if let Some(array) = self.at(row, column) {
            return (true, u64::from(array.range.last_column()) + 1);
        }
        let mut after = self.0.range(column..);
        let next = after.find(|(_, array)| array.range.last_row() >= row);
        (false, next.map_or(u64::MAX, |(&first, _)| u64::from(first)))
    }
    /// Takes the `<f>` `element` of a Cell, `changed` or not, and returns its
    /// array, if it has one.
    pub(super) fn start(
        &mut self,
        element: &Element<'_>,
        changed: bool,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Array>> {
        let kind = element.attribute(None, "t")?;
        if !matches!(kind.as_deref(), Some("array" | "dataTable")) {
            return Ok(None);
        }
        // As the Reader: a `ref` that cannot be read is that of the Cell.
        let range = element.attribute(None, "ref")?;
        let Some(range) = range.and_then(|range| range.trim().parse::<CellRange>().ok()) else {
            return Ok(None);
        };
        let array = Array {
            range,
            replaced: changed,
        };
        self.insert(array, charge, budget)?;
        Ok(Some(array))
    }

    /// The array of the Cell at `row` and `column`, met in the order of the
    /// part.
    pub(crate) fn at(&mut self, row: u32, column: u32) -> Option<Array> {
        loop {
            let (&first, &array) = self.0.range(..=column).next_back()?;
            if array.range.last_row() < row {
                self.0.remove(&first);
                continue;
            }
            return (column <= u32::from(array.range.last_column())).then_some(array);
        }
    }

    /// One met, of those not replaced, that shares a Cell with `range`, whose
    /// first row is the one being read.
    fn over(&self, range: CellRange) -> Option<CellRange> {
        let before = self.0.range(..=u32::from(range.last_column())).rev();
        before
            .map(|(_, array)| array)
            .filter(|array| array.range.last_row() >= range.first_row())
            // The others are more to the left.
            .take_while(|array| array.range.last_column() >= range.first_column())
            .find(|array| !array.replaced)
            .map(|array| array.range)
    }
}

/// The new array Formulas of a Sheet whose Cell the part has passed.
#[derive(Default)]
struct NewArrays(Arrays);

impl NewArrays {
    /// The range, of another first Cell, that holds the Cell at `row` and
    /// `column`.
    fn at(&mut self, row: u32, column: u32) -> Option<CellRange> {
        let range = self.0.at(row, column)?.range;
        ((range.first_row(), u32::from(range.first_column())) != (row, column)).then_some(range)
    }

    /// Takes the array of `change`, if it has one, whose Cell comes after
    /// those of `old`, the arrays that the file has.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] if it shares a Cell with an array that is
    /// not replaced, or with another new one.
    fn take(&mut self, change: Option<&Change>, old: &Arrays, sheet: &str) -> Result<()> {
        let Some((_, range)) = change.and_then(|change| change.array) else {
            return Ok(());
        };
        if let Some(other) = old.over(range).or_else(|| self.0.over(range)) {
            return Err(overlap(range, other, sheet));
        }
        // Its bytes are those of the change, which stay in the budget.
        let array = Array {
            range,
            replaced: false,
        };
        self.0.0.insert(u32::from(range.first_column()), array);
        Ok(())
    }

    /// Checks an array that the file has, met at its first Cell: a new one
    /// takes it whole or not at all.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`].
    fn check(&mut self, array: Array, sheet: &str) -> Result<()> {
        let old = array.range;
        let taker = self.at(old.first_row(), old.first_column().into());
        let refused = match taker {
            Some(new) => old.last_row() > new.last_row() || old.last_column() > new.last_column(),
            None => !array.replaced,
        };
        match self.0.over(old) {
            Some(new) if refused => Err(overlap(new, old, sheet)),
            _ => Ok(()),
        }
    }
}

/// The error of the new array Formula over `range`, which shares a Cell with
/// the array in `other`.
pub(crate) fn overlap(range: CellRange, other: CellRange, sheet: &str) -> Error {
    let why = format!(
        "the new array Formula in {range} takes a part of the array Formula or data table in \
         {other}"
    );
    Error::new(ErrorKind::EditRefused, why).with_location(first_cell(range, sheet))
}

/// Refuses the new array Formulas over `arrays` if the merge of `merge`
/// shares a Cell with one.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`].
// shortcut: a scan for each merge; index them if Sheets with thousands of
// both show up.
pub(crate) fn check_merged(arrays: &[CellRange], merge: CellRange, sheet: &str) -> Result<()> {
    let Some(&range) = arrays.iter().find(|range| intersects(**range, merge)) else {
        return Ok(());
    };
    let why = format!("the new array Formula in {range} shares a Cell with the merge of {merge}");
    Err(Error::new(ErrorKind::EditRefused, why).with_location(first_cell(range, sheet)))
}

/// How an error names a new array Formula, before its range.
pub(crate) const NEW_ARRAY: &str = "the new array Formula";

/// The first Cell of `range`, for an error.
pub(crate) fn first_cell(range: CellRange, sheet: &str) -> Location {
    location(sheet, range.first_row(), range.first_column().into())
}

/// The error of a change of the Cell at `row` and `column`, in the range of
/// the new array Formula over `range` but not its first.
pub(crate) fn in_new_array(range: CellRange, sheet: &str, row: u32, column: u32) -> Error {
    let why = format!(
        "the Cell is in the range of the new array Formula in {range}, which gives it its Value"
    );
    Error::new(ErrorKind::EditRefused, why).with_location(location(sheet, row, column))
}

impl Array {
    /// The error of a change of the Cell at `row` and `column`, not the first.
    fn refused(self, sheet: &str, row: u32, column: u32) -> Error {
        let range = self.range;
        let first = reference(range.first_row(), u32::from(range.first_column()));
        let why = format!(
            "the Cell is of the array Formula or data table in {range}: change {first}, which \
             replaces it whole"
        );
        Error::new(ErrorKind::EditRefused, why).with_location(location(sheet, row, column))
    }
}

/// The first of the `cells`, sorted by row and column, that the merge of
/// `range` covers: all of its Cells but the first.
fn covered(cells: &[(u32, u32)], range: CellRange) -> Option<(u32, u32)> {
    let (first, last) = (range.first_column(), range.last_column());
    let (first, last) = (u32::from(first), u32::from(last));
    let mut from = (range.first_row(), first + 1);
    loop {
        let at @ (row, column) = *cells.get(cells.partition_point(|at| *at < from))?;
        if row > range.last_row() {
            return None;
        }
        from = if column < first {
            (row, first)
        } else if column > last {
            (row.saturating_add(1), first)
        } else if (row, column) == (range.first_row(), first) {
            (row, first + 1)
        } else {
            return Some(at);
        };
    }
}

/// Refuses the changed `cells` of `sheet`, sorted by row and column, if the
/// merge of `range` covers one.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`].
pub(crate) fn check_covered(cells: &[(u32, u32)], range: CellRange, sheet: &str) -> Result<()> {
    let Some((row, column)) = covered(cells, range) else {
        return Ok(());
    };
    let first = u32::from(range.first_column());
    let why = format!(
        "the Cell is covered by the merge of {range}: change {}, the one that shows",
        reference(range.first_row(), first)
    );
    Err(Error::new(ErrorKind::EditRefused, why).with_location(location(sheet, row, column)))
}

/// The range of `element`, a `<mergeCell>` of `sheet`; none for one of a
/// single Cell.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for one that cannot be read.
pub(super) fn merge_range(element: &Element<'_>, sheet: &str) -> Result<Option<CellRange>> {
    let text = element.attribute(None, "ref")?.unwrap_or_default();
    match parse_range(&text) {
        Some(Merge::Range(range)) => Ok(Some(range)),
        Some(Merge::OneCell) => Ok(None),
        None => {
            let why = format!("the merged range {text:?} cannot be read");
            Err(broken(&why).with_location(Location::default().with_sheet(sheet)))
        }
    }
}

/// The number of `element`, a `<row>` of the part `name` after the row
/// `last`, as the Reader counts them (spec §9.0, §9.1).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for one that cannot be read or is out of order.
pub(super) fn row_number(element: &Element<'_>, last: Option<u32>, name: &str) -> Result<u32> {
    let row = match element.attribute(None, "r")? {
        Some(r) => r
            .trim()
            .parse::<u32>()
            .ok()
            .and_then(|r| r.checked_sub(1))
            .ok_or_else(|| corrupt(name, &format!("the row number {r:?} cannot be read")))?,
        None => last.map_or(0, |last| last.saturating_add(1)),
    };
    if last.is_some_and(|last| row <= last) {
        return Err(corrupt(name, "a row does not come after the previous one"));
    }
    Ok(row)
}

/// The column of `element`, a `<c>` of the row `row` of the part `name` after
/// the column `last`, as the Reader counts them.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for one that cannot be read or is out of order.
pub(super) fn cell_column(
    element: &Element<'_>,
    row: u32,
    last: Option<u32>,
    name: &str,
) -> Result<u32> {
    let column = match element.attribute(None, "r")? {
        Some(reference) => {
            let at = parse_reference(reference.trim()).filter(|at| at.0 == row);
            at.ok_or_else(|| {
                let why = format!("the Cell {reference:?} is not of its row");
                corrupt(name, &why)
            })?
            .1
        }
        None => last.map_or(0, |last| last.saturating_add(1)),
    };
    if last.is_some_and(|last| column <= last) {
        let why = "a Cell does not come after the previous one in its row";
        return Err(corrupt(name, why));
    }
    Ok(column)
}

/// Finds whether the Cell being read has a Value or a Formula, as the Reader
/// counts them.
#[derive(Default)]
pub(super) struct Content {
    /// Its `t`.
    kind: Option<String>,
    in_text: bool,
}

impl Content {
    /// That of `element`, a `<c>`.
    pub(super) fn of(element: &Element<'_>) -> Result<Self> {
        Ok(Self {
            kind: element.attribute(None, "t")?.map(String::from),
            in_text: false,
        })
    }

    fn is(&self, kind: &str) -> bool {
        self.kind.as_deref() == Some(kind)
    }

    /// Goes into `element`, a `child` of the Cell or inside one, and says
    /// whether it is enough to tell that there is something.
    pub(super) fn start(&mut self, element: &Element<'_>, child: bool) -> bool {
        if child {
            self.in_text = element.is(MAIN_NS, "v");
            // As the Reader: only there `<v></v>` is a Value.
            return element.is(MAIN_NS, "f") || self.in_text && self.is("str");
        }
        if self.is("inlineStr") {
            self.in_text = element.is(MAIN_NS, "t");
        }
        false
    }

    /// Whether `piece`, a text inside the Cell, is of its Value.
    pub(super) fn text(&self, piece: &str) -> bool {
        self.in_text && !piece.is_empty() && (self.is("inlineStr") || !piece.trim().is_empty())
    }

    pub(super) fn end(&mut self) {
        self.in_text = false;
    }
}

/// What the rewriting of the Sheets gathers for the parts written after them,
/// and what it takes from the file.
#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts on the parts"
)]
pub(super) struct Writing {
    pub(super) formats: CellFormats,
    pub(super) strings: Strings,
    pub(super) fonts: Option<RichFonts>,
    /// The Styles given to the Editor, if there are any.
    pub(super) registry: Option<StyleRegistry>,
    /// The ranges that take a Style or lose it, in the order given.
    pub(super) styles: Vec<StyleEdit>,
    /// A Value or a Formula changes: every Cached Result goes (spec §9.6).
    pub(super) recalculate: bool,
    /// The Workbook opens on a new Sheet, and the tab of no other is selected.
    pub(super) deselect: bool,
    /// The saved Workbook has a Formula, new or met in a part.
    pub(super) formulas: bool,
    /// A new Formula has a `LET` or a `LAMBDA`.
    pub(super) calc_features: bool,
    /// The `cm` of the Cells of the new dynamic arrays.
    pub(super) dynamic: u32,
    /// The rows added to each Sheet, by its index.
    pub(super) added: BTreeMap<usize, PlacedRows>,
    /// The tables of the changed Sheets, which the added rows grow.
    pub(super) tables: Vec<Table>,
    /// The new column widths of each Sheet, by its index.
    pub(super) widths: BTreeMap<usize, WidthEdit>,
    /// What changes in the merges of each Sheet, by its index.
    pub(super) merges: BTreeMap<usize, MergeEdit>,
    /// The new names of the Sheets, for the Formulas of the added rows.
    pub(super) renames: Renames,
}

/// The start tag of a Cell with a type or value metadata, as it stays and
/// without them, held until its first child says whether it has a Formula.
struct Held {
    kept: Vec<u8>,
    stale: Vec<u8>,
}

/// Whether the part of a Sheet read by `xml` has a Formula, if they count, or
/// its tab is selected, if that has to change.
pub(super) fn has_any<B: BufRead>(
    mut xml: XmlReader<B>,
    formulas: bool,
    selected: bool,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let found = loop {
        match xml.next(budget)? {
            XmlEvent::Start(element)
                if formulas && element.is(MAIN_NS, "f")
                    || selected && unselected(&element)?.is_some() =>
            {
                break true;
            }
            XmlEvent::Eof => break false,
            _ => {}
        }
    };
    xml.release(budget);
    Ok(found)
}

/// The start tag of `element` without `tabSelected`, if it is the
/// `<sheetView>` ([ECMA-376-1] §18.3.1.87) of a tab selected in the first
/// window. Excel opens the Sheets selected in it, besides the active one, as a
/// group, and what the user types goes to all of them.
fn unselected(element: &Element<'_>) -> Result<Option<String>> {
    if !element.is(MAIN_NS, "sheetView") {
        return Ok(None);
    }
    let window = element.attribute(None, "workbookViewId")?;
    let selected = element.attribute(None, "tabSelected")?;
    // One that cannot be read counts as true, and goes.
    let selected = selected.is_some_and(|text| xsd_boolean(&text) != Some(false));
    if !selected || window.is_some_and(|window| window.trim().parse() != Ok(0)) {
        return Ok(None);
    }
    let mut tag = element.start_tag(&["tabSelected"], &[])?;
    if element.is_self_closing() {
        tag.insert(tag.len() - 1, '/');
    }
    Ok(Some(tag))
}

/// Writes to the entry `name` of `zip` the part read by `xml`, of a Sheet that
/// is not a worksheet, whose tab is no more selected.
pub(super) fn deselect<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut out = Part::start(zip, name)?;
    loop {
        let (tag, end) = match xml.next(budget)? {
            XmlEvent::Start(element) => (unselected(&element)?, false),
            event => (None, matches!(event, XmlEvent::Eof)),
        };
        match tag {
            Some(tag) => out.write(tag.as_bytes())?,
            None => out.write(xml.raw())?,
        }
        if end {
            break;
        }
    }
    xml.release(budget);
    out.finish()
}

impl Writing {
    /// The cell format of a Cell that had `own`, after `patch` and with the
    /// date of `change`.
    fn format(
        &mut self,
        own: usize,
        patch: Option<Patch>,
        change: Option<&Change>,
        budget: &mut MemoryBudget,
    ) -> Result<usize> {
        let date = change.and_then(|change| change.date_format);
        self.formats
            .index(own, patch, date, self.registry.as_ref(), budget)
    }
}

/// The changed Cells by Sheet, row and column.
pub(super) type Changes = BTreeMap<(usize, u32, u32), Change>;

/// Estimated bytes of one changed Cell in the map of the changes and in that
/// of the cell formats it may add.
pub(super) const CHANGE_ESTIMATE: usize = 2 * size_of::<((usize, u32, u32), Change)>();

/// The changes of one Sheet while its part is written: each is taken out at
/// its Cell, or makes a new one if the part has passed its place.
struct SheetChanges<'a> {
    index: usize,
    changes: &'a mut Changes,
    writing: &'a mut Writing,
    /// The Styles that the Cells take.
    styles: RowStyles,
    /// The rows added at the end, which join `changes` one at a time.
    added: Option<PlacedRows>,
    /// The first and last row and column of the Cells that the changes may
    /// make.
    bounds: Option<[u32; 4]>,
    /// The first row that the part has not passed, and the first column in
    /// the current one.
    next: (u32, u32),
    /// The prefix of `sheetData`, which the new elements take.
    prefix: String,
    /// The column Styles of `<cols>`: the last column and the cell format by
    /// the first, 0-based.
    columns: BTreeMap<u32, (u32, usize)>,
    /// The cell format of the current row, if it has one.
    row_style: Option<usize>,
    arrays: Arrays,
    new_arrays: NewArrays,
    merges: Option<MergeEdit>,
}

impl<'a> SheetChanges<'a> {
    fn new(index: usize, changes: &'a mut Changes, writing: &'a mut Writing) -> Self {
        let values = changes
            .range((index, 0, 0)..(index + 1, 0, 0))
            .filter(|(_, change)| change.creates())
            .map(|(&(_, row, column), _)| [row, column, row, column]);
        let added = writing.added.remove(&index);
        Self {
            index,
            bounds: values
                .chain(edit_styles::bounds(&writing.styles, index))
                .chain(added.as_ref().and_then(|added| added.bounds))
                .reduce(union),
            added,
            styles: RowStyles::new(&writing.styles, index),
            merges: writing.merges.remove(&index),
            changes,
            writing,
            next: (0, 0),
            prefix: String::new(),
            columns: BTreeMap::new(),
            row_style: None,
            arrays: Arrays::default(),
            new_arrays: NewArrays::default(),
        }
    }

    /// Takes the array of `change`, that of the Cell at `row` and `column`,
    /// and says whether the range of another new one empties the Cell.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a change of such a Cell, an array that
    /// shares a Cell with another, or a new merge that cannot be over them.
    fn new_array(
        &mut self,
        sheet: &str,
        (row, column): (u32, u32),
        change: Option<&Change>,
    ) -> Result<bool> {
        let range = self.new_arrays.at(row, column);
        if let Some(range) = range.filter(|_| change.is_some()) {
            return Err(in_new_array(range, sheet, row, column));
        }
        self.new_arrays.take(change, &self.arrays, sheet)?;
        if let (Some(merges), Some(change)) = (&mut self.merges, change) {
            merges.check(change, sheet, (row, column))?;
        }
        Ok(range.is_some())
    }

    /// What the edits of the Styles and `change` do to the Style of the Cell
    /// of the current row at `column`.
    fn patch(
        &mut self,
        column: u32,
        change: Option<&Change>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Patch>> {
        let patch = self.styles.at(column);
        match change.and_then(|change| change.style) {
            Some(style) => Patch::with(patch, style, &mut self.writing.registry, budget).map(Some),
            None => Ok(patch),
        }
    }

    /// The Cells of row `row`, the current one, that are made if the part does
    /// not have them: the first and last column of each run.
    fn made(&self, row: u32) -> impl Iterator<Item = (u32, u32)> {
        self.changes
            .range((self.index, row, 0)..=(self.index, row, u32::MAX))
            .filter(|(_, change)| change.creates())
            .map(|(key, _)| (key.2, key.2))
            .chain(self.styles.made(0))
    }

    /// Writes the new Cells of row `row`, the current one, before the column
    /// `end`; an Empty one without a Style is not made.
    fn cells<W: Write>(
        &mut self,
        out: &mut Part<'_, W>,
        sheet: &str,
        row: u32,
        end: u32,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        loop {
            let from = self.next.1;
            let changed = self.changes.range((self.index, row, from)..);
            let changed = changed.map(|(key, _)| *key).next();
            let changed = changed.filter(|key| (key.0, key.1) == (self.index, row));
            let styled = self.styles.made(from).next();
            let column = changed.map(|key| key.2).into_iter();
            let column = column.chain(styled.map(|(first, _)| first)).min();
            let Some(column) = column.filter(|column| *column < end) else {
                return Ok(());
            };
            self.next.1 = column + 1;
            let change = self.changes.remove(&(self.index, row, column));
            if let Some(array) = self.arrays.at(row, column)
                && !array.replaced
                && change.is_some()
            {
                return Err(array.refused(sheet, row, column));
            }
            self.new_array(sheet, (row, column), change.as_ref())?;
            let at = |error: Error| error.with_location(location(sheet, row, column));
            let patch = self.patch(column, change.as_ref(), budget).map_err(at)?;
            if !change.as_ref().is_some_and(Change::creates) && !patch.is_some_and(|p| p.creates) {
                continue;
            }
            // Spec §9.6 (user decision, D9).
            let own = self.row_style.unwrap_or_else(|| {
                self.columns
                    .range(..=column)
                    .next_back()
                    .filter(|(_, (last, _))| column <= *last)
                    .map_or(0, |(_, &(_, style))| style)
            });
            let style = self.writing.format(own, patch, change.as_ref(), budget);
            let style = style.map_err(at)?;
            let p = &self.prefix;
            let (kind, inner) = match &change {
                Some(change) => change
                    .parts(p, own, patch, self.writing, budget)
                    .map_err(at)?,
                None => (None, String::new()),
            };
            let mut cell = format!("<{p}c r=\"{}\"", reference(row, column));
            if style != 0 {
                cell.extend([" s=\"", &style.to_string(), "\""]);
            }
            if change.as_ref().is_some_and(Change::is_dynamic) {
                cell.extend([" cm=\"", &self.writing.dynamic.to_string(), "\""]);
            }
            if let Some(kind) = kind {
                cell.extend([" t=\"", kind, "\""]);
            }
            if inner.is_empty() {
                cell.push_str("/>");
            } else {
                cell.extend([">", &inner, "</", p, "c>"]);
            }
            out.write(cell.as_bytes())?;
        }
    }

    /// Writes the new rows before `end`.
    fn rows<W: Write>(
        &mut self,
        out: &mut Part<'_, W>,
        sheet: &str,
        end: u32,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.row_style = None;
        loop {
            let from = self.next.0;
            let changed = self.changes.range((self.index, from, 0)..);
            let changed = changed.map(|(key, _)| *key).next();
            let changed = changed.filter(|key| key.0 == self.index);
            let row = changed.map(|key| key.1).into_iter();
            let row = row.chain(self.styles.next_row(from));
            let row = row.chain(self.added.as_ref().and_then(PlacedRows::next));
            let Some(row) = row.min().filter(|row| *row < end) else {
                return Ok(());
            };
            self.start_row(sheet, row, budget)?;
            let made = self.made(row).next().is_some();
            if made {
                let tag = format!("<{}row r=\"{}\">", self.prefix, u64::from(row) + 1);
                out.write(tag.as_bytes())?;
            }
            self.cells(out, sheet, row, u32::MAX, budget)?;
            if made {
                out.write(format!("</{}row>", self.prefix).as_bytes())?;
            }
        }
    }

    /// Goes to the row `row`.
    fn start_row(&mut self, sheet: &str, row: u32, budget: &mut MemoryBudget) -> Result<()> {
        self.next = (row.saturating_add(1), 0);
        if let Some(added) = &mut self.added {
            let Writing {
                tables, renames, ..
            } = &mut *self.writing;
            let sheet = (self.index, sheet);
            added.take(row, sheet, self.changes, (tables, renames), budget)?;
        }
        if let Some(merges) = &mut self.merges {
            merges.start_row(row, budget)?;
        }
        self.styles.advance(row, &mut self.writing.registry, budget)
    }
}

/// The smallest range that holds both, as first row and column, last row and
/// column.
pub(super) fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// The `ref` of `<dimension>` that also holds `new`, if `old` does not; one
/// that cannot be read is left as it is.
fn wider(old: &str, new: [u32; 4]) -> Option<String> {
    let (first, last) = old.split_once(':').unwrap_or((old, old));
    let (first, last) = (parse_reference(first)?, parse_reference(last)?);
    let old = [first.0, first.1, last.0, last.1];
    let both = union(old, new);
    let [top, left, bottom, right] = both;
    (both != old).then(|| format!("{}:{}", reference(top, left), reference(bottom, right)))
}

/// Whether one of the `spans` of a row ([ECMA-376-1] §18.3.1.73) holds the
/// columns from `first` to `last`.
fn spanned(spans: &str, (first, last): (u32, u32)) -> bool {
    spans.split_whitespace().any(|span| {
        span.split_once(':').is_some_and(|(from, to)| {
            from.parse().is_ok_and(|from: u32| from <= first + 1)
                && to.parse().is_ok_and(|to: u32| last < to)
        })
    })
}

/// The output of a part, gathered into chunks.
pub(super) struct Part<'z, W: Write> {
    zip: &'z mut ZipArchive<W>,
    buffer: Vec<u8>,
}

impl<'z, W: Write> Part<'z, W> {
    /// Opens the entry `name`.
    pub(super) fn start(zip: &'z mut ZipArchive<W>, name: &str) -> Result<Self> {
        zip.start_entry(name)?;
        Ok(Self {
            zip,
            buffer: Vec::with_capacity(CHUNK),
        })
    }

    pub(super) fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if self.buffer.len() + bytes.len() > CHUNK {
            self.zip.write(&self.buffer)?;
            self.buffer.clear();
        }
        // An event over a chunk, which the reader already counts, is not
        // copied again.
        if bytes.len() > CHUNK {
            return self.zip.write(bytes);
        }
        self.buffer.extend_from_slice(bytes);
        Ok(())
    }

    pub(super) fn finish(self) -> Result<()> {
        self.zip.write(&self.buffer)
    }
}

/// The elements that may be between `sheetData` and `mergeCells`
/// ([ECMA-376-1] §18.3.1.99).
const BEFORE_MERGES: [&str; 8] = [
    "sheetCalcPr",
    "sheetProtection",
    "protectedRanges",
    "scenarios",
    "autoFilter",
    "sortState",
    "dataConsolidate",
    "customSheetViews",
];

/// Writes to the entry `name` of `zip` the Worksheet part read by `xml`, of
/// the Sheet `sheet` at `index`, with its Cells among `changes`, which it
/// takes out, making the rows and Cells that the part does not have.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read or has no
/// `sheetData` for a new Cell, width or merge, [`ErrorKind::EditRefused`] for a
/// change that a range of the Sheet cannot take, or a new merge that the Sheet
/// cannot, [`ErrorKind::LimitExceeded`],
/// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`] as writing.
#[expect(
    clippy::too_many_lines,
    reason = "one loop over the elements of the part reads best whole"
)]
pub(super) fn sheet<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    (index, sheet): (usize, &str),
    changes: &mut Changes,
    writing: &mut Writing,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut out = Part::start(zip, name)?;
    let mut charge = Charge::default();
    // The changed Cells, which `<mergeCells>`, after them, may cover.
    let cells = || changes.range((index, 0, 0)..(index + 1, 0, 0));
    let mut written = Vec::new();
    charge.reserve(&mut written, cells().count(), budget)?;
    written.extend(cells().map(|(&(_, row, column), _)| (row, column)));
    // And the new arrays, which it may touch.
    let mut arrays = Vec::new();
    for (_, range) in cells().filter_map(|(_, change)| change.array) {
        charge.push(&mut arrays, range, budget)?;
    }
    let mut new = SheetChanges::new(index, changes, writing);
    let mut depth = 0_usize;
    let mut has_data = false;
    let (mut in_cols, mut in_data, mut in_row) = (false, false, false);
    let mut in_merges = false;
    let (mut last_row, mut last_column) = (None::<u32>, None::<u32>);
    // The end tags of an empty `sheetData` and `row` that take new elements.
    let (mut data_end, mut row_end) = (None::<String>, None::<String>);
    // The end tag of the changed Cell being read, and whether its element
    // being read is the old Value.
    let mut cell: Option<String> = None;
    let mut dropped = false;
    // The Cell being read, if its Value is in the Shared Strings Table.
    let mut shared: Option<SharedCell> = None;
    let mut groups = Shared::default();
    let mut held: Option<Held> = None;
    // The Cached Result of the Cell being read goes.
    let mut outdated = false;
    let mut widths = new.writing.widths.remove(&index);
    // The Cell being read, if no change reaches it and a new merge hides it.
    let mut covered: Option<(CellRange, Content)> = None;
    // The depth of the `<cols>`, `<col>` or `<mergeCell>` being read that
    // goes, with all it has.
    let mut skipped = None::<usize>;
    loop {
        let event = xml.next(budget)?;
        if skipped.is_some() && !matches!(event, XmlEvent::Eof) {
            match event {
                XmlEvent::Start(_) => depth += 1,
                XmlEvent::End => {
                    skipped = skipped.filter(|&skipped| skipped != depth);
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            continue;
        }
        match event {
            XmlEvent::Start(element) => {
                depth += 1;
                let mut new_tag = None;
                let empty = element.is_self_closing();
                if depth == 2 {
                    in_cols = element.is(MAIN_NS, "cols");
                    in_data = element.is(MAIN_NS, "sheetData");
                    in_merges = element.is(MAIN_NS, "mergeCells");
                    if let Some(widths) = &mut widths {
                        let prefix = |name| element.name().strip_suffix(name).unwrap_or_default();
                        if in_cols && has_data {
                            return Err(broken("the column widths come after the rows")
                                .with_location(Location::default().with_sheet(sheet)));
                        } else if in_cols {
                            let (before, kept) = widths.start_cols(prefix("cols"));
                            out.write(before.as_bytes())?;
                            if !kept {
                                skipped = Some(depth);
                                continue;
                            }
                        } else if in_data {
                            out.write(widths.before_data(prefix("sheetData")).as_bytes())?;
                        } else if element.is(MAIN_NS, "sheetFormatPr") {
                            new_tag = widths.format(&element)?;
                        }
                    }
                    if let Some(merges) = &mut new.merges {
                        if in_merges {
                            merges.start(&element)?;
                            continue;
                        }
                        let before = || BEFORE_MERGES.iter().any(|name| element.is(MAIN_NS, name));
                        if has_data && !before() {
                            merges.insert(&mut out, &new.prefix)?;
                        }
                    }
                    if element.is(MAIN_NS, "dimension") {
                        let old = element.attribute(None, "ref")?;
                        let wider = new.bounds.zip(old).and_then(|(b, old)| wider(&old, b));
                        if let Some(wider) = wider {
                            let mut tag = element.start_tag(&[], &[("ref", &wider)])?;
                            if empty {
                                tag.insert(tag.len() - 1, '/');
                            }
                            new_tag = Some(tag);
                        }
                    } else if in_data {
                        has_data = true;
                        let prefix = element.name().strip_suffix("sheetData");
                        prefix.unwrap_or_default().clone_into(&mut new.prefix);
                        if empty && new.bounds.is_some() {
                            data_end = Some(format!("</{}>", element.name()));
                            new_tag = Some(element.start_tag(&[], &[])?);
                        }
                    }
                } else if depth == 3 && in_merges {
                    if element.is(MAIN_NS, "mergeCell")
                        && (new.merges.is_some() || !written.is_empty())
                    {
                        let range = merge_range(&element, sheet)?;
                        let kept = match (&new.merges, range) {
                            (Some(merges), Some(range)) => merges.keeps(range, sheet)?,
                            (Some(merges), None) => merges.keeps_cell(&element)?,
                            (None, _) => true,
                        };
                        if !kept {
                            skipped = Some(depth);
                            continue;
                        }
                        if let Some(range) = range {
                            check_covered(&written, range, sheet)?;
                            check_merged(&arrays, range, sheet)?;
                        }
                    }
                    if let Some(merges) = &mut new.merges {
                        merges.open(&mut out)?;
                    }
                } else if depth == 3 && new.writing.deselect && element.is(MAIN_NS, "sheetView") {
                    new_tag = unselected(&element)?;
                } else if depth == 3 && in_cols && element.is(MAIN_NS, "col") {
                    let at = || Location::default().with_sheet(sheet);
                    new.writing.formats.note(&element, "style", at)?;
                    // As the Reader, which does not read `style`: one that
                    // cannot be read counts as not given.
                    let number = |name| {
                        let text = element.attribute(None, name).ok().flatten()?;
                        text.trim().parse::<u32>().ok()
                    };
                    let (min, max) = (number("min"), number("max"));
                    let style = number("style").and_then(|style| usize::try_from(style).ok());
                    if let (Some(min @ 1..), Some(max), Some(style)) = (min, max, style) {
                        charge.add(budget, size_of::<(u32, u32, usize)>() * 2)?;
                        new.columns.entry(min - 1).or_insert((max - 1, style));
                    }
                    if let Some(widths) = &mut widths {
                        let (cols, kept) = widths.col(&element)?;
                        out.write(cols.as_bytes())?;
                        if !kept {
                            skipped = Some(depth);
                            continue;
                        }
                    }
                } else if depth == 3 && in_data && element.is(MAIN_NS, "row") {
                    let row = row_number(&element, last_row, name)?;
                    (last_row, last_column, in_row) = (Some(row), None, true);
                    new.rows(&mut out, sheet, row, budget)?;
                    new.start_row(sheet, row, budget)?;
                    let at = || Location::default().with_sheet(sheet).with_row(row);
                    new.writing.formats.note(&element, "s", at)?;
                    let attribute = |name| element.attribute(None, name).ok().flatten();
                    let custom = attribute("customFormat").and_then(|c| xsd_boolean(&c));
                    new.row_style = (custom == Some(true))
                        .then(|| attribute("s").map_or(Some(0), |s| s.trim().parse().ok()))
                        .flatten();
                    let outside = attribute("spans")
                        .is_some_and(|spans| new.made(row).any(|run| !spanned(&spans, run)));
                    let expands = empty && new.made(row).next().is_some();
                    if expands {
                        row_end = Some(format!("</{}>", element.name()));
                    }
                    // A column outside `spans` is a new Cell, so an empty row
                    // with one is written open.
                    if outside || expands {
                        let drop: &[&str] = if outside { &["spans"] } else { &[] };
                        new_tag = Some(element.start_tag(drop, &[])?);
                    }
                } else if depth == 4 && in_row && element.is(MAIN_NS, "c") {
                    let row = last_row.unwrap_or(0);
                    let column = cell_column(&element, row, last_column, name)?;
                    last_column = Some(column);
                    new.cells(&mut out, sheet, row, column, budget)?;
                    new.next.1 = column.saturating_add(1);
                    let mut edit = new.changes.remove(&(index, row, column));
                    // Spec §9.6: the other Cells of a replaced array are
                    // emptied, and those of one that stays do not change.
                    let array = new.arrays.at(row, column);
                    if new.new_array(sheet, (row, column), edit.as_ref())? {
                        edit = Some(Change::empty());
                    }
                    // Its first Cell has the `<f>`; the others only the results.
                    outdated = new.writing.recalculate && array.is_some();
                    if let Some(array) = array {
                        if array.replaced {
                            edit.get_or_insert_with(Change::empty);
                        } else if edit.is_some() {
                            return Err(array.refused(sheet, row, column));
                        }
                    }
                    if edit.is_none()
                        && let Some(merges) = &mut new.merges
                        && let Some(range) = merges.cover(row, column)
                    {
                        covered = Some((range, Content::of(&element)?));
                    }
                    let at = |error: Error| error.with_location(location(sheet, row, column));
                    let patch = new.patch(column, edit.as_ref(), budget).map_err(at)?;
                    shared = SharedCell::of(&element, edit.is_some())?;
                    let needs = patch.is_some() || edit.as_ref().is_some_and(Change::needs_style);
                    let own: usize = match element.attribute(None, "s")? {
                        Some(s) if needs && !s.trim().is_empty() => s
                            .trim()
                            .parse()
                            .map_err(|_| at(broken(&format!("the Style {s:?} cannot be read"))))?,
                        _ => 0,
                    };
                    let style = if needs {
                        new.writing
                            .format(own, patch, edit.as_ref(), budget)
                            .map_err(at)?
                    } else {
                        own
                    };
                    if style == own {
                        let at = || location(sheet, row, column);
                        new.writing.formats.note(&element, "s", at)?;
                    }
                    let given = style.to_string();
                    // The default Style is that of a Cell without one.
                    let (dropped, given): (&[_], _) = match (style == own, style) {
                        (true, _) => (&[], None),
                        (_, 0) => (&["s"], None),
                        _ => (&[], Some(("s", given.as_str()))),
                    };
                    let typed = new.writing.recalculate
                        && edit.is_none()
                        && (element.attribute(None, "t")?.is_some()
                            || element.attribute(None, "vm")?.is_some());
                    if let Some(edit) = edit {
                        // The prefix of the Cell is that of its `<f>` and `<v>`.
                        let prefix = element.name().strip_suffix('c').unwrap_or_default();
                        let (kind, inner) = edit
                            .parts(prefix, own, patch, new.writing, budget)
                            .map_err(at)?;
                        let cm = new.writing.dynamic.to_string();
                        let cm = edit.is_dynamic().then_some(("cm", cm.as_str()));
                        let set = given.into_iter().chain(cm).chain(kind.map(|t| ("t", t)));
                        let set: Vec<_> = set.collect();
                        // `cm` and `vm` are of the Value that goes.
                        let dropped = [&["t", "cm", "vm"], dropped].concat();
                        let mut tag = element.start_tag(&dropped, &set)?;
                        tag.push_str(&inner);
                        cell = Some(format!("</{}>", element.name()));
                        new_tag = Some(tag);
                    } else if style != own {
                        let mut tag = element.start_tag(dropped, given.as_slice())?;
                        if empty {
                            tag.insert(tag.len() - 1, '/');
                        }
                        new_tag = Some(tag);
                    }
                    if typed {
                        let dropped = [&["t", "vm"], dropped].concat();
                        let mut tag = element.start_tag(&dropped, given.as_slice())?;
                        if empty {
                            tag.insert(tag.len() - 1, '/');
                            new_tag = Some(tag);
                        } else if outdated {
                            new_tag = Some(tag);
                        } else {
                            let kept = new_tag.take().map(String::into_bytes);
                            held = Some(Held {
                                kept: kept.unwrap_or_else(|| xml.raw().to_vec()),
                                stale: tag.into_bytes(),
                            });
                            continue;
                        }
                    }
                } else if depth == 4 && in_row {
                    // What follows the Cells of a row, such as `extLst`.
                    new.cells(&mut out, sheet, last_row.unwrap_or(0), u32::MAX, budget)?;
                } else if depth == 5 {
                    if let Some(shared) = &mut shared {
                        shared.in_v = element.is(MAIN_NS, "v");
                    }
                    let formula = in_row && element.is(MAIN_NS, "f");
                    if formula && cell.is_none() {
                        new.writing.formulas = true;
                        outdated = new.writing.recalculate;
                    }
                    if let Some(held) = held.take() {
                        out.write(if outdated { &held.stale } else { &held.kept })?;
                    }
                    if formula {
                        let at = (last_row.unwrap_or(0), last_column.unwrap_or(0));
                        let array =
                            new.arrays
                                .start(&element, cell.is_some(), &mut charge, budget)?;
                        if let Some(array) = array {
                            new.new_arrays.check(array, sheet)?;
                        }
                        if let Some(array) = array.filter(|array| !array.replaced)
                            && let Some(merges) = &new.merges
                        {
                            merges.check_array(array.range, sheet)?;
                        }
                        new_tag = groups.start(&element, at, cell.is_some(), sheet)?;
                    }
                    let own = formula && new_tag.is_some();
                    let result = element.is(MAIN_NS, "v") || element.is(MAIN_NS, "is");
                    dropped = own || cell.is_some() && (formula || result) || outdated && result;
                }
                if depth > 4
                    && let Some((range, content)) = &mut covered
                    && content.start(&element, depth == 5)
                {
                    let at = (last_row.unwrap_or(0), last_column.unwrap_or(0));
                    return Err(hidden(*range, sheet, at));
                }
                match new_tag {
                    Some(tag) => out.write(tag.as_bytes())?,
                    None if !dropped => out.write(xml.raw())?,
                    None => {}
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if closed == 5 {
                    if let Some(shared) = &mut shared {
                        shared.in_v = false;
                    }
                    let at = (last_row.unwrap_or(0), last_column.unwrap_or(0));
                    groups
                        .end(at, budget)
                        .map_err(|error| error.with_location(location(sheet, at.0, at.1)))?;
                }
                if closed == 4 {
                    covered = None;
                } else if let Some((_, content)) = &mut covered {
                    content.end();
                }
                // A Cell without children.
                if closed == 4
                    && let Some(held) = held.take()
                {
                    out.write(&held.kept)?;
                }
                if closed == 4
                    && let Some(shared) = shared.take()
                {
                    let at = || location(sheet, last_row.unwrap_or(0), last_column.unwrap_or(0));
                    shared.end(&mut new.writing.strings, at, budget)?;
                }
                match closed {
                    1 if has_data => {
                        if let Some(merges) = &mut new.merges {
                            merges.insert(&mut out, &new.prefix)?;
                        }
                    }
                    2 => {
                        if std::mem::take(&mut in_merges)
                            && let Some(merges) = &mut new.merges
                        {
                            merges.end(&mut out)?;
                            continue;
                        }
                        if std::mem::take(&mut in_cols)
                            && let Some(widths) = &mut widths
                        {
                            out.write(widths.end_cols().as_bytes())?;
                        }
                        if std::mem::take(&mut in_data) {
                            new.rows(&mut out, sheet, u32::MAX, budget)?;
                            if let Some(end) = data_end.take() {
                                out.write(end.as_bytes())?;
                            }
                        }
                    }
                    3 => {
                        if std::mem::take(&mut in_row) {
                            new.cells(&mut out, sheet, last_row.unwrap_or(0), u32::MAX, budget)?;
                            if let Some(end) = row_end.take() {
                                out.write(end.as_bytes())?;
                            }
                        }
                    }
                    4 => {
                        if let Some(end) = cell.take() {
                            // The `End` of an empty element has no text.
                            out.write(end.as_bytes())?;
                            continue;
                        }
                    }
                    _ => {}
                }
                if !dropped {
                    out.write(xml.raw())?;
                }
                dropped &= closed > 5;
            }
            XmlEvent::Eof => {
                out.write(xml.raw())?;
                break;
            }
            // The text between the children of a changed Cell goes: it is
            // only space.
            XmlEvent::Text(piece) => {
                if let Some(shared) = &mut shared {
                    shared.text(&piece, budget)?;
                }
                groups.text(&piece, budget)?;
                if let Some((range, content)) = &covered
                    && content.text(&piece)
                {
                    let at = (last_row.unwrap_or(0), last_column.unwrap_or(0));
                    return Err(hidden(*range, sheet, at));
                }
                drop(piece);
                if new.merges.as_ref().is_some_and(MergeEdit::holds_tag) {
                    // Only space, before the first merge that stays.
                } else if let Some(held) = &mut held {
                    held.kept.extend_from_slice(xml.raw());
                    held.stale.extend_from_slice(xml.raw());
                } else if !(dropped || depth == 4 && cell.is_some()) {
                    out.write(xml.raw())?;
                }
            }
            XmlEvent::Other => {
                if new.merges.as_ref().is_some_and(MergeEdit::holds_tag) {
                    // A comment before the first merge that stays.
                } else if let Some(held) = &mut held {
                    held.kept.extend_from_slice(xml.raw());
                    held.stale.extend_from_slice(xml.raw());
                } else if !(dropped || depth == 4 && cell.is_some()) {
                    out.write(xml.raw())?;
                }
            }
        }
    }
    if (new.bounds.is_some() || widths.is_some() || new.merges.is_some()) && !has_data {
        return Err(corrupt(name, "the part has no sheetData"));
    }
    if let Some(added) = &mut new.added {
        added.release(budget);
    }
    charge.clear(budget);
    groups.release(budget);
    xml.release(budget);
    out.finish()
}

/// The Cell of an error.
pub(super) fn location(sheet: &str, row: u32, column: u32) -> Location {
    let location = Location::default().with_sheet(sheet).with_row(row);
    match u16::try_from(column) {
        Ok(column) => location.with_column(column),
        Err(_) => location,
    }
}

/// The reference of a Cell, such as `B3`.
pub(crate) fn reference(row: u32, column: u32) -> String {
    let column = u16::try_from(column).map_or_else(|_| String::new(), column_name);
    format!("{column}{}", u64::from(row) + 1)
}
