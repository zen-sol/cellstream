//! The Sheets that the Editor renames or removes, in every part of an xlsx
//! that cites them (spec §9.6): all the rest of a part comes out as it was.
//! The list in `docProps/app.xml` is in [`edit_titles`](super::edit_titles).

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, BufRead, Write};

use super::edit_removed::Removal;
use super::package::{
    CHART_NS, MAIN_NS, PACKAGE_RELATIONSHIPS_NS, RELATIONSHIPS_NS, SPREADSHEET_DRAWING_NS,
};
use super::rewrite::location;
use super::sheet::parse_reference;
use super::unread::{CHARTEX_NS, X14_NS};
use super::xstring::{decode_xstring, push_xstring};
use crate::formula::{MAX_FORMULA_UNITS, Unreadable, rename_place, rename_sheets, uses_gone_name};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{Cited, Now, Renames};
use crate::xml::push_text;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{Error, ErrorKind, Location, Result};

/// The namespace of the Formulas in what Excel 2010 and later added
/// ([MS-XLSX] 2.3.1), and of the parts of the macro sheets.
const XM_NS: &str = "http://schemas.microsoft.com/office/excel/2006/main";
/// The namespace of what Office 2013 added to the charts ([MS-ODRAWXML]
/// 2.24).
const C15_NS: &str = "http://schemas.microsoft.com/office/drawing/2012/chart";
/// The namespace of the shapes over a chart ([ECMA-376-1] §21.3).
const CHART_DRAWING_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chartDrawing";
/// The namespace of what Office 2010 added to the drawings, such as the
/// linked picture of a range.
const A14_NS: &str = "http://schemas.microsoft.com/office/drawing/2010/main";
/// The namespace of the controls in a VML Drawing part ([ECMA-376-4] §19.4).
const VML_NS: &str = "urn:schemas-microsoft-com:office:excel";
/// The namespace of the timelines, and of the slicers of a table ([MS-XLSX]
/// 2.4.48, 2.4.58).
const X15_NS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";

/// The roots of the parts that can cite a Sheet, or what is in it.
const ROOTS: [(&str, &str); 16] = [
    (MAIN_NS, "workbook"),
    (MAIN_NS, "worksheet"),
    (MAIN_NS, "chartsheet"),
    (MAIN_NS, "dialogsheet"),
    (XM_NS, "macrosheet"),
    (MAIN_NS, "table"),
    (MAIN_NS, "pivotCacheDefinition"),
    (CHART_NS, "chartSpace"),
    (CHARTEX_NS, "chartSpace"),
    (CHART_NS, "userShapes"),
    (SPREADSHEET_DRAWING_NS, "wsDr"),
    (X14_NS, "formControlPr"),
    (X14_NS, "slicerCacheDefinition"),
    (X15_NS, "timelineCacheDefinition"),
    (MAIN_NS, "connections"),
    (PACKAGE_RELATIONSHIPS_NS, "Relationships"),
];

/// How a text or an attribute cites a Sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cite {
    /// A Formula, or a reference as one has it.
    Formula,
    /// The place that a link goes to.
    Place,
    /// The place after `#` in the target of a relationship.
    Target,
    /// The name alone.
    Name,
    /// The name that the Sheet itself has.
    Own,
    /// The pivot table of a chart: `[Book.xlsx]Sheet!Pivot`, where Excel
    /// writes the name without apostrophes.
    Pivot,
}

/// What a part cites, as [`Cite`] says.
struct Citation {
    cite: Cite,
    /// It is an `ST_Xstring`.
    xstring: bool,
}

/// The elements whose text cites a Sheet.
fn text_of(element: &Element<'_>, within: Within) -> Option<Citation> {
    let (cite, xstring) = match local(element) {
        "f" if element.is(CHART_NS, "f")
            || element.is(C15_NS, "f")
            || element.is(CHARTEX_NS, "f") =>
        {
            (Cite::Formula, false)
        }
        // `xm:f`, and that of a Cell.
        "f" if element.is(MAIN_NS, "f") || element.is(XM_NS, "f") => (Cite::Formula, true),
        name @ ("formula"
        | "formula1"
        | "formula2"
        | "calculatedColumnFormula"
        | "totalsRowFormula"
        | "definedName")
            if element.is(MAIN_NS, name) =>
        {
            (Cite::Formula, true)
        }
        "sqref" if element.is(C15_NS, "sqref") => (Cite::Formula, false),
        "nf" if element.is(CHARTEX_NS, "nf") => (Cite::Formula, false),
        name @ ("FmlaLink" | "FmlaRange" | "FmlaGroup" | "FmlaTxbx" | "FmlaPict")
            if element.is(VML_NS, name) =>
        {
            (Cite::Formula, false)
        }
        "name" if within == Within::PivotSource && element.is(CHART_NS, "name") => {
            (Cite::Pivot, false)
        }
        _ => return None,
    };
    Some(Citation { cite, xstring })
}

/// The attributes of `element` that cite a Sheet.
fn attributes_of(element: &Element<'_>) -> Result<(&'static [&'static str], Citation)> {
    let (names, cite, xstring): (&[_], _, _) = match local(element) {
        "sheet" if element.is(MAIN_NS, "sheet") => (&["name"], Cite::Own, true),
        name @ ("worksheetSource" | "rangeSet" | "dataRef")
            if element.is(MAIN_NS, name) && !is_external(element)? =>
        {
            (&["sheet"], Cite::Name, true)
        }
        "hyperlink" if element.is(MAIN_NS, "hyperlink") && !is_external(element)? => {
            (&["location"], Cite::Place, true)
        }
        "cfvo" if element.is(MAIN_NS, "cfvo") => (&["val"], Cite::Formula, true),
        // The Cell that a query takes a value from.
        "parameter" if element.is(MAIN_NS, "parameter") => (&["cell"], Cite::Formula, true),
        "controlPr" if element.is(MAIN_NS, "controlPr") => {
            (&["linkedCell", "listFillRange"], Cite::Formula, true)
        }
        "formControlPr" if element.is(X14_NS, "formControlPr") => (
            &["fmlaLink", "fmlaRange", "fmlaGroup", "fmlaTxbx"],
            Cite::Formula,
            true,
        ),
        "sp" if element.is(SPREADSHEET_DRAWING_NS, "sp") || element.is(CHART_DRAWING_NS, "sp") => {
            (&["textlink"], Cite::Formula, false)
        }
        "cameraTool" if element.is(A14_NS, "cameraTool") => (&["cellRange"], Cite::Formula, false),
        "Relationship" if element.is(PACKAGE_RELATIONSHIPS_NS, "Relationship") => {
            (&["Target"], Cite::Target, false)
        }
        _ => (&[], Cite::Name, false),
    };
    Ok((names, Citation { cite, xstring }))
}

/// Whether `element` has the id of a relationship: it cites another Workbook,
/// or is a link outside this one.
fn is_external(element: &Element<'_>) -> Result<bool> {
    let id = element.attribute(Some(RELATIONSHIPS_NS), "id")?;
    Ok(id.is_some_and(|id| !id.is_empty()))
}

fn local<'a>(element: &'a Element<'_>) -> &'a str {
    let name = element.name();
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

/// The element, open now, that gives a meaning to those in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    PivotSource,
    Other,
}

/// A part to read, and what becomes of it.
pub(super) struct Source<'a> {
    pub(super) name: &'a str,
    /// The title and the number of the Sheet that it is of, if it is of one.
    pub(super) sheet: Option<(&'a str, usize)>,
    pub(super) renames: &'a Renames,
    pub(super) gone: &'a Removal,
    /// Whether the changes write anew the Cell at a row and a column.
    pub(super) changed: &'a dyn Fn(u32, u32) -> bool,
}

/// The text of `<f>` of `text`, of the Sheet numbered `sheet` if it is known,
/// given when the first `known` of `renames` were made, after the others.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`], without the place, for one that cannot be
/// written again.
pub(super) fn rename_formula(
    text: &str,
    renames: &Renames,
    known: usize,
    sheet: Option<usize>,
) -> Result<Cited<String>> {
    let new = uses_gone_name(text, renames, known, sheet).and_then(|gone| {
        if gone {
            return Ok(Cited::Gone);
        }
        rename_sheets(text, renames, known)
    });
    match new {
        Ok(Cited::New(new)) if new.encode_utf16().count() > MAX_FORMULA_UNITS => Err(refused(
            "a Formula that cites a renamed Sheet is longer than the 8,192 characters of Excel \
             with the new name",
        )),
        Ok(new) => Ok(new),
        Err(Unreadable) if renames.is_mentioned(text) => Err(refused(
            "a Formula that seems to cite a renamed or removed Sheet cannot be read",
        )),
        Err(Unreadable) => Ok(Cited::Same),
    }
}

fn refused(why: &str) -> Error {
    Error::new(ErrorKind::EditRefused, why)
}

/// The error of what cites a removed Sheet, without the place.
pub(crate) fn cites_gone() -> Error {
    refused(
        "it cites a removed Sheet, or a defined name, a table or a pivot table that goes with it",
    )
}

/// The same for the defined name `name`, which stays.
pub(crate) fn name_cites_gone(name: &str) -> Error {
    refused(&format!(
        "the defined name {name:?} cites a removed Sheet and something else, or a name or a \
         table that goes with it"
    ))
}

/// The new names for the texts of the part `of`.
struct Names<'a> {
    of: &'a Source<'a>,
}

impl Names<'_> {
    /// `text` with the new names, as the XML has it. It is of the Sheet
    /// numbered `sheet`, if that is known.
    fn renamed(
        &self,
        citation: &Citation,
        text: &str,
        sheet: Option<usize>,
    ) -> Result<Cited<String>> {
        let text = if citation.xstring {
            decode_xstring(text)
        } else {
            Cow::Borrowed(text)
        };
        let renames = self.of.renames;
        // A link to a removed Sheet stays, and leads nowhere.
        let now = |name: &str| renames.new_name(name);
        let is_gone = |name: &str| matches!(renames.now(name, 0), Some(Now::Gone(_)));
        let new = match citation.cite {
            Cite::Formula => match rename_formula(&text, renames, 0, sheet)? {
                Cited::New(new) => Some(new),
                Cited::Same => None,
                Cited::Gone => return Ok(Cited::Gone),
            },
            Cite::Place => rename_place(&text, now),
            Cite::Target => {
                let place = text.strip_prefix('#');
                // Excel writes it as it is, other programs with `%20`.
                let new = place.and_then(|place| {
                    rename_place(place, now).or_else(|| rename_place(&unescaped(place)?, now))
                });
                new.map(|new| format!("#{new}"))
            }
            Cite::Name if is_gone(&text) => return Ok(Cited::Gone),
            Cite::Own | Cite::Name => now(&text).map(str::to_owned),
            Cite::Pivot => {
                let sheet = text.find(']').map_or(0, |end| end + 1);
                let (book, rest) = text.split_at(sheet);
                // The name of the Sheet can have a `!` too.
                let ends = rest.match_indices('!').map(|(end, _)| rest.split_at(end));
                if ends.clone().any(|(name, _)| is_gone(name)) {
                    return Ok(Cited::Gone);
                }
                let mut ends = ends;
                ends.find_map(|(name, pivot)| Some(format!("{book}{}{pivot}", now(name)?)))
            }
        };
        let Some(new) = new.filter(|new| **new != *text) else {
            return Ok(Cited::Same);
        };
        let mut escaped = String::new();
        if citation.xstring {
            push_xstring(&mut escaped, &new);
        } else {
            push_text(&mut escaped, &new);
        }
        Ok(Cited::New(escaped))
    }

    /// Whether `element` is about something that goes with a removed Sheet,
    /// besides what [`attributes_of`] says: the name of the source of a pivot
    /// table, or the table or the pivot table of a slicer.
    fn is_about_gone(&self, element: &Element<'_>) -> Result<bool> {
        let gone = self.of.gone;
        let has = |ids: &BTreeSet<u32>, name| {
            let id = element.attribute(None, name)?;
            let id = id.and_then(|id| id.trim().parse().ok());
            Ok::<_, Error>(id.is_some_and(|id| ids.contains(&id)))
        };
        match local(element) {
            name @ ("worksheetSource" | "rangeSet" | "dataRef")
                if element.is(MAIN_NS, name) && !is_external(element)? =>
            {
                let renames = self.of.renames;
                let sheet = element.attribute(None, "sheet")?;
                let sheet = sheet.and_then(|sheet| renames.number(&decode_xstring(&sheet), 0));
                let name = element.attribute(None, "name")?;
                Ok(name.is_some_and(|name| renames.gone_names.has(&decode_xstring(&name), sheet)))
            }
            "pivotTable"
                if element.is(X14_NS, "pivotTable") || element.is(X15_NS, "pivotTable") =>
            {
                has(&gone.sheet_ids, "tabId")
            }
            "tableSlicerCache" if element.is(X15_NS, "tableSlicerCache") => {
                has(&gone.table_ids, "tableId")
            }
            _ => Ok(false),
        }
    }

    /// The start tag of `element` with the new names in its attributes, if
    /// one changes.
    fn tag(&self, element: &Element<'_>) -> Result<Option<String>> {
        let (names, citation) = attributes_of(element)?;
        let mut set = Vec::new();
        if self.is_about_gone(element)? {
            return Err(cites_gone());
        }
        for name in names {
            let Some(value) = element.attribute(None, name)? else {
                continue;
            };
            let sheet = self.of.sheet.map(|(_, number)| number);
            let new = self.renamed(&citation, &value, sheet)?;
            if matches!(new, Cited::Gone) {
                return Err(cites_gone());
            }
            if let Cited::New(new) = new {
                // `&`, `<` and `>` are escaped already.
                let new = new.replace('"', "&quot;");
                let new = new.replace('\t', "&#9;").replace('\n', "&#10;");
                set.push((*name, new));
            }
        }
        if set.is_empty() {
            return Ok(None);
        }
        let set: Vec<_> = set.iter().map(|(name, new)| (*name, &**new)).collect();
        let mut tag = element.start_tag(&[], &set)?;
        if element.is_self_closing() {
            tag.insert(tag.len() - 1, '/');
        }
        Ok(Some(tag))
    }
}

/// `text` without its percent-encoded bytes, if it has any.
pub(crate) fn unescaped(text: &str) -> Option<String> {
    let mut parts = text.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    if bytes.len() == text.len() {
        return None;
    }
    for part in parts {
        let (hex, rest) = part.split_at_checked(2)?;
        bytes.push(u8::try_from(crate::hex::parse(hex)?).ok()?);
        bytes.extend_from_slice(rest.as_bytes());
    }
    String::from_utf8(bytes).ok()
}

/// Whether `vml`, which is not well-formed, has a control that may cite a
/// Sheet.
pub(super) fn has_controls(vml: &mut impl BufRead) -> io::Result<bool> {
    let mut last = Vec::new();
    // Each piece ends at the `F` of the next name.
    while vml.read_until(b'F', &mut last)? > 0 {
        if last.starts_with(b"mla") {
            return Ok(true);
        }
        last.clear();
    }
    Ok(false)
}

/// How the relationships of a Sheet to what has no place in it end.
const WITHOUT_PLACE: [&str; 5] = [
    "/printerSettings",
    "/image",
    "/customProperty",
    "/vmlDrawing",
    "/hyperlink",
];

/// The name of an element, and the row and column of the Cell that it is in.
type Found = (String, Option<(u32, u32)>);

/// The first element in the part read by `xml` that cites Cells, or leads to
/// what does if the part has the relationships `of_moved`, a Sheet whose Cells
/// move.
// shortcut: whatever it cites, until 12.9c to 12.9f of #889 move it.
pub(super) fn first_citation<B: BufRead>(
    xml: &mut XmlReader<B>,
    of_moved: bool,
    budget: &mut MemoryBudget,
) -> Result<Option<Found>> {
    let (mut root, mut at) = (true, At::default());
    loop {
        let element = match xml.next(budget) {
            // Whatever it is, it is not one that cites a Sheet.
            Err(error) if root && error.kind() == ErrorKind::Corrupt => return Ok(None),
            event => match event? {
                XmlEvent::Start(element) => element,
                XmlEvent::Eof => return Ok(None),
                XmlEvent::Text(_) | XmlEvent::End | XmlEvent::Other => continue,
            },
        };
        if std::mem::take(&mut root) {
            let known = ROOTS.iter().any(|(ns, root)| element.is(ns, root));
            if !known && element.name() != "xml" {
                return Ok(None);
            }
        }
        at.start(&element)?;
        let mut cites = text_of(&element, Within::Other).is_some();
        let (names, citation) = attributes_of(&element)?;
        for name in names.iter().filter(|_| citation.cite != Cite::Own) {
            cites |= element.attribute(None, name)?.is_some_and(|value| {
                match citation.cite {
                    Cite::Target => value.starts_with('#'),
                    // A number of a conditional format cites nothing.
                    _ => !value.is_empty() && value.trim().parse::<f64>().is_err(),
                }
            });
        }
        let mut what = element.name().to_owned();
        if element.is(PACKAGE_RELATIONSHIPS_NS, "Relationship")
            && let Some(kind) = element.attribute(None, "Type")?
            && (kind.ends_with("/revisionHeaders")
                || of_moved && !WITHOUT_PLACE.iter().any(|known| kind.ends_with(known)))
        {
            cites = true;
            kind.rsplit('/')
                .next()
                .unwrap_or_default()
                .clone_into(&mut what);
        }
        if cites {
            let cell = at.cell.filter(|_| element.is(MAIN_NS, "f"));
            return Ok(Some((what, cell)));
        }
    }
}

/// A text that may take new names, until its element ends.
struct Held {
    citation: Citation,
    text: String,
    raw: Vec<u8>,
    /// The number of the Sheet that it is of, if it is known.
    sheet: Option<usize>,
    /// The `si` of a shared Formula.
    shared: Option<u32>,
    /// The name of a defined name.
    name: Option<String>,
    /// The defined name goes.
    goes: bool,
}

/// Writes to `out` the part `of` read by `xml` with the new names of the
/// Sheets, and says whether something changes; without `out` it stops at the
/// first change. A part that cannot cite a Sheet is left at its root.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for a Formula that cannot be written again and
/// for what cites a removed Sheet, but in a Cell that the changes write anew,
/// [`ErrorKind::Corrupt`] for a part that cannot be read after its root, and
/// [`ErrorKind::MemoryBudgetExceeded`]; [`ErrorKind::Io`] as writing.
pub(super) fn rename<B: BufRead>(
    mut xml: XmlReader<B, true>,
    of: &Source<'_>,
    out: Option<&mut dyn Write>,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let mut held = [Charge::default(), Charge::default()];
    let changes = pass(&mut xml, of, out, &mut held, budget);
    for charge in &mut held {
        charge.clear(budget);
    }
    xml.release(budget);
    changes
}

impl Source<'_> {
    /// `error` with its place: the Cell `at`, or else the part, in its Sheet
    /// if it is of one.
    fn placed(&self, error: Error, at: Option<(u32, u32)>) -> Error {
        match (self.sheet, at) {
            (Some((sheet, _)), Some((row, column))) => {
                error.with_location(location(sheet, row, column))
            }
            (Some((sheet, _)), None) => {
                error.with_location(Location::default().with_sheet(sheet).with_part(self.name))
            }
            _ => error.at_part(self.name),
        }
    }
}

/// The Cell being read, or the last one, and the row it is in.
#[derive(Default)]
struct At {
    row: Option<u32>,
    cell: Option<(u32, u32)>,
}

impl At {
    /// Takes `element`, if it is a row or a Cell; one that does not say its
    /// place comes after the last ([ECMA-376-1] §18.3.1.4, §18.3.1.73).
    fn start(&mut self, element: &Element<'_>) -> Result<()> {
        if element.is(MAIN_NS, "row") {
            let row = element.attribute(None, "r")?;
            let row = row.and_then(|row| row.trim().parse::<u32>().ok()?.checked_sub(1));
            let next = || self.row.map_or(0, |row| row.saturating_add(1));
            (self.row, self.cell) = (Some(row.unwrap_or_else(next)), None);
        } else if element.is(MAIN_NS, "c") {
            let cell = element.attribute(None, "r")?;
            let next = self.cell.map_or(0, |(_, column)| column.saturating_add(1));
            let cell = cell.and_then(|cell| parse_reference(cell.trim()));
            self.cell = cell.or_else(|| Some((self.row?, next)));
        }
        Ok(())
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one loop over the elements of the part reads best whole"
)]
fn pass<B: BufRead>(
    xml: &mut XmlReader<B, true>,
    of: &Source<'_>,
    mut out: Option<&mut dyn Write>,
    [charge, masters_charge]: &mut [Charge; 2],
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let own_sheet = of.sheet.map(|(_, number)| number);
    let looking = out.is_none();
    let mut write = |bytes: &[u8]| match &mut out {
        Some(out) => out
            .write_all(bytes)
            .map_err(|error| Error::io("cannot write a temporary file", error)),
        None => Ok(()),
    };
    let names = Names { of };
    let mut depth = 0_usize;
    let mut within = (Within::Other, 0);
    let mut held = None::<Held>;
    let mut at = At::default();
    // The `si` of the shared Formulas that cite a removed Sheet, and whose
    // master is written anew.
    let mut masters = BTreeSet::new();
    let mut defined_names = 0_usize;
    let mut changes = false;
    loop {
        let event = match xml.next(budget) {
            // Whatever it is, it is not one that cites a Sheet.
            Err(error) if depth == 0 && error.kind() == ErrorKind::Corrupt => return Ok(false),
            event => event?,
        };
        let mut new = None;
        match event {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 1 {
                    let known = ROOTS.iter().any(|(ns, root)| element.is(ns, root));
                    if !known && element.name() != "xml" {
                        return Ok(false);
                    }
                }
                // Another element in it: not a text that cites a Sheet.
                if let Some(held) = held.take() {
                    write(&held.raw)?;
                    charge.clear(budget);
                }
                if element.is(CHART_NS, "pivotSource") {
                    within = (Within::PivotSource, depth);
                }
                at.start(&element)?;
                let citation = text_of(&element, within.0);
                new = names.tag(&element).map_err(|e| of.placed(e, None))?;
                if let Some(citation) = citation {
                    let number = |name| {
                        let text = element.attribute(None, name)?;
                        Ok::<_, Error>(text.and_then(|text| text.trim().parse::<u32>().ok()))
                    };
                    let shared = element.is(MAIN_NS, "f")
                        && element.attribute(None, "t")?.as_deref() == Some("shared");
                    let mut now = Held {
                        citation,
                        text: String::new(),
                        raw: Vec::new(),
                        sheet: own_sheet,
                        shared: if shared { number("si")? } else { None },
                        name: None,
                        goes: false,
                    };
                    if element.is(MAIN_NS, "definedName") {
                        // [ECMA-376-1] §18.2.5: the place of the Sheet.
                        now.sheet = number("localSheetId")?.and_then(|id| usize::try_from(id).ok());
                        now.name = element.attribute(None, "name")?.map(Cow::into_owned);
                        now.goes = of.gone.names.contains(&defined_names);
                        defined_names += 1;
                    }
                    held = Some(now);
                    write(new.as_deref().map_or(xml.raw(), str::as_bytes))?;
                    changes |= new.is_some();
                    continue;
                }
            }
            XmlEvent::Text(piece) => {
                if let Some(held) = &mut held {
                    charge.push_str(&mut held.text, &piece, budget)?;
                }
            }
            XmlEvent::End => {
                if depth == within.1 {
                    within = (Within::Other, 0);
                }
                depth = depth.saturating_sub(1);
                if let Some(held) = held.take() {
                    // Those of a Cell come before the others of the Sheet.
                    let cell = at.cell.filter(|_| depth == 4);
                    let mut cited = if held.goes {
                        Cited::Same
                    } else {
                        names
                            .renamed(&held.citation, &held.text, held.sheet)
                            .map_err(|error| of.placed(error, cell))?
                    };
                    // The other Cells of a shared Formula have no text.
                    let master = held.shared.filter(|_| cell.is_some());
                    if held.text.trim().is_empty() && master.is_some_and(|si| masters.contains(&si))
                    {
                        cited = Cited::Gone;
                    }
                    if matches!(cited, Cited::Gone) {
                        if !cell.is_some_and(|(row, column)| (of.changed)(row, column)) {
                            let error = match &held.name {
                                Some(name) => name_cites_gone(name),
                                None => cites_gone(),
                            };
                            return Err(of.placed(error, cell));
                        }
                        if let Some(si) = master
                            && masters.insert(si)
                        {
                            masters_charge.add(budget, 4 * size_of::<u32>())?;
                        }
                    }
                    let new = match &cited {
                        Cited::New(new) => new.as_bytes(),
                        Cited::Same | Cited::Gone => &held.raw,
                    };
                    write(new)?;
                    changes |= matches!(cited, Cited::New(_));
                    charge.clear(budget);
                }
            }
            XmlEvent::Eof => {
                write(xml.raw())?;
                return Ok(changes);
            }
            XmlEvent::Other => {}
        }
        if let Some(held) = &mut held {
            let raw = xml.raw();
            charge.add(budget, raw.len())?;
            held.raw.extend_from_slice(raw);
        } else {
            write(new.as_deref().map_or(xml.raw(), str::as_bytes))?;
        }
        changes |= new.is_some();
        if changes && looking {
            return Ok(true);
        }
    }
}
