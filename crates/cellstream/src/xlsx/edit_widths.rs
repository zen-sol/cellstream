//! The column widths that an Editor changes in a Worksheet part (spec §5.4,
//! §9.6): a first pass over what comes before the rows plans them, and the
//! one that writes the part follows the plan.

use std::collections::BTreeMap;
use std::io::BufRead;
use std::iter::Peekable;
use std::vec::IntoIter;

use super::broken;
use super::package::{MAIN_NS, push_col, push_sheet_format, width_text};
use super::sheet::{col_span, default_width};
use crate::columns::{DigitWidth, check_new_widths};
use crate::grid::Grid;
use crate::memory::{Charge, MemoryBudget};
use crate::moves::Move;
use crate::reader::WidthRange;
use crate::xml_reader::{Element, XmlEvent, XmlReader, xsd_boolean};
use crate::{Location, Result};

/// Estimated bytes of one column in [`NewWidths`], also while it is planned.
pub(crate) const WIDTH_ESTIMATE: usize = 4 * size_of::<(u16, Option<f64>)>();

/// The standard default width, in characters: as giving none (spec §5.4).
const STANDARD: f64 = 8.43;

/// The widths given for a Sheet, in characters.
#[derive(Debug, Default)]
pub(crate) struct NewWidths {
    /// Those of the columns, `None` for the default one.
    pub(crate) columns: BTreeMap<u16, Option<f64>>,
    /// The default one, if it changes.
    pub(crate) default: Option<f64>,
}

impl NewWidths {
    /// Changes the default width, `None` for the standard one.
    pub(crate) fn set_default(&mut self, width: Option<f64>) {
        self.default = Some(width.unwrap_or(STANDARD));
    }

    /// The widths that the columns inserted by `change` take from the one before
    /// them. A hidden one gives nothing, as in Excel.
    pub(crate) fn inserted(&self, change: Move) -> impl Iterator<Item = (u16, Option<f64>)> {
        let before = change.at.checked_sub(1).filter(|_| change.inserts);
        let before = before.and_then(|before| u16::try_from(before).ok());
        let width = before.and_then(|before| self.columns.get(&before).copied());
        let width = width.filter(|width| width.is_none_or(|width| width > 0.0));
        let new = change.at..change.at + change.count;
        let new = new.filter_map(|column| u16::try_from(column).ok());
        width
            .into_iter()
            .flat_map(move |width| new.clone().map(move |column| (column, width)))
    }

    /// Makes `change`, of columns.
    pub(crate) fn move_columns(&mut self, change: Move) {
        let new: Vec<_> = self.inserted(change).collect();
        let columns = std::mem::take(&mut self.columns).into_iter();
        let moved = columns.filter_map(|(column, width)| {
            let column = change.place(column.into())?;
            Some((u16::try_from(column).ok()?, width))
        });
        self.columns = moved.chain(new).collect();
    }
}

/// Gives `widths` to the Sheet `sheet`, of `grid`, whose errors are at `at`,
/// in `all`; with an error no column changes. `charge` counts them.
///
/// # Errors
///
/// Those of `check_new_widths`, and
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded).
pub(crate) fn give_widths(
    all: &mut BTreeMap<usize, NewWidths>,
    (sheet, at): (usize, Location),
    (widths, grid): (&[(u16, Option<f64>)], Grid),
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    check_new_widths(widths.iter().copied(), grid).map_err(|error| {
        let column = error.location().column();
        error.with_location(column.map_or(at.clone(), |column| at.clone().with_column(column)))
    })?;
    if widths.is_empty() {
        return Ok(());
    }
    let old = all.get(&sheet);
    let is_new = |column| !old.is_some_and(|old| old.columns.contains_key(column));
    let new = widths.iter().filter(|(column, _)| is_new(column)).count();
    charge
        .add(budget, new * WIDTH_ESTIMATE)
        .map_err(|error| error.with_location(at))?;
    let given = all.entry(sheet).or_default();
    given.columns.extend(widths.iter().copied());
    Ok(())
}

/// The width of a column of the part after the changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Width {
    /// As it is.
    Kept,
    /// The default one of the Sheet.
    Default,
    /// Its own, in pixels.
    Own(u16),
}

/// A `<col>` of the part, or a `ColInfo` of an xls.
pub(crate) struct Col {
    /// Its first and last column, from 1.
    pub(crate) min: u32,
    pub(crate) max: u32,
    /// The `<cols>` that it is in.
    pub(crate) block: usize,
    /// It says only a width.
    pub(crate) bare: bool,
    /// It takes the new default width.
    pub(crate) follows: bool,
}

/// What to write for a part of the [`Col`] at `col`.
pub(crate) struct Piece {
    pub(crate) col: usize,
    pub(crate) min: u32,
    pub(crate) max: u32,
    pub(crate) width: Width,
    /// It is all of that one.
    pub(crate) whole: bool,
}

/// Divides `cols`, whose errors are at `at`, around the columns of `given`,
/// with `default` pixels for the others: the pieces, by column, and the widths
/// of the columns that none of them has; `charge` counts the pieces.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for two over the same
/// column, and
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded).
pub(crate) fn divide(
    cols: &[Col],
    mut given: BTreeMap<u16, Option<f64>>,
    (default, digit): (u16, DigitWidth),
    at: &Location,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<(Vec<Piece>, Vec<WidthRange>)> {
    check_overlaps(cols, at, charge, budget)?;
    // Spec §5.4: a column as wide as the default has no width of its own.
    let width = |given: Option<f64>| match given.map(|width| digit.pixels(width)) {
        Some(pixels) if pixels != default => Width::Own(pixels),
        _ => Width::Default,
    };
    let mut pieces: Vec<Piece> = Vec::new();
    for (index, col) in cols.iter().enumerate() {
        // One with `min` past `max` is ignored (spec §9.1), and stays.
        if col.min > col.max {
            let piece = col.piece(index, (col.min, col.max), Width::Kept);
            charge.push(&mut pieces, piece, budget)?;
        }
        let mut from = Some(col.min);
        while let Some(first) = from.filter(|&from| from <= col.max) {
            let column = u16::try_from(first - 1).unwrap_or(u16::MAX);
            let next = given.range(column..).next();
            let next = next.map(|(&next, &given)| (u32::from(next) + 1, given));
            let (last, width) = match next {
                Some((next, given)) if next == first => (first, width(given)),
                Some((next, _)) => (col.max.min(next - 1), col.rest()),
                None => (col.max, col.rest()),
            };
            if next.is_some_and(|(next, _)| next == first) {
                given.remove(&column);
            }
            from = last.checked_add(1);
            match pieces.last_mut() {
                Some(Piece {
                    col, max, width: w, ..
                }) if (*col, *w, *max) == (index, width, first - 1) => *max = last,
                // Without a width and with nothing else it is not needed.
                _ if width == Width::Default && col.bare => {}
                _ => {
                    let piece = col.piece(index, (first, last), width);
                    charge.push(&mut pieces, piece, budget)?;
                }
            }
        }
    }
    let new = given.into_iter();
    let new: Vec<_> = new.filter_map(|(at, width)| Some((at, width?))).collect();
    Ok((pieces, digit.runs(&new, default)))
}

/// A `<cols>` of the part.
struct Block {
    /// The index of its first `<col>`.
    first: usize,
    /// It still has one after the changes: Excel refuses an empty one
    /// (`generation-log-column-elements.json`).
    kept: bool,
}

/// The attributes of `<col>` ([ECMA-376-1] §18.3.1.13) that go with a width.
const OF_WIDTH: [&str; 4] = ["width", "customWidth", "bestFit", "hidden"];

/// What the changes do to the head of a Worksheet part, whose elements come
/// in the order in which they were planned.
pub(super) struct WidthEdit {
    digit: DigitWidth,
    /// The pixels of the default width after the changes.
    default: u16,
    /// The default width changes, and is still to be written.
    new_default: bool,
    has_format: bool,
    blocks: Vec<Block>,
    /// By `<col>` and column.
    pieces: Vec<Piece>,
    /// The widths of the columns that no `<col>` has.
    new: Peekable<IntoIter<WidthRange>>,
    /// The next `<cols>`, `<col>` and piece.
    next: (usize, usize, usize),
    /// The prefix of the last `<cols>`.
    prefix: String,
}

impl WidthEdit {
    /// Plans the changes `given` to the Worksheet part read by `xml`, of the
    /// Sheet of `at`, in digits of `digit`; `charge` counts the plan.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a `<col>` without
    /// its columns or over those of another one, and
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if the plan does not fit.
    pub(super) fn plan<B: BufRead>(
        mut xml: XmlReader<B>,
        given: NewWidths,
        digit: DigitWidth,
        at: &Location,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let new_default = given.default.map(|width| digit.pixels(width));
        let (mut cols, mut blocks) = (Vec::new(), Vec::new());
        let (mut has_format, mut old_default) = (false, None);
        let (mut depth, mut in_cols) = (0_usize, false);
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if depth == 2 {
                        if element.is(MAIN_NS, "sheetData") {
                            break;
                        }
                        in_cols = element.is(MAIN_NS, "cols");
                        if in_cols {
                            let block = Block {
                                first: cols.len(),
                                kept: false,
                            };
                            charge.push(&mut blocks, block, budget)?;
                        }
                        // As the Reader: of two, the first counts.
                        if !has_format && element.is(MAIN_NS, "sheetFormatPr") {
                            has_format = true;
                            old_default = default_width(&element, digit);
                        }
                    } else if depth == 3 && in_cols && element.is(MAIN_NS, "col") {
                        let block = blocks.len().saturating_sub(1);
                        let col = Col::of(&element, at, block, new_default.is_some())?;
                        charge.push(&mut cols, col, budget)?;
                    }
                }
                XmlEvent::End => depth = depth.saturating_sub(1),
                XmlEvent::Eof => break,
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
        xml.release(budget);
        let default = new_default.or(old_default);
        let default = default.unwrap_or_else(|| digit.default_pixels());
        let how = (default, digit);
        let (pieces, new) = divide(&cols, given.columns, how, at, charge, budget)?;
        for piece in &pieces {
            let block = cols.get(piece.col).map(|col| col.block);
            if let Some(block) = block.and_then(|block| blocks.get_mut(block)) {
                block.kept = true;
            }
        }
        Ok(Self {
            digit,
            default,
            new_default: new_default.is_some(),
            has_format,
            blocks,
            pieces,
            new: new.into_iter().peekable(),
            next: (0, 0, 0),
            prefix: String::new(),
        })
    }

    /// The tag that takes the place of `element`, a `<sheetFormatPr>`
    /// ([ECMA-376-1] §18.3.1.81), if it changes.
    pub(super) fn format(&mut self, element: &Element<'_>) -> Result<Option<String>> {
        if !std::mem::take(&mut self.new_default) {
            return Ok(None);
        }
        let mut tag = if self.default == self.digit.default_pixels() {
            element.start_tag(&["defaultColWidth", "baseColWidth"], &[])?
        } else {
            let width = width_text(self.default, self.digit);
            element.start_tag(&[], &[("defaultColWidth", &width)])?
        };
        if element.is_self_closing() {
            tag.insert(tag.len() - 1, '/');
        }
        Ok(Some(tag))
    }

    /// Goes to the next `<cols>`, of prefix `prefix`: what comes before it,
    /// and whether it stays.
    pub(super) fn start_cols(&mut self, prefix: &str) -> (String, bool) {
        prefix.clone_into(&mut self.prefix);
        let block = self.blocks.get(self.next.0);
        let (first, kept) = block.map_or((0, true), |block| (block.first, block.kept));
        self.next.0 += 1;
        self.next.1 = first;
        (self.missing_format(prefix), kept)
    }

    /// Goes to the next `<col>`, `element`: what is written there, and whether
    /// it stays after that as it is.
    pub(super) fn col(&mut self, element: &Element<'_>) -> Result<(String, bool)> {
        let index = self.next.1;
        self.next.1 += 1;
        let mut xml = String::new();
        while let Some(piece) = self.pieces.get(self.next.2).filter(|p| p.col == index) {
            self.next.2 += 1;
            while let Some(run) = self.new.next_if(|run| u32::from(run.first) + 1 < piece.min) {
                push_col(&mut xml, &self.prefix, run, self.digit);
            }
            let (min, max) = (piece.min.to_string(), piece.max.to_string());
            let columns = [("min", &*min), ("max", &*max)];
            let pixels = match piece.width {
                Width::Kept if piece.whole => return Ok((xml, true)),
                Width::Kept => None,
                Width::Default => Some(self.default),
                Width::Own(pixels) => Some(pixels),
            };
            let mut tag = if let Some(pixels) = pixels {
                let text = width_text(pixels, self.digit);
                let hidden = (pixels == 0).then_some(("hidden", "1"));
                // Excel hides a column without a width (`column-elements`),
                // and one without `customWidth` has the default one.
                let own = (piece.width != Width::Default).then_some(("customWidth", "1"));
                let width = [("width", &*text)].into_iter().chain(hidden).chain(own);
                let set: Vec<_> = columns.into_iter().chain(width).collect();
                element.start_tag(&OF_WIDTH, &set)?
            } else {
                element.start_tag(&[], &columns)?
            };
            tag.insert(tag.len() - 1, '/');
            xml.push_str(&tag);
        }
        Ok((xml, false))
    }

    /// What goes at the end of the `<cols>` being written.
    pub(super) fn end_cols(&mut self) -> String {
        let mut later = self.blocks.iter().skip(self.next.0);
        if later.any(|block| block.kept) {
            return String::new();
        }
        let prefix = std::mem::take(&mut self.prefix);
        self.new_cols(&prefix)
    }

    /// What goes before `sheetData`, of prefix `prefix`.
    pub(super) fn before_data(&mut self, prefix: &str) -> String {
        let mut xml = self.missing_format(prefix);
        let new = self.new_cols(prefix);
        if !new.is_empty() {
            xml.extend(["<", prefix, "cols>", &new, "</", prefix, "cols>"]);
        }
        xml
    }

    /// The `<sheetFormatPr>` that the part does not have, if it takes one.
    fn missing_format(&mut self, prefix: &str) -> String {
        let mut xml = String::new();
        if !self.has_format
            && std::mem::take(&mut self.new_default)
            && self.default != self.digit.default_pixels()
        {
            push_sheet_format(&mut xml, prefix, self.default, self.digit);
        }
        xml
    }

    /// The `<col>` of the columns that are left.
    fn new_cols(&mut self, prefix: &str) -> String {
        let mut xml = String::new();
        for run in self.new.by_ref() {
            push_col(&mut xml, prefix, run, self.digit);
        }
        xml
    }
}

impl Col {
    /// `element`, a `<col>` of the `<cols>` at `block`, where the default
    /// width changes or not.
    fn of(element: &Element<'_>, at: &Location, block: usize, new_default: bool) -> Result<Self> {
        let (min, max) = col_span(element, at)?;
        let width = [&["min", "max"], &OF_WIDTH[..]].concat();
        let bare = element.start_tag(&width, &[])? == format!("<{}>", element.name());
        // One that cannot be read counts as true, and nothing changes.
        let flag = |name| -> Result<bool> {
            let text = element.attribute(None, name)?;
            Ok(text.is_some_and(|text| xsd_boolean(&text) != Some(false)))
        };
        // As Excel, which gives another default width to the columns without
        // `customWidth` (`column-elements-standard.xlsx`).
        let follows = new_default
            && element.attribute(None, "width")?.is_some()
            && !flag("customWidth")?
            && !flag("hidden")?;
        Ok(Self {
            min,
            max,
            block,
            bare,
            follows,
        })
    }

    /// The width of its columns that are not given.
    fn rest(&self) -> Width {
        if self.follows {
            Width::Default
        } else {
            Width::Kept
        }
    }

    /// The columns from `min` to `max` of it, the one at `col`.
    fn piece(&self, col: usize, (min, max): (u32, u32), width: Width) -> Piece {
        Piece {
            col,
            min,
            max,
            width,
            whole: (min, max) == (self.min, self.max),
        }
    }
}

/// Refuses two `cols` with the same column: which one counts is not known.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt).
fn check_overlaps(
    cols: &[Col],
    at: &Location,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut spans = Vec::new();
    charge.reserve(&mut spans, cols.len(), budget)?;
    spans.extend(cols.iter().map(|col| (col.min, col.max)));
    spans.retain(|(min, max)| min <= max);
    spans.sort_unstable();
    match spans.windows(2).find(|pair| pair[1].0 <= pair[0].1) {
        Some(pair) => {
            let why = format!("the columns {} to {} overlap others", pair[1].0, pair[1].1);
            Err(broken(&why).with_location(at.clone()))
        }
        None => Ok(()),
    }
}
