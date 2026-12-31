//! The conditional formats and the validations of a Sheet of an xlsx, also
//! those in its `extLst`, and its sparklines, once rows and columns move (spec
//! §9.6): each has its Cells and its Formulas together. Those of the first two
//! move by [`follow_applied`](crate::formula::follow_applied).

use super::edit_names::{XM_NS, cites_gone, refused, rename_formula, stuck};
use super::package::MAIN_NS;
use super::rewrite::reference;
use super::sheet::parse_reference;
use super::unread::X14_NS;
use super::xstring::{decode_xstring, push_xstring};
use crate::formula::{Applied, Given, MAX_FORMULA_UNITS, Unmoved, cites_moved, follow_applied};
use crate::grid::{MAX_COLUMN, MAX_ROW};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::Cited;
use crate::xml_reader::{Element, XmlEvent};
use crate::{CellRange, Error, ErrorKind, Result};

/// The attribute that tells two validations apart ([MS-XLSX] 2.6.232).
const UID: &str = "xr:uid";

/// A piece of an [`Item`].
enum What {
    /// As the part has it.
    Raw(Vec<u8>),
    /// The Cells that it applies to.
    Cells,
    /// The attribute [`UID`], which only one can have.
    Uid(String),
    /// The text `number` of the rule `rule`, and how the part has it.
    Text {
        rule: usize,
        number: usize,
        raw: Vec<u8>,
        in_attribute: bool,
    },
}

struct Piece {
    /// The rule of a conditional format that it is in.
    rule: Option<usize>,
    what: What,
}

/// The estimated bytes of a [`Piece`] in its list, which grows by doubling.
const PIECE_ESTIMATE: usize = 2 * size_of::<Piece>();

/// A rule of a conditional format, or a validation.
#[derive(Default)]
struct Rule {
    texts: Vec<String>,
    /// Each Cell is compared with all the others: it cannot be divided.
    is_whole: bool,
}

/// A text being read.
struct Open {
    is_cells: bool,
    text: String,
    raw: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A conditional format ([ECMA-376-1] §18.3.1.18), also one of `extLst`
    /// ([MS-XLSX] 2.6.36).
    Format,
    /// A validation ([ECMA-376-1] §18.3.1.32, [MS-XLSX] 2.6.37).
    Validation,
    /// A sparkline ([MS-XLSX] 2.6.9).
    Sparkline,
    /// The Cells with the dates of a group of sparklines ([MS-XLSX] 2.6.7),
    /// which has no Cells of its own.
    Dates,
}

/// What [`Items`] moves, being read.
struct Item {
    depth: usize,
    kind: Kind,
    /// All of it, as the part has it.
    raw: Vec<u8>,
    pieces: Vec<Piece>,
    cells: Option<String>,
    rules: Vec<Rule>,
    /// The rule being read, and its depth.
    rule: Option<(usize, usize)>,
    open: Option<Open>,
    /// The event being read is copied as it is.
    copies: bool,
}

/// The place of a rule in its [`Item`], and its texts.
type Texts<'a> = (usize, &'a [String]);

/// What becomes of an [`Item`].
enum Fate {
    Stays,
    Goes,
    New(Vec<u8>),
}

/// What cannot be read, so that nobody knows where it goes.
fn unreadable() -> Error {
    refused(
        "the Cells or a Formula of a conditional format, of a validation or of a sparkline cannot \
         be read",
    )
}

/// Whether `element` is `name` in the namespace of a worksheet or in that of
/// its `extLst`.
fn is_either(element: &Element<'_>, name: &str) -> bool {
    element.is(MAIN_NS, name) || element.is(X14_NS, name)
}

/// The Cells of `text`, `A1` or `A1:B2`, if it can be read.
pub(super) fn range_of(text: &str) -> Option<CellRange> {
    let (first, last) = text.split_once(':').unwrap_or((text, text));
    let (first, last) = (parse_reference(first)?, parse_reference(last)?);
    let [left, right] = [first.1, last.1].map(u16::try_from);
    let range = CellRange::new(first.0, left.ok()?, last.0, right.ok()?)?;
    (range.last_row() <= MAX_ROW && range.last_column() <= MAX_COLUMN).then_some(range)
}

impl Item {
    /// The one that `element` opens at `depth`, if it opens one, `in_group` of
    /// sparklines or not.
    fn new(element: &Element<'_>, depth: usize, in_group: bool) -> Result<Option<Self>> {
        let kind = if is_either(element, "conditionalFormatting") {
            Kind::Format
        } else if is_either(element, "dataValidation") {
            Kind::Validation
        } else if element.is(X14_NS, "sparkline") {
            Kind::Sparkline
        } else if in_group && element.is(XM_NS, "f") {
            Kind::Dates
        } else {
            return Ok(None);
        };
        let mut item = Self {
            depth,
            kind,
            raw: Vec::new(),
            pieces: Vec::new(),
            cells: element.attribute(None, "sqref")?.map(Into::into),
            rules: Vec::new(),
            rule: None,
            open: None,
            copies: false,
        };
        if kind != Kind::Format {
            item.rules.push(Rule::default());
        }
        if kind == Kind::Dates {
            // It is all a text, whose tag is copied.
            item.copies = true;
            item.open = Some(Open {
                is_cells: false,
                text: String::new(),
                raw: Vec::new(),
            });
            return Ok(Some(item));
        }
        let mut tag = element.start_tag(&["sqref", UID], &[])?;
        tag.pop();
        item.push_raw(tag.as_bytes());
        let attributes = element.raw_attributes()?;
        if let Some((_, uid)) = attributes.into_iter().find(|(name, _)| name == UID) {
            item.push(What::Uid(uid));
        }
        if item.cells.is_some() {
            item.push_raw(b" sqref=\"");
            item.push(What::Cells);
            item.push_raw(b"\"");
        }
        item.push_raw(if element.is_self_closing() {
            b"/>"
        } else {
            b">"
        });
        Ok(Some(item))
    }

    fn push(&mut self, what: What) {
        let rule = self.rule.map(|(rule, _)| rule);
        self.pieces.push(Piece { rule, what });
    }

    fn push_raw(&mut self, bytes: &[u8]) {
        let rule = self.rule.map(|(rule, _)| rule);
        match self.pieces.last_mut() {
            Some(Piece {
                rule: same,
                what: What::Raw(raw),
            }) if *same == rule => raw.extend_from_slice(bytes),
            _ => self.push(What::Raw(bytes.to_vec())),
        }
    }

    /// Goes on with `text`, the next one of its rule.
    fn push_text(&mut self, text: &str, raw: Vec<u8>, in_attribute: bool) {
        let rule = self.rule.map_or(0, |(rule, _)| rule);
        if let Some(Rule { texts, .. }) = self.rules.get_mut(rule) {
            texts.push(decode_xstring(text).into_owned());
            let number = texts.len() - 1;
            self.push(What::Text {
                rule,
                number,
                raw,
                in_attribute,
            });
        } else {
            self.push_raw(&raw);
        }
    }

    /// Goes into `element`, at `depth`.
    fn start(&mut self, element: &Element<'_>, depth: usize) -> Result<()> {
        if self.open.is_some() {
            return Err(unreadable());
        }
        self.copies = true;
        let in_format = self.kind == Kind::Format && depth == self.depth + 1;
        if in_format && is_either(element, "cfRule") {
            self.rule = Some((self.rules.len(), depth));
            self.rules.push(Rule::default());
        } else if is_either(element, "cfvo") {
            if let Some(rule) = self.rules.last_mut() {
                rule.is_whole = true;
            }
            if let Some(value) = element.attribute(None, "val")? {
                let mut raw = String::new();
                for (name, value) in element.raw_attributes()? {
                    if name == "val" {
                        raw = value;
                    }
                }
                let mut tag = element.start_tag(&["val"], &[])?;
                tag.pop();
                tag.push_str(" val=\"");
                self.push_raw(tag.as_bytes());
                self.push_text(&value, raw.into_bytes(), true);
                self.push_raw(if element.is_self_closing() {
                    b"\"/>"
                } else {
                    b"\">"
                });
                self.copies = false;
            }
        } else {
            let is_cells = element.is(XM_NS, "sqref");
            let formulas = ["formula", "formula1", "formula2"];
            if is_cells
                || element.is(XM_NS, "f")
                || formulas.iter().any(|name| element.is(MAIN_NS, name))
            {
                self.open = Some(Open {
                    is_cells,
                    text: String::new(),
                    raw: Vec::new(),
                });
            }
        }
        Ok(())
    }

    /// Leaves the element at `depth`.
    fn end(&mut self, depth: usize) {
        self.copies = true;
        if let Some(open) = self.open.take() {
            if open.is_cells {
                self.push(What::Cells);
                self.cells = Some(open.text);
            } else {
                self.push_text(&open.text, open.raw, false);
            }
        }
        if self.rule.is_some_and(|(_, of)| of == depth) {
            // Its end tag is of it.
            self.rule = self.rule.map(|(rule, _)| (rule, usize::MAX));
        }
    }

    /// Takes `raw`, the text of the event just read.
    fn raw(&mut self, raw: &[u8]) {
        self.raw.extend_from_slice(raw);
        if self.copies {
            self.push_raw(raw);
        }
        if self.rule.is_some_and(|(_, depth)| depth == usize::MAX) {
            self.rule = None;
        }
    }

    /// Its ranges, `None` if one cannot be read or it does not say them.
    fn ranges(&self) -> Option<Vec<CellRange>> {
        let ranges = self.cells.as_deref()?.split_whitespace().map(range_of);
        let ranges: Vec<_> = ranges.collect::<Option<_>>()?;
        (!ranges.is_empty()).then_some(ranges)
    }

    /// What the changes that `given` does not know make of it.
    fn follow(
        &self,
        given: &Given<'_>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Fate> {
        let moves = &given.renames.moves;
        let mut ranges = self.ranges();
        if matches!(self.kind, Kind::Sparkline | Kind::Dates) {
            // One Cell, as Excel wants it.
            let is_cell = |range: CellRange| {
                let first = (range.first_row(), range.first_column());
                first == (range.last_row(), range.last_column())
            };
            ranges = ranges.filter(|cells| matches!(**cells, [cell] if is_cell(cell)));
            if ranges.is_some() || self.kind == Kind::Dates {
                return self.follow_sparkline(ranges.as_deref(), given, charge, budget);
            }
        }
        let Some(ranges) = ranges else {
            let own = given
                .sheet
                .is_none_or(|sheet| moves.any(given.moves, sheet));
            let mut texts = self.rules.iter().flat_map(|rule| &rule.texts);
            if own || texts.any(|text| cites_moved(text, given).unwrap_or(true)) {
                return Err(unreadable());
            }
            return self.renamed(given, None, charge, budget);
        };
        let plain = Applied {
            ranges,
            texts: Vec::new(),
        };
        let now = follow_applied(&plain, given).map_err(unmoved)?;
        match now.into_iter().next() {
            Some(now) => self.renamed(given, Some([&plain.ranges, &now.ranges]), charge, budget),
            None => Ok(Fate::Goes),
        }
    }

    /// [`follow`](Self::follow) for a sparkline of the only Cell of `cell`, or
    /// for the dates of a group: its references move as those of the Formula of
    /// a Cell. The new Cell after it has none, while Excel copies it there.
    fn follow_sparkline(
        &self,
        cell: Option<&[CellRange]>,
        given: &Given<'_>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Fate> {
        let mut cells = self.cells.clone().unwrap_or_default();
        let mut same = true;
        if let (Some(&[old]), Some(sheet)) = (cell, given.sheet) {
            let Some(new) = given.renames.moves.range(old, sheet) else {
                return Ok(Fate::Goes);
            };
            if new != old {
                (same, cells) = (false, sqref(&[new]));
            }
        }
        let texts = self.rules.first().map_or(&[][..], |rule| &rule.texts);
        let mut now = texts.to_vec();
        for text in &mut now {
            match rename_formula(text, given)? {
                Cited::New(new) => (same, *text) = (false, new),
                Cited::Same => {}
                Cited::Gone => return Err(cites_gone()),
            }
            charge.add(budget, text.len())?;
        }
        if same {
            return Ok(Fate::Stays);
        }
        let mut out = Vec::new();
        self.copy(&mut out, &cells, &[(0, &now)], true);
        charge.add(budget, out.len())?;
        Ok(Fate::New(out))
    }

    /// [`follow`](Self::follow) for one whose ranges go from the first to the
    /// second of `ranges`, without any if no Cell moves.
    fn renamed(
        &self,
        given: &Given<'_>,
        ranges: Option<[&[CellRange]; 2]>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Fate> {
        let cells = self.cells.as_deref().unwrap_or_default();
        let (mut same, mut now) = (true, cells.to_owned());
        if let Some([old, new]) = ranges
            && old != new
        {
            (same, now) = (false, sqref(new));
        }
        let mut rules = Vec::new();
        for rule in &self.rules {
            let texts = rule.texts.clone();
            let mut parts = match ranges {
                Some([ranges, _]) if !texts.is_empty() => {
                    let ranges = ranges.to_vec();
                    follow_applied(&Applied { ranges, texts }, given).map_err(unmoved)?
                }
                _ => vec![Applied {
                    ranges: Vec::new(),
                    texts,
                }],
            };
            if rule.is_whole && parts.len() > 1 {
                return Err(refused(
                    "the rows and columns inserted or deleted do not move in the same way all \
                     that a color scale, a data bar or an icon set cites",
                ));
            }
            for text in parts.iter_mut().flat_map(|part| &mut part.texts) {
                charge.add(budget, text.len())?;
                follow_names(text, given)?;
            }
            same &= matches!(&*parts, [part] if part.texts == rule.texts);
            rules.push(parts);
        }
        if same {
            return Ok(Fate::Stays);
        }
        let mut copies: Vec<(String, Vec<Texts<'_>>)> = Vec::new();
        let mut whole = Vec::new();
        let mut divided = Vec::new();
        for (rule, parts) in rules.iter().enumerate() {
            match &**parts {
                [part] => whole.push((rule, &*part.texts)),
                parts => divided.extend(parts.iter().map(|part| (rule, part))),
            }
        }
        if !whole.is_empty() || divided.is_empty() {
            copies.push((now, whole));
        }
        // The same priority: no Cell is in two parts of a rule.
        let parts = divided.into_iter();
        copies.extend(parts.map(|(rule, part)| (sqref(&part.ranges), vec![(rule, &*part.texts)])));
        let mut out = Vec::new();
        for (at, (cells, rules)) in copies.iter().enumerate() {
            let from = out.len();
            self.copy(&mut out, cells, rules, at == 0);
            charge.add(budget, out.len() - from)?;
        }
        Ok(Fate::New(out))
    }

    /// Writes to `out` the item for `cells` with only `rules`, each with its
    /// texts; the `first` has its identifier.
    fn copy(&self, out: &mut Vec<u8>, cells: &str, rules: &[Texts<'_>], first: bool) {
        let of = |rule: usize| rules.iter().find(|(of, _)| *of == rule);
        for piece in &self.pieces {
            if piece.rule.is_some_and(|rule| of(rule).is_none()) {
                continue;
            }
            match &piece.what {
                What::Raw(raw) => out.extend_from_slice(raw),
                What::Cells => out.extend_from_slice(cells.as_bytes()),
                What::Uid(uid) if first => {
                    out.extend_from_slice(format!(" {UID}=\"{uid}\"").as_bytes());
                }
                What::Uid(_) => {}
                What::Text {
                    rule,
                    number,
                    raw,
                    in_attribute,
                } => {
                    let new = of(*rule).and_then(|(_, texts)| texts.get(*number));
                    let old = self.rules.get(*rule).and_then(|r| r.texts.get(*number));
                    let Some(new) = new.filter(|new| Some(*new) != old) else {
                        out.extend_from_slice(raw);
                        continue;
                    };
                    let mut escaped = String::new();
                    push_xstring(&mut escaped, new);
                    if *in_attribute {
                        escaped = escaped.replace('"', "&quot;");
                    }
                    out.extend_from_slice(escaped.as_bytes());
                }
            }
        }
    }
}

/// Makes `text`, whose references are in their new places already, cite the
/// Sheets by the names they have now.
pub(super) fn follow_names(text: &mut String, given: &Given<'_>) -> Result<()> {
    let given = Given {
        moves: given.renames.moves.len(),
        ..*given
    };
    match rename_formula(text, &given)? {
        Cited::New(new) => *text = new,
        Cited::Same => {}
        Cited::Gone => return Err(cites_gone()),
    }
    if text.encode_utf16().count() > MAX_FORMULA_UNITS {
        return Err(refused(
            "a Formula of a conditional format, of a validation or of a column of a table is \
             longer than the 8,192 characters of Excel once it follows its Cells",
        ));
    }
    Ok(())
}

pub(super) fn unmoved(why: Unmoved) -> Error {
    match why {
        Unmoved::Gone => cites_gone(),
        Unmoved::Stuck(why) => stuck(&why),
        Unmoved::TooMany => refused(
            "the Cells of a conditional format, of a validation or of a column of a table would \
             have more than 1,000 different Formulas after the rows and columns inserted or \
             deleted",
        ),
    }
}

/// `ranges` as `ST_Sqref` ([ECMA-376-1] §18.18.76).
pub(super) fn sqref(ranges: &[CellRange]) -> String {
    let ranges = ranges.iter().map(|range| {
        let first = reference(range.first_row(), range.first_column().into());
        let last = reference(range.last_row(), range.last_column().into());
        if first == last {
            first
        } else {
            format!("{first}:{last}")
        }
    });
    ranges.collect::<Vec<_>>().join(" ")
}

/// An element that has only items, or lists of them, and that goes with the
/// last one: the schemas want at least one in each.
struct List {
    depth: usize,
    /// A group of sparklines, which has something else before their list.
    is_group: bool,
    /// Where its start tag is in what waits, if nothing of it is written.
    waits: Option<usize>,
    /// Something in it went.
    lost: bool,
}

/// What an event just read is.
enum Step {
    Start(Option<String>),
    End,
    Inside,
    /// Of the item, whose end it may be.
    Item(bool),
}

/// The conditional formats, the validations and the sparklines of the part
/// being read.
pub(super) struct Items {
    item: Option<Item>,
    /// Those open, the last one inside the others.
    lists: Vec<List>,
    /// The start tags of the lists without anything written yet.
    waiting: Vec<u8>,
    /// The error of the dates that wait, if their group stays.
    refused: Option<Error>,
    step: Step,
    charge: Charge,
}

impl Items {
    pub(super) fn new() -> Self {
        Self {
            item: None,
            lists: Vec::new(),
            waiting: Vec::new(),
            refused: None,
            step: Step::Inside,
            charge: Charge::default(),
        }
    }

    /// Whether `event`, read at `depth`, is of these; [`write`](Self::write) has
    /// then to follow.
    pub(super) fn take(&mut self, event: &XmlEvent<'_>, depth: usize) -> Result<bool> {
        let in_header = self.in_header();
        self.step = match (event, &mut self.item) {
            (XmlEvent::Start(element), Some(item)) => {
                item.start(element, depth + 1)?;
                Step::Item(false)
            }
            (XmlEvent::Start(element), item @ None) => {
                let new = Item::new(element, depth + 1, in_header)?;
                if new.is_some() {
                    *item = new;
                    Step::Item(false)
                } else if is_list(element, depth + 1) {
                    // Optional, and not known until the last one is read.
                    let count = element.attribute(None, "count")?;
                    let tag = count.map(|_| element.start_tag(&["count"], &[]));
                    self.lists.push(List {
                        depth: depth + 1,
                        is_group: element.is(X14_NS, "sparklineGroup"),
                        waits: Some(self.waiting.len()),
                        lost: false,
                    });
                    Step::Start(tag.transpose()?)
                } else if in_header {
                    Step::Inside
                } else {
                    return Ok(false);
                }
            }
            (XmlEvent::End, Some(item)) => {
                item.end(depth);
                Step::Item(item.depth == depth)
            }
            (XmlEvent::End, None) if self.lists.last().is_some_and(|list| list.depth == depth) => {
                Step::End
            }
            (XmlEvent::End, None) if in_header => Step::Inside,
            (XmlEvent::Text(piece), Some(item)) => {
                item.copies = item.open.is_none();
                if let Some(open) = &mut item.open {
                    open.text.push_str(piece);
                }
                Step::Item(false)
            }
            (XmlEvent::Other, Some(item)) => {
                item.copies = item.open.is_none();
                Step::Item(false)
            }
            (XmlEvent::Text(_) | XmlEvent::Other, None) if !self.waiting.is_empty() => Step::Inside,
            _ => return Ok(false),
        };
        Ok(true)
    }

    /// Whether the event read is before the list of a group of sparklines,
    /// which waits.
    fn in_header(&self) -> bool {
        let last = self.lists.last();
        last.is_some_and(|list| list.is_group && list.waits.is_some())
    }

    /// What waits, for something that is written after it.
    ///
    /// # Errors
    ///
    /// Those of [`write`](Self::write), for the dates among it.
    pub(super) fn waiting(&mut self) -> Result<Vec<u8>> {
        if let Some(error) = self.refused.take() {
            return Err(error);
        }
        for list in &mut self.lists {
            list.waits = None;
        }
        Ok(std::mem::take(&mut self.waiting))
    }

    /// Gives to `write` what becomes of the event taken, whose text is `raw`,
    /// and says whether something changes. The texts were `given` with the
    /// part.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`](crate::ErrorKind::EditRefused), without the
    /// place, for what cannot follow, and
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded).
    pub(super) fn write(
        &mut self,
        raw: &[u8],
        given: &Given<'_>,
        write: &mut dyn FnMut(&[u8]) -> Result<()>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        match std::mem::replace(&mut self.step, Step::Inside) {
            Step::Start(tag) => {
                let tag = tag.as_deref().map_or(raw, str::as_bytes);
                self.waiting.extend_from_slice(tag);
            }
            Step::Inside => {
                self.charge.add(budget, raw.len())?;
                self.waiting.extend_from_slice(raw);
            }
            Step::End => {
                let list = self.lists.pop().filter(|list| list.lost);
                if let Some(from) = list.and_then(|list| list.waits) {
                    self.waiting.truncate(from);
                    self.refused = None;
                    self.lose();
                } else {
                    write(&self.waiting()?)?;
                    write(raw)?;
                }
            }
            Step::Item(ends) => {
                // Twice as the part has it, and once as a text.
                self.charge.add(budget, 3 * raw.len() + PIECE_ESTIMATE)?;
                if let Some(item) = &mut self.item {
                    if let Some(open) = item.open.as_mut().filter(|_| !item.copies) {
                        open.raw.extend_from_slice(raw);
                    }
                    item.raw(raw);
                }
                if !ends {
                    return Ok(false);
                }
                let Some(item) = self.item.take() else {
                    return Ok(false);
                };
                let mut fate = item.follow(given, &mut self.charge, budget);
                // Whether the group of these dates stays is not known yet.
                let waits = item.kind == Kind::Dates;
                if waits && let Err(error) = fate {
                    if error.kind() != ErrorKind::EditRefused {
                        return Err(error);
                    }
                    self.refused = Some(error);
                    fate = Ok(Fate::Stays);
                }
                let fate = fate?;
                let changes = !matches!(fate, Fate::Stays);
                let new = match fate {
                    Fate::Goes => None,
                    Fate::Stays => Some(item.raw),
                    Fate::New(new) => Some(new),
                };
                match new {
                    None => self.lose(),
                    Some(new) if waits => self.waiting.extend_from_slice(&new),
                    Some(new) => {
                        write(&self.waiting()?)?;
                        write(&new)?;
                    }
                }
                self.charge.clear(budget);
                return Ok(changes);
            }
        }
        Ok(false)
    }

    /// Something of the list open last goes.
    fn lose(&mut self) {
        if let Some(list) = self.lists.last_mut() {
            list.lost = true;
        }
    }
}

/// Whether `element`, at `depth`, is a list of conditional formats, of
/// validations or of sparklines, or leads to one.
fn is_list(element: &Element<'_>, depth: usize) -> bool {
    let is = match depth {
        2 => element.is(MAIN_NS, "dataValidations") || element.is(MAIN_NS, "extLst"),
        3 => element.is(MAIN_NS, "ext"),
        4 => is_extended(element),
        5 => element.is(X14_NS, "sparklineGroup"),
        6 => element.is(X14_NS, "sparklines"),
        _ => false,
    };
    is && !element.is_self_closing()
}

/// Whether `element` is a list of an `ext` of the worksheet that follows the
/// Cells.
pub(super) fn is_extended(element: &Element<'_>) -> bool {
    let lists = [
        "conditionalFormattings",
        "dataValidations",
        "sparklineGroups",
    ];
    lists.iter().any(|list| element.is(X14_NS, list))
}
