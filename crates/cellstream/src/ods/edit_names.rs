//! The Sheets that the Editor renames, in every part of an ods that cites them
//! (spec §9.6): all the rest of a part comes out as it was.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

use super::sheet::{TABLE_DEPTH, open_formula, place, repeated};
use super::unread::{CHART, folder};
use super::{
    CALCEXT_NS, CONFIG_NS, DRAW_NS, OFFICE_NS, STYLE_NS, SVG_NS, TABLE_NS, TEXT_NS, XLINK_NS,
};
use crate::formula::{
    Unreadable, outgrows_ods, rename_addresses, rename_ods_place, rename_open_formula,
    rename_sheets,
};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{Cited, Renames, caseless_key, same_caseless};
use crate::xlsx::edit_names::unescaped;
use crate::xml::{push_attribute, push_text};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{Error, ErrorKind, Location, Result, SheetInfo};

/// The namespaces of the charts and of the controls (ODF 1.4 Part 3 §3.1.3,
/// Table 1).
const CHART_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:chart:1.0";
const FORM_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:form:1.0";

/// How a text or an attribute cites a Sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cite {
    /// Cell addresses (ODF 1.4 Part 3 §18.3).
    Addresses,
    /// A Formula, or a condition with one.
    Formula,
    /// The place after `#` in a link.
    Link,
    /// The name alone.
    Name,
    /// The Sheet that `settings.xml` opens the Workbook on.
    Active,
}

/// The attributes that cite a Sheet, on any element: those of the schema of
/// ODF 1.4 with an address or a Formula, and what `LibreOffice` adds to them.
const ATTRIBUTES: [(&str, &str, Cite); 33] = [
    (TABLE_NS, "formula", Cite::Formula),
    (TABLE_NS, "expression", Cite::Formula),
    (TABLE_NS, "condition", Cite::Formula),
    (STYLE_NS, "condition", Cite::Formula),
    (CALCEXT_NS, "value", Cite::Formula),
    (XLINK_NS, "href", Cite::Link),
    (TABLE_NS, "end-cell-address", Cite::Addresses),
    (TABLE_NS, "base-cell-address", Cite::Addresses),
    (TABLE_NS, "cell-address", Cite::Addresses),
    (TABLE_NS, "cell-range", Cite::Addresses),
    (TABLE_NS, "cell-range-address", Cite::Addresses),
    (TABLE_NS, "target-cell-address", Cite::Addresses),
    (TABLE_NS, "target-range-address", Cite::Addresses),
    (TABLE_NS, "source-cell-range-addresses", Cite::Addresses),
    (TABLE_NS, "condition-source-range-address", Cite::Addresses),
    (TABLE_NS, "label-cell-range-address", Cite::Addresses),
    (TABLE_NS, "data-cell-range-address", Cite::Addresses),
    (TABLE_NS, "print-ranges", Cite::Addresses),
    (TABLE_NS, "scenario-ranges", Cite::Addresses),
    (TABLE_NS, "buttons", Cite::Addresses),
    (STYLE_NS, "base-cell-address", Cite::Addresses),
    (DRAW_NS, "notify-on-update-of-ranges", Cite::Addresses),
    (FORM_NS, "linked-cell", Cite::Addresses),
    (FORM_NS, "source-cell-range", Cite::Addresses),
    (CHART_NS, "values-cell-range-address", Cite::Addresses),
    (CHART_NS, "label-cell-address", Cite::Addresses),
    (CHART_NS, "error-lower-range", Cite::Addresses),
    (CHART_NS, "error-upper-range", Cite::Addresses),
    (CALCEXT_NS, "target-range-address", Cite::Addresses),
    (CALCEXT_NS, "base-cell-address", Cite::Addresses),
    (CALCEXT_NS, "cell-address", Cite::Addresses),
    (CALCEXT_NS, "data-range", Cite::Addresses),
    (CALCEXT_NS, "date-range", Cite::Addresses),
];

/// What a part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// The `content.xml` of the Workbook.
    Content,
    /// A `styles.xml`, also that of a chart.
    Styles,
    /// The `content.xml` of a chart.
    Chart,
    Settings,
}

/// The new names, and what `content.xml` has that tells what cites a Sheet.
pub(super) struct Names<'a> {
    renames: &'a Renames,
    /// The Sheets as they are now, and the place of the table of each.
    sheets: &'a [SheetInfo],
    positions: &'a [usize],
    /// The keys of the names that the tables of the file have.
    tables: BTreeSet<String>,
    /// Those of the defined names and of the database ranges that have an old
    /// name in theirs.
    defined: BTreeSet<String>,
    /// The folders of the embedded objects.
    pub(super) objects: BTreeSet<String>,
    charge: Charge,
}

impl<'a> Names<'a> {
    pub(super) fn new(
        renames: &'a Renames,
        (sheets, positions): (&'a [SheetInfo], &'a [usize]),
    ) -> Self {
        Self {
            renames,
            sheets,
            positions,
            tables: BTreeSet::new(),
            defined: BTreeSet::new(),
            objects: BTreeSet::new(),
            charge: Charge::default(),
        }
    }

    /// Reads the `content.xml` of `xml`; what it keeps is in the budget until
    /// [`release`](Self::release).
    ///
    /// # Errors
    ///
    /// Those of [`XmlReader::next`].
    pub(super) fn read<B: BufRead>(
        &mut self,
        mut xml: XmlReader<B>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut depth = 0_usize;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    self.take(&element, depth, budget)?;
                }
                XmlEvent::End => depth = depth.saturating_sub(1),
                XmlEvent::Eof => break,
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
        xml.release(budget);
        Ok(())
    }

    fn take(
        &mut self,
        element: &Element<'_>,
        depth: usize,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let is_name = || {
            let names = ["named-range", "named-expression", "database-range"];
            names.iter().any(|local| element.is(TABLE_NS, local))
        };
        let (set, text) = if depth == TABLE_DEPTH && element.is(TABLE_NS, "table") {
            let name = element.attribute(Some(TABLE_NS), "name")?;
            (&mut self.tables, name.map(|name| caseless_key(&name)))
        } else if element.is(DRAW_NS, "object") {
            let path = element.attribute(Some(XLINK_NS), "href")?;
            let path = path.map(|path| folder(&path).to_owned());
            (&mut self.objects, path)
        } else if is_name() {
            let name = element.attribute(Some(TABLE_NS), "name")?;
            let name = name.filter(|name| self.renames.is_mentioned(name));
            (&mut self.defined, name.map(|name| caseless_key(&name)))
        } else {
            return Ok(());
        };
        if let Some(text) = text
            && !set.contains(&text)
        {
            self.charge.add(budget, text.len() + 64)?;
            set.insert(text);
        }
        Ok(())
    }

    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
    }

    fn is_defined(&self, name: &str) -> bool {
        self.defined.contains(&caseless_key(name))
    }

    /// Whether `name`, of `settings.xml`, is of no Sheet of the file but of one
    /// now: what it says is a leftover of another.
    fn is_leftover(&self, name: &str) -> bool {
        let mut now = self.sheets.iter();
        !self.tables.contains(&caseless_key(name)) && now.any(|now| same_caseless(now.name(), name))
    }

    /// The new text for `text`, which cites Sheets in the way `cite`, on
    /// `element` if it is a Formula; `None` if it stays.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`], without the place, for one that cannot be
    /// written again.
    fn renamed(
        &self,
        cite: Cite,
        text: &str,
        element: Option<&Element<'_>>,
    ) -> Result<Option<String>> {
        let now = |name: &str| self.renames.new_name(name);
        let is_defined = |name: &str| self.is_defined(name);
        let new = match cite {
            // The Workbook opened on the first Sheet.
            Cite::Active if self.is_leftover(text) => {
                Ok(self.sheets.first().map(|sheet| sheet.name().to_owned()))
            }
            Cite::Name | Cite::Active => Ok(now(text).map(str::to_owned)),
            Cite::Addresses => rename_addresses(text, now),
            Cite::Link => Ok(text.strip_prefix('#').and_then(|place| {
                // LibreOffice follows it as it is, and with `%20` too.
                let new = rename_ods_place(place, now, is_defined)
                    .or_else(|| rename_ods_place(&unescaped(place)?, now, is_defined))?;
                let escaped = unescaped(&new).map(|_| new.replace('%', "%25"));
                Some(format!("#{}", escaped.unwrap_or(new)))
            })),
            Cite::Formula => {
                if let Some(body) = element.and_then(|element| open_formula(element, text)) {
                    return rename_expression(self.renames, 0, (text, body), is_defined);
                }
                // [MS-OODF14] 2.1.836: a Formula as an xlsx has it.
                match text.strip_prefix("msoxl:") {
                    Some(body) => rename_sheets(body, self.renames, 0).map(|new| match new {
                        Cited::New(new) => Some(format!("msoxl:{new}")),
                        Cited::Same | Cited::Gone => None,
                    }),
                    None => Err(Unreadable),
                }
            }
        };
        readable(new, text, self.renames)
    }
}

/// `new`, or the refusal of `text`, which cannot be read, if it seems to cite
/// a renamed Sheet.
fn readable(
    new: std::result::Result<Option<String>, Unreadable>,
    text: &str,
    renames: &Renames,
) -> Result<Option<String>> {
    match new {
        Ok(new) => Ok(new),
        Err(Unreadable) if renames.is_mentioned(text) => Err(Error::new(
            ErrorKind::EditRefused,
            "a Formula or an address that seems to cite a renamed Sheet cannot be read",
        )),
        Err(Unreadable) => Ok(None),
    }
}

/// `text`, which ends with the OpenFormula expression `body`, with the new
/// names, for one that knows the first `known` of `renames`; `None` if it
/// stays.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`], without the place, for one that cannot be
/// written again.
fn rename_expression(
    renames: &Renames,
    known: usize,
    (text, body): (&str, &str),
    is_defined: impl Fn(&str) -> bool,
) -> Result<Option<String>> {
    let new = rename_open_formula(body, |name| renames.name_after(name, known), is_defined);
    let Some(new) = readable(new, text, renames)? else {
        return Ok(None);
    };
    if outgrows_ods(body, &new) {
        return Err(Error::new(
            ErrorKind::EditRefused,
            "a Formula that cites a renamed Sheet is longer than the 8,191 characters of Excel \
             with the new name",
        ));
    }
    let prefix = text.strip_suffix(body).unwrap_or_default();
    Ok(Some(format!("{prefix}{new}")))
}

/// `text`, the `table:formula` of a Formula given to the Editor when the first
/// `known` of `renames` were made, after the others; `None` if it stays.
///
/// # Errors
///
/// As [`rename_expression`].
pub(super) fn rename_given(text: &str, renames: &Renames, known: usize) -> Result<Option<String>> {
    let body = text.strip_prefix("of:").unwrap_or(text);
    // The Writer gives apostrophes to a defined name with a dot.
    rename_expression(renames, known, (text, body), |_| false)
}

/// Whether the `content.xml` of `xml` is that of a chart.
///
/// # Errors
///
/// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`]; one that cannot
/// be read as far as its body is no chart.
pub(super) fn is_chart<B: BufRead>(
    mut xml: XmlReader<B>,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let (mut depth, mut in_body) = (0_usize, false);
    let found = loop {
        match xml.next(budget) {
            Ok(XmlEvent::Start(element)) => {
                depth += 1;
                if depth == 2 {
                    in_body = element.is(OFFICE_NS, "body");
                } else if depth == 3 && in_body {
                    break element.is(OFFICE_NS, "chart");
                }
            }
            Ok(XmlEvent::End) => depth = depth.saturating_sub(1),
            Ok(XmlEvent::Eof) => break false,
            Ok(XmlEvent::Text(_) | XmlEvent::Other) => {}
            Err(error) if error.kind() == ErrorKind::Corrupt => break false,
            Err(error) => return Err(error),
        }
    };
    xml.release(budget);
    Ok(found)
}

/// Where the pass is in a Sheet, for the errors.
#[derive(Default)]
struct At<'a> {
    /// The tables met.
    tables: usize,
    /// The name of the open Sheet.
    sheet: Option<&'a str>,
    /// The row, how many the open one stands for, and the next column.
    row: u64,
    rows: u64,
    next: u64,
    /// The column of the open Cell.
    column: Option<u64>,
}

impl At<'_> {
    /// Meets the row or the Cell `element` of the open Sheet.
    fn start(&mut self, element: &Element<'_>) -> Result<()> {
        let sheet = self.sheet.unwrap_or_default();
        if element.is(TABLE_NS, "table-row") {
            self.row = self.row.saturating_add(self.rows);
            let name = "number-rows-repeated";
            let rows = element.attribute(Some(TABLE_NS), name)?;
            self.rows = repeated(rows, name, || place(sheet, self.row, None))?;
            self.next = 0;
        } else if is_cell(element) {
            let name = "number-columns-repeated";
            let columns = element.attribute(Some(TABLE_NS), name)?;
            let column = self.next;
            let columns = repeated(columns, name, || place(sheet, self.row, Some(column)))?;
            self.next = column.saturating_add(columns);
            self.column = Some(column);
        }
        Ok(())
    }

    /// `error` with its place in the part `name`.
    fn placed(&self, error: Error, name: &str) -> Error {
        match (self.sheet, self.column) {
            (Some(sheet), Some(column)) => {
                error.with_location(place(sheet, self.row, Some(column)))
            }
            (Some(sheet), None) => {
                error.with_location(Location::default().with_sheet(sheet).with_part(name))
            }
            _ => error.at_part(name),
        }
    }
}

fn is_cell(element: &Element<'_>) -> bool {
    element.is(TABLE_NS, "table-cell") || element.is(TABLE_NS, "covered-table-cell")
}

/// A text that may take a new name, until its element ends.
struct Held {
    cite: Cite,
    text: String,
    raw: Vec<u8>,
}

/// Writes to `out` the part `name`, which is of `kind`, read by `xml`, with
/// the new names of the Sheets, and says whether something changes; without
/// `out` it stops at the first change.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for what cannot be written again,
/// [`ErrorKind::Corrupt`] for a part that cannot be read,
/// [`ErrorKind::MemoryBudgetExceeded`], and [`ErrorKind::Io`] as writing.
pub(super) fn rename<B: BufRead>(
    mut xml: XmlReader<B, true>,
    part: (&str, Kind),
    names: &Names<'_>,
    out: Option<&mut dyn Write>,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let mut charge = Charge::default();
    let changes = pass(&mut xml, part, names, out, &mut charge, budget);
    charge.clear(budget);
    xml.release(budget);
    changes
}

#[expect(
    clippy::too_many_lines,
    reason = "one loop over the elements of the part reads best whole"
)]
fn pass<B: BufRead>(
    xml: &mut XmlReader<B, true>,
    (name, kind): (&str, Kind),
    names: &Names<'_>,
    mut out: Option<&mut dyn Write>,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let looking = out.is_none();
    let mut write = |bytes: &[u8]| match &mut out {
        Some(out) => out
            .write_all(bytes)
            .map_err(|error| Error::io("cannot write a temporary file", error)),
        None => Ok(()),
    };
    let wanted = ATTRIBUTES.map(|(namespace, local, _)| (Some(namespace), local));
    let titles = names.positions.iter().zip(names.sheets);
    let titles: BTreeMap<usize, &str> = titles.map(|(&at, sheet)| (at, sheet.name())).collect();
    let mut at = At::default();
    let (mut depth, mut in_spreadsheet) = (0_usize, false);
    // The depth of the open Cell.
    let mut cell: Option<usize> = None;
    // The depth of a document written inside this one, and whether it is a
    // chart: another one has Sheets of its own.
    let mut inner: Option<(usize, bool)> = None;
    // The depth of the open list of Sheets of the settings, and of the entry
    // that goes with all it has.
    let mut list: Option<usize> = None;
    let mut dropped: Option<usize> = None;
    let mut held = None::<Held>;
    let mut changes = false;
    while !(changes && looking) {
        let mut new = None;
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if dropped.is_some() {
                    continue;
                }
                // Another element in it: not a text that cites a Sheet.
                if let Some(held) = held.take() {
                    write(&held.raw)?;
                    charge.clear(budget);
                }
                if depth > 1 && inner.is_none() && element.is(OFFICE_NS, "document") {
                    let mimetype = element.attribute(Some(OFFICE_NS), "mimetype")?;
                    inner = Some((depth, mimetype.as_deref() == Some(CHART)));
                }
                let mut is_table = false;
                if depth == 3 {
                    in_spreadsheet = kind == Kind::Content && element.is(OFFICE_NS, "spreadsheet");
                } else if depth == TABLE_DEPTH && in_spreadsheet && element.is(TABLE_NS, "table") {
                    is_table = true;
                    at = At {
                        tables: at.tables + 1,
                        sheet: titles.get(&at.tables).copied(),
                        ..At::default()
                    };
                } else if inner.is_none() && at.sheet.is_some() {
                    at.start(&element)?;
                }
                if cell.is_none() && is_cell(&element) {
                    cell = Some(depth);
                }
                let mut set: Vec<(String, String)> = Vec::new();
                let mut give = |key: &str, cite, value: &str| {
                    let new = names.renamed(cite, value, Some(&element));
                    let new = new.map_err(|error| at.placed(error, name))?;
                    if let Some(new) = new.filter(|new| new != value) {
                        let mut escaped = String::new();
                        push_attribute(&mut escaped, &new);
                        set.push((key.to_owned(), escaped));
                    }
                    Ok::<_, Error>(())
                };
                // How the text of the element cites a Sheet.
                let mut cite = None;
                if kind == Kind::Settings {
                    let [found] = element.attributes([(Some(CONFIG_NS), "name")])?;
                    let value = element.value(found.as_ref())?.unwrap_or_default();
                    let is_entry = element.is(CONFIG_NS, "config-item-map-entry");
                    if list.is_some_and(|list| depth == list + 1) && is_entry {
                        if names.is_leftover(&value) {
                            (dropped, changes) = (Some(depth), true);
                            continue;
                        }
                        let key = found.map_or("", |found| found.key.into_inner());
                        give(key, Cite::Name, &value)?;
                    } else if list.is_none()
                        && matches!(&*value, "Tables" | "ScriptConfiguration")
                        && element.is(CONFIG_NS, "config-item-map-named")
                    {
                        list = Some(depth);
                    } else if value == "ActiveTable" && element.is(CONFIG_NS, "config-item") {
                        cite = Some(Cite::Active);
                    }
                } else if inner.is_none_or(|(_, is_chart)| is_chart) {
                    let found = element.attributes(wanted)?;
                    for (found, (.., cite)) in found.iter().zip(ATTRIBUTES) {
                        if let Some((found, value)) =
                            found.as_ref().zip(element.value(found.as_ref())?)
                        {
                            give(found.key.into_inner(), cite, &value)?;
                        }
                    }
                    if is_table {
                        let [own] = element.attributes([(Some(TABLE_NS), "name")])?;
                        if let Some((own, value)) = own.as_ref().zip(element.value(own.as_ref())?) {
                            give(own.key.into_inner(), Cite::Name, &value)?;
                        }
                    }
                    let in_chart = kind == Kind::Chart || inner.is_some();
                    if element.is(TEXT_NS, "sheet-name") {
                        // The field with the name of the Sheet that it is in.
                        cite = Some(Cite::Name);
                    } else if in_chart && cell.is_some() && element.is(SVG_NS, "desc") {
                        // The range that LibreOffice took the Cell of the
                        // table of the chart from.
                        cite = Some(Cite::Addresses);
                    }
                }
                if !set.is_empty() {
                    let set: Vec<_> = set.iter().map(|(key, new)| (&**key, &**new)).collect();
                    let mut tag = element.start_tag(&[], &set)?;
                    if element.is_self_closing() {
                        tag.insert(tag.len() - 1, '/');
                    }
                    new = Some(tag);
                    changes = true;
                }
                if let Some(cite) = cite {
                    held = Some(Held {
                        cite,
                        text: String::new(),
                        raw: Vec::new(),
                    });
                    write(new.as_deref().map_or(xml.raw(), str::as_bytes))?;
                    continue;
                }
            }
            XmlEvent::Text(piece) => {
                if dropped.is_some() {
                    continue;
                }
                if let Some(held) = &mut held {
                    charge.push_str(&mut held.text, &piece, budget)?;
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                if let Some(from) = dropped {
                    dropped = Some(from).filter(|&from| from != closed);
                    continue;
                }
                if let Some(held) = held.take() {
                    let renamed = names.renamed(held.cite, &held.text, None);
                    let renamed = renamed.map_err(|error| at.placed(error, name))?;
                    if let Some(renamed) = renamed.filter(|renamed| *renamed != held.text) {
                        let mut escaped = String::new();
                        push_text(&mut escaped, &renamed);
                        write(escaped.as_bytes())?;
                        changes = true;
                    } else {
                        write(&held.raw)?;
                    }
                    charge.clear(budget);
                }
                if cell == Some(closed) {
                    (cell, at.column) = (None, None);
                }
                if closed == TABLE_DEPTH {
                    at.sheet = None;
                }
                list = list.filter(|&list| list != closed);
                inner = inner.filter(|&(from, _)| from != closed);
            }
            XmlEvent::Eof => {
                write(xml.raw())?;
                break;
            }
            XmlEvent::Other => {
                if dropped.is_some() {
                    continue;
                }
            }
        }
        if let Some(held) = &mut held {
            let raw = xml.raw();
            charge.add(budget, raw.len())?;
            held.raw.extend_from_slice(raw);
        } else {
            write(new.as_deref().map_or(xml.raw(), str::as_bytes))?;
        }
    }
    Ok(changes)
}
