//! The Styles of an edited xlsx (spec §9.6): what each changed Cell takes from
//! the ranges of `set_style` and `clear_style`, and the entries that
//! `styles.xml` takes for it, each a copy of the one that the Cell had with
//! only the given properties changed ([ECMA-376-1] §18.8).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::iter::Peekable;
use std::rc::Rc;
use std::vec::IntoIter;

use super::edit_strings::push_prefixed;
use super::package::{DECLARATION, MAIN_NS};
use super::rewrite::{Part, union};
use super::strict::STRICT_MAIN_NS;
use super::styles::{MAX_CELL_XFS, MAX_CUSTOM_FORMATS};
use super::stylesheet::{BORDER_STYLES, H_ALIGNS, V_ALIGNS, name_of, text_rotation};
use super::xstring::decode_xstring;
use super::{broken, corrupt};
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::{DURATION_FORMAT, FIRST_CUSTOM_FORMAT, for_writing};
use crate::number_text::number_text;
use crate::serial::DateKind;
use crate::style::{StyleRegistry, rotation_field};
use crate::xml::push_attribute;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::{
    Border, Borders, CellRange, Color, Error, ErrorKind, Font, HAlign, Location, Result, Script,
    Style, StyleId, Underline, VAlign,
};

/// Estimated bytes of one [`StyleEdit`]: in the list, which grows by
/// doubling, and in those of the Sheet while it is written.
pub(crate) const EDIT_ESTIMATE: usize = 6 * size_of::<Edit>();

/// Estimated bytes of an entry of the tables besides its text: its place in
/// the list and in the map, and the indices it holds.
const ENTRY_ESTIMATE: usize = 128;

/// The elements of `styleSheet` in their order ([ECMA-376-1] §18.8.39).
const SECTIONS: [&str; 11] = [
    "numFmts",
    "fonts",
    "fills",
    "borders",
    "cellStyleXfs",
    "cellXfs",
    "cellStyles",
    "dxfs",
    "tableStyles",
    "colors",
    "extLst",
];

/// The children of a font in the order of Excel ([ECMA-376-1] §18.8.22).
const FONT_ORDER: [&str; 15] = [
    "b",
    "i",
    "strike",
    "condense",
    "extend",
    "outline",
    "shadow",
    "u",
    "vertAlign",
    "sz",
    "color",
    "name",
    "family",
    "charset",
    "scheme",
];

/// The children of a border ([ECMA-376-1] §18.8.4), `start` and `end` of
/// Strict beside `left` and `right`.
const BORDER_ORDER: [&str; 9] = [
    "start",
    "left",
    "end",
    "right",
    "top",
    "bottom",
    "diagonal",
    "vertical",
    "horizontal",
];

/// The children of a cell format ([ECMA-376-1] §18.8.45).
const XF_ORDER: [&str; 3] = ["alignment", "protection", "extLst"];

/// A Style given to a range of a Sheet, or taken away from it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StyleEdit {
    pub(crate) sheet: usize,
    pub(crate) range: CellRange,
    /// `None` for `clear_style`.
    pub(crate) style: Option<StyleId>,
}

/// A [`StyleEdit`] with its place among all, which says what comes later.
#[derive(Debug, Clone, Copy)]
struct Edit {
    order: usize,
    range: CellRange,
    style: Option<StyleId>,
}

/// What the edits of one Cell do to its Style, all together.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Patch {
    /// It starts from the default Style, not from that of the Cell.
    pub(crate) cleared: bool,
    /// A Cell that is not there is made.
    pub(crate) creates: bool,
    /// What is set over it.
    pub(crate) style: Option<StyleId>,
}

impl Patch {
    /// `under`, if there is one, with `style` set over it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the Style they make does not
    /// fit in `registry`.
    pub(crate) fn with(
        under: Option<Self>,
        style: StyleId,
        registry: &mut Option<StyleRegistry>,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let set: Vec<_> = under.and_then(|patch| patch.style).into_iter().collect();
        Ok(Self {
            cleared: under.is_some_and(|patch| patch.cleared),
            creates: true,
            style: whole(&[&set[..], &[style]].concat(), registry, budget)?,
        })
    }

    /// The cell format that a Cell of cell format `own` starts from, in a
    /// Workbook whose default one is `default`, and the Style of `registry`
    /// set over it.
    pub(crate) fn over(
        self,
        own: usize,
        default: usize,
        registry: Option<&StyleRegistry>,
    ) -> (usize, Option<&Style>) {
        let own = if self.cleared { default } else { own };
        let style = self.style.zip(registry);
        (own, style.and_then(|(id, registry)| registry.get(id)))
    }
}

/// The columns, from the first to the last, that take one [`Patch`].
type Segment = (u32, u32, Patch);

/// The edits of one Sheet, row by row.
pub(crate) struct RowStyles {
    /// The edits of the rows to come, by their first row.
    edits: Peekable<IntoIter<Edit>>,
    /// Those of the current row, in their order.
    active: Vec<Edit>,
    /// What they do to the current row.
    segments: Vec<Segment>,
}

impl RowStyles {
    pub(crate) fn new(edits: &[StyleEdit], sheet: usize) -> Self {
        let mut own: Vec<Edit> = edits
            .iter()
            .enumerate()
            .filter(|(_, edit)| edit.sheet == sheet)
            .map(|(order, edit)| Edit {
                order,
                range: edit.range,
                style: edit.style,
            })
            .collect();
        own.sort_unstable_by_key(|edit| (edit.range.first_row(), edit.order));
        Self {
            edits: own.into_iter().peekable(),
            active: Vec::new(),
            segments: Vec::new(),
        }
    }

    /// The next row, from `from` on, that may have Cells to make.
    pub(crate) fn next_row(&mut self, from: u32) -> Option<u32> {
        let goes_on = |edit: &Edit| edit.style.is_some() && edit.range.last_row() >= from;
        if self.active.iter().any(goes_on) {
            return Some(from);
        }
        self.edits
            .peek()
            .map(|edit| edit.range.first_row().max(from))
    }

    /// Whether an edit is of a row from `from` on and before `end`, not before
    /// the rows gone to.
    pub(crate) fn touches(&mut self, from: u64, end: u64) -> bool {
        let mut active = self.active.iter();
        active.any(|edit| u64::from(edit.range.last_row()) >= from)
            || self
                .edits
                .peek()
                .is_some_and(|edit| u64::from(edit.range.first_row()) < end)
    }

    /// The first row after the current one with other edits.
    pub(crate) fn other_row(&mut self) -> Option<u32> {
        let ends = self.active.iter().map(|edit| edit.range.last_row() + 1);
        let next = self.edits.peek().map(|edit| edit.range.first_row());
        ends.chain(next).min()
    }

    /// Goes to `row`, after the rows gone to before.
    pub(crate) fn advance(
        &mut self,
        row: u32,
        registry: &mut Option<StyleRegistry>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let before = self.active.len();
        self.active.retain(|edit| edit.range.last_row() >= row);
        let mut changed = self.active.len() != before;
        while let Some(edit) = self.edits.next_if(|edit| edit.range.first_row() <= row) {
            if edit.range.last_row() >= row {
                self.active.push(edit);
                changed = true;
            }
        }
        if changed {
            self.active.sort_unstable_by_key(|edit| edit.order);
            self.segments = segments(&self.active, registry, budget)?;
        }
        Ok(())
    }

    /// What the edits do to the Cell of the current row at `column`.
    pub(crate) fn at(&self, column: u32) -> Option<Patch> {
        self.from(column)
            .first()
            .filter(|(first, ..)| *first <= column)
            .map(|&(.., patch)| patch)
    }

    /// What the edits do to the Cell of the current row at `column`, and the
    /// column after the last one with the same, `None` without one.
    pub(crate) fn run(&self, column: u32) -> (Option<Patch>, Option<u32>) {
        match self.from(column).first() {
            Some(&(first, last, patch)) if first <= column => (Some(patch), Some(last + 1)),
            next => (None, next.map(|&(first, ..)| first)),
        }
    }

    /// The columns of the current row, from `column` on, whose Cells are made
    /// if they are not there: the first and the last of each run.
    pub(crate) fn made(&self, column: u32) -> impl Iterator<Item = (u32, u32)> {
        self.from(column)
            .iter()
            .filter(|(.., patch)| patch.creates)
            .map(move |&(first, last, _)| (first.max(column), last))
    }

    /// The segments that end at `column` or after it.
    fn from(&self, column: u32) -> &[Segment] {
        let at = self.segments.partition_point(|&(_, last, _)| last < column);
        self.segments.get(at..).unwrap_or_default()
    }
}

/// The smallest range, as first row and column, last row and column, that
/// holds the Cells that the edits of the Sheet `sheet` make.
pub(super) fn bounds(edits: &[StyleEdit], sheet: usize) -> Option<[u32; 4]> {
    edits
        .iter()
        .filter(|edit| edit.sheet == sheet && edit.style.is_some())
        .map(|edit| {
            let range = edit.range;
            [
                range.first_row(),
                u32::from(range.first_column()),
                range.last_row(),
                u32::from(range.last_column()),
            ]
        })
        .reduce(union)
}

/// The columns of a row that `active`, its edits in their order, touch.
fn segments(
    active: &[Edit],
    registry: &mut Option<StyleRegistry>,
    budget: &mut MemoryBudget,
) -> Result<Vec<Segment>> {
    let mut ends: Vec<(u32, usize, bool)> = active
        .iter()
        .enumerate()
        .flat_map(|(at, edit)| {
            [
                (u32::from(edit.range.first_column()), at, true),
                (u32::from(edit.range.last_column()) + 1, at, false),
            ]
        })
        .collect();
    ends.sort_unstable();
    let mut segments = Vec::new();
    let mut live = BTreeSet::new();
    let mut from = 0;
    for (column, at, starts) in ends {
        if column > from && !live.is_empty() {
            let edits = live.iter().filter_map(|&at: &usize| active.get(at));
            segments.push((from, column - 1, patch(edits, registry, budget)?));
        }
        from = column;
        if starts {
            live.insert(at);
        } else {
            live.remove(&at);
        }
    }
    Ok(segments)
}

/// What `edits`, in their order, do together.
fn patch<'a>(
    edits: impl Iterator<Item = &'a Edit>,
    registry: &mut Option<StyleRegistry>,
    budget: &mut MemoryBudget,
) -> Result<Patch> {
    let (mut cleared, mut creates) = (false, false);
    let mut set: Vec<StyleId> = Vec::new();
    for edit in edits {
        if let Some(style) = edit.style {
            creates = true;
            if set.last() != Some(&style) {
                set.push(style);
            }
        } else {
            cleared = true;
            set.clear();
        }
    }
    Ok(Patch {
        cleared,
        creates,
        style: whole(&set, registry, budget)?,
    })
}

/// The one Style that the Styles `set`, each over the previous one, make.
fn whole(
    set: &[StyleId],
    registry: &mut Option<StyleRegistry>,
    budget: &mut MemoryBudget,
) -> Result<Option<StyleId>> {
    match (set, registry) {
        ([_, _, ..], Some(registry)) => {
            let styles = set.iter().filter_map(|&id| registry.get(id));
            let whole = styles.fold(Style::default(), |under, style| style.over(&under));
            registry.add(whole, budget).map(Some)
        }
        (one, _) => Ok(one.first().copied()),
    }
}

/// Whether a Number Format that makes `kind` of a serial shows a date of
/// built-in Number Format `format`: a Date or a `DateTime` under any format
/// with a date, a Duration under a time or an elapsed time (spec §9.6).
pub(crate) fn shows(kind: Option<DateKind>, format: u16) -> bool {
    match kind {
        Some(DateKind::Duration) => format == DURATION_FORMAT,
        Some(DateKind::Date | DateKind::DateTime) => format != DURATION_FORMAT,
        None => false,
    }
}

/// The cell formats of the changed Cells.
#[derive(Default)]
pub(super) struct CellFormats {
    /// What the Number Format of each `cellXfs` entry of the file makes of a
    /// serial.
    kinds: Vec<Option<DateKind>>,
    /// The tables of the file, when a change may add to them.
    tables: Option<Tables>,
    /// The cell format of a Cell by the one it had, the position of the Style
    /// set over it and the Number Format of its date.
    known: BTreeMap<(usize, usize, Option<u16>), usize>,
    /// The first Cell, row or column kept as it is that points past
    /// `cellXfs`.
    dangling: Option<Location>,
}

impl CellFormats {
    /// Those of a save that may add entries to the Styles part `name`, read by
    /// `xml`, whose Number Formats make `kinds` of a serial.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a part that cannot be read and
    /// [`ErrorKind::MemoryBudgetExceeded`] if its entries do not fit.
    pub(super) fn adding<B: BufRead>(
        xml: XmlReader<B, true>,
        name: &str,
        strict: bool,
        kinds: Vec<Option<DateKind>>,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        Ok(Self {
            kinds,
            tables: Some(Tables::read(xml, name, strict, budget)?),
            ..Self::default()
        })
    }

    /// The cell format of a Cell that had `own`, after `patch` and with a date
    /// that takes the built-in Number Format `date` if the Cell does not show
    /// it (spec §9.6).
    pub(super) fn index(
        &mut self,
        own: usize,
        patch: Option<Patch>,
        date: Option<u16>,
        registry: Option<&StyleRegistry>,
        budget: &mut MemoryBudget,
    ) -> Result<usize> {
        let (own, set) = patch.map_or((own, None), |patch| patch.over(own, 0, registry));
        let id = patch.and_then(|patch| patch.style);
        // Spec §8.4: an index past the list is the default.
        let from = if own < self.kinds.len() { own } else { 0 };
        // A Number Format given with a Style always wins (user decision, D8).
        let date = date.filter(|&format| {
            let kind = self.kinds.get(from).copied().flatten();
            set.is_none_or(|style| style.number_format.is_none()) && !shows(kind, format)
        });
        let Some(tables) = &mut self.tables else {
            return Ok(own);
        };
        if set.is_none() && date.is_none() {
            return Ok(own);
        }
        let key = (from, id.and_then(StyleId::index).unwrap_or(0), date);
        if let Some(&known) = self.known.get(&key) {
            return Ok(known);
        }
        let plain = Style::default();
        let index = tables.cell_format(from, set.unwrap_or(&plain), date, budget)?;
        budget.reserve(ENTRY_ESTIMATE)?;
        self.known.insert(key, index);
        Ok(index)
    }

    /// Whether any entry has to be added.
    pub(super) fn any(&self) -> bool {
        self.tables.as_ref().is_some_and(Tables::any)
    }

    /// Notes the attribute `name` of `element`, the cell format of a Cell, a
    /// row or a column at `at` that stays as it is.
    pub(super) fn note(
        &mut self,
        element: &Element<'_>,
        name: &str,
        at: impl FnOnce() -> Location,
    ) -> Result<()> {
        if let Some(tables) = &self.tables
            && self.dangling.is_none()
            && let Some(style) = element.attribute(None, name)?
            && style.trim().parse().is_ok_and(|s: usize| s >= tables.first)
        {
            self.dangling = Some(at());
        }
        Ok(())
    }

    /// Checks, after every Sheet is read, that no Cell takes a new cell format
    /// that is not for it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for one that points past `cellXfs`.
    pub(super) fn check(&mut self) -> Result<()> {
        match self.dangling.take() {
            Some(at) if self.any() => {
                Err(broken("the Style points past the cell formats").with_location(at))
            }
            _ => Ok(()),
        }
    }

    /// Writes to the entry `name` of `zip` the Styles part read by `xml` with
    /// the new entries.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a part that cannot be read and
    /// [`ErrorKind::Io`] and [`ErrorKind::MemoryBudgetExceeded`] as writing.
    pub(super) fn write<B: BufRead, W: Write>(
        &self,
        xml: XmlReader<B, true>,
        zip: &mut ZipArchive<W>,
        name: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        match &self.tables {
            Some(tables) => tables.write(xml, zip, name, budget),
            None => Ok(()),
        }
    }
}

/// The Styles part of a Workbook that has none, before it takes its entries.
pub(super) fn empty_part(strict: bool) -> String {
    let namespace = if strict { STRICT_MAIN_NS } else { MAIN_NS };
    format!(
        "{DECLARATION}<styleSheet xmlns=\"{namespace}\"><cellStyleXfs count=\"1\">\
         <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
         <cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/>\
         </cellStyles></styleSheet>"
    )
}

/// A list of `styles.xml` with the text of its entries.
#[derive(Default)]
struct List {
    /// The start tag of its element in the file, for the namespaces.
    scope: String,
    entries: Vec<Rc<str>>,
    /// The first entry of each text.
    ids: HashMap<Rc<str>, usize>,
    /// The entries that the file has.
    file: usize,
    /// The highest index that an entry of the file gives, if any does.
    highest: Option<usize>,
}

impl List {
    fn push(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<usize> {
        budget.reserve(text.len() + ENTRY_ESTIMATE)?;
        let (index, text) = (self.entries.len(), Rc::from(text));
        self.entries.push(Rc::clone(&text));
        self.ids.entry(text).or_insert(index);
        Ok(index)
    }

    /// The index of the entry `text`, added if there is none.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if an entry of the file would take the new one.
    fn add(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<usize> {
        if let Some(&index) = self.ids.get(text) {
            return Ok(index);
        }
        if self.highest >= Some(self.entries.len()) {
            return Err(broken(
                "a cell format points past the fonts, the fills or the borders",
            ));
        }
        self.push(text, budget)
    }

    /// The text of the entries that the file does not have.
    fn added(&self) -> String {
        let added = self.entries.get(self.file..).unwrap_or_default();
        added.iter().map(|text| &**text).collect()
    }

    fn note(&mut self, element: &Element<'_>, name: &str) -> Result<()> {
        let index = element.attribute(None, name)?;
        self.highest = self
            .highest
            .max(index.and_then(|index| index.trim().parse().ok()));
        Ok(())
    }
}

/// The lists of `styles.xml` that take new entries.
#[derive(Default)]
struct Tables {
    strict: bool,
    /// The start tag of the root and the prefix of its name, which the new
    /// elements take.
    root: String,
    prefix: String,
    fonts: List,
    fills: List,
    borders: List,
    xfs: List,
    /// The `cellXfs` entries before the first new one, the default included.
    first: usize,
    /// The custom Number Formats by identifier.
    formats: BTreeMap<u32, String>,
    /// The identifiers that anything in the part gives.
    taken: BTreeSet<u32>,
    /// The text of the new Number Formats.
    new_formats: String,
    /// How many times the file has each of [`SECTIONS`].
    sections: [usize; SECTIONS.len()],
}

impl Tables {
    /// Reads the part `name`; the entries that every list has to have are
    /// added where they are missing.
    fn read<B: BufRead>(
        mut xml: XmlReader<B, true>,
        name: &str,
        strict: bool,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut tables = Self {
            strict,
            ..Self::default()
        };
        let mut charge = Charge::default();
        let mut depth = 0_usize;
        let mut section = "";
        // The text of the entry being read.
        let mut entry: Option<String> = None;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    match depth {
                        1 => {
                            if !element.is(MAIN_NS, "styleSheet") {
                                return Err(corrupt(name, "the root is not styleSheet"));
                            }
                            tables.root = element.start_tag(&[], &[])?;
                            let prefix = element.name().strip_suffix("styleSheet");
                            prefix.unwrap_or_default().clone_into(&mut tables.prefix);
                        }
                        2 => {
                            section = "";
                            if let Some(at) = section_of(&element) {
                                section = SECTIONS.get(at).copied().unwrap_or_default();
                                if let Some(count) = tables.sections.get_mut(at) {
                                    *count += 1;
                                }
                                let scope = element.start_tag(&[], &[])?;
                                if let Some((list, _)) = tables.list(section) {
                                    list.scope = scope;
                                }
                            }
                        }
                        3 => {
                            if section.ends_with("Xfs") && element.is(MAIN_NS, "xf") {
                                tables.fonts.note(&element, "fontId")?;
                                tables.fills.note(&element, "fillId")?;
                                tables.borders.note(&element, "borderId")?;
                                tables.take(&element)?;
                            }
                            let is = |(_, child): (_, &str)| element.is(MAIN_NS, child);
                            entry = tables.list(section).is_some_and(is).then(String::new);
                        }
                        _ => {}
                    }
                    if element.is(MAIN_NS, "numFmt") {
                        let id = tables.take(&element)?;
                        let code = element.attribute(None, "formatCode")?;
                        // As the Reader, the last of two with one identifier.
                        if depth == 3
                            && section == "numFmts"
                            && let (Some(id), Some(code)) = (id, code)
                        {
                            budget.reserve(code.len() + ENTRY_ESTIMATE)?;
                            tables
                                .formats
                                .insert(id, decode_xstring(&code).into_owned());
                        }
                    }
                }
                XmlEvent::End => {
                    depth = depth.saturating_sub(1);
                    if depth == 2
                        && let Some(mut text) = entry.take()
                    {
                        charge.push_str(&mut text, &utf8(xml.raw()), budget)?;
                        if let Some((list, _)) = tables.list(section) {
                            list.push(&text, budget)?;
                        }
                        charge.clear(budget);
                        continue;
                    }
                }
                XmlEvent::Eof => break,
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
            if let Some(entry) = &mut entry {
                charge.push_str(entry, &utf8(xml.raw()), budget)?;
            }
        }
        xml.release(budget);
        tables.complete(budget)?;
        Ok(tables)
    }

    /// Adds what every list has to have: the font of a new Workbook, the two
    /// reserved fills, no border and the default cell format (spec §9.1).
    fn complete(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        let fixed: [(&str, &[&str]); 4] = [
            (
                "fonts",
                &["<font><sz val=\"11\"/><name val=\"Calibri\"/></font>"],
            ),
            (
                "fills",
                &[
                    "<fill><patternFill patternType=\"none\"/></fill>",
                    "<fill><patternFill patternType=\"gray125\"/></fill>",
                ],
            ),
            ("borders", &["<border/>"]),
            (
                "cellXfs",
                &["<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>"],
            ),
        ];
        for (section, entries) in fixed {
            let prefixed: Vec<_> = entries.iter().map(|text| self.prefixed(text)).collect();
            let Some((list, _)) = self.list(section) else {
                continue;
            };
            list.file = list.entries.len();
            for text in prefixed.iter().skip(list.file) {
                list.push(text, budget)?;
            }
        }
        // [MS-OI29500] 2.1.705 b: Excel ignores what fills 0 and 1 say.
        self.fills.ids.retain(|_, index| *index > 1);
        self.first = self.xfs.entries.len();
        Ok(())
    }

    /// The list of the element `section` and the name of its entries.
    fn list(&mut self, section: &str) -> Option<(&mut List, &'static str)> {
        Some(match section {
            "fonts" => (&mut self.fonts, "font"),
            "fills" => (&mut self.fills, "fill"),
            "borders" => (&mut self.borders, "border"),
            "cellXfs" => (&mut self.xfs, "xf"),
            _ => return None,
        })
    }

    /// Takes the identifier of the Number Format of `element`, which a new one
    /// cannot have.
    fn take(&mut self, element: &Element<'_>) -> Result<Option<u32>> {
        let id = element.attribute(None, "numFmtId")?;
        let id = id.and_then(|id| id.trim().parse().ok());
        self.taken.extend(id);
        Ok(id)
    }

    fn any(&self) -> bool {
        self.xfs.entries.len() > self.first
    }

    /// `text`, elements without prefix, with the prefix of the part.
    fn prefixed(&self, text: &str) -> String {
        let mut out = Vec::new();
        push_prefixed(&mut out, &[text], &self.prefix);
        utf8(&out).into_owned()
    }

    /// The element `local` with `attributes` and `inner`, without prefix.
    fn tag(&self, local: &str, attributes: &[(&str, &str)], inner: &str) -> Tag {
        let owned = |&(name, value): &(&str, &str)| (name.to_owned(), value.to_owned());
        Tag {
            name: format!("{}{local}", self.prefix),
            local: local.to_owned(),
            attributes: attributes.iter().map(owned).collect(),
            inner: self.prefixed(inner),
        }
    }

    /// The entry `text` of the list whose element starts with `scope`.
    fn parse(&self, scope: &str, text: &str, budget: &mut MemoryBudget) -> Result<Entry> {
        let end = |tag: &str| {
            let name = tag.trim_start_matches('<');
            let name = name.split([' ', '>']).next().unwrap_or_default();
            format!("</{name}>")
        };
        // An entry that the file does not have has a list without a scope.
        let scope_end = if scope.is_empty() {
            String::new()
        } else {
            end(scope)
        };
        let whole = [&self.root, scope, text, &scope_end, &end(&self.root)].concat();
        let top = if scope.is_empty() { 2 } else { 3 };
        let mut xml = XmlReader::keeping_raw(whole.as_bytes(), "styles.xml")?;
        let mut entry = Entry::default();
        let mut depth = 0_usize;
        loop {
            let inside = match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if depth == top {
                        entry.tag = Tag::of(&element)?;
                    } else if depth == top + 1 {
                        entry.children.push(Tag::of(&element)?);
                    }
                    depth > top + 1
                }
                XmlEvent::End => {
                    depth = depth.saturating_sub(1);
                    depth > top
                }
                XmlEvent::Text(_) | XmlEvent::Other => depth > top,
                XmlEvent::Eof => break,
            };
            if inside && let Some(child) = entry.children.last_mut() {
                child.inner.push_str(&utf8(xml.raw()));
            }
        }
        xml.release(budget);
        Ok(entry)
    }

    /// The cell format that differs from `own` in what `style` says and, for a
    /// date, in its built-in Number Format `date`.
    fn cell_format(
        &mut self,
        own: usize,
        style: &Style,
        date: Option<u16>,
        budget: &mut MemoryBudget,
    ) -> Result<usize> {
        let Some(text) = self.xfs.entries.get(own).cloned() else {
            return Ok(own);
        };
        let mut xf = self.parse(&self.xfs.scope, &text, budget)?;
        let before = xf.clone();
        let format = match &style.number_format {
            Some(format) => Some(self.number_format(format, budget)?),
            None => date.map(usize::from),
        };
        if let Some(format) = format {
            xf.tag.point("numFmtId", format, "applyNumberFormat");
        }
        if style.font != Font::default() {
            let text = entry_of(&self.fonts, xf.tag.number("fontId"));
            let mut font = self.parse(&self.fonts.scope, &text, budget)?;
            self.set_font(&mut font, &style.font);
            let index = self.fonts.add(&font.text(), budget)?;
            xf.tag.point("fontId", index, "applyFont");
        }
        if let Some(color) = style.fill {
            let fill = self.prefixed(&format!(
                "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"{}\"/></patternFill></fill>",
                argb(color)
            ));
            let index = self.fills.add(&fill, budget)?;
            xf.tag.point("fillId", index, "applyFill");
        }
        if style.borders != Borders::default() {
            let text = entry_of(&self.borders, xf.tag.number("borderId"));
            let mut border = self.parse(&self.borders.scope, &text, budget)?;
            self.set_borders(&mut border, &style.borders);
            let index = self.borders.add(&border.text(), budget)?;
            xf.tag.point("borderId", index, "applyBorder");
        }
        self.set_alignment(&mut xf, style);
        self.set_protection(&mut xf, style);
        if xf == before {
            return Ok(own);
        }
        let text = xf.text();
        if !self.xfs.ids.contains_key(text.as_str()) && self.xfs.entries.len() >= MAX_CELL_XFS {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "a Style or a date needs a cell format beyond the 65,430 of xlsx",
            ));
        }
        self.xfs.add(&text, budget)
    }

    /// The identifier of the Number Format `text`, added if the part has none
    /// (spec §5.3.1).
    fn number_format(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<usize> {
        let index = |id: u32| usize::try_from(id).unwrap_or(usize::MAX);
        // A format of the file wins over the built-in one.
        if let Some(id) = for_writing(text)?.map(u32::from)
            && self.formats.get(&id).is_none_or(|code| code == text)
        {
            return Ok(index(id));
        }
        if let Some((&id, _)) = self.formats.iter().find(|(_, code)| *code == text) {
            return Ok(index(id));
        }
        if self.formats.len() >= MAX_CUSTOM_FORMATS {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("more than {MAX_CUSTOM_FORMATS} custom number formats in xlsx"),
            ));
        }
        let id = (u32::from(FIRST_CUSTOM_FORMAT)..u32::MAX)
            .find(|id| !self.taken.contains(id))
            .unwrap_or(u32::MAX);
        budget.reserve(2 * text.len() + ENTRY_ESTIMATE)?;
        let mut element = format!("<{}numFmt numFmtId=\"{id}\" formatCode=\"", self.prefix);
        push_attribute(&mut element, text);
        element.push_str("\"/>");
        self.new_formats.push_str(&element);
        self.taken.insert(id);
        self.formats.insert(id, text.to_owned());
        Ok(index(id))
    }

    /// Changes in the entry `font` what `new` says; a new name leaves the
    /// font of the Theme and the hints about the old one ([ECMA-376-1]
    /// §18.8.35 scheme, §18.8.18 family).
    fn set_font(&self, font: &mut Entry, new: &Font) {
        let mut put = |local: &str, tag: Option<Tag>| font.put(&[local], tag, &FONT_ORDER);
        for (local, flag) in [
            ("b", new.bold),
            ("i", new.italic),
            ("strike", new.strikethrough),
        ] {
            if let Some(on) = flag {
                put(local, on.then(|| self.tag(local, &[], "")));
            }
        }
        let valued = |local, value: &str| Some(self.tag(local, &[("val", value)], ""));
        if let Some(line) = new.underline {
            let tag = match line {
                Underline::None => None,
                Underline::Single => Some(self.tag("u", &[], "")),
                Underline::Double => valued("u", "double"),
                Underline::SingleAccounting => valued("u", "singleAccounting"),
                Underline::DoubleAccounting => valued("u", "doubleAccounting"),
            };
            put("u", tag);
        }
        if let Some(script) = new.script {
            let tag = match script {
                Script::Baseline => None,
                Script::Superscript => valued("vertAlign", "superscript"),
                Script::Subscript => valued("vertAlign", "subscript"),
            };
            put("vertAlign", tag);
        }
        if let Some(size) = new.size {
            put("sz", valued("sz", &number_text(size)));
        }
        if let Some(color) = new.color {
            put(
                "color",
                Some(self.tag("color", &[("rgb", &argb(color))], "")),
            );
        }
        if let Some(name) = &new.name {
            let mut value = String::new();
            push_attribute(&mut value, name);
            put("name", valued("name", &value));
            for hint in ["family", "charset", "scheme"] {
                put(hint, None);
            }
        }
    }

    /// Replaces in the entry `border` the sides of `new`, each whole.
    fn set_borders(&self, border: &mut Entry, new: &Borders) {
        for (names, side) in [
            (["left", "start"], new.left),
            (["right", "end"], new.right),
            (["top", "top"], new.top),
            (["bottom", "bottom"], new.bottom),
            (["diagonal", "diagonal"], new.diagonal.map(|d| d.border)),
        ] {
            let Some(Border { style, color }) = side else {
                continue;
            };
            let [transitional, strict] = names;
            let there = border.child(&names).map(|child| child.local.clone());
            let local = if self.strict { strict } else { transitional };
            let color = color.map(|color| format!("<color rgb=\"{}\"/>", argb(color)));
            let line = self.tag(
                there.as_deref().unwrap_or(local),
                &[("style", name_of(&BORDER_STYLES, style))],
                &color.unwrap_or_default(),
            );
            border.put(&names, Some(line), &BORDER_ORDER);
        }
        if let Some(diagonal) = new.diagonal {
            let direction = diagonal.direction;
            let tag = &mut border.tag;
            tag.set("diagonalUp", direction.has_up().then_some("1"));
            tag.set("diagonalDown", direction.has_down().then_some("1"));
        }
    }

    /// Changes the alignment of the cell format `xf`; a default is not
    /// written.
    fn set_alignment(&self, xf: &mut Entry, style: &Style) {
        let there = xf.child(&["alignment"]).cloned();
        let mut new = there
            .clone()
            .unwrap_or_else(|| self.tag("alignment", &[], ""));
        let before = new.clone();
        if let Some(align) = style.h_align {
            let name = (align != HAlign::General).then(|| name_of(&H_ALIGNS, align));
            new.set("horizontal", name);
        }
        if let Some(align) = style.v_align {
            let name = (align != VAlign::Bottom).then(|| name_of(&V_ALIGNS, align));
            new.set("vertical", name);
        }
        if style.rotation.is_some() || style.vertical_text.is_some() {
            let field = new
                .get("textRotation")
                .map_or(Some(0), |t| t.trim().parse().ok());
            let (rotation, vertical_text) = field.map_or((None, None), rotation_field);
            let under = Style {
                rotation,
                vertical_text,
                ..Style::default()
            };
            let field = text_rotation(&style.over(&under));
            new.set(
                "textRotation",
                (field != 0).then(|| field.to_string()).as_deref(),
            );
        }
        if let Some(wrap) = style.wrap_text {
            new.set("wrapText", wrap.then_some("1"));
        }
        if let Some(indent) = style.indent {
            new.set(
                "indent",
                (indent != 0).then(|| indent.to_string()).as_deref(),
            );
        }
        if let Some(shrink) = style.shrink_to_fit {
            new.set("shrinkToFit", shrink.then_some("1"));
        }
        if new != before {
            xf.put(&["alignment"], Some(new), &XF_ORDER);
            xf.tag.set("applyAlignment", Some("1"));
        }
    }

    /// Changes the protection of the cell format `xf`; a default is not
    /// written.
    fn set_protection(&self, xf: &mut Entry, style: &Style) {
        let there = xf.child(&["protection"]).cloned();
        let mut new = there.unwrap_or_else(|| self.tag("protection", &[], ""));
        let before = new.clone();
        if let Some(locked) = style.locked {
            new.set("locked", (!locked).then_some("0"));
        }
        if let Some(hidden) = style.hidden {
            new.set("hidden", hidden.then_some("1"));
        }
        if new != before {
            xf.put(&["protection"], Some(new), &XF_ORDER);
            xf.tag.set("applyProtection", Some("1"));
        }
    }

    /// Writes the part `name` read by `xml` with the new entries, each at the
    /// end of its list; a list that the file does not have goes in its place.
    fn write<B: BufRead, W: Write>(
        &self,
        mut xml: XmlReader<B, true>,
        zip: &mut ZipArchive<W>,
        name: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        // By the order of `SECTIONS`: the new entries and how many there are
        // in all.
        let mut new: [(String, usize); SECTIONS.len()] = Default::default();
        for (slot, section) in new.iter_mut().zip(SECTIONS) {
            *slot = match section {
                "numFmts" => (self.new_formats.clone(), self.formats.len()),
                "fonts" => (self.fonts.added(), self.fonts.entries.len()),
                "fills" => (self.fills.added(), self.fills.entries.len()),
                "borders" => (self.borders.added(), self.borders.entries.len()),
                "cellXfs" => (self.xfs.added(), self.xfs.entries.len()),
                _ => continue,
            };
        }
        // The lists that the file does not have, from `next` to `end`.
        let missing = |next: usize, end: usize| -> String {
            let (p, mut elements) = (&self.prefix, String::new());
            let lists = SECTIONS.iter().zip(&new).zip(&self.sections);
            for ((section, (text, count)), there) in lists.take(end).skip(next) {
                if !text.is_empty() && *there == 0 {
                    elements.extend(["<", p, section, " count=\"", &count.to_string(), "\">"]);
                    elements.extend([text, "</", p, section, ">"]);
                }
            }
            elements
        };
        let mut out = Part::start(zip, name)?;
        let mut depth = 0_usize;
        let mut next = 0;
        let mut seen = [0_usize; SECTIONS.len()];
        // The new entries of the current list, and the end tags that an empty
        // list and an empty root need.
        let mut adding = "";
        let (mut list_end, mut root_end) = (None, None);
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    let empty = element.is_self_closing();
                    let end = || empty.then(|| format!("</{}>", element.name()));
                    if depth == 1 {
                        root_end = end();
                        if empty {
                            out.write(element.start_tag(&[], &[])?.as_bytes())?;
                            continue;
                        }
                    }
                    if depth == 2
                        && let Some(at) = section_of(&element)
                    {
                        out.write(missing(next, at).as_bytes())?;
                        next = next.max(at);
                        let times = seen.get_mut(at).map_or(0, |times| {
                            *times += 1;
                            *times
                        });
                        if let Some((text, count)) = new.get(at)
                            && !text.is_empty()
                            && self.sections.get(at) == Some(&times)
                        {
                            adding = text;
                            list_end = end();
                            let count = count.to_string();
                            let tag = element.start_tag(&[], &[("count", &count)])?;
                            out.write(tag.as_bytes())?;
                            continue;
                        }
                    }
                }
                XmlEvent::End => {
                    if depth == 2 {
                        out.write(std::mem::take(&mut adding).as_bytes())?;
                        if let Some(end) = list_end.take() {
                            out.write(end.as_bytes())?;
                        }
                    } else if depth == 1 {
                        out.write(missing(next, SECTIONS.len()).as_bytes())?;
                        if let Some(end) = root_end.take() {
                            out.write(end.as_bytes())?;
                        }
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => {
                    out.write(xml.raw())?;
                    break;
                }
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
            out.write(xml.raw())?;
        }
        xml.release(budget);
        out.finish()
    }
}

/// The place of `element` among [`SECTIONS`].
fn section_of(element: &Element<'_>) -> Option<usize> {
    SECTIONS.iter().position(|name| element.is(MAIN_NS, name))
}

/// The text of the entry `index` of `list`, or of the first one past the end.
fn entry_of(list: &List, index: usize) -> Rc<str> {
    let entry = list.entries.get(index).or_else(|| list.entries.first());
    entry.cloned().unwrap_or_else(|| Rc::from(""))
}

/// The original text of an event is UTF-8.
fn utf8(raw: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(raw)
}

/// `color` as an attribute has it, opaque (spec §9.1).
fn argb(color: Color) -> String {
    format!("FF{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

/// An element with its content as the part has it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Tag {
    /// The name with its prefix.
    pub(crate) name: String,
    /// The name in the main namespace, empty in another one; in an ods the
    /// name with the usual prefix of its namespace.
    pub(crate) local: String,
    /// The values with their references.
    pub(crate) attributes: Vec<(String, String)>,
    pub(crate) inner: String,
}

impl Tag {
    fn of(element: &Element<'_>) -> Result<Self> {
        let name = element.name();
        let local = name.rsplit_once(':').map_or(name, |(_, local)| local);
        Ok(Self {
            name: name.to_owned(),
            local: if element.is(MAIN_NS, local) {
                local.to_owned()
            } else {
                String::new()
            },
            attributes: element.raw_attributes()?,
            inner: String::new(),
        })
    }

    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str())
    }

    /// The index in the attribute `name`, 0 without it; one that is not there
    /// for what cannot be read.
    fn number(&self, name: &str) -> usize {
        self.get(name)
            .map_or(0, |text| text.trim().parse().unwrap_or(usize::MAX))
    }

    /// Gives `value` to the attribute `name`, where it is, or takes it away.
    pub(crate) fn set(&mut self, name: &str, value: Option<&str>) {
        let there = self.attributes.iter_mut().find(|(key, _)| key == name);
        match (there, value) {
            (Some((_, old)), Some(new)) => new.clone_into(old),
            (Some(_), None) => self.attributes.retain(|(key, _)| key != name),
            (None, Some(new)) => self.attributes.push((name.to_owned(), new.to_owned())),
            (None, None) => {}
        }
    }

    /// Points the attribute `name` at `index`, which `applies` then says.
    fn point(&mut self, name: &str, index: usize, applies: &str) {
        if self.number(name) != index {
            self.set(name, Some(&index.to_string()));
            self.set(applies, Some("1"));
        }
    }

    /// The element with `inner` as its content.
    fn push_to(&self, out: &mut String, inner: &str) {
        out.extend(["<", &self.name]);
        for (name, value) in &self.attributes {
            out.extend([" ", name, "=\"", value, "\""]);
        }
        if inner.is_empty() {
            out.push_str("/>");
        } else {
            out.extend([">", inner, "</", &self.name, ">"]);
        }
    }
}

/// An entry of a list, its children apart.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Entry {
    pub(crate) tag: Tag,
    pub(crate) children: Vec<Tag>,
}

impl Entry {
    /// The first child with one of `names`.
    pub(crate) fn child(&self, names: &[&str]) -> Option<&Tag> {
        self.children
            .iter()
            .find(|child| names.contains(&child.local.as_str()))
    }

    /// Puts `new` in the place of the children with one of `names`, or in that
    /// of `order` if there are none.
    pub(crate) fn put(&mut self, names: &[&str], new: Option<Tag>, order: &[&str]) {
        let is = |child: &Tag| names.contains(&child.local.as_str());
        let there = self.children.iter().position(is);
        self.children.retain(|child| !is(child));
        let Some(new) = new else { return };
        let rank = |child: &Tag| {
            let at = order.iter().position(|name| *name == child.local);
            at.unwrap_or(order.len())
        };
        let own = rank(&new);
        let at = there.or_else(|| self.children.iter().position(|child| rank(child) > own));
        self.children.insert(at.unwrap_or(self.children.len()), new);
    }

    pub(crate) fn text(&self) -> String {
        let (mut inner, mut text) = (String::new(), String::new());
        for child in &self.children {
            child.push_to(&mut inner, &child.inner);
        }
        self.tag.push_to(&mut text, &inner);
        text
    }
}
